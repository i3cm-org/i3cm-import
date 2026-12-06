//! `mail texts simulate` and `mail texts apply`: Markdown that already exists for the attachments of
//! a mail directory is attached to the attachment documents of the imported mail through
//! `dms:render`, so that no renderer has to compute it again.
//!
//! A local attachment file and a target document are paired only by the SHA-256 of the bytes equal
//! to the document's `contentHash`; nothing is paired by name. Only documents without a text get
//! one; an existing text is never replaced.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Classified, Item, Local, Remote, Status, TextsOpts, classify, load_keys, only_key, open_state};
use crate::api::{Api, ApiError, Class, Client, KernelApi, op_key};
use crate::common::{Env, HashTally, TOOL_NAME, TOOL_VERSION, hash_cached, kernel_json, min_limit, stop};
use crate::config::AttachmentTexts;
use crate::engine::{Core, Stop, bump};
use crate::errors::Fail;
use crate::log::{Event, Progress, rfc3339};
use crate::paths::path_hash;
use crate::render::{self, Form};
use crate::source::open_read;
use crate::state::{Entry, State};
use crate::textindex::has_data_uri;

/// Prefix of the state keys of this step: `text|<sha256>|<document id>`.
const KEY_PREFIX: &str = "text|";
/// Report name prefixes.
const SIMULATE: &str = "mail-texts-simulate";
const APPLY: &str = "mail-texts-apply";

/// An attachment file of a mail directory.
#[derive(Clone, Debug)]
pub(crate) struct LocalFile {
    pub path: PathBuf,
    /// File type for the counts: the lower-case extension, `(none)` or `(other)`.
    pub ext: String,
    /// The response file beside it, if there is one.
    pub response: Option<PathBuf>,
}

/// What the attachment directory of a mail directory holds.
#[derive(Debug, Default)]
pub(crate) struct Listed {
    pub files: Vec<LocalFile>,
    /// Per index of `ignore_suffixes`: files with that end.
    pub ignored: Vec<u64>,
    /// Directories, symbolic links and special files.
    pub other: u64,
}

pub(crate) enum DirState {
    Absent,
    Unreadable,
    Listed(Listed),
}

/// The file type of a name for the counts (never the name itself).
pub(crate) fn ext_of(name: &[u8]) -> String {
    match name.iter().rposition(|b| *b == b'.') {
        Some(p) if p > 0 && p + 1 < name.len() => {
            let e = &name[p + 1..];
            if e.len() <= 10 && e.iter().all(u8::is_ascii_alphanumeric) {
                String::from_utf8_lossy(e).to_ascii_lowercase()
            } else {
                "(other)".to_string()
            }
        }
        _ => "(none)".to_string(),
    }
}

/// Lists the attachment directory: every regular file is an attachment, the response of an
/// attachment (`<name><response_suffix>` beside `<name>`), or ignored (an end of
/// `ignore_suffixes`). Symbolic links are never followed.
pub(crate) fn list_dir(dir: &Path, tc: &AttachmentTexts) -> DirState {
    match crate::mirror::lstat(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DirState::Absent,
        Err(_) => return DirState::Unreadable,
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => return DirState::Absent,
        Ok(_) => {}
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return DirState::Unreadable };
    let mut names: Vec<std::ffi::OsString> = rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut l = Listed {
        ignored: vec![0; tc.ignore_suffixes.len()],
        ..Default::default()
    };
    let mut files: Vec<std::ffi::OsString> = Vec::new();
    for n in names {
        match crate::mirror::lstat(&dir.join(&n)) {
            Ok(m) if m.file_type().is_file() => files.push(n),
            _ => l.other += 1,
        }
    }
    let set: HashSet<&[u8]> = files.iter().map(|n| n.as_bytes()).collect();
    let suffix = tc.response_suffix.as_bytes();
    let is_response = |n: &[u8]| n.len() > suffix.len() && n.ends_with(suffix) && set.contains(&n[..n.len() - suffix.len()]);
    for n in &files {
        let b = n.as_bytes();
        if is_response(b) {
            continue;
        }
        if let Some(i) = tc.ignore_suffixes.iter().position(|s| b.ends_with(s.as_bytes())) {
            l.ignored[i] += 1;
            continue;
        }
        let mut rn = b.to_vec();
        rn.extend_from_slice(suffix);
        let response = set.contains(rn.as_slice()).then(|| dir.join(std::ffi::OsStr::from_bytes(&rn)));
        l.files.push(LocalFile {
            path: dir.join(n),
            ext: ext_of(b),
            response,
        });
    }
    DirState::Listed(l)
}

/// The Markdown of a response, or the reason it is not usable.
pub(crate) fn evaluate_json(v: &Value, tc: &AttachmentTexts) -> Result<String, &'static str> {
    if let (Some(p), Some(ok)) = (&tc.status_pointer, &tc.ok_status)
        && v.pointer(p).and_then(Value::as_str) != Some(ok.as_str())
    {
        return Err("status");
    }
    if let Some(p) = &tc.errors_pointer {
        match v.pointer(p) {
            None | Some(Value::Null) => {}
            Some(Value::Array(a)) if a.is_empty() => {}
            Some(Value::String(s)) if s.trim().is_empty() => {}
            Some(_) => return Err("errors"),
        }
    }
    let md = v.pointer(&tc.md_pointer).and_then(Value::as_str).unwrap_or("");
    if md.trim().is_empty() || i3cm_text::to_mdplain(md).trim().is_empty() {
        return Err("empty");
    }
    if has_data_uri(md.as_bytes()) {
        return Err("data_image");
    }
    if md.contains("![") {
        return Err("image_ref");
    }
    Ok(md.to_string())
}

/// Reads a response file (at most `max_response_bytes`) and evaluates it.
pub(crate) fn evaluate(path: &Path, tc: &AttachmentTexts) -> Result<String, &'static str> {
    let mut f = open_read(path).map_err(|_| "unreadable")?;
    let m = f.metadata().map_err(|_| "unreadable")?;
    if !m.is_file() {
        return Err("unreadable");
    }
    if m.len() > tc.max_response_bytes {
        return Err("too_large");
    }
    let mut buf = Vec::with_capacity(m.len() as usize);
    f.by_ref().take(tc.max_response_bytes + 1).read_to_end(&mut buf).map_err(|_| "unreadable")?;
    if buf.len() as u64 > tc.max_response_bytes {
        return Err("too_large");
    }
    let v: Value = serde_json::from_slice(&buf).map_err(|_| "not_json")?;
    evaluate_json(&v, tc)
}

/// A `sha256:<hex>` content hash (or bare hex) in its normalised form: 64 lower-case hex digits.
pub(crate) fn norm_hash(v: &str) -> Option<String> {
    let s = v.trim().to_ascii_lowercase();
    let h = s.strip_prefix("sha256:").unwrap_or(&s);
    (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_string())
}

/// An attachment document of the target.
#[derive(Clone, Debug)]
struct TargetDoc {
    id: String,
    sha: Option<String>,
    has_md: bool,
    media_type: String,
}

enum TargetRead {
    Docs {
        docs: Vec<TargetDoc>,
        missing: u64,
    },
    /// Not readable by this account (or gone).
    Unreadable,
    Malformed,
}

/// The attachments of a mail: `GET /v1/objects/{mail}/ends/attachments`, then batch reads.
fn read_target(api: &dyn Api, mail: &str) -> Result<TargetRead, Fail> {
    let soft = |e: ApiError| -> Result<TargetRead, Fail> {
        if e.is("response.malformed") {
            Ok(TargetRead::Malformed)
        } else if matches!(e.class(), Class::Halt | Class::Transient) {
            Err(stop(&e))
        } else {
            Ok(TargetRead::Unreadable)
        }
    };
    let ids = match api.end_ids_all(mail, "attachments") {
        Ok(ids) => ids,
        Err(e) => return soft(e),
    };
    let mut docs = Vec::new();
    let mut found = 0u64;
    for chunk in ids.chunks(200) {
        let objects = match api.batch(chunk) {
            Ok(o) => o,
            Err(e) => return soft(e),
        };
        for o in objects {
            let Some(id) = o.get("id").and_then(Value::as_str) else {
                return Ok(TargetRead::Malformed);
            };
            let (Some(parts), Some(texts)) = (o.get("parts").and_then(Value::as_array), o.get("texts").and_then(Value::as_array)) else {
                return Ok(TargetRead::Malformed);
            };
            let attr = parts
                .iter()
                .find_map(|p| p.pointer("/attributes/contentHash").filter(|v| !v.is_null()))
                .and_then(Value::as_str);
            let sha = match attr {
                Some(h) if h.trim().to_ascii_lowercase().starts_with("sha256:") => norm_hash(h),
                Some(_) => None,
                None => o.pointer("/content/sha256").and_then(Value::as_str).and_then(norm_hash),
            };
            let media_type = o.pointer("/content/mediaType").and_then(Value::as_str).unwrap_or("").to_string();
            found += 1;
            docs.push(TargetDoc {
                id: id.to_string(),
                sha,
                has_md: texts.iter().any(|x| x.as_str() == Some("dms:md")),
                media_type,
            });
        }
    }
    Ok(TargetRead::Docs {
        docs,
        missing: ids.len() as u64 - found.min(ids.len() as u64),
    })
}

/// Counts per file type.
#[derive(Clone, Debug, Default)]
struct ExtCount {
    local: u64,
    paired: u64,
    would_write: u64,
}

/// Every counter of the step.
#[derive(Debug, Default)]
struct Tally {
    // mails
    mails: u64,
    mails_skipped: u64,
    identical: u64,
    matched_state: u64,
    matched_key: u64,
    unmatched: u64,
    same_target: u64,
    target_unreadable: u64,
    no_attachment_dir: u64,
    dir_unreadable: u64,
    // local attachments
    local: u64,
    of_unmatched: u64,
    checked: u64,
    unreadable: u64,
    with_response: u64,
    no_response: u64,
    usable: u64,
    unusable: BTreeMap<String, u64>,
    ignored: Vec<u64>,
    other_entries: u64,
    // target
    target_docs: u64,
    target_missing: u64,
    target_unhashed: u64,
    // pairing
    paired: u64,
    unpaired_local: u64,
    unpaired_target: u64,
    // per paired document
    already_text: u64,
    no_text: BTreeMap<String, u64>,
    stage_unsupported: u64,
    known: u64,
    rejected_before: u64,
    would_write: u64,
    bytes_md: u64,
    by_ext: BTreeMap<String, ExtCount>,
    hashing: HashTally,
}

/// The results of `apply`.
#[derive(Debug, Default)]
struct Results {
    ok: u64,
    present: u64,
    done: u64,
    locked: u64,
    conflict: u64,
    rejected: BTreeMap<String, u64>,
    open: BTreeMap<String, u64>,
    sent: u64,
    bytes_sent: u64,
}

/// The write step of `apply`: run limits, stop rules, results.
struct Writer<'a> {
    env: &'a Env,
    state: &'a State,
    api: &'a dyn Api,
    tenant: &'a str,
    tc: &'a AttachmentTexts,
    form: Form,
    max_docs: u64,
    max_bytes: u64,
    present_row: u32,
    rejected_row: u32,
    denied_row: u32,
    r: Results,
}

/// `skipped:<error_id>`: the kernel rejected the text.
fn text_rejected(r: &str) -> bool {
    r.strip_prefix("skipped:").is_some_and(|x| x.contains('.'))
}

impl Writer<'_> {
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
                context: Some("text"),
            },
        );
    }

    fn finish(&mut self, e: &mut Entry, result: &str) -> Result<(), Stop> {
        e.stage = "text".into();
        e.text_result = Some(result.to_string());
        e.error_id = None;
        e.http_status = None;
        self.save(e)
    }

    /// `dms:render` with `outcome: ok` for one document.
    fn write(&mut self, e: &mut Entry, doc: &TargetDoc, stage: &str, md: &str) -> Result<(), Stop> {
        if self.max_docs > 0 && self.r.sent + 1 > self.max_docs {
            return Err(Stop::Limit("max_docs"));
        }
        if self.max_bytes > 0 && self.r.bytes_sent + md.len() as u64 > self.max_bytes {
            return Err(Stop::Limit("max_bytes"));
        }
        // the entry is in the state before the request goes out
        e.stage = "seen".into();
        self.save(e)?;
        self.r.sent += 1;
        self.r.bytes_sent += md.len() as u64;
        let sha = e.sha256.clone();
        let body = render::body(
            self.form,
            &render::Text {
                id: &doc.id,
                stage,
                tool: &self.tc.tool,
                tool_version: self.tc.tool_version.as_deref(),
                md,
                note: "imported",
                content_sha256: &sha,
            },
        );
        let key = op_key("mail-texts", self.tenant, &doc.id, &sha, "render", "", "");
        let (mut locks, mut conflicts) = (0, 0);
        loop {
            match self.api.module_op("dms", "render", &body, &key) {
                Ok(reply) => {
                    self.present_row = 0;
                    self.rejected_row = 0;
                    self.denied_row = 0;
                    // `done`: nothing stored, and not to be repeated (dms 0.5)
                    let done = reply.body.get("done").is_some_and(|d| !d.is_null() && *d != Value::Bool(false));
                    if done {
                        self.r.done += 1;
                        return self.finish(e, "done");
                    }
                    self.r.ok += 1;
                    self.log("INFO", "text", e, None);
                    return self.finish(e, "ok");
                }
                Err(err) if err.is("dms.md_present") => {
                    self.finish(e, "present")?;
                    self.r.present += 1;
                    self.rejected_row = 0;
                    self.denied_row = 0;
                    // the document had no text when it was read: a renderer is at work on it
                    if locks == 0 && conflicts == 0 {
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
                        self.r.locked += 1;
                        return self.finish(e, "skipped:locked");
                    }
                    self.env.clock.sleep(Duration::from_secs(20));
                }
                Err(err) if err.is("version.changed") => {
                    conflicts += 1;
                    if conflicts >= 2 {
                        self.r.conflict += 1;
                        return self.finish(e, "skipped:conflict");
                    }
                }
                Err(err) => {
                    if let Some(s) = Core::fatal(&err) {
                        return Err(s);
                    }
                    if matches!(err.class(), Class::InProgress | Class::KeyConflict) {
                        self.log("WARN", "open", e, Some(&err));
                        e.error_id = Some(err.code());
                        e.http_status = err.status;
                        e.detail = Some(err.detail().to_string());
                        self.save(e)?;
                        bump(&mut self.r.open, &err.code());
                        return Ok(());
                    }
                    self.log("WARN", "text_rejected", e, Some(&err));
                    let code = err.code();
                    e.stage = "text".into();
                    e.text_result = Some(format!("skipped:{code}"));
                    e.error_id = Some(code.clone());
                    e.http_status = err.status;
                    e.detail = Some(err.detail().to_string());
                    self.save(e)?;
                    bump(&mut self.r.rejected, &code);
                    self.rejected_row += 1;
                    if err.is("rights.denied") {
                        self.denied_row += 1;
                    } else {
                        self.denied_row = 0;
                    }
                    if self.rejected_row >= 10 {
                        return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("text")));
                    }
                    if self.denied_row >= 3 {
                        return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("text rights.denied")));
                    }
                    return Ok(());
                }
            }
        }
    }
}

/// The report preconditions of `apply`: the newest simulate report of this configuration with the
/// same `--only`, young enough and without errors.
fn check_report(env: &Env, local: &Local, salt: &[u8]) -> Result<(), Fail> {
    let want = only_key(salt, local.only.as_deref());
    let same_config = |r: &Value| r.get("config_sha256").and_then(Value::as_str) == Some(local.config_sha.as_str());
    let rep = match crate::report::latest_where(&local.report_dir, SIMULATE, |r| {
        same_config(r) && r.get("only").unwrap_or(&Value::Null) == &want
    }) {
        Some(r) => r,
        None if crate::report::latest_where(&local.report_dir, SIMULATE, same_config).is_some() => {
            return Err(Fail::new("apply.no_report").at("--only"));
        }
        None => return Err(Fail::new("apply.no_report")),
    };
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
    Ok(())
}

/// The mail of the target for a walked mail: from the state (imported by this tool, or found as
/// existing), else by its key in the room of its mailbox (needs `--keys`).
fn target_mail(state: &State, c: &Classified, remote: &Remote, it: &Item) -> Result<Option<(String, &'static str)>, Fail> {
    if let Some(k) = it.state_key()
        && let Some(e) = state.get(&k)?
        && (e.stage == "imported" || e.stage == "text")
        && let Some(id) = e.object_id
    {
        return Ok(Some((id, "state")));
    }
    if let (Some(key), Some(snap)) = (&it.key, &c.snapshot) {
        let room = remote.rooms.get(&it.mailbox).map(String::as_str).unwrap_or("");
        if let Some(id) = snap.in_room(key, room) {
            return Ok(Some((id.to_string(), "key")));
        }
    }
    Ok(None)
}

pub(super) fn run(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote, opts: &TextsOpts, apply: bool) -> Result<i32, Fail> {
    let tc = local.cfg.texts.as_ref().ok_or_else(|| Fail::new("config.invalid").at("texts.attachments"))?;
    if !remote.found.has("dms", &["render"]) {
        return Err(Fail::new("target.module_missing").at("dms"));
    }
    let form = render::form_of(&remote.found).ok_or_else(|| Fail::new("texts.render_contract_unknown"))?;
    if apply && !local.state_dir.join("state.sqlite").exists() {
        return Err(Fail::new("apply.no_report"));
    }
    let state = open_state(env, local)?;
    if apply {
        check_report(env, local, &state.salt)?;
    }
    let keys = load_keys(local)?;
    let api = KernelApi { c: client };
    let c = classify(env, &api, local, remote, &state, keys.as_ref(), false, false)?;
    let mut errors: Vec<Value> = c.snapshot.as_ref().map(|s| s.errors.clone()).unwrap_or_default();
    for d in &c.unreadable_dirs {
        errors.push(json!({"code": "source.dir_unreadable", "path_hash": path_hash(&state.salt, d)}));
    }
    if apply && !errors.is_empty() {
        return Err(Fail::new("apply.report_errors").at("snapshot"));
    }
    let max_docs = min_limit(0, opts.max_docs);
    if apply && max_docs == 0 && state.texts_stored(KEY_PREFIX)? == 0 {
        return Err(Fail::new("apply.first_run_unbounded"));
    }

    let mut t = Tally {
        ignored: vec![0; tc.ignore_suffixes.len()],
        ..Default::default()
    };
    let mut w = Writer {
        env,
        state: &state,
        api: &api,
        tenant: &local.cfg.target.tenant,
        tc,
        form,
        max_docs,
        max_bytes: min_limit(0, opts.max_bytes),
        present_row: 0,
        rejected_row: 0,
        denied_row: 0,
        r: Results::default(),
    };
    let progress = Progress::new();
    let mut seen_mails: HashSet<String> = HashSet::new();
    let mut stopped: Option<Stop> = None;
    for it in &c.items {
        progress.tick(
            &env.log,
            env.clock.now(),
            "texts",
            &format!("mails={} paired={} written={}", t.mails, t.paired, w.r.ok),
        );
        t.mails += 1;
        match it.status {
            Status::Skipped(_) => {
                t.mails_skipped += 1;
                continue;
            }
            Status::Identical => {
                t.identical += 1;
                continue;
            }
            _ => {}
        }
        if it.sha.is_none() {
            t.mails_skipped += 1;
            continue;
        }
        let target = target_mail(&state, &c, remote, it)?;
        if let Some((id, _)) = &target
            && !seen_mails.insert(id.clone())
        {
            t.same_target += 1;
            continue;
        }
        let dir = it.dir.dir.join(&tc.dir);
        let listed = match list_dir(&dir, tc) {
            DirState::Absent => {
                t.no_attachment_dir += 1;
                match target {
                    Some((_, "state")) => t.matched_state += 1,
                    Some(_) => t.matched_key += 1,
                    None => t.unmatched += 1,
                }
                continue;
            }
            DirState::Unreadable => {
                t.dir_unreadable += 1;
                errors.push(json!({"code": "source.dir_unreadable", "path_hash": path_hash(&state.salt, &dir)}));
                continue;
            }
            DirState::Listed(l) => l,
        };
        t.local += listed.files.len() as u64;
        t.other_entries += listed.other;
        for (i, n) in listed.ignored.iter().enumerate() {
            t.ignored[i] += n;
        }
        for f in &listed.files {
            t.by_ext.entry(f.ext.clone()).or_default().local += 1;
        }
        let Some((mail_id, via)) = target else {
            t.unmatched += 1;
            t.of_unmatched += listed.files.len() as u64;
            continue;
        };
        if via == "state" {
            t.matched_state += 1;
        } else {
            t.matched_key += 1;
        }
        if listed.files.is_empty() {
            continue;
        }
        // local side: hash and evaluate
        let mut locals: Vec<(&LocalFile, u64, String, Result<String, &'static str>)> = Vec::new();
        for f in &listed.files {
            t.checked += 1;
            let Some((size, sha)) = hash_cached(env, &state, &f.path, &mut t.hashing)? else {
                t.unreadable += 1;
                continue;
            };
            let resp = match &f.response {
                None => {
                    t.no_response += 1;
                    Err("no_response")
                }
                Some(p) => {
                    t.with_response += 1;
                    let r = evaluate(p, tc);
                    match &r {
                        Ok(_) => t.usable += 1,
                        Err(reason) => bump(&mut t.unusable, reason),
                    }
                    r
                }
            };
            locals.push((f, size, sha, resp));
        }
        // target side
        let docs = match read_target(&api, &mail_id)? {
            TargetRead::Docs { docs, missing } => {
                t.target_missing += missing;
                docs
            }
            TargetRead::Unreadable => {
                t.target_unreadable += 1;
                continue;
            }
            TargetRead::Malformed => {
                if apply {
                    stopped = Some(Stop::Fail(Fail::halt("snapshot.malformed", None)));
                    break;
                }
                errors.push(json!({"code": "snapshot.malformed", "context": "attachments"}));
                continue;
            }
        };
        t.target_docs += docs.len() as u64;
        let target_hashes: HashSet<&str> = docs.iter().filter_map(|d| d.sha.as_deref()).collect();
        t.unpaired_local += locals.iter().filter(|l| !target_hashes.contains(l.2.as_str())).count() as u64;
        let mut by_sha: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, l) in locals.iter().enumerate() {
            by_sha.entry(l.2.as_str()).or_default().push(i);
        }
        for doc in &docs {
            let Some(sha) = &doc.sha else {
                t.target_unhashed += 1;
                continue;
            };
            let Some(cands) = by_sha.get(sha.as_str()) else {
                t.unpaired_target += 1;
                continue;
            };
            t.paired += 1;
            // equal bytes: the first candidate with a usable response, else the first
            let pick = cands.iter().copied().find(|&i| locals[i].3.is_ok()).unwrap_or(cands[0]);
            let (f, size, _, resp) = &locals[pick];
            let ext = t.by_ext.entry(f.ext.clone()).or_default();
            ext.paired += 1;
            if doc.has_md {
                t.already_text += 1;
                continue;
            }
            let md = match resp {
                Ok(md) => md,
                Err(reason) => {
                    bump(&mut t.no_text, reason);
                    continue;
                }
            };
            let Some(stage) = tc.stage_for(&doc.media_type) else {
                t.stage_unsupported += 1;
                continue;
            };
            let key = format!("{KEY_PREFIX}{sha}|{}", doc.id);
            let existing = state.get(&key)?;
            match existing.as_ref().and_then(|e| e.text_result.as_deref()) {
                Some("ok" | "present" | "done") => {
                    t.known += 1;
                    continue;
                }
                Some(r) if text_rejected(r) && !opts.retry_rejected => {
                    t.rejected_before += 1;
                    continue;
                }
                _ => {}
            }
            t.would_write += 1;
            t.bytes_md += md.len() as u64;
            t.by_ext.entry(f.ext.clone()).or_default().would_write += 1;
            if !apply {
                continue;
            }
            let mut e = existing.unwrap_or_else(|| Entry {
                key: key.clone(),
                ..Default::default()
            });
            e.path = f.path.to_string_lossy().into_owned();
            e.path_hash = path_hash(&state.salt, &f.path);
            e.size = *size;
            e.sha256 = sha.clone();
            e.object_id = Some(doc.id.clone());
            if let Err(s) = w.write(&mut e, doc, stage, md) {
                stopped = Some(s);
                break;
            }
        }
        if stopped.is_some() {
            break;
        }
    }
    let (stopped_code, exit) = match &stopped {
        None => (Value::Null, None),
        Some(Stop::Limit(what)) => (json!(what), None),
        Some(Stop::Fail(f)) => {
            env.log.fail(env.clock.now(), f);
            (json!(f.code), Some(f.exit))
        }
    };
    let ignored: BTreeMap<&str, u64> = tc.ignore_suffixes.iter().map(String::as_str).zip(t.ignored.iter().copied()).collect();
    let by_ext: serde_json::Map<String, Value> = t
        .by_ext
        .iter()
        .map(|(k, v)| (k.clone(), json!({"local": v.local, "paired": v.paired, "would_write": v.would_write})))
        .collect();
    let mut report = json!({
        "tool": {"name": TOOL_NAME, "version": TOOL_VERSION},
        "command": if apply { "mail texts apply" } else { "mail texts simulate" },
        "at": rfc3339(env.clock.now()),
        "config_sha256": local.config_sha,
        "map_sha256": local.map_sha,
        "only": only_key(&state.salt, local.only.as_deref()),
        "kernel": kernel_json(&remote.found, &remote.upload),
        "modules": remote.modules,
        "render_form": form.label(),
        "target": {"tenant": local.cfg.target.tenant},
        "errors": errors,
        "prediction": if keys.is_some() { "keys" } else { "none" },
        "mails": {
            "walked": t.mails, "skipped": t.mails_skipped, "identical": t.identical,
            "matched_state": t.matched_state, "matched_key": t.matched_key, "unmatched": t.unmatched,
            "same_target": t.same_target, "target_unreadable": t.target_unreadable,
            "no_attachment_dir": t.no_attachment_dir, "attachment_dir_unreadable": t.dir_unreadable,
        },
        "attachments": {
            "local": t.local, "of_unmatched_mails": t.of_unmatched, "checked": t.checked, "unreadable": t.unreadable,
            "with_response": t.with_response, "no_response": t.no_response, "usable": t.usable, "unusable": t.unusable,
            "ignored": ignored, "other_entries": t.other_entries,
        },
        "target_attachments": {"read": t.target_docs, "missing": t.target_missing, "unhashed": t.target_unhashed},
        "pairing": {"paired": t.paired, "unpaired_local": t.unpaired_local, "unpaired_target": t.unpaired_target},
        "texts": {
            "already_text": t.already_text, "no_text": t.no_text, "stage_unsupported": t.stage_unsupported,
            "known": t.known, "rejected_before": t.rejected_before, "would_write": t.would_write, "bytes_md": t.bytes_md,
        },
        "by_extension": by_ext,
        "hashing": {
            "originals": {"read": c.hashing.read, "cached": c.hashing.cached},
            "attachments": {"read": t.hashing.read, "cached": t.hashing.cached},
        },
        "results": null,
    });
    if apply {
        let r = &w.r;
        report["results"] = json!({
            "ok": r.ok, "present": r.present, "done": r.done, "locked": r.locked, "conflict": r.conflict,
            "rejected": r.rejected, "open": r.open, "sent": r.sent, "bytes_sent": r.bytes_sent,
            "retry_rejected": opts.retry_rejected, "stopped": stopped_code,
        });
    }
    let n_errors = report["errors"].as_array().map(Vec::len).unwrap_or(0);
    crate::report::write(&local.report_dir, if apply { APPLY } else { SIMULATE }, env.clock.now(), &report)?;
    env.log.event(
        env.clock.now(),
        "INFO",
        "report",
        Event {
            context: Some(if apply { APPLY } else { SIMULATE }),
            ..Default::default()
        },
    );
    if let Some(x) = exit {
        return Ok(x);
    }
    if apply {
        let bad: u64 = w.r.rejected.values().sum::<u64>() + w.r.open.values().sum::<u64>();
        return Ok(if bad > 0 { 1 } else { 0 });
    }
    Ok(if n_errors > 0 { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tc() -> AttachmentTexts {
        AttachmentTexts {
            dir: "attachments".into(),
            response_suffix: ".md".into(),
            md_pointer: "/document/md_content".into(),
            status_pointer: Some("/status".into()),
            ok_status: Some("success".into()),
            errors_pointer: Some("/errors".into()),
            tool: "converter".into(),
            tool_version: None,
            ignore_suffixes: vec!["-import.md".into(), ".error.md".into()],
            stages: BTreeMap::new(),
            max_response_bytes: 4096,
        }
    }

    #[test]
    fn responses() {
        let c = tc();
        let ok = json!({"document": {"md_content": "# Title\n\nText"}, "status": "success", "errors": []});
        assert_eq!(evaluate_json(&ok, &c).unwrap(), "# Title\n\nText");
        let mut v = ok.clone();
        v["status"] = json!("failure");
        assert_eq!(evaluate_json(&v, &c), Err("status"));
        let mut v = ok.clone();
        v["errors"] = json!([{"x": 1}]);
        assert_eq!(evaluate_json(&v, &c), Err("errors"));
        let mut v = ok.clone();
        v["document"]["md_content"] = json!("  ");
        assert_eq!(evaluate_json(&v, &c), Err("empty"));
        let mut v = ok.clone();
        v["document"]["md_content"] = json!("a ![x](data:image/png;base64,AA)");
        assert_eq!(evaluate_json(&v, &c), Err("data_image"));
        let mut v = ok;
        v["document"]["md_content"] = json!("a ![x](pic.png)");
        assert_eq!(evaluate_json(&v, &c), Err("image_ref"));
    }

    #[test]
    fn listing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        for n in ["a.pdf", "a.pdf.md", "a.pdf-import.md", "b.jpg", "b.jpg.error.md", "notes.md", "c"] {
            std::fs::write(p.join(n), b"x").unwrap();
        }
        std::fs::create_dir(p.join("sub")).unwrap();
        let DirState::Listed(l) = list_dir(p, &tc()) else { panic!("listed") };
        let names: Vec<String> = l.files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["a.pdf", "b.jpg", "c", "notes.md"]);
        assert!(l.files[0].response.is_some() && l.files[1].response.is_none());
        assert_eq!(l.ignored, vec![1, 1]);
        assert_eq!(l.other, 1);
        assert_eq!(l.files.iter().map(|f| f.ext.as_str()).collect::<Vec<_>>(), vec!["pdf", "jpg", "(none)", "md"]);
        assert!(matches!(list_dir(&p.join("absent"), &tc()), DirState::Absent));
    }

    #[test]
    fn hashes() {
        let h = "AB".repeat(32);
        assert_eq!(norm_hash(&format!("sha256:{h}")), Some("ab".repeat(32)));
        assert_eq!(norm_hash("sha256:abc"), None);
        assert_eq!(ext_of(b".hidden"), "(none)");
        assert_eq!(ext_of(b"x.tar.GZ"), "gz");
        assert_eq!(ext_of(b"x.a b"), "(other)");
    }
}
