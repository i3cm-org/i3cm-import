//! The archive step under the contract of `mail` 0.16, where a mail stays open after its import and
//! freezes last: a ready archive PDF goes along in the call of `mail:import` (`archivePdf`), and a
//! mail already stored, open or frozen, gets it with `mail:attachArchivePdf`. No task, no lock and
//! no attempt of the archive worker is involved, and the tool freezes nothing itself.

use std::path::Path;

use serde_json::{Value, json};

use super::archive012::{FIRST_STORED, Seen};
use super::{Run, Stop};
use crate::api::{Api, ApiError, Class, op_key};
use crate::common::hash_cached;
use crate::engine::{Core, Uploaded};
use crate::mail::Item;
use crate::state::Entry;
use crate::upload::Discard;

/// Whether an answer of `mail:import` may refuse the archive PDF that went along, not the mail:
/// the mail is imported without it then. `module.timeout` is one of them: checking the PDF counts
/// against the time limit of the call. The call may have run through all the same; then the mail is
/// found by its own ticket or content, and the archive PDF in the archive step.
pub(super) fn may_refuse_pdf(err: &ApiError) -> bool {
    err.is("mail.not_a_pdf")
        || err.is("mail.content_changed")
        || err.is("mail.bad_archive_ref")
        || err.is("module.timeout")
        || (err.is("mail.bad_params") && err.param("param").is_some_and(|p| p == "ticket" || p.starts_with("archivePdf")))
}

impl Run<'_> {
    /// Uploads the archive PDF of a mail that is about to be imported; its entry when a usable
    /// ticket is held. Without one (no file, refused before, the step stopped) the mail goes in alone.
    pub(super) fn pdf_for_import(&mut self, it: &Item, mail_key: &str) -> Result<Option<Entry>, Stop> {
        if !self.remote.pdf_with_import || self.arc.is_none() || self.arc_stopped.is_some() {
            return Ok(None);
        }
        let Some((path, _)) = it.archive.clone() else { return Ok(None) };
        let key = format!("{mail_key}|archive");
        let existing = self.core.state.get(&key)?;
        if let Some(e) = &existing
            && (e.stage == "imported" || (e.import_result.as_deref() == Some("rejected") && !self.opts.retry_rejected))
        {
            return Ok(None);
        }
        let mut tally = crate::common::HashTally::default();
        let Some((size, sha)) = hash_cached(self.core.env, self.core.state, &path, &mut tally)? else {
            return Ok(None);
        };
        let mut e = self.arc_entry(existing, key, &path, size, &sha);
        let mut held = false;
        self.arc_guard(|run| {
            held = run.upload_pdf(&mut e, &path)?;
            Ok(())
        })?;
        if !held {
            // booked in this run: the step after the import does not try it again
            self.a12.handled.insert(e.key.clone());
        }
        Ok(held.then_some(e))
    }

    /// Brings an entry to a usable ticket; `false` when it was booked instead.
    fn upload_pdf(&mut self, e: &mut Entry, path: &Path) -> Result<bool, Stop> {
        let arc = self.arc.as_mut().expect("archive core");
        let mut now = false;
        let mut reuploads = 0;
        loop {
            match e.stage.as_str() {
                "seen" => {
                    let size = e.size;
                    match arc.upload(e, path, size, "application/pdf", &mut reuploads)? {
                        Uploaded::Now => now = true,
                        Uploaded::Again => {}
                        Uploaded::Booked => return Ok(false),
                    }
                }
                "uploaded" => {
                    if now || arc.upload_usable(e)? {
                        return Ok(true);
                    }
                    arc.discard(e, "stale")?;
                }
                _ => return Ok(false),
            }
        }
    }

    /// The module refused the archive PDF that went along with an import: booked as rejected.
    pub(super) fn pdf_refused(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.a12.handled.insert(e.key.clone());
        self.arc_guard(|run| run.arc.as_mut().expect("archive core").reject(e, err))
    }

    /// The archive PDF is stored at its mail: the ticket is used up.
    pub(super) fn pdf_stored(&mut self, e: &mut Entry, id: Option<&str>) -> Result<(), Stop> {
        let arc = self.arc.as_mut().expect("archive core");
        e.object_id = id.map(str::to_string);
        e.import_result = Some("stored".into());
        e.stage = "imported".into();
        e.error_id = None;
        e.done_at = Some(arc.now());
        arc.save(e)?;
        arc.rejected_row = 0;
        arc.denied_row = 0;
        arc.log("INFO", "archived", e, None);
        self.ar.stored += 1;
        Ok(())
    }

    /// The mail has an archive PDF. It is this tool's own when the ticket went along with an import of
    /// this run and is used up (the answer was lost, or did not name the archive PDF). A ticket that
    /// expired in between looks the same: then only the counters are wrong.
    fn copy_found(&mut self, e: &mut Entry) -> Result<(), Stop> {
        if self.a12.sent.contains(&e.key)
            && let Some(ticket) = e.upload_id.clone()
        {
            let arc = self.arc.as_mut().expect("archive core");
            match arc.up.discard(&ticket) {
                Ok(Discard::Gone) => {
                    self.a12.unreadable_row = 0;
                    self.pdf_stored(e, None)?;
                    self.ar.with_import += 1;
                    return Ok(());
                }
                Ok(Discard::Deleted) => {
                    arc.t.uploads_deleted += 1;
                    e.upload_id = None;
                }
                // tried again and booked with the entry
                Ok(Discard::Unsupported) | Err(_) => {}
            }
        }
        self.arc_existing_012(e, false)
    }

    /// Whether the mail has an archive PDF with its content; an open one (`state` `open`, the work
    /// of the archive worker at a mail frozen earlier) does not count. `None`: not readable.
    fn has_copy(&self, mail: &str) -> Result<Option<bool>, Stop> {
        let soft = |e: ApiError| match Core::fatal(&e) {
            Some(s) if !e.is("response.malformed") => Err(s),
            _ => Ok(None),
        };
        // archive PDFs of earlier versions are parts of their mail
        match self.api.end_ids(mail, "archivePdf") {
            Ok(ids) if !ids.is_empty() => return Ok(Some(true)),
            Ok(_) => {}
            Err(e) => return soft(e),
        }
        let copies = match self.api.end_ids(mail, "archiveCopies") {
            Ok(ids) => ids,
            Err(e) => return soft(e),
        };
        for id in &copies {
            let o = match self.api.get_object(id) {
                Ok(o) => o,
                Err(e) => return soft(e),
            };
            let open = o
                .get("parts")
                .and_then(Value::as_array)
                .is_some_and(|ps| ps.iter().any(|p| p.pointer("/attributes/state").and_then(Value::as_str) == Some("open")));
            if !open {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    }

    /// The archive step of a mail already stored: open or frozen, in every folder. It starts uploads
    /// by the same rule as under kernel 0.12 ([`Run::may_begin`]); an entry that holds a ticket is
    /// carried on in any run.
    pub(super) fn archive_016(&mut self, it: &Item, begin: bool) -> Result<(), Stop> {
        let (Some(mail_key), Some(mail_sha)) = (it.state_key(), it.sha.clone()) else {
            return Ok(());
        };
        let Some(mail) = self.core.state.get(&mail_key)? else { return Ok(()) };
        if mail.stage != "imported" && mail.stage != "text" {
            return Ok(());
        }
        let begin = self.may_begin(it, &mail, begin);
        let key = format!("{mail_key}|archive");
        if self.a12.handled.contains(&key) {
            return Ok(());
        }
        let mut existing = self.core.state.get(&key)?;
        let holds_ticket = existing.as_ref().is_some_and(|e| e.upload_id.is_some());
        if !begin && !holds_ticket {
            return Ok(());
        }
        if let Some(e) = &existing
            && (e.stage == "imported" || (e.import_result.as_deref() == Some("rejected") && !self.opts.retry_rejected))
        {
            return Ok(());
        }
        let Some(mail_id) = mail.object_id.clone() else {
            // the kernel did not name the mail: nothing can take the ticket
            if let Some(e) = existing.as_mut().filter(|_| holds_ticket) {
                self.arc.as_mut().expect("archive core").discard(e, "no_id")?;
            }
            self.ar.no_id += 1;
            return Ok(());
        };
        let Some((path, _)) = it.archive.clone() else {
            self.ar.missing += 1;
            return Ok(());
        };
        let mut tally = crate::common::HashTally::default();
        let Some((size, sha)) = hash_cached(self.core.env, self.core.state, &path, &mut tally)? else {
            self.ar.missing += 1;
            return Ok(());
        };
        let mut e = self.arc_entry(existing, key, &path, size, &sha);
        if !self.a12.seen.contains_key(&mail_id) {
            self.prefetch(std::slice::from_ref(&mail_id))?;
            if self.arc_stopped.is_some() {
                return Ok(());
            }
        }
        let content_sha = match self.a12.seen.get(&mail_id).cloned() {
            Some(Seen::Ready(c)) => c,
            Some(Seen::HasPdf) => return self.copy_found(&mut e),
            Some(Seen::Malformed) => {
                self.arc_stopped = Some("response.malformed".to_string());
                return Ok(());
            }
            _ => return self.pass_over(Some(&mut e), "unreadable"),
        };
        match self.has_copy(&mail_id)? {
            Some(true) => return self.copy_found(&mut e),
            Some(false) => {}
            None => return self.pass_over(Some(&mut e), "task_unreadable"),
        }
        let same = match self.same_original(&mail, content_sha.as_deref(), &mail_sha) {
            Ok(same) => same,
            Err(why) => return self.pass_over(Some(&mut e), why),
        };
        self.attach_pdf(it, &mut e, &mail_id, &path, same)
    }

    /// Upload and `mail:attachArchivePdf`.
    fn attach_pdf(&mut self, it: &Item, e: &mut Entry, mail_id: &str, path: &Path, same: bool) -> Result<(), Stop> {
        let mut again = false;
        loop {
            if !self.upload_pdf(e, path)? {
                return Ok(());
            }
            let handle = e.upload_id.clone().unwrap_or_default();
            let body = json!({"mail": mail_id, "ticket": handle, "sha256": e.sha256});
            let key = op_key("mail", &self.local.cfg.target.tenant, &it.mailbox, &e.sha256, "attach", &handle, mail_id);
            // `module.timeout` is repeated once with the same key and body
            let answer = self.api.module_op("mail", "attachArchivePdf", &body, &key);
            self.a12.unreadable_row = 0;
            let arc = self.arc.as_mut().expect("archive core");
            let err = match answer {
                Ok(reply) => {
                    // the mail kept the archive PDF it had: the ticket was not taken
                    if reply.body.get("existing").and_then(Value::as_bool) == Some(true) {
                        return self.arc_existing_012(e, false);
                    }
                    self.pdf_stored(e, reply.body.get("archivePdf").and_then(Value::as_str))?;
                    if !same {
                        self.a12.sha_omitted += 1;
                    }
                    if self.opts.archive_only && self.core.state.meta_get(FIRST_STORED)?.is_none() {
                        self.core.state.meta_set(FIRST_STORED, &self.core.now())?;
                    }
                    return Ok(());
                }
                Err(err) => err,
            };
            // the step cannot work in this run at all; the mails go on
            if err.is("mail.kernel_too_old") || err.is("mail.not_importer") {
                arc.log("WARN", "archive_stopped", e, Some(&err));
                arc.discard(e, "archive_stopped")?;
                self.arc_stopped = Some(err.code());
                return Ok(());
            }
            if let Some(s) = Core::fatal(&err) {
                return Err(s);
            }
            if err.class() == Class::UploadGone && !again {
                again = true;
                if err.is("ticket.invalid") {
                    e.upload_id = None;
                }
                arc.discard(e, "gone")?;
                continue;
            }
            // the call may have run through: the entry keeps its ticket and key for the next run
            if err.is("module.timeout") {
                arc.open(e, &err)?;
                return arc.unanswered();
            }
            return match err.class() {
                Class::InProgress | Class::KeyConflict | Class::WaitDoc => arc.open(e, &err),
                _ => arc.reject(e, &err),
            };
        }
    }
}
