//! `scan apply`: preconditions, then upload, `dms:import` and `dms:render` per entry.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{ApplyOpts, Env, Item, Local, Remote, Scan, Status, open_state, pull, report_base, scan};
use crate::api::{Api, ApiError, Class, Client, KernelApi, op_key};
use crate::common::{min_limit, same_kernel, uploader};
use crate::engine::{Core, Limits, Stop, Uploaded, bump};
use crate::errors::Fail;
use crate::log::rfc3339;
use crate::render::DOCUMENT_GONE;
use crate::state::Entry;
use crate::textindex::Lookup;

/// The counters of the import and text steps (the upload counters are in [`crate::engine::Tally`]).
#[derive(Default)]
struct Results {
    created: u64,
    existing: u64,
    duplicate_elsewhere: u64,
    text_ok: u64,
    text_present: u64,
    text_none: BTreeMap<String, u64>,
    text_skipped: BTreeMap<String, u64>,
    text_rejected: u64,
    /// Successes with a `done` mark other than `md_present` (nothing stored), per mark.
    text_done: BTreeMap<String, u64>,
    /// Texts attached to documents imported by an earlier run without a text.
    text_late: u64,
}

struct Run<'a> {
    core: Core<'a>,
    local: &'a Local,
    remote: &'a Remote,
    api: &'a KernelApi<'a>,
    scan: &'a mut Scan,
    opts: &'a ApplyOpts,
    present_row: u32,
    text_rejected_row: u32,
    text_denied_row: u32,
    /// `object.frozen` answers of `dms:render` in a row.
    frozen_row: u32,
    /// `in_source` was drawn again in this run (at most once).
    repulled: bool,
    r: Results,
}

/// `skipped:<error_id>` of the text step: the kernel rejected the text. `skipped:object.frozen` is
/// no rejection: the text stays open and the next run sends it again by itself.
fn text_rejected(r: &str) -> bool {
    r != OBJECT_FROZEN && r.strip_prefix("skipped:").is_some_and(|x| x.contains('.'))
}

/// How versions before 0.1.1 booked `done: "document_gone"`.
const GONE_BEFORE: &str = "done:document_gone";

/// An import was sent before, its outcome is unknown, and the content lies in another room.
const MAYBE_STORED: &str = "import.maybe_stored";

/// An import was sent before without an answer, and several documents in the source have the content:
/// which one is this tool's cannot be told, so no text is sent.
const AMBIGUOUS: &str = "texts.ambiguous_document";

/// The text result of an `object.frozen` answer.
const OBJECT_FROZEN: &str = "skipped:object.frozen";

/// `object.frozen` answers of `dms:render` in a row that end the run.
const FROZEN_IN_A_ROW: u32 = 3;

/// A `done` mark as the state keeps it: letters, digits and `_`, at most 64 characters; anything
/// else is `other`.
pub(crate) fn done_mark(v: &Value) -> String {
    match v.as_str() {
        Some(m) if !m.is_empty() && m.len() <= 64 && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => m.to_string(),
        _ => "other".to_string(),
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
    // a report made against another kernel, upload path, module version or render form does not
    // serve (for example one from before a kernel upgrade)
    if !same_kernel(&rep, &remote.kernel_json(), &remote.modules) {
        return Err(Fail::new("apply.no_report").at("kernel"));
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

    let up = uploader(env, client, &local.cfg.target.server, &remote.upload, remote.delete);
    let limits = Limits {
        max_items: min_limit(local.cfg.limits.max_files, opts.max_files),
        max_bytes: min_limit(local.cfg.limits.max_bytes, opts.max_bytes),
        items_name: "limits.max_files",
        bytes_name: "limits.max_bytes",
        max_open_uploads: local.cfg.limits.max_open_uploads,
        max_staged_bytes: matches!(remote.upload, super::UploadPath::V012 { .. }).then_some(local.cfg.limits.max_staged_bytes),
    };
    let mut run = Run {
        core: Core::new(env, &state, &*up, limits),
        local,
        remote,
        api: &api,
        scan: &mut s,
        opts,
        present_row: 0,
        text_rejected_row: 0,
        text_denied_row: 0,
        frozen_row: 0,
        repulled: false,
        r: Results::default(),
    };
    let mut stopped: Option<Stop> = run.core.check_uploaded().err();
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
    let t = std::mem::take(&mut run.core.t);
    drop(run);
    let (stopped_code, exit) = match &stopped {
        None => (Value::Null, None),
        Some(Stop::Limit(what)) => (json!(what), None),
        Some(Stop::Fail(f)) => {
            env.log.fail(env.clock.now(), f);
            (json!(f.code), Some(f.exit))
        }
    };
    let open_n: u64 = t.open.values().sum();
    let rejected_n: u64 = t.rejected.values().sum();
    let mut report = report_base(env, "scan apply", local, remote, &s, &state.salt);
    report["results"] = json!({
        "uploaded": t.uploaded, "created": r.created, "existing": r.existing, "duplicate_elsewhere": r.duplicate_elsewhere,
        "rejected": t.rejected, "open": t.open, "skipped_changed": t.skipped_changed,
        "text": {"ok": r.text_ok, "present": r.text_present, "none": r.text_none, "skipped": r.text_skipped, "rejected": r.text_rejected, "late": r.text_late, "done": r.text_done},
        "uploads_deleted": t.uploads_deleted, "orphan_uploads": t.orphan_uploads, "bytes_uploaded": t.bytes_uploaded,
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
        self.core.now()
    }

    fn save(&self, e: &mut Entry) -> Result<(), Stop> {
        self.core.save(e)
    }

    fn item(&mut self, i: usize) -> Result<(), Stop> {
        let it: &Item = &self.scan.items[i];
        let Some(sha) = it.sha.clone() else { return Ok(()) };
        let mut e = match self.core.state.get(&sha)? {
            Some(e) => e,
            None => return Ok(()),
        };
        // the operator decided to send it although it may be stored
        let mut send_anyway = self.opts.retry_rejected && e.error_id.as_deref() == Some(MAYBE_STORED);
        // whether an earlier request without an answer may have made a document found in the target
        // (states from before `first_sent_at` show it by the error only)
        let mut sent_before = e.first_sent_at.is_some() || e.error_id.as_deref() == Some("module.timeout");
        match &it.status {
            Status::New { .. } => {}
            Status::Rejected if self.opts.retry_rejected => {
                // the error id is about to go: what it says is kept
                if sent_before && e.first_sent_at.is_none() {
                    e.first_sent_at = Some(self.now());
                }
                e.import_result = None;
                e.error_id = None;
                e.http_status = None;
                e.detail = None;
                e.done_at = None;
            }
            Status::Known if e.stage == "imported" => {}
            // a text that exists now for a document imported earlier without one
            Status::Known if it.late_text && e.stage == "text" => {}
            // open texts: tried again by every run without a switch
            Status::Known if e.stage == "text" && matches!(e.text_result.as_deref(), Some("skipped:locked" | "skipped:conflict" | OBJECT_FROZEN)) => {}
            // a rejected text (`skipped:<error_id>`) is sent again on request
            Status::Known
                if e.stage == "text" && self.opts.retry_rejected && e.text_result.as_deref().is_some_and(|r| text_rejected(r) || r == GONE_BEFORE) => {}
            _ => return Ok(()),
        }
        let found = it.found.clone();
        let size = it.size;
        // the path of this walk is the one read (and dropped from the hash cache when it changed)
        let current = found.abs.to_string_lossy().into_owned();
        if e.path != current {
            e.path = current;
            e.path_hash = it.path_hash.clone();
            self.save(&mut e)?;
        }
        let late_item = it.late_text;
        let mut uploaded_now = false;
        let mut reuploads = 0;
        let mut fresh = false;
        loop {
            match e.stage.as_str() {
                // the content lies in the target already: from `dms` 0.7 on a second import would be
                // stored as a second document, no `dms.duplicate` guards against it any more
                "seen" if self.scan.snapshot.in_source.contains_key(&sha) => {
                    let id = self.first_in_source(&sha);
                    return self.existing(&mut e, id, sent_before);
                }
                // sent before, and a document with this content lies in another room: ours, moved
                // since, or another one. It cannot be told apart, so the operator decides.
                "seen" if sent_before && !send_anyway && self.remote.stores_again && self.scan.snapshot.elsewhere.contains(&sha) => {
                    return self.core.book_rejected(&mut e, &ApiError::local(MAYBE_STORED));
                }
                "seen" => {
                    if send_anyway {
                        // from here on it is a new file, also for the next run should this one stop
                        // before the import
                        e.first_sent_at = None;
                    }
                    match self.core.upload(&mut e, &found.abs, size, &found.media_type, &mut reuploads)? {
                        Uploaded::Now => uploaded_now = true,
                        Uploaded::Again => {}
                        Uploaded::Booked => return Ok(()),
                    }
                }
                "uploaded" => {
                    if !uploaded_now && !self.core.upload_usable(&mut e)? {
                        self.core.discard(&mut e, "stale")?;
                        continue;
                    }
                    if e.import_sent_at.is_none() {
                        e.import_sent_at = Some(self.now());
                    }
                    if e.first_sent_at.is_none() {
                        e.first_sent_at = e.import_sent_at.clone();
                    }
                    // the file name of the first request, so repeats send the same body
                    let filename = e.filename.get_or_insert_with(|| found.filename.clone()).clone();
                    self.save(&mut e)?;
                    let handle = e.upload_id.clone().unwrap_or_default();
                    let mut body = Map::new();
                    body.insert(self.core.up.param().to_string(), json!(handle));
                    body.insert("mediaType".into(), json!(found.media_type));
                    body.insert("filename".into(), json!(filename));
                    // `dms` 0.6 calls the target `channel` (`source` is an alias for one release)
                    let (target, variant) = if self.remote.channel { ("channel", "channel") } else { ("source", "") };
                    body.insert(target.into(), json!(self.local.cfg.target.source));
                    let body = Value::Object(body);
                    let key = op_key(
                        "scan",
                        &self.local.cfg.target.tenant,
                        &self.local.cfg.target.source,
                        &sha,
                        "import",
                        &handle,
                        // another body is another request: an import sent before the upgrade of
                        // `dms` is not repeated under its key (its used ticket leads to the document)
                        variant,
                    );
                    let unanswered = self.api.c.unanswered();
                    let answer = self.api.module_op("dms", "import", &body, &key);
                    let lost = self.api.c.unanswered() != unanswered;
                    if lost {
                        // an attempt of this call got no answer and may have stored the document,
                        // whatever the repeat says: from here on as after an earlier run, and a
                        // snapshot drawn before it does not count
                        sent_before = true;
                        send_anyway = false;
                        self.repulled = false;
                    }
                    match answer {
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
                            self.core.rejected_row = 0;
                            self.core.denied_row = 0;
                            self.core.log("INFO", "imported", &e, None);
                            // only a document this request created is fresh (not a replay)
                            fresh = !reply.replay;
                        }
                        Err(err) if err.is("dms.duplicate") => {
                            let existing = match err.param("existing") {
                                Some(x) => Some(x),
                                None => self.repull(&sha)?,
                            };
                            return self.existing(&mut e, existing, sent_before);
                        }
                        // two imports of the same content at once: the other one won
                        Err(err) if err.is("integrity.not_unique") => {
                            let id = if lost || sent_before { self.repull(&sha)? } else { None };
                            return self.existing(&mut e, id, sent_before);
                        }
                        Err(err) if err.class() == Class::UploadGone => {
                            if err.is("ticket.invalid") {
                                // used or expired: nothing is left to expire, so it is no orphan
                                e.upload_id = None;
                            }
                            if let Some(id) = self.repull(&sha)? {
                                return self.existing(&mut e, Some(id), sent_before);
                            }
                            if lost {
                                // the module may still be storing it: nothing goes up again now, the
                                // next run looks into the target first
                                self.core.discard(&mut e, "gone")?;
                                self.core.open(&mut e, &err)?;
                                return self.core.unanswered();
                            }
                            if !sent_before || send_anyway {
                                e.first_sent_at = None;
                            }
                            if reuploads == 0 {
                                reuploads += 1;
                                self.core.discard(&mut e, "gone")?;
                                continue;
                            }
                            return self.core.reject(&mut e, &err);
                        }
                        // the module may still carry it out: the entry keeps ticket and key, and the next
                        // run gets the answer under the same key
                        Err(err) if err.is("module.timeout") => {
                            self.core.open(&mut e, &err)?;
                            return self.core.unanswered();
                        }
                        Err(err) => {
                            // refused: this request stored nothing; an earlier one may have
                            let refused = !err.may_have_run() && !matches!(err.class(), Class::InProgress | Class::KeyConflict);
                            if refused && (!sent_before || send_anyway) {
                                e.first_sent_at = None;
                                self.save(&mut e)?;
                            }
                            if let Some(s) = Core::fatal(&err) {
                                return Err(s);
                            }
                            return match err.class() {
                                Class::InProgress | Class::KeyConflict => self.core.open(&mut e, &err),
                                _ => self.core.reject(&mut e, &err),
                            };
                        }
                    }
                }
                "imported" | "text" => {
                    let late = late_item && e.stage == "text";
                    let r = self.text(&mut e, size, fresh);
                    if late && e.text_result.as_deref() == Some("ok") {
                        self.r.text_late += 1;
                    }
                    return r;
                }
                _ => return Ok(()),
            }
        }
    }

    /// Looks the hash up in `in_source`, drawn again once per run (the whole tenant is listed).
    fn repull(&mut self, sha: &str) -> Result<Option<String>, Stop> {
        if !self.repulled {
            let snap = pull(self.core.env, self.api, &self.remote.source_room)?;
            if let Some(err) = snap.errors.first() {
                let code = err.get("code").and_then(Value::as_str).unwrap_or("snapshot.malformed").to_string();
                return Err(Stop::Fail(Fail::halt(&code, None)));
            }
            self.scan.snapshot = snap;
            self.repulled = true;
        }
        Ok(self.first_in_source(sha))
    }

    fn first_in_source(&self, sha: &str) -> Option<String> {
        self.scan.snapshot.in_source.get(sha).and_then(|d| d.first()).map(|(id, _)| id.clone())
    }

    /// The text step of an entry whose document is one of several with the same content: nothing is
    /// guessed. A run with `--retry-rejected` looks again and goes on when one document is left.
    fn text_ambiguous(&mut self, e: &mut Entry, size: u64) -> Result<(), Stop> {
        let docs = self.scan.snapshot.in_source.get(&e.sha256).cloned().unwrap_or_default();
        if let [(id, _)] = docs.as_slice() {
            e.object_id = Some(id.clone());
            return self.text(e, size, false);
        }
        e.object_id = None;
        if docs.is_empty() {
            return self.finish_text(e, "skipped:no_id");
        }
        let none = match self.scan.index.lookup(&e.sha256, size) {
            _ if self.remote.render_form.is_none() => Some("missing".to_string()),
            Lookup::Missing => Some("missing".to_string()),
            Lookup::Unusable(r) => Some(r.to_string()),
            Lookup::Usable(_) => None,
        };
        if let Some(r) = none {
            return self.finish_text(e, &format!("none:{r}"));
        }
        if docs.iter().all(|(_, has_md)| *has_md) {
            return self.finish_text(e, "present");
        }
        self.reject_text(e, AMBIGUOUS)
    }

    /// A text this tool itself books as rejected: logged, counted, sent again only on request.
    fn reject_text(&mut self, e: &mut Entry, code: &str) -> Result<(), Stop> {
        self.core.log("WARN", "text_rejected", e, Some(&ApiError::local(code)));
        self.finish_text(e, &format!("skipped:{code}"))?;
        self.r.text_rejected += 1;
        Ok(())
    }

    /// The document existed already (`dms.duplicate`, or found in the target).
    fn existing(&mut self, e: &mut Entry, id: Option<String>, sent_before: bool) -> Result<(), Stop> {
        self.core.discard(e, "duplicate")?;
        e.import_result = Some("existing".into());
        e.error_id = None;
        e.object_id = id;
        e.stage = "imported".into();
        e.done_at = Some(self.now());
        self.r.existing += 1;
        self.core.rejected_row = 0;
        if e.object_id.is_none() {
            return self.finish_text(e, "skipped:no_id");
        }
        if !sent_before {
            return self.finish_text(e, "skipped:not_ours");
        }
        let size = e.size;
        if self.scan.snapshot.in_source.get(&e.sha256).is_some_and(|d| d.len() > 1) {
            return self.text_ambiguous(e, size);
        }
        self.save(e)?;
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
            r if r.starts_with("done:") => bump(&mut self.r.text_done, &r[5..]),
            r => bump(&mut self.r.text_skipped, r.strip_prefix("skipped:").unwrap_or(r)),
        }
        Ok(())
    }

    /// The text step: only `dms:render` with `outcome: ok`, only for usable texts. `fresh`: the
    /// document was created by this run's own import request (only those count for `text_race`).
    fn text(&mut self, e: &mut Entry, size: u64, fresh: bool) -> Result<(), Stop> {
        let before = e
            .text_result
            .as_deref()
            .map(|r| r.strip_prefix("skipped:").unwrap_or(r))
            .unwrap_or_default()
            .to_string();
        let again = e.text_result.as_deref().is_some_and(|r| text_rejected(r) || r == GONE_BEFORE);
        let Some(doc) = e.object_id.clone() else {
            if before == AMBIGUOUS || before.starts_with("none:") {
                return self.text_ambiguous(e, size);
            }
            return self.finish_text(e, "skipped:no_id");
        };
        let t = match self.scan.index.lookup(&e.sha256, size) {
            Lookup::Missing => return self.finish_text(e, "none:missing"),
            Lookup::Unusable(r) => return self.finish_text(e, &format!("none:{r}")),
            Lookup::Usable(t) => t,
        };
        // without a known form no text step was planned (no text sources); checked before the run
        let Some(form) = self.remote.render_form else {
            return self.finish_text(e, "none:missing");
        };
        let note = match &t.backend {
            Some(b) => format!("imported; pdf_backend={b}"),
            None => "imported".to_string(),
        };
        // `dms` 0.4.x: with `mdplain`; from `dms` 0.5 on: with `contentHash` of the file this tool uploaded
        let body = crate::render::body(
            form,
            &crate::render::Text {
                id: &doc,
                stage: &t.stage,
                tool: &t.tool,
                tool_version: Some(&t.tool_version),
                md: &t.md,
                note: &note,
                content_sha256: &e.sha256,
            },
        );
        // `document_gone` is a success, which the module repeats under the same key; a rejected text
        // therefore always goes under a new one
        let again = if again { self.now() } else { String::new() };
        let key = op_key(
            "scan",
            &self.local.cfg.target.tenant,
            &self.local.cfg.target.source,
            &e.sha256,
            "render",
            "",
            &again,
        );
        let (mut locks, mut conflicts) = (0, 0);
        loop {
            let answer = self.api.module_op("dms", "render", &body, &key);
            if !matches!(&answer, Err(x) if x.is("object.frozen")) {
                self.frozen_row = 0;
            }
            // `dms` 0.5 answers success with a `done` mark when nothing was stored;
            // `done: "md_present"` is booked like `dms.md_present`
            let present = match &answer {
                Ok(reply) => match reply.body.get("done").filter(|d| !d.is_null() && **d != Value::Bool(false)).map(done_mark) {
                    None => {
                        self.present_row = 0;
                        self.text_rejected_row = 0;
                        self.text_denied_row = 0;
                        return self.finish_text(e, "ok");
                    }
                    Some(m) if m == "md_present" => true,
                    Some(m) if m == "document_gone" => {
                        self.reject_text(e, DOCUMENT_GONE)?;
                        self.text_denied_row = 0;
                        self.text_rejected_row += 1;
                        if self.text_rejected_row >= 10 {
                            return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("text")));
                        }
                        return Ok(());
                    }
                    Some(m) => {
                        self.text_rejected_row = 0;
                        self.text_denied_row = 0;
                        return self.finish_text(e, &format!("done:{m}"));
                    }
                },
                Err(err) => err.is("dms.md_present"),
            };
            if present {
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
            let Err(err) = answer else { return Ok(()) };
            if err.is("lock.held") {
                locks += 1;
                if locks >= 3 {
                    return self.finish_text(e, "skipped:locked");
                }
                self.core.env.clock.sleep(Duration::from_secs(20));
            } else if err.is("version.changed") {
                conflicts += 1;
                if conflicts >= 2 {
                    return self.finish_text(e, "skipped:conflict");
                }
            } else if err.is("dms.not_renderable") {
                // `dms` 0.5 keeps no record for this media type: no text, no rejection, not repeated
                return self.finish_text(e, "none:not_renderable");
            } else if err.is("object.frozen") {
                // `md` is not declared derived in the target, or the account lacks `derive`: the text
                // stays open; three in a row show that every further call would fail as well
                self.core.log("WARN", "text_open", e, Some(&err));
                self.finish_text(e, OBJECT_FROZEN)?;
                self.frozen_row += 1;
                if self.frozen_row >= FROZEN_IN_A_ROW {
                    return Err(Stop::Fail(Fail::new("texts.frozen_not_derivable")));
                }
                return Ok(());
            } else {
                if let Some(s) = Core::fatal(&err) {
                    return Err(s);
                }
                if matches!(err.class(), Class::InProgress | Class::KeyConflict) {
                    return self.core.open(e, &err);
                }
                self.core.log("WARN", "text_rejected", e, Some(&err));
                self.finish_text(e, &format!("skipped:{}", err.code()))?;
                self.r.text_rejected += 1;
                self.text_rejected_row += 1;
                if err.denied() {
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
