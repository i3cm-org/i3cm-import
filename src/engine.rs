//! The part of `apply` that scans and mails share: the upload step of an entry, discarding uploads,
//! booking rejected, open and changed entries, the checks of uploads from earlier runs, and the
//! counters and stop rules that go with them.

use std::collections::BTreeMap;
use std::path::Path;

use crate::api::{ApiError, Class, upload_key};
use crate::common::{Env, stop};
use crate::errors::Fail;
use crate::log::{Event, rfc3339};
use crate::source::open_read;
use crate::state::{Entry, State};
use crate::upload::{Discard, PutError, UploadState, Uploader};

/// Why the loop ended early.
pub(crate) enum Stop {
    /// A run limit is reached: clean end; names the limit.
    Limit(&'static str),
    Fail(Fail),
}

impl From<Fail> for Stop {
    fn from(f: Fail) -> Self {
        Stop::Fail(f)
    }
}

pub(crate) fn bump(m: &mut BTreeMap<String, u64>, k: &str) {
    *m.entry(k.to_string()).or_insert(0) += 1;
}

/// Counters every apply report names.
#[derive(Default)]
pub(crate) struct Tally {
    pub uploaded: u64,
    pub bytes_uploaded: u64,
    pub rejected: BTreeMap<String, u64>,
    pub open: BTreeMap<String, u64>,
    pub skipped_changed: u64,
    pub uploads_deleted: u64,
    pub orphan_uploads: u64,
}

/// What the upload step did with an entry.
pub(crate) enum Uploaded {
    /// The entry is in stage `uploaded` now.
    Now,
    /// The upload was discarded; the entry is in stage `seen` again: start over.
    Again,
    /// The entry was booked (open, rejected, changed): nothing more for it in this run.
    Booked,
}

/// The run limits of an apply run and their names in the report.
pub(crate) struct Limits {
    pub max_items: u64,
    pub max_bytes: u64,
    pub items_name: &'static str,
    pub bytes_name: &'static str,
    /// The own bound on open uploads (upload path of kernel 0.11).
    pub max_open_uploads: u64,
    /// On the ticket path: the own bound on the bytes of unconsumed tickets
    /// (`limits.max_staged_bytes`); `None` on the upload path of kernel 0.11.
    pub max_staged_bytes: Option<u64>,
}

pub(crate) struct Core<'a> {
    pub env: &'a Env,
    pub state: &'a State,
    pub up: &'a dyn Uploader,
    pub limits: Limits,
    /// Uploads and bytes of this run (for the run limits).
    pub items: u64,
    pub bytes: u64,
    pub rejected_row: u32,
    pub denied_row: u32,
    pub t: Tally,
}

impl<'a> Core<'a> {
    pub fn new(env: &'a Env, state: &'a State, up: &'a dyn Uploader, limits: Limits) -> Self {
        Core {
            env,
            state,
            up,
            limits,
            items: 0,
            bytes: 0,
            rejected_row: 0,
            denied_row: 0,
            t: Tally::default(),
        }
    }

    pub fn now(&self) -> String {
        rfc3339(self.env.clock.now())
    }

    pub fn save(&self, e: &mut Entry) -> Result<(), Stop> {
        e.updated_at = self.now();
        self.state.put(e)?;
        Ok(())
    }

    pub fn log(&self, level: &str, what: &str, e: &Entry, err: Option<&ApiError>) {
        let code = err.map(|x| x.code());
        self.env.log.event(
            self.env.clock.now(),
            level,
            what,
            Event {
                path_hash: Some(&e.path_hash),
                code: code.as_deref(),
                http: err.and_then(|x| x.status),
                object: e.object_id.as_deref(),
                context: None,
            },
        );
    }

    /// Discards an upload that will not be used: deleted or released if possible, else an orphan.
    pub fn discard_upload(&mut self, handle: &str, size: u64, reason: &str) -> Result<(), Stop> {
        match self.up.discard(handle) {
            Ok(Discard::Deleted) => self.t.uploads_deleted += 1,
            Ok(Discard::Gone) => {}
            Ok(Discard::Unsupported) => self.orphan(handle, size, reason)?,
            Err(err) => return Err(Stop::Fail(stop(&err))),
        }
        Ok(())
    }

    /// Records an upload that is left to expire by itself.
    pub fn orphan(&mut self, handle: &str, size: u64, reason: &str) -> Result<(), Stop> {
        self.state.add_orphan(handle, &self.now(), reason, size)?;
        self.t.orphan_uploads += 1;
        Ok(())
    }

    /// Discards the entry's upload: delete if possible, else record an orphan; clears key and
    /// handle and puts the entry back to `seen`.
    pub fn discard(&mut self, e: &mut Entry, reason: &str) -> Result<(), Stop> {
        if let Some(id) = e.upload_id.take() {
            self.discard_upload(&id, e.size, reason)?;
        }
        e.upload_key = None;
        e.uploaded_at = None;
        // a new handle means a new import request: nothing was sent for it yet
        e.import_sent_at = None;
        e.stage = "seen".into();
        self.save(e)
    }

    /// The file changed since the walk: the upload is discarded, the entry booked `skipped:changed`,
    /// and the cached hash of the file is forgotten.
    pub fn changed(&mut self, e: &mut Entry, err: Option<&ApiError>) -> Result<(), Stop> {
        let local = ApiError::local("upload.checksum_mismatch");
        self.log("WARN", "changed", e, Some(err.unwrap_or(&local)));
        self.state.cache_drop(&e.path)?;
        self.discard(e, "changed")?;
        e.import_result = Some("skipped:changed".into());
        e.done_at = Some(self.now());
        self.save(e)?;
        self.t.skipped_changed += 1;
        Ok(())
    }

    pub fn reject(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.book_rejected(e, err)?;
        self.rejected_row += 1;
        if err.is("rights.denied") {
            self.denied_row += 1;
        } else {
            self.denied_row = 0;
        }
        if self.rejected_row >= 10 {
            return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row")));
        }
        if self.denied_row >= 3 {
            return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("rights.denied")));
        }
        Ok(())
    }

    /// Books the entry as rejected (upload discarded, error noted, counted), without touching the
    /// rows of rejections: for rejections with a bound of their own (`mail.no_date`).
    pub fn book_rejected(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.log("WARN", "rejected", e, Some(err));
        self.discard(e, "rejected")?;
        e.import_result = Some("rejected".into());
        e.error_id = Some(err.code());
        e.http_status = err.status;
        e.detail = Some(err.detail().to_string());
        e.done_at = Some(self.now());
        self.save(e)?;
        bump(&mut self.t.rejected, &err.code());
        Ok(())
    }

    /// Counts an entry left open after a timeout of the module in the row of rejections: a module
    /// that answers nothing in time ends the run like one that refuses everything.
    pub fn unanswered(&mut self) -> Result<(), Stop> {
        self.rejected_row += 1;
        self.denied_row = 0;
        if self.rejected_row >= 10 {
            return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row")));
        }
        Ok(())
    }

    pub fn open(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.log("WARN", "open", e, Some(err));
        e.error_id = Some(err.code());
        e.http_status = err.status;
        e.detail = Some(err.detail().to_string());
        self.save(e)?;
        bump(&mut self.t.open, &err.code());
        Ok(())
    }

    /// Stops for the classes that end the run.
    pub fn fatal(err: &ApiError) -> Option<Stop> {
        match err.class() {
            Class::Transient | Class::Halt => Some(Stop::Fail(stop(err))),
            Class::OpenLimit => Some(Stop::Fail(Fail::new("apply.open_uploads").at(err.code()))),
            _ => None,
        }
    }

    /// At the start: entries in stage `uploaded` whose upload cannot be assigned any more, and
    /// entries in stage `seen` whose multipart upload cannot be resumed, are discarded (else they
    /// would count against the open uploads until the file is walked again).
    pub fn check_uploaded(&mut self) -> Result<(), Stop> {
        let tickets = self.limits.max_staged_bytes.is_some();
        for mut e in self.state.all()? {
            // over a kernel upgrade: uploads of the old path expired with it. They are dropped
            // without a request and without an orphan (they bind nothing any more).
            if tickets && old_path_handle(&e) {
                e.upload_id = None;
                e.upload_key = None;
                e.uploaded_at = None;
                e.import_sent_at = None;
                e.stage = "seen".into();
                self.save(&mut e)?;
                continue;
            }
            let keep = match e.stage.as_str() {
                "uploaded" => self.upload_usable(&mut e)?,
                "seen" if e.upload_id.is_some() => self.resumable(&mut e)?,
                _ => true,
            };
            if !keep {
                self.discard(&mut e, "stale")?;
            }
        }
        Ok(())
    }

    /// Older than 24 hours (a missing or unreadable time counts as old).
    pub fn older_than_a_day(&self, at: Option<&str>) -> bool {
        at.and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_none_or(|t| self.env.clock.now() - t.with_timezone(&chrono::Utc) > chrono::Duration::hours(24))
    }

    /// Whether the open multipart upload of an entry in stage `seen` can be resumed. A session of
    /// the ticket path (state unknown) is checked by `put` itself while it is younger than a day;
    /// an older one has expired in the kernel: its handle is dropped without an orphan.
    pub fn resumable(&mut self, e: &mut Entry) -> Result<bool, Stop> {
        let Some(id) = e.upload_id.clone() else { return Ok(false) };
        match self.up.state(&id) {
            Ok(UploadState::Open(_) | UploadState::Complete) => Ok(true),
            Ok(UploadState::Unknown) => {
                if self.older_than_a_day(Some(&e.updated_at)) {
                    e.upload_id = None;
                    return Ok(false);
                }
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(err) => Err(Self::fatal(&err).unwrap_or(Stop::Fail(stop(&err)))),
        }
    }

    /// Whether an upload from an earlier run can still be assigned. A ticket older than a day has
    /// expired: its handle is dropped without an orphan.
    pub fn upload_usable(&mut self, e: &mut Entry) -> Result<bool, Stop> {
        let Some(id) = e.upload_id.clone() else { return Ok(false) };
        let st = match self.up.state(&id) {
            Ok(s) => s,
            Err(err) => return Err(Self::fatal(&err).unwrap_or(Stop::Fail(stop(&err)))),
        };
        let old = self.older_than_a_day(e.uploaded_at.as_deref());
        Ok(match st {
            UploadState::Consumed => true,
            UploadState::Complete => !old,
            UploadState::Unknown => {
                if old {
                    e.upload_id = None;
                }
                !old
            }
            UploadState::Open(_) | UploadState::Expired | UploadState::NotFound => false,
        })
    }

    /// The upload step of an entry in stage `seen`: run limits, the own bound on open uploads, the
    /// upload key, then `Uploader::put` with the hash of the walk. `reuploads` counts the uploads
    /// started again for this entry in this run (at most one).
    pub fn upload(&mut self, e: &mut Entry, path: &Path, size: u64, media_type: &str, reuploads: &mut u32) -> Result<Uploaded, Stop> {
        let l = &self.limits;
        if l.max_items > 0 && self.items + 1 > l.max_items {
            return Err(Stop::Limit(l.items_name));
        }
        if l.max_bytes > 0 && self.bytes + size > l.max_bytes {
            return Err(Stop::Limit(l.bytes_name));
        }
        if e.upload_id.is_none() {
            let since = rfc3339(self.env.clock.now() - chrono::Duration::hours(24));
            match self.limits.max_staged_bytes {
                // the kernel bounds the unconsumed bytes per account, and not every ticket can be released.
                // With no unconsumed ticket held, an upload is always allowed (else a file larger
                // than the bound would never get its turn).
                Some(max) => {
                    let (held, bytes) = self.state.staged(&since)?;
                    if held > 0 && bytes + size > max {
                        return Err(Stop::Fail(Fail::new("apply.open_uploads").at("limits.max_staged_bytes")));
                    }
                }
                None => {
                    if self.state.open_uploads(&since)? >= self.limits.max_open_uploads {
                        return Err(Stop::Fail(Fail::new("apply.open_uploads")));
                    }
                }
            }
        }
        let sha = e.sha256.clone();
        if e.upload_key.is_none() {
            e.upload_key = Some(upload_key(&sha));
            self.save(e)?;
        }
        let Ok(mut file) = open_read(path) else {
            self.open(e, &ApiError::local("source.unreadable"))?;
            return Ok(Uploaded::Booked);
        };
        let key = e.upload_key.clone().unwrap_or_default();
        let resume = e.upload_id.clone();
        let mut ec = e.clone();
        let st = self.state;
        let now = self.now();
        let res = self.up.put(&mut file, size, &sha, media_type, &key, resume.as_deref(), &mut |id| {
            ec.upload_id = Some(id.to_string());
            ec.updated_at = now.clone();
            st.put(&ec)
        });
        // a new session or upload reported through `on_open`, also in place of one that could not
        // be resumed
        if ec.upload_id.is_some() && ec.upload_id != resume {
            e.upload_id = ec.upload_id.clone();
        }
        match res {
            Ok(id) => {
                e.stage = "uploaded".into();
                e.upload_id = Some(id);
                e.uploaded_at = Some(self.now());
                self.save(e)?;
                self.items += 1;
                self.bytes += size;
                self.t.uploaded += 1;
                self.t.bytes_uploaded += size;
                Ok(Uploaded::Now)
            }
            Err(PutError::Io) => {
                self.open(e, &ApiError::local("source.unreadable"))?;
                Ok(Uploaded::Booked)
            }
            Err(PutError::Record(f)) => Err(Stop::Fail(f)),
            Err(PutError::ResumeLost) => {
                self.discard(e, "resume_lost")?;
                Ok(Uploaded::Again)
            }
            Err(PutError::Changed(handle)) => {
                if handle.is_some() {
                    e.upload_id = handle;
                }
                self.changed(e, None)?;
                Ok(Uploaded::Booked)
            }
            Err(PutError::Api(err)) => {
                if let Some(s) = Self::fatal(&err) {
                    return Err(s);
                }
                match err.class() {
                    Class::Changed => self.changed(e, Some(&err))?,
                    Class::InProgress | Class::KeyConflict => self.open(e, &err)?,
                    Class::UploadBad | Class::UploadIncomplete | Class::UploadGone if *reuploads == 0 => {
                        *reuploads += 1;
                        self.discard(e, "broken")?;
                        return Ok(Uploaded::Again);
                    }
                    _ => self.reject(e, &err)?,
                }
                Ok(Uploaded::Booked)
            }
        }
    }
}

/// A handle of the upload path of kernel 0.11 held by an entry: in stage `uploaded` any handle that
/// is no pickup ticket (`tk_…`), in stage `seen` a multipart upload `upl_…` (sessions of the ticket
/// path are kept for resuming).
fn old_path_handle(e: &Entry) -> bool {
    match (e.stage.as_str(), e.upload_id.as_deref()) {
        ("uploaded", Some(id)) => !id.starts_with("tk_"),
        ("seen", Some(id)) => id.starts_with("upl_"),
        _ => false,
    }
}
