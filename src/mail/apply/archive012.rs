//! The archive step under the contract of `mail` with kernel 0.12: an archive PDF is carried over
//! only to a frozen mail with an open archive task, read before anything is uploaded (tickets cannot
//! be deleted). The tool never computes an archive PDF and never calls `mail:failArchivePdf`: a mail
//! it cannot serve keeps its task for the archive worker.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::{Run, Stop};
use crate::api::{Api, ApiError, Class, op_key};
use crate::common::hash_cached;
use crate::engine::{Core, Uploaded};
use crate::mail::freeze::{self, Sums};
use crate::mail::{Classified, Item, Status};
use crate::state::Entry;

/// Mails read ahead in one batch read.
pub(super) const PREFETCH: usize = 200;
/// `skipped.task_unreadable` in a row that end the archive step.
const UNREADABLE_IN_A_ROW: u32 = 3;
/// Lost races in a row that end the archive step.
const RACES_IN_A_ROW: u32 = 5;
/// The `meta` entry set at the first `stored` of an `--archive-only` run under this contract (the
/// first-run bound of `--archive-only` holds until then; stores of a plain apply do not set it).
pub(super) const FIRST_STORED: &str = "archive_012_first_stored_at";

/// The reasons a mail is passed over; none is an end state: the next run looks at the mail again.
pub(super) const SKIPS: [&str; 10] = [
    "folder",
    "not_frozen",
    "waiting_tnef",
    "waiting_cut",
    "no_task",
    "task_failed",
    "task_unreadable",
    "unreadable",
    "other_variant",
    "variant_unknown",
];

/// What the batch read said about a mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    Unreadable,
    /// A part carries `archivePdfAt`: an archive PDF of the holding, part of the mail.
    HasPdf,
    /// `frozen` missing or not a boolean.
    Malformed,
    WaitingTnef,
    /// Stored uncut (it carries the part `mail:CutRecord`): no task until the module's drone cut it.
    WaitingCut,
    NotFrozen,
    /// Ready for the step: frozen, or in any state from `mail` 0.16 on; `content.sha256` of the mail,
    /// when named.
    Ready(Option<String>),
}

/// The counters and rows of the archive step under this contract.
#[derive(Default)]
pub(super) struct Arc012 {
    pub skipped: BTreeMap<String, u64>,
    pub sha_omitted: u64,
    pub lost_race: u64,
    /// Frozen mails the step looked at (for the hint `many_no_task`).
    pub examined_frozen: u64,
    pub(super) unreadable_row: u32,
    race_row: u32,
    /// The batch reads of this run: mail id → result.
    pub(super) seen: HashMap<String, Seen>,
    /// Archive entries whose task this run knew as open (read by A5, or `frozen: true` from this
    /// run's import).
    task_open: HashSet<String>,
    /// Archive entries for which a `ticket.invalid` or a repeat after `module.timeout` came first in
    /// this run: an `existing` afterwards may be the tool's own first call, no lost race.
    own_call: HashSet<String>,
    /// Archive entries booked beside the import of their mail in this run (`mail` 0.16): the archive
    /// step after the import leaves them.
    pub(super) handled: HashSet<String>,
    /// Archive entries whose ticket went along with an import of this run (`mail` 0.16).
    pub(super) sent: HashSet<String>,
}

impl Arc012 {
    /// `results.archive.warnings`: many frozen mails without a task and without an archive PDF.
    pub fn warnings(&self) -> Vec<&'static str> {
        let no_task = self.skipped.get("no_task").copied().unwrap_or(0);
        if no_task >= 20 && no_task * 10 > self.examined_frozen {
            vec!["many_no_task"]
        } else {
            Vec::new()
        }
    }

    pub fn skipped_json(&self) -> Value {
        let mut m: BTreeMap<&str, u64> = SKIPS.iter().map(|k| (*k, 0)).collect();
        for (k, v) in &self.skipped {
            m.insert(k.as_str(), *v);
        }
        json!(m)
    }
}

/// The task of a mail as read before an upload (and again after some answers).
enum Task {
    Open,
    Failed,
    /// No task; whether the mail has an archive copy.
    None {
        copies: bool,
    },
    Unreadable,
}

/// A `content.sha256` or `sha256:<hex>` value as lower-case hex.
fn norm_sha(v: &str) -> String {
    let v = v.trim();
    let v = v.strip_prefix("sha256:").or_else(|| v.strip_prefix("SHA256:")).unwrap_or(v);
    v.to_ascii_lowercase()
}

/// Classifies one object of the batch read (A4). `any_state`: an open mail is ready as well
/// (`mail` 0.16, where mails freeze last).
pub(super) fn classify(o: &Value, any_state: bool) -> Seen {
    let Some(parts) = o
        .get("parts")
        .and_then(Value::as_array)
        .filter(|_| o.get("id").and_then(Value::as_str).is_some())
    else {
        return Seen::Unreadable;
    };
    let attr = |name: &str| {
        parts
            .iter()
            .find_map(|p| p.pointer(&format!("/attributes/{name}")).filter(|v| !v.is_null()).cloned())
    };
    if attr("archivePdfAt").is_some() {
        return Seen::HasPdf;
    }
    let ready = || Seen::Ready(o.pointer("/content/sha256").and_then(Value::as_str).map(norm_sha));
    match o.get("frozen") {
        Some(Value::Bool(_)) if any_state => ready(),
        Some(Value::Bool(true)) => ready(),
        Some(Value::Bool(false)) if attr("waitsFor").as_ref().and_then(Value::as_str) == Some("tnef") => Seen::WaitingTnef,
        Some(Value::Bool(false)) if parts.iter().any(|p| p.get("type").and_then(Value::as_str) == Some("mail:CutRecord")) => Seen::WaitingCut,
        Some(Value::Bool(false)) => Seen::NotFrozen,
        _ => Seen::Malformed,
    }
}

impl Run<'_> {
    /// Whether a known mail of the walk is a candidate of the archive step under this contract and
    /// needs the batch read: the mail id, if so.
    pub(super) fn needs_read(&self, it: &Item, begin: bool) -> Result<Option<String>, Stop> {
        if self.arc.is_none() || self.arc_stopped.is_some() || !self.remote.gets_archive_pdf(&self.local.cfg.map[it.line].kind) {
            return Ok(None);
        }
        let (Some(mail_key), Some((_, size))) = (it.state_key(), it.archive.as_ref()) else {
            return Ok(None);
        };
        if self.remote.archive_pdf_too_large(*size) {
            return Ok(None);
        }
        let Some(mail) = self.core.state.get(&mail_key)? else { return Ok(None) };
        if mail.stage != "imported" && mail.stage != "text" {
            return Ok(None);
        }
        let begin = self.may_begin(it, &mail, begin);
        let Some(id) = mail.object_id.clone() else { return Ok(None) };
        let arc = self.core.state.get(&format!("{mail_key}|archive"))?;
        let open = match &arc {
            None => begin,
            Some(e) => {
                (begin || e.upload_id.is_some()) && e.stage != "imported" && (e.import_result.as_deref() != Some("rejected") || self.opts.retry_rejected)
            }
        };
        let fresh = self.created_now(it, &mail) && mail.frozen.is_some();
        Ok((open && !fresh && !self.a12.seen.contains_key(&id)).then_some(id))
    }

    /// Reads the mails of the next group in one batch read (at most 200).
    pub(super) fn prefetch(&mut self, ids: &[String]) -> Result<(), Stop> {
        for chunk in ids.chunks(PREFETCH) {
            match self.api.batch(chunk) {
                Ok(objects) => {
                    for o in &objects {
                        if let Some(id) = o.get("id").and_then(Value::as_str) {
                            self.a12.seen.insert(id.to_string(), classify(o, self.remote.pdf_with_import));
                        }
                    }
                    for id in chunk {
                        self.a12.seen.entry(id.clone()).or_insert(Seen::Unreadable);
                    }
                }
                Err(e) => {
                    if let Some(s) = Core::fatal(&e) {
                        return Err(s);
                    }
                    if e.is("response.malformed") {
                        self.arc_stopped = Some(e.code());
                        return Ok(());
                    }
                    for id in chunk {
                        self.a12.seen.insert(id.clone(), Seen::Unreadable);
                    }
                }
            }
        }
        Ok(())
    }

    /// The mail was created by this run (not a mail known before).
    fn created_now(&self, it: &Item, mail: &Entry) -> bool {
        matches!(mail.import_result.as_deref(), Some("created" | "duplicate_elsewhere")) && it.status != Status::Known
    }

    /// Whether the step may start new uploads for this mail: under `--archive-only` (bounded by
    /// the first-run rule), else only for a mail this run created. A mail booked `existing` (after
    /// `mail.duplicate` or `integrity.not_unique`) is an earlier mail: it waits for
    /// `--archive-only`.
    pub(super) fn may_begin(&self, it: &Item, mail: &Entry, begin: bool) -> bool {
        begin && (self.opts.archive_only || self.created_now(it, mail))
    }

    /// A mail passed over: a ticket it holds is discarded (released, else an orphan with its size), the entry goes
    /// back to `seen`; not an end state and in no stop rule except `task_unreadable`.
    pub(super) fn pass_over(&mut self, e: Option<&mut Entry>, why: &str) -> Result<(), Stop> {
        if let Some(e) = e
            && e.upload_id.is_some()
        {
            self.arc.as_mut().expect("archive core").discard(e, why)?;
        }
        *self.a12.skipped.entry(why.to_string()).or_insert(0) += 1;
        if why == "task_unreadable" {
            self.a12.unreadable_row += 1;
            if self.a12.unreadable_row >= UNREADABLE_IN_A_ROW {
                self.stop_step("archive.task_unreadable");
            }
        } else {
            self.a12.unreadable_row = 0;
        }
        Ok(())
    }

    /// Ends the archive step for this run with an own code (logged with its explanation).
    fn stop_step(&mut self, code: &str) {
        self.core.env.log.event(
            self.core.env.clock.now(),
            "WARN",
            "archive_stopped",
            crate::log::Event {
                code: Some(code),
                ..Default::default()
            },
        );
        self.arc_stopped = Some(code.to_string());
    }

    /// Reads the task of a mail: `GET …/ends/archiveTask`, then the task; without a task
    /// `GET …/ends/archiveCopies`.
    fn read_task(&self, mail: &str) -> Result<Task, Stop> {
        let soft = |e: ApiError| -> Result<Task, Stop> {
            match Core::fatal(&e) {
                Some(s) if !e.is("response.malformed") => Err(s),
                _ => Ok(Task::Unreadable),
            }
        };
        let ids = match self.api.end_ids(mail, "archiveTask") {
            Ok(ids) => ids,
            Err(e) => return soft(e),
        };
        if let Some(t) = ids.first() {
            let o = match self.api.get_object(t) {
                Ok(o) => o,
                Err(e) => return soft(e),
            };
            let status = o.get("parts").and_then(Value::as_array).and_then(|ps| {
                ps.iter()
                    .find_map(|p| p.pointer("/attributes/status").and_then(Value::as_str).map(str::to_string))
            });
            return Ok(match status.as_deref() {
                Some("open") => Task::Open,
                Some("failed") => Task::Failed,
                _ => Task::Unreadable,
            });
        }
        match self.api.end_ids(mail, "archiveCopies") {
            Ok(c) => Ok(Task::None { copies: !c.is_empty() }),
            Err(e) => soft(e),
        }
    }

    /// The archive step of one mail under the contract of kernel 0.12 (A3 to A7).
    pub(super) fn archive_012(&mut self, it: &Item, begin: bool) -> Result<(), Stop> {
        let (Some(mail_key), Some(mail_sha)) = (it.state_key(), it.sha.clone()) else {
            return Ok(());
        };
        let Some(mail) = self.core.state.get(&mail_key)? else { return Ok(()) };
        if mail.stage != "imported" && mail.stage != "text" {
            return Ok(());
        }
        let begin = self.may_begin(it, &mail, begin);
        let key = format!("{mail_key}|archive");
        let existing = self.core.state.get(&key)?;
        // outside --archive-only (and for mails this run did not import) only an entry that holds a
        // ticket is carried on: new uploads of the step start only under --archive-only, which has
        // the first-run bound (A8)
        if !begin && existing.as_ref().is_none_or(|e| e.upload_id.is_none()) {
            return Ok(());
        }
        if let Some(e) = &existing
            && (e.stage == "imported" || (e.import_result.as_deref() == Some("rejected") && !self.opts.retry_rejected))
        {
            return Ok(());
        }
        let Some(mail_id) = mail.object_id.clone() else {
            self.ar.no_id += 1;
            return Ok(());
        };
        let Some((path, size)) = it.archive.clone() else {
            self.ar.missing += 1;
            return Ok(());
        };
        // trash, junk and drafts never freeze and never get a task: passed over without a call
        if self.local.cfg.map[it.line].kind != "normal" {
            return self.pass_over(None, "folder");
        }
        if self.remote.archive_pdf_too_large(size) {
            self.ar.too_large += 1;
            return Ok(());
        }
        let mut tally = crate::common::HashTally::default();
        let Some((size, sha)) = hash_cached(self.core.env, self.core.state, &path, &mut tally)? else {
            self.ar.missing += 1;
            return Ok(());
        };
        if self.remote.archive_pdf_too_large(size) {
            self.ar.too_large += 1;
            return Ok(());
        }
        // the entry is written only once it holds a ticket or reaches an end state: a mail passed
        // over leaves no trace in the state that a later run could carry on without a bound
        let mut e = self.arc_entry(existing, key.clone(), &path, size, &sha);

        // A4: frozen and the content hash, from this run's import or from the batch read
        let created_now = self.created_now(it, &mail);
        let content_sha = if created_now && let Some(frozen) = mail.frozen {
            if !frozen {
                let why = match mail.waiting.as_deref() {
                    Some("folder") => "folder",
                    Some("tnef") => "waiting_tnef",
                    Some("cut") => "waiting_cut",
                    _ => "not_frozen",
                };
                return self.pass_over(Some(&mut e), why);
            }
            // `import` has just opened the task
            self.a12.task_open.insert(key.clone());
            self.a12.examined_frozen += 1;
            None
        } else {
            if !self.a12.seen.contains_key(&mail_id) {
                self.prefetch(std::slice::from_ref(&mail_id))?;
                if self.arc_stopped.is_some() {
                    return Ok(());
                }
            }
            match self.a12.seen.get(&mail_id).cloned().unwrap_or(Seen::Unreadable) {
                Seen::Unreadable => return self.pass_over(Some(&mut e), "unreadable"),
                Seen::HasPdf => return self.arc_existing_012(&mut e, false),
                Seen::Malformed => {
                    self.arc_stopped = Some("response.malformed".to_string());
                    return Ok(());
                }
                Seen::WaitingTnef => return self.pass_over(Some(&mut e), "waiting_tnef"),
                Seen::WaitingCut => return self.pass_over(Some(&mut e), "waiting_cut"),
                Seen::NotFrozen => return self.pass_over(Some(&mut e), "not_frozen"),
                Seen::Ready(c) => {
                    self.a12.examined_frozen += 1;
                    c
                }
            }
        };

        // A5 before A7: a frozen mail without a task is counted as such, whatever its variant
        if e.stage == "seen" && !(created_now && self.a12.task_open.contains(&key)) {
            match self.read_task(&mail_id)? {
                Task::Open => {
                    self.a12.task_open.insert(key.clone());
                }
                Task::Failed => return self.pass_over(Some(&mut e), "task_failed"),
                Task::None { copies: true } => return self.arc_existing_012(&mut e, false),
                Task::None { copies: false } => return self.pass_over(Some(&mut e), "no_task"),
                Task::Unreadable => return self.pass_over(Some(&mut e), "task_unreadable"),
            }
        }

        // A7: `sha256` only when the original in the mirror is byte for byte the mail in the target
        let send_sha = match self.same_original(&mail, content_sha.as_deref(), &mail_sha) {
            Ok(same) => same.then(|| mail_sha.clone()),
            Err(why) => return self.pass_over(Some(&mut e), why),
        };
        self.upload_and_store(it, &mut e, &mail_id, send_sha)
    }

    /// Whether the original in the mirror is byte for byte the mail in the target; another or an
    /// unknown variant only with `source.archive_accept_other_variant`, else the reason to pass over.
    pub(super) fn same_original(&self, mail: &Entry, content_sha: Option<&str>, mail_sha: &str) -> Result<bool, &'static str> {
        let ours = matches!(mail.import_result.as_deref(), Some("created" | "duplicate_elsewhere"));
        if ours || content_sha == Some(mail_sha) {
            Ok(true)
        } else if self.local.cfg.source.archive_accept_other_variant {
            Ok(false)
        } else if content_sha.is_some() {
            Err("other_variant")
        } else {
            Err("variant_unknown")
        }
    }

    /// The archive entry, new or carried on (as on the contract of kernel 0.11).
    pub(super) fn arc_entry(&self, existing: Option<Entry>, key: String, path: &std::path::Path, size: u64, sha: &str) -> Entry {
        let current = path.to_string_lossy().into_owned();
        let mut e = match existing {
            Some(mut e) => {
                if e.import_result.as_deref() == Some("rejected") {
                    e.import_result = None;
                    e.error_id = None;
                    e.http_status = None;
                    e.detail = None;
                    e.done_at = None;
                }
                if e.path != current {
                    e.path_hash = crate::paths::path_hash(&self.core.state.salt, path);
                    e.path = current;
                }
                if e.stage == "seen" && e.upload_id.is_none() && e.sha256 != sha {
                    e.sha256 = sha.to_string();
                    e.size = size;
                    e.upload_key = None;
                }
                e
            }
            None => Entry {
                key,
                path: current,
                path_hash: crate::paths::path_hash(&self.core.state.salt, path),
                size,
                sha256: sha.to_string(),
                stage: "seen".into(),
                updated_at: self.core.now(),
                ..Default::default()
            },
        };
        e.object_id = None;
        e
    }

    /// A5, then upload and `mail:storeArchivePdf` (A6).
    fn upload_and_store(&mut self, it: &Item, e: &mut Entry, mail_id: &str, send_sha: Option<String>) -> Result<(), Stop> {
        let Some(a) = self.local.cfg.source.archive_pdf.clone() else { return Ok(()) };
        let path = std::path::PathBuf::from(&e.path);
        let mut uploaded_now = false;
        let mut reuploads = 0;
        loop {
            match e.stage.as_str() {
                "seen" => {
                    // not every kernel releases a ticket: upload only for a task known as open (read by A5
                    // above, or opened by this run's import)
                    if !self.a12.task_open.contains(&e.key) {
                        match self.read_task(mail_id)? {
                            Task::Open => {
                                self.a12.task_open.insert(e.key.clone());
                            }
                            Task::Failed => return self.pass_over(Some(e), "task_failed"),
                            Task::None { copies: true } => return self.arc_existing_012(e, false),
                            Task::None { copies: false } => return self.pass_over(Some(e), "no_task"),
                            Task::Unreadable => return self.pass_over(Some(e), "task_unreadable"),
                        }
                    }
                    let arc = self.arc.as_mut().expect("archive core");
                    match arc.upload(e, &path, e.size, "application/pdf", &mut reuploads)? {
                        Uploaded::Now => uploaded_now = true,
                        Uploaded::Again => {}
                        Uploaded::Booked => return Ok(()),
                    }
                }
                "uploaded" => {
                    let arc = self.arc.as_mut().expect("archive core");
                    if !uploaded_now && !arc.upload_usable(e)? {
                        arc.discard(e, "stale")?;
                        continue;
                    }
                    let handle = e.upload_id.clone().unwrap_or_default();
                    let mut body = Map::new();
                    body.insert("id".into(), json!(mail_id));
                    body.insert("status".into(), json!("done"));
                    body.insert(arc.up.param().to_string(), json!(handle));
                    body.insert("mediaType".into(), json!("application/pdf"));
                    body.insert("filename".into(), json!("archive.pdf"));
                    if let Some(s) = &send_sha {
                        body.insert("sha256".into(), json!(s));
                    }
                    for (k, v) in [("tool", &a.tool), ("toolVersion", &a.tool_version), ("pdfA", &a.pdf_a)] {
                        if let Some(v) = v {
                            body.insert(k.into(), json!(v));
                        }
                    }
                    let body = Value::Object(body);
                    let key = op_key("mail", &self.local.cfg.target.tenant, &it.mailbox, &e.sha256, "archive", &handle, "");
                    let mut answer = self.api.module_op_once("mail", "storeArchivePdf", &body, &key);
                    if matches!(&answer, Err(x) if x.is("module.timeout")) {
                        // once more with the same key and body; the first call may have stored the PDF
                        self.a12.own_call.insert(e.key.clone());
                        answer = self.api.module_op_once("mail", "storeArchivePdf", &body, &key);
                    }
                    match answer {
                        Ok(reply) => {
                            let arc = self.arc.as_mut().expect("archive core");
                            e.object_id = reply.body.get("archivePdf").and_then(Value::as_str).map(str::to_string);
                            e.import_result = Some("stored".into());
                            e.stage = "imported".into();
                            e.error_id = None;
                            e.done_at = Some(arc.now());
                            arc.save(e)?;
                            arc.rejected_row = 0;
                            arc.denied_row = 0;
                            arc.log("INFO", "archived", e, None);
                            self.ar.stored += 1;
                            if send_sha.is_none() {
                                self.a12.sha_omitted += 1;
                            }
                            self.a12.race_row = 0;
                            self.a12.unreadable_row = 0;
                            // only a store of a bounded --archive-only run lifts its first-run bound
                            if self.opts.archive_only && self.core.state.meta_get(FIRST_STORED)?.is_none() {
                                self.core.state.meta_set(FIRST_STORED, &self.core.now())?;
                            }
                            return Ok(());
                        }
                        Err(err) if err.is("mail.not_waiting") || err.is("version.changed") || err.is("object.not_found") || err.denied() => {
                            // never repeated: read again what happened to the task
                            return match self.read_task(mail_id)? {
                                Task::None { copies: true } => self.arc_existing_012(e, true),
                                Task::None { copies: false } => self.pass_over(Some(e), "no_task"),
                                Task::Failed => self.pass_over(Some(e), "task_failed"),
                                Task::Unreadable => self.pass_over(Some(e), "task_unreadable"),
                                Task::Open => {
                                    self.a12.unreadable_row = 0;
                                    let arc = self.arc.as_mut().expect("archive core");
                                    arc.reject(e, &err)
                                }
                            };
                        }
                        Err(err) if err.is("mail.not_frozen") => return self.pass_over(Some(e), "not_frozen"),
                        // the step cannot work in this run at all; the mails go on
                        Err(err) if err.is("mail.kernel_too_old") || err.is("mail.not_archiver") => {
                            let arc = self.arc.as_mut().expect("archive core");
                            arc.log("WARN", "archive_stopped", e, Some(&err));
                            arc.discard(e, "archive_stopped")?;
                            self.arc_stopped = Some(err.code());
                            return Ok(());
                        }
                        Err(err) if err.class() == Class::UploadGone => {
                            self.a12.own_call.insert(e.key.clone());
                            let arc = self.arc.as_mut().expect("archive core");
                            if err.is("ticket.invalid") {
                                e.upload_id = None;
                            }
                            if reuploads == 0 {
                                reuploads += 1;
                                arc.discard(e, "gone")?;
                                continue;
                            }
                            self.a12.unreadable_row = 0;
                            return arc.reject(e, &err);
                        }
                        Err(err) => {
                            if let Some(s) = Core::fatal(&err) {
                                return Err(s);
                            }
                            self.a12.unreadable_row = 0;
                            let arc = self.arc.as_mut().expect("archive core");
                            return match err.class() {
                                Class::InProgress | Class::KeyConflict => arc.open(e, &err),
                                _ => arc.reject(e, &err),
                            };
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// The mail has an archive PDF already: the entry is closed as `existing`. `after_upload`: this
    /// run uploaded for it, and the task was known as open: a lost race, unless an own earlier call
    /// may have stored it.
    pub(super) fn arc_existing_012(&mut self, e: &mut Entry, after_upload: bool) -> Result<(), Stop> {
        self.a12.unreadable_row = 0;
        if after_upload && self.a12.task_open.contains(&e.key) && !self.a12.own_call.contains(&e.key) {
            self.a12.lost_race += 1;
            self.a12.race_row += 1;
        }
        self.arc_existing(e)?;
        if self.a12.race_row >= RACES_IN_A_ROW {
            self.stop_step("archive.worker_race");
        }
        Ok(())
    }
}

impl Run<'_> {
    /// The archive step for known mails: read ahead in groups of 200 just before their turn (under
    /// the contract of kernel 0.12), then each mail.
    pub(super) fn process_items(&mut self, c: &Classified, idxs: &[usize], begin: bool) -> Result<(), Stop> {
        let group = if self.contract012 { PREFETCH } else { idxs.len().max(1) };
        for chunk in idxs.chunks(group) {
            if self.contract012 {
                let mut ids = Vec::new();
                for &i in chunk {
                    if let Some(id) = self.needs_read(&c.items[i], begin)? {
                        ids.push(id);
                    }
                }
                self.prefetch(&ids)?;
            }
            for &i in chunk {
                self.archive(&c.items[i], begin)?;
            }
        }
        Ok(())
    }

    /// `--freeze-stock`: pages of `freezeStock` within the budget `max_freeze`, the cursor kept in
    /// `meta` after every page; after each page whose `next` is a UUID the mails of the work list up
    /// to it are carried over; the rest of the work list follows in any case (mails not frozen yet
    /// are passed over and come in a later run).
    pub(super) fn freeze_stock(&mut self, c: &Classified, known: &[usize], max_freeze: u64) -> Result<(), Stop> {
        // the work list in the order of the object id (lower case, byte order)
        let mut by_id: Vec<(String, usize)> = Vec::new();
        let mut without: Vec<usize> = Vec::new();
        for &i in known {
            let id = match c.items[i].state_key() {
                Some(k) => self.core.state.get(&k)?.and_then(|e| e.object_id),
                None => None,
            };
            match id {
                Some(id) => by_id.push((id.to_ascii_lowercase(), i)),
                None => without.push(i),
            }
        }
        by_id.sort();
        let start = freeze::run_start(self.core.env);
        let mut sums = Sums::default();
        let mut cursor = self.core.state.meta_get(freeze::META_AFTER)?;
        let mut budget = max_freeze;
        let mut cap = freeze::PAGE;
        let mut done = 0usize;
        let mut deferred = false;
        let result = (|| -> Result<(), Stop> {
            while budget > 0 && sums.stopped.is_none() && self.arc_stopped.is_none() {
                let Some((page, used)) = self.freeze_page(cursor.as_deref(), cap.min(budget).max(1), &start, &mut cap, &mut sums)? else {
                    break;
                };
                budget = budget.saturating_sub(used);
                match page.next {
                    None => {
                        self.core.state.meta_del(freeze::META_AFTER)?;
                        self.core.state.meta_set(freeze::META_DONE, &self.core.now())?;
                        sums.done = true;
                        break;
                    }
                    Some(n) => {
                        self.core.state.meta_set(freeze::META_AFTER, &n)?;
                        // interleave only while every `next` has the form of a UUID
                        deferred |= !crate::config::is_uuid(&n);
                        if !deferred {
                            let upto = n.to_ascii_lowercase();
                            let end = done + by_id[done..].iter().take_while(|(id, _)| *id <= upto).count();
                            let idxs: Vec<usize> = by_id[done..end].iter().map(|(_, i)| *i).collect();
                            done = end;
                            self.process_items(c, &idxs, true)?;
                        }
                        cursor = Some(n);
                    }
                }
            }
            Ok(())
        })();
        self.freeze = Some(sums);
        result?;
        // the rest of the work list, and the mails without an id (counted as before)
        let mut rest: Vec<usize> = by_id[done..].iter().map(|(_, i)| *i).collect();
        rest.extend(without);
        self.process_items(c, &rest, true)
    }

    /// One page of `freezeStock`; after `module.timeout` once more with the same `after` and half
    /// the limit (a new key), which stays the limit for the rest of the run. `None`: no further
    /// page (the reason is in `sums.stopped`). Returns the page and the limit it was called with.
    fn freeze_page(&mut self, after: Option<&str>, limit: u64, start: &str, cap: &mut u64, sums: &mut Sums) -> Result<Option<(freeze::Page, u64)>, Stop> {
        let tenant = self.local.cfg.target.tenant.clone();
        let call = |run: &Self, l: u64| {
            run.api.module_op_once(
                "mail",
                "freezeStock",
                &freeze::body(after, l, false),
                &freeze::key(&tenant, after, l, start, false),
            )
        };
        let mut l = limit;
        let mut answer = call(self, l);
        if matches!(&answer, Err(e) if e.is("module.timeout")) {
            // the first call may have run through; the repeat freezes nothing twice
            sums.timeouts += 1;
            l = (l / 2).max(1);
            *cap = l;
            answer = call(self, l);
        }
        match answer {
            Ok(reply) => match freeze::page_of(&reply.body) {
                Ok(p) => {
                    sums.add(&p, l);
                    Ok(Some((p, l)))
                }
                Err(e) => {
                    sums.stopped = Some(e.code());
                    Ok(None)
                }
            },
            Err(e) => {
                if e.is("module.timeout") {
                    sums.timeouts += 1;
                } else if !e.is("idempotency.in_progress")
                    && let Some(s) = Core::fatal(&e)
                {
                    return Err(s);
                }
                // rights.denied, idempotency.*, a repeated timeout, any other refusal: no further
                // call; the cursor stays where it was
                sums.stopped = Some(e.code());
                Ok(None)
            }
        }
    }
}
