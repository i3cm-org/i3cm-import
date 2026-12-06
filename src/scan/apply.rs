//! `scan apply`: preconditions, then upload, `dms:import` and `dms:render` per entry.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{ApplyOpts, Env, Item, Local, Remote, Scan, Status, UploadPath, open_state, pull, report_base, scan, stop};
use crate::api::{Api, ApiError, Class, Client, KernelApi, op_key, upload_key};
use crate::errors::Fail;
use crate::log::{Event, rfc3339};
use crate::source::open_read;
use crate::state::{Entry, State};
use crate::textindex::Lookup;
use crate::upload::{Discard, PutError, UploadState, Uploader, UploaderV011, UploaderV012};

/// Why the loop ended early.
enum Stop {
    /// A run limit (`max_files`, `max_bytes`) is reached: clean end.
    Limit(&'static str),
    Fail(Fail),
}

impl From<Fail> for Stop {
    fn from(f: Fail) -> Self {
        Stop::Fail(f)
    }
}

#[derive(Default)]
struct Results {
    uploaded: u64,
    created: u64,
    existing: u64,
    duplicate_elsewhere: u64,
    rejected: BTreeMap<String, u64>,
    open: BTreeMap<String, u64>,
    skipped_changed: u64,
    text_ok: u64,
    text_present: u64,
    text_none: BTreeMap<String, u64>,
    text_skipped: BTreeMap<String, u64>,
    text_rejected: u64,
    uploads_deleted: u64,
    orphan_uploads: u64,
    bytes_uploaded: u64,
}

struct Run<'a> {
    env: &'a Env,
    local: &'a Local,
    remote: &'a Remote,
    state: &'a State,
    api: &'a KernelApi<'a>,
    up: &'a dyn Uploader,
    scan: &'a mut Scan,
    opts: &'a ApplyOpts,
    max_files: u64,
    max_bytes: u64,
    files: u64,
    bytes: u64,
    rejected_row: u32,
    denied_row: u32,
    present_row: u32,
    text_rejected_row: u32,
    text_denied_row: u32,
    /// `in_source` was drawn again in this run (at most once).
    repulled: bool,
    r: Results,
}

fn bump(m: &mut BTreeMap<String, u64>, k: &str) {
    *m.entry(k.to_string()).or_insert(0) += 1;
}

/// `skipped:<error_id>` of the text step: the kernel rejected the text.
fn text_rejected(r: &str) -> bool {
    r.strip_prefix("skipped:").is_some_and(|x| x.contains('.'))
}

fn min_limit(a: u64, b: Option<u64>) -> u64 {
    match (a, b) {
        (0, None) => 0,
        (0, Some(b)) => b,
        (a, None) => a,
        (a, Some(0)) => a,
        (a, Some(b)) => a.min(b),
    }
}

pub(super) fn apply(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote, opts: &ApplyOpts) -> Result<i32, Fail> {
    // report preconditions (before the state is opened or created)
    let rep = crate::report::latest(&local.report_dir, "scan-simulate").ok_or_else(|| Fail::new("apply.no_report"))?;
    if rep.get("config_sha256").and_then(Value::as_str) != Some(local.config_sha.as_str()) {
        return Err(Fail::new("apply.no_report"));
    }
    let rep_at = rep
        .get("at")
        .and_then(Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&chrono::Utc))
        .ok_or_else(|| Fail::new("apply.no_report"))?;
    if env.clock.now() - rep_at > chrono::Duration::hours(local.cfg.limits.report_max_age_h as i64) {
        return Err(Fail::new("apply.report_stale"));
    }
    if rep.get("errors").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
        return Err(Fail::new("apply.report_errors"));
    }
    let skipped: u64 = rep
        .pointer("/counts/skipped")
        .and_then(Value::as_object)
        .map(|m| m.values().filter_map(Value::as_u64).sum())
        .unwrap_or(0);
    if skipped > 0 && !opts.accept_skips {
        return Err(Fail::new("apply.skips"));
    }

    let state = open_state(env, local)?;
    let api = KernelApi { c: client };
    let mut s = scan(env, &api, local, remote, &state)?;
    if !s.snapshot.errors.is_empty() || !s.walk.unreadable_dirs.is_empty() {
        return Err(Fail::new("apply.report_errors").at("snapshot"));
    }
    // drift
    let new_report = rep.pointer("/counts/new").and_then(Value::as_u64).unwrap_or(0);
    let new_now = s.items.iter().filter(|i| matches!(i.status, Status::New { .. })).count() as u64;
    let done = state.done_since(&rfc3339(rep_at))?;
    let actual = new_now + done;
    let allowed = if new_report == 0 {
        0
    } else {
        (new_report * local.cfg.limits.drift_percent).div_ceil(100)
    };
    if actual.abs_diff(new_report) > allowed {
        return Err(Fail::new("apply.drift"));
    }

    let v011;
    let v012;
    let up: &dyn Uploader = match &remote.upload {
        UploadPath::V011 => {
            v011 = UploaderV011::new(client, env.single_limit, env.part_size, remote.delete);
            &v011
        }
        UploadPath::V012 { param } => {
            v012 = UploaderV012::new(client, &local.cfg.target.server, param, env.single_limit, env.part_size);
            &v012
        }
    };
    let mut run = Run {
        env,
        local,
        remote,
        state: &state,
        api: &api,
        up,
        scan: &mut s,
        opts,
        max_files: min_limit(local.cfg.limits.max_files, opts.max_files),
        max_bytes: min_limit(local.cfg.limits.max_bytes, opts.max_bytes),
        files: 0,
        bytes: 0,
        rejected_row: 0,
        denied_row: 0,
        present_row: 0,
        text_rejected_row: 0,
        text_denied_row: 0,
        repulled: false,
        r: Results::default(),
    };
    let mut stopped: Option<Stop> = run.check_uploaded().err();
    if stopped.is_none() {
        let order: Vec<usize> = (0..run.scan.items.len()).collect();
        for i in order {
            if let Err(st) = run.item(i) {
                stopped = Some(st);
                break;
            }
        }
    }
    let r = std::mem::take(&mut run.r);
    let (stopped_code, exit) = match &stopped {
        None => (Value::Null, None),
        Some(Stop::Limit(what)) => (json!(what), None),
        Some(Stop::Fail(f)) => {
            env.log.fail(env.clock.now(), f);
            (json!(f.code), Some(f.exit))
        }
    };
    let open_n: u64 = r.open.values().sum();
    let rejected_n: u64 = r.rejected.values().sum();
    let mut report = report_base(env, "scan apply", local, remote, &s, &state.salt);
    report["results"] = json!({
        "uploaded": r.uploaded, "created": r.created, "existing": r.existing, "duplicate_elsewhere": r.duplicate_elsewhere,
        "rejected": r.rejected, "open": r.open, "skipped_changed": r.skipped_changed,
        "text": {"ok": r.text_ok, "present": r.text_present, "none": r.text_none, "skipped": r.text_skipped, "rejected": r.text_rejected},
        "uploads_deleted": r.uploads_deleted, "orphan_uploads": r.orphan_uploads, "bytes_uploaded": r.bytes_uploaded,
        "deviation": {"new_predicted": new_report, "new_actual": new_now},
        "stopped": stopped_code,
    });
    // per entry: the stage reached
    if let Some(entries) = report["entries"].as_array_mut() {
        for (e, it) in entries.iter_mut().zip(&s.items) {
            if let Some(h) = &it.sha
                && let Some(st) = state.get(h)?
            {
                let mut m = Map::new();
                m.insert("stage".into(), json!(st.stage));
                m.insert("import".into(), json!(st.import_result));
                m.insert("text".into(), json!(st.text_result));
                m.insert("error_id".into(), json!(st.error_id));
                e["result"] = Value::Object(m);
            }
        }
    }
    crate::report::write(&local.report_dir, "scan-apply", env.clock.now(), &report)?;
    Ok(exit.unwrap_or(if open_n + rejected_n + r.text_rejected > 0 { 1 } else { 0 }))
}

impl Run<'_> {
    fn now(&self) -> String {
        rfc3339(self.env.clock.now())
    }

    fn save(&self, e: &mut Entry) -> Result<(), Stop> {
        e.updated_at = self.now();
        self.state.put(e)?;
        Ok(())
    }

    fn log(&self, level: &str, what: &str, e: &Entry, err: Option<&ApiError>) {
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

    /// Discards the entry's upload: delete if possible, else record an orphan; clears key and
    /// handle and puts the entry back to `seen`.
    fn discard(&mut self, e: &mut Entry, reason: &str) -> Result<(), Stop> {
        if let Some(id) = e.upload_id.take() {
            match self.up.discard(&id) {
                Ok(Discard::Deleted) => self.r.uploads_deleted += 1,
                Ok(Discard::Gone) => {}
                Ok(Discard::Unsupported) => {
                    self.state.add_orphan(&id, &self.now(), reason)?;
                    self.r.orphan_uploads += 1;
                }
                Err(err) => return Err(Stop::Fail(stop(&err))),
            }
        }
        e.upload_key = None;
        e.uploaded_at = None;
        // a new handle means a new import request: nothing was sent for it yet
        e.import_sent_at = None;
        e.stage = "seen".into();
        self.save(e)
    }

    /// The file changed since the walk: the upload is discarded, the entry booked `skipped:changed`.
    fn changed(&mut self, e: &mut Entry, err: Option<&ApiError>) -> Result<(), Stop> {
        let local = ApiError::local("upload.checksum_mismatch");
        self.log("WARN", "changed", e, Some(err.unwrap_or(&local)));
        self.discard(e, "changed")?;
        e.import_result = Some("skipped:changed".into());
        e.done_at = Some(self.now());
        self.save(e)?;
        self.r.skipped_changed += 1;
        Ok(())
    }

    fn reject(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.log("WARN", "rejected", e, Some(err));
        self.discard(e, "rejected")?;
        e.import_result = Some("rejected".into());
        e.error_id = Some(err.code());
        e.http_status = err.status;
        e.detail = Some(err.detail().to_string());
        e.done_at = Some(self.now());
        self.save(e)?;
        bump(&mut self.r.rejected, &err.code());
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

    fn open(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.log("WARN", "open", e, Some(err));
        e.error_id = Some(err.code());
        e.http_status = err.status;
        e.detail = Some(err.detail().to_string());
        self.save(e)?;
        bump(&mut self.r.open, &err.code());
        Ok(())
    }

    /// Stops for the classes that end the run.
    fn fatal(err: &ApiError) -> Option<Stop> {
        match err.class() {
            Class::Transient | Class::Halt => Some(Stop::Fail(stop(err))),
            Class::OpenLimit => Some(Stop::Fail(Fail::new("apply.open_uploads").at(err.code()))),
            _ => None,
        }
    }

    /// At the start: entries in stage `uploaded` whose upload cannot be assigned any more, and
    /// entries in stage `seen` whose multipart upload cannot be resumed, are discarded (else they
    /// would count against the open uploads until the file is walked again).
    fn check_uploaded(&mut self) -> Result<(), Stop> {
        for mut e in self.state.all()? {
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
    fn older_than_a_day(&self, at: Option<&str>) -> bool {
        at.and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_none_or(|t| self.env.clock.now() - t.with_timezone(&chrono::Utc) > chrono::Duration::hours(24))
    }

    /// Whether the open multipart upload of an entry in stage `seen` can be resumed. A session of
    /// the ticket path (state unknown) is checked by `put` itself while it is younger than a day;
    /// an older one has expired in the kernel: its handle is dropped without an orphan.
    fn resumable(&mut self, e: &mut Entry) -> Result<bool, Stop> {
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
    fn upload_usable(&mut self, e: &mut Entry) -> Result<bool, Stop> {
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

    fn item(&mut self, i: usize) -> Result<(), Stop> {
        let it: &Item = &self.scan.items[i];
        let Some(sha) = it.sha.clone() else { return Ok(()) };
        let mut e = match self.state.get(&sha)? {
            Some(e) => e,
            None => return Ok(()),
        };
        match &it.status {
            Status::New { .. } => {}
            Status::Rejected if self.opts.retry_rejected => {
                e.import_result = None;
                e.error_id = None;
                e.http_status = None;
                e.detail = None;
                e.done_at = None;
            }
            Status::Known if e.stage == "imported" => {}
            Status::Known if e.stage == "text" && matches!(e.text_result.as_deref(), Some("skipped:locked" | "skipped:conflict")) => {}
            // a rejected text (`skipped:<error_id>`) is sent again on request
            Status::Known if e.stage == "text" && self.opts.retry_rejected && e.text_result.as_deref().is_some_and(text_rejected) => {}
            _ => return Ok(()),
        }
        let found = it.found.clone();
        let size = it.size;
        let mut uploaded_now = false;
        let mut reuploads = 0;
        let mut sent_here = false;
        let mut fresh = false;
        loop {
            match e.stage.as_str() {
                "seen" => {
                    if (self.max_files > 0 && self.files + 1 > self.max_files) || (self.max_bytes > 0 && self.bytes + size > self.max_bytes) {
                        return Err(Stop::Limit(if self.max_files > 0 && self.files + 1 > self.max_files {
                            "limits.max_files"
                        } else {
                            "limits.max_bytes"
                        }));
                    }
                    if e.upload_id.is_none() {
                        let since = rfc3339(self.env.clock.now() - chrono::Duration::hours(24));
                        if self.state.open_uploads(&since)? >= self.local.cfg.limits.max_open_uploads {
                            return Err(Stop::Fail(Fail::new("apply.open_uploads")));
                        }
                    }
                    if e.upload_key.is_none() {
                        e.upload_key = Some(upload_key(&sha));
                        self.save(&mut e)?;
                    }
                    let Ok(mut file) = open_read(&found.abs) else {
                        self.open(&mut e, &ApiError::local("source.unreadable"))?;
                        return Ok(());
                    };
                    let key = e.upload_key.clone().unwrap_or_default();
                    let resume = e.upload_id.clone();
                    let mut ec = e.clone();
                    let st = self.state;
                    let now = self.now();
                    let res = self.up.put(&mut file, size, &sha, &found.media_type, &key, resume.as_deref(), &mut |id| {
                        ec.upload_id = Some(id.to_string());
                        ec.updated_at = now.clone();
                        st.put(&ec)
                    });
                    // a new session or upload reported through `on_open`, also in place of one
                    // that could not be resumed
                    if ec.upload_id.is_some() && ec.upload_id != resume {
                        e.upload_id = ec.upload_id.clone();
                    }
                    match res {
                        Ok(id) => {
                            e.stage = "uploaded".into();
                            e.upload_id = Some(id);
                            e.uploaded_at = Some(self.now());
                            self.save(&mut e)?;
                            uploaded_now = true;
                            self.files += 1;
                            self.bytes += size;
                            self.r.uploaded += 1;
                            self.r.bytes_uploaded += size;
                        }
                        Err(PutError::Io) => {
                            self.open(&mut e, &ApiError::local("source.unreadable"))?;
                            return Ok(());
                        }
                        Err(PutError::Record(f)) => return Err(Stop::Fail(f)),
                        Err(PutError::ResumeLost) => {
                            self.discard(&mut e, "resume_lost")?;
                        }
                        Err(PutError::Changed(handle)) => {
                            if handle.is_some() {
                                e.upload_id = handle;
                            }
                            return self.changed(&mut e, None);
                        }
                        Err(PutError::Api(err)) => {
                            if let Some(s) = Self::fatal(&err) {
                                return Err(s);
                            }
                            match err.class() {
                                Class::Changed => return self.changed(&mut e, Some(&err)),
                                Class::InProgress | Class::KeyConflict => return self.open(&mut e, &err),
                                Class::UploadBad | Class::UploadIncomplete | Class::UploadGone if reuploads == 0 => {
                                    reuploads += 1;
                                    self.discard(&mut e, "broken")?;
                                }
                                _ => return self.reject(&mut e, &err),
                            }
                        }
                    }
                }
                "uploaded" => {
                    if !uploaded_now && !self.upload_usable(&mut e)? {
                        self.discard(&mut e, "stale")?;
                        continue;
                    }
                    let before = e.import_sent_at.is_some() && !sent_here;
                    if e.import_sent_at.is_none() {
                        e.import_sent_at = Some(self.now());
                        sent_here = true;
                    }
                    // the file name of the first request, so repeats send the same body
                    let filename = e.filename.get_or_insert_with(|| found.filename.clone()).clone();
                    self.save(&mut e)?;
                    let handle = e.upload_id.clone().unwrap_or_default();
                    let mut body = Map::new();
                    body.insert(self.up.param().to_string(), json!(handle));
                    body.insert("mediaType".into(), json!(found.media_type));
                    body.insert("filename".into(), json!(filename));
                    body.insert("source".into(), json!(self.local.cfg.target.source));
                    let body = Value::Object(body);
                    let key = op_key(
                        "scan",
                        &self.local.cfg.target.tenant,
                        &self.local.cfg.target.source,
                        &sha,
                        "import",
                        &handle,
                        "",
                    );
                    match self.api.module_op("dms", "import", &body, &key) {
                        Ok(reply) => {
                            let id = reply.body.get("id").and_then(Value::as_str).map(str::to_string);
                            let elsewhere = reply.body.get("duplicateOf").is_some_and(|v| !v.is_null());
                            e.object_id = id;
                            e.import_result = Some(if elsewhere { "duplicate_elsewhere" } else { "created" }.into());
                            e.stage = "imported".into();
                            e.error_id = None;
                            e.done_at = Some(self.now());
                            self.save(&mut e)?;
                            if elsewhere {
                                self.r.duplicate_elsewhere += 1;
                            } else {
                                self.r.created += 1;
                            }
                            self.rejected_row = 0;
                            self.denied_row = 0;
                            self.log("INFO", "imported", &e, None);
                            // only a document this request created is fresh (not a replay)
                            fresh = !reply.replay;
                        }
                        Err(err) if err.is("dms.duplicate") => {
                            let existing = match err.param("existing") {
                                Some(x) => Some(x),
                                None => self.repull(&sha)?,
                            };
                            return self.existing(&mut e, existing, before);
                        }
                        // two imports of the same content at once: the other one won
                        Err(err) if err.is("integrity.not_unique") => return self.existing(&mut e, None, before),
                        Err(err) if err.class() == Class::UploadGone => {
                            if err.is("ticket.invalid") {
                                // used or expired: nothing is left to expire, so it is no orphan
                                e.upload_id = None;
                            }
                            if let Some(id) = self.repull(&sha)? {
                                return self.existing(&mut e, Some(id), before);
                            }
                            if reuploads == 0 {
                                reuploads += 1;
                                self.discard(&mut e, "gone")?;
                                continue;
                            }
                            return self.reject(&mut e, &err);
                        }
                        Err(err) => {
                            if let Some(s) = Self::fatal(&err) {
                                return Err(s);
                            }
                            return match err.class() {
                                Class::InProgress | Class::KeyConflict => self.open(&mut e, &err),
                                _ => self.reject(&mut e, &err),
                            };
                        }
                    }
                }
                "imported" | "text" => return self.text(&mut e, size, fresh),
                _ => return Ok(()),
            }
        }
    }

    /// Looks the hash up in `in_source`, drawn again once per run (the whole tenant is listed).
    fn repull(&mut self, sha: &str) -> Result<Option<String>, Stop> {
        if !self.repulled {
            let snap = pull(self.env, self.api, &self.remote.source_room)?;
            if let Some(err) = snap.errors.first() {
                let code = err.get("code").and_then(Value::as_str).unwrap_or("snapshot.malformed").to_string();
                return Err(Stop::Fail(Fail::halt(&code, None)));
            }
            self.scan.snapshot = snap;
            self.repulled = true;
        }
        Ok(self.scan.snapshot.in_source.get(sha).map(|(id, _)| id.clone()))
    }

    /// The document existed already (`dms.duplicate` or found after a lost upload).
    fn existing(&mut self, e: &mut Entry, id: Option<String>, sent_before: bool) -> Result<(), Stop> {
        self.discard(e, "duplicate")?;
        e.import_result = Some("existing".into());
        e.object_id = id;
        e.stage = "imported".into();
        e.done_at = Some(self.now());
        self.r.existing += 1;
        self.rejected_row = 0;
        if e.object_id.is_none() {
            return self.finish_text(e, "skipped:no_id");
        }
        if !sent_before {
            return self.finish_text(e, "skipped:not_ours");
        }
        self.save(e)?;
        let size = e.size;
        self.text(e, size, false)
    }

    fn finish_text(&mut self, e: &mut Entry, result: &str) -> Result<(), Stop> {
        e.stage = "text".into();
        e.text_result = Some(result.to_string());
        self.save(e)?;
        match result {
            "ok" => self.r.text_ok += 1,
            "present" => self.r.text_present += 1,
            r if r.starts_with("none:") => bump(&mut self.r.text_none, &r[5..]),
            r => bump(&mut self.r.text_skipped, r.strip_prefix("skipped:").unwrap_or(r)),
        }
        Ok(())
    }

    /// The text step: only `dms:render` with `outcome: ok`, only for usable texts. `fresh`: the
    /// document was created by this run's own import request (only those count for `text_race`).
    fn text(&mut self, e: &mut Entry, size: u64, fresh: bool) -> Result<(), Stop> {
        let Some(doc) = e.object_id.clone() else {
            return self.finish_text(e, "skipped:no_id");
        };
        let t = match self.scan.index.lookup(&e.sha256, size) {
            Lookup::Missing => return self.finish_text(e, "none:missing"),
            Lookup::Unusable(r) => return self.finish_text(e, &format!("none:{r}")),
            Lookup::Usable(t) => t,
        };
        let mdplain = i3cm_text::to_mdplain(&t.md);
        let note = match &t.backend {
            Some(b) => format!("imported; pdf_backend={b}"),
            None => "imported".to_string(),
        };
        let body = json!({
            "id": doc, "stage": t.stage, "outcome": "ok", "tool": t.tool, "toolVersion": t.tool_version,
            "chars": t.md.chars().count(), "md": t.md, "mdplain": mdplain, "note": note,
        });
        let key = op_key(
            "scan",
            &self.local.cfg.target.tenant,
            &self.local.cfg.target.source,
            &e.sha256,
            "render",
            "",
            "",
        );
        let (mut locks, mut conflicts) = (0, 0);
        loop {
            match self.api.module_op("dms", "render", &body, &key) {
                Ok(_) => {
                    self.present_row = 0;
                    self.text_rejected_row = 0;
                    self.text_denied_row = 0;
                    return self.finish_text(e, "ok");
                }
                Err(err) if err.is("dms.md_present") => {
                    self.finish_text(e, "present")?;
                    self.text_rejected_row = 0;
                    self.text_denied_row = 0;
                    // a text on a document this run has just created, at the first attempt
                    if fresh && locks == 0 && conflicts == 0 {
                        self.present_row += 1;
                        if self.present_row >= 5 {
                            return Err(Stop::Fail(Fail::new("apply.text_race")));
                        }
                    }
                    return Ok(());
                }
                Err(err) if err.is("lock.held") => {
                    locks += 1;
                    if locks >= 3 {
                        return self.finish_text(e, "skipped:locked");
                    }
                    self.env.clock.sleep(Duration::from_secs(20));
                }
                Err(err) if err.is("version.changed") => {
                    conflicts += 1;
                    if conflicts >= 2 {
                        return self.finish_text(e, "skipped:conflict");
                    }
                }
                Err(err) => {
                    if let Some(s) = Self::fatal(&err) {
                        return Err(s);
                    }
                    if matches!(err.class(), Class::InProgress | Class::KeyConflict) {
                        return self.open(e, &err);
                    }
                    self.log("WARN", "text_rejected", e, Some(&err));
                    self.finish_text(e, &format!("skipped:{}", err.code()))?;
                    self.r.text_rejected += 1;
                    self.text_rejected_row += 1;
                    if err.is("rights.denied") {
                        self.text_denied_row += 1;
                    } else {
                        self.text_denied_row = 0;
                    }
                    if self.text_rejected_row >= 10 {
                        return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("text")));
                    }
                    if self.text_denied_row >= 3 {
                        return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("text rights.denied")));
                    }
                    return Ok(());
                }
            }
        }
    }
}
