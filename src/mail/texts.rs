//! `mail texts simulate` and `mail texts apply`: Markdown that already exists for the attachments of
//! a mail directory is attached to the attachment documents of the imported mail through
//! `dms:render`, so that no renderer has to compute it again.
//!
//! A local attachment file and a target document are paired only by the SHA-256 of the bytes equal
//! to the document's `contentHash`; nothing is paired by name. Only documents without a text get
//! one; an existing text is never replaced.
//!
//! Both commands first plan: walk, pair and decide per document, without writing. `apply` then
//! checks the plan against the simulate report (drift) and sends the planned texts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Classified, Item, Local, Remote, Status, TextsOpts, classify, load_keys, only_key, open_state};
use crate::api::{Api, ApiError, Class, Client, KernelApi, op_key};
use crate::common::{Env, HashTally, TOOL_NAME, TOOL_VERSION, content_sha, hash_cached, kernel_json, min_limit, norm_hash, stop};
use crate::config::{AttachmentTexts, hex};
use crate::engine::{Core, Stop, bump};
use crate::errors::Fail;
use crate::keys::Keys;
use crate::log::{Event, Progress, rfc3339};
use crate::paths::path_hash;
use crate::render::{self, DOCUMENT_GONE, Form};
use crate::source::open_read;
use crate::state::{Entry, State};
use crate::textindex::has_data_uri;

/// Prefix of the state keys of this step: `text|<sha256>|<document id>`.
const KEY_PREFIX: &str = "text|";
/// Report name prefixes.
const SIMULATE: &str = "mail-texts-simulate";
const APPLY: &str = "mail-texts-apply";
/// Results in a row that stop `apply` (left open; locked after the retries).
const OPEN_IN_A_ROW: u32 = 5;
const LOCKED_IN_A_ROW: u32 = 5;

/// File types counted by name in reports; every other extension is `(other)`, so that no part of a
/// file name that merely contains a dot reaches a report.
const KNOWN_EXT: &[&str] = &[
    "pdf", "doc", "docx", "docm", "dot", "dotx", "xls", "xlsx", "xlsm", "ppt", "pptx", "pps", "ppsx", "odt", "ods", "odp", "rtf", "txt", "csv", "tsv", "htm",
    "html", "xml", "json", "md", "eml", "msg", "ics", "vcf", "jpg", "jpeg", "png", "gif", "tif", "tiff", "bmp", "heic", "heif", "webp", "svg", "zip", "7z",
    "rar", "gz", "tar", "p7s", "p7m", "asc", "sig", "dat", "pages", "numbers", "key",
];

/// An attachment file of a mail directory.
#[derive(Clone, Debug)]
pub(crate) struct LocalFile {
    pub path: PathBuf,
    /// The file name as bytes (compared with a file name the response names).
    pub name: Vec<u8>,
    /// File type for the counts: a known lower-case extension, `(none)` or `(other)`.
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

/// The file type of a name for the counts (never a part of the name itself): a known extension,
/// `(none)` or `(other)`.
pub(crate) fn ext_of(name: &[u8]) -> String {
    match name.iter().rposition(|b| *b == b'.') {
        Some(p) if p > 0 && p + 1 < name.len() => {
            let e = String::from_utf8_lossy(&name[p + 1..]).to_ascii_lowercase();
            if KNOWN_EXT.contains(&e.as_str()) { e } else { "(other)".to_string() }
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
        let response = set.contains(rn.as_slice()).then(|| dir.join(OsStr::from_bytes(&rn)));
        l.files.push(LocalFile {
            path: dir.join(n),
            name: b.to_vec(),
            ext: ext_of(b),
            response,
        });
    }
    DirState::Listed(l)
}

/// The Markdown of a response for the attachment named `name`, or the reason it is not usable.
pub(crate) fn evaluate_json(v: &Value, tc: &AttachmentTexts, name: &[u8]) -> Result<String, &'static str> {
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
    // a response made for another file (a stale one, say) is not taken
    if let Some(p) = &tc.filename_pointer
        && let Some(named) = v.pointer(p).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    {
        let base = named.rsplit(['/', '\\']).next().unwrap_or(named);
        if base.to_lowercase() != String::from_utf8_lossy(name).to_lowercase() {
            return Err("name_mismatch");
        }
    }
    let md = v.pointer(&tc.md_pointer).and_then(Value::as_str).unwrap_or("");
    check_md(md)?;
    Ok(md.to_string())
}

/// The checks every Markdown passes before it is taken, from a JSON response or a plain file.
fn check_md(md: &str) -> Result<(), &'static str> {
    if md.trim().is_empty() || i3cm_text::to_mdplain(md).trim().is_empty() {
        return Err("empty");
    }
    if has_data_uri(md.as_bytes()) {
        return Err("data_image");
    }
    if md.contains("![") {
        return Err("image_ref");
    }
    Ok(())
}

/// A usable text of a response file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Taken {
    pub md: String,
    /// Taken from a plain Markdown file (`plain_markdown`), not from a JSON response.
    pub plain: bool,
}

/// The bytes of a response file that is not a JSON object, taken as plain Markdown as a whole
/// (`plain_markdown`): the pointers do not apply.
pub(crate) fn evaluate_plain(buf: &[u8]) -> Result<String, &'static str> {
    let md = std::str::from_utf8(buf).map_err(|_| "not_utf8")?;
    check_md(md)?;
    Ok(md.to_string())
}

/// Evaluates the bytes of a response file: a JSON response, or with `plain_markdown` a file that
/// is not a JSON object as plain Markdown.
///
/// With `plain_markdown` a leading UTF-8 byte order mark is dropped first, and a file that begins
/// with `{` but does not parse (a truncated or garbled response) stays `not_json`. Without it the
/// bytes are parsed as they are, as before.
pub(crate) fn evaluate_bytes(buf: &[u8], tc: &AttachmentTexts, name: &[u8]) -> Result<Taken, &'static str> {
    if !tc.plain_markdown {
        let v: Value = serde_json::from_slice(buf).map_err(|_| "not_json")?;
        return evaluate_json(&v, tc, name).map(|md| Taken { md, plain: false });
    }
    let buf = buf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(buf);
    match serde_json::from_slice::<Value>(buf) {
        // valid JSON of any form is evaluated as JSON, exactly as without the option
        Ok(v) => evaluate_json(&v, tc, name).map(|md| Taken { md, plain: false }),
        Err(_) if buf.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') => Err("not_json"),
        Err(_) => evaluate_plain(buf).map(|md| Taken { md, plain: true }),
    }
}

/// Reads a response file (at most `max_response_bytes`) and evaluates it.
pub(crate) fn evaluate(path: &Path, tc: &AttachmentTexts, name: &[u8]) -> Result<Taken, &'static str> {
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
    evaluate_bytes(&buf, tc, name)
}

/// An attachment document of the target.
#[derive(Clone, Debug)]
struct TargetDoc {
    id: String,
    sha: Option<String>,
    has_md: bool,
    media_type: String,
}

/// Whether a `texts` list names `dms:md`: entries as names, or as objects with `type`, `textType`
/// or `name`.
fn names_md(texts: &[Value]) -> bool {
    texts
        .iter()
        .any(|x| x.as_str() == Some("dms:md") || ["type", "textType", "name"].iter().any(|k| x.get(k).and_then(Value::as_str) == Some("dms:md")))
}

/// One object view as an attachment document; `None` when it lacks `id`, `parts` or `texts`.
fn parse_doc(o: &Value) -> Option<TargetDoc> {
    let id = o.get("id").and_then(Value::as_str)?;
    let parts = o.get("parts").and_then(Value::as_array)?;
    let texts = o.get("texts").and_then(Value::as_array)?;
    let sha = content_sha(o).unwrap_or_else(|| {
        parts
            .iter()
            .find_map(|p| p.pointer("/attributes/contentHash").and_then(Value::as_str))
            .filter(|h| h.trim().to_ascii_lowercase().starts_with("sha256:"))
            .and_then(norm_hash)
    });
    Some(TargetDoc {
        id: id.to_string(),
        sha,
        has_md: names_md(texts),
        media_type: o.pointer("/content/mediaType").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

enum TargetRead {
    Docs {
        docs: Vec<TargetDoc>,
        missing: u64,
        /// Objects of unexpected form (counted, left out).
        malformed: u64,
    },
    /// Not readable by this account (or gone).
    Unreadable,
    /// The list or batch answer itself had an unexpected form.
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
    let (mut objects_n, mut malformed) = (0u64, 0u64);
    for chunk in ids.chunks(200) {
        let objects = match api.batch(chunk) {
            Ok(o) => o,
            Err(e) => return soft(e),
        };
        for o in objects {
            objects_n += 1;
            match parse_doc(&o) {
                Some(d) => docs.push(d),
                None => malformed += 1,
            }
        }
    }
    Ok(TargetRead::Docs {
        docs,
        missing: (ids.len() as u64).saturating_sub(objects_n),
        malformed,
    })
}

/// Counts per file type.
#[derive(Clone, Debug, Default)]
struct ExtCount {
    local: u64,
    paired: u64,
    would_write: u64,
}

/// Every counter of the plan.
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
    /// Of `usable`: taken from plain Markdown files.
    usable_plain: u64,
    unusable: BTreeMap<String, u64>,
    /// Responses left out as larger than `max_response_bytes`: mail path hash and attachment hash.
    too_large_list: Vec<Value>,
    /// The pending list: texts left out as too large and texts rejected before.
    pending: Vec<Value>,
    ignored: Vec<u64>,
    other_entries: u64,
    // target
    target_docs: u64,
    target_missing: u64,
    target_malformed: u64,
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
    /// Of `would_write`: taken from plain Markdown files.
    would_write_plain: u64,
    bytes_md: u64,
    by_ext: BTreeMap<String, ExtCount>,
    hashing: HashTally,
}

/// A text the plan would send.
struct Work {
    doc: TargetDoc,
    file: LocalFile,
    size: u64,
    sha: String,
    stage: String,
    key: String,
    existing: Option<Entry>,
}

/// The results of `apply`.
#[derive(Debug, Default)]
struct Results {
    ok: u64,
    present: u64,
    done: u64,
    /// `dms.not_renderable`: the module keeps no text for the media type (`dms` 0.5).
    not_renderable: u64,
    /// `object.frozen`: the text stays open for the next run (`dms` 0.5).
    frozen: u64,
    locked: u64,
    conflict: u64,
    /// The document changed (other content) while the text was being sent.
    changed: u64,
    /// The response was no longer usable when it was read again for sending.
    response_changed: u64,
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
    open_row: u32,
    locked_row: u32,
    /// `object.frozen` answers in a row.
    frozen_row: u32,
    r: Results,
}

/// `skipped:<error_id>`: the kernel rejected the text. `skipped:object.frozen` is no rejection: the
/// text stays open and the next run sends it again by itself.
fn text_rejected(r: &str) -> bool {
    r != OBJECT_FROZEN && r.strip_prefix("skipped:").is_some_and(|x| x.contains('.'))
}

/// The text result of an `object.frozen` answer.
const OBJECT_FROZEN: &str = "skipped:object.frozen";
/// `object.frozen` answers in a row that end the run.
const FROZEN_IN_A_ROW: u32 = 3;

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

    /// Books a final result; every result but `skipped:locked` ends a run of locked documents.
    fn finish(&mut self, e: &mut Entry, result: &str) -> Result<(), Stop> {
        e.stage = "text".into();
        e.text_result = Some(result.to_string());
        e.error_id = None;
        e.http_status = None;
        self.open_row = 0;
        if result != "skipped:locked" {
            self.locked_row = 0;
        }
        self.save(e)
    }

    /// After `version.changed`: the document as it is now. `Some(result)` ends the step for it
    /// (it has a text now, or other content); `None` lets the text be sent again.
    fn recheck(&mut self, e: &Entry, doc: &TargetDoc) -> Result<Option<&'static str>, Stop> {
        match self.api.get_object(&doc.id) {
            Ok(o) => match parse_doc(&o) {
                Some(now) if now.has_md => Ok(Some("present")),
                Some(now) if now.sha.as_deref() != Some(e.sha256.as_str()) => Ok(Some("skipped:changed")),
                Some(_) => Ok(None),
                None => Ok(Some("skipped:conflict")),
            },
            Err(err) => {
                if let Some(s) = Core::fatal(&err) {
                    return Err(s);
                }
                Ok(Some("skipped:conflict"))
            }
        }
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
        // the Markdown is part of the key: a changed response is a new request, not a conflict
        let md_hash = hex(&Sha256::digest(md.as_bytes()));
        let mut variant = md_hash[..16].to_string();
        // `document_gone` is a success, which the module repeats under the same key; a rejected text
        // therefore always goes under a new one
        if e.text_result.as_deref().is_some_and(text_rejected) {
            variant.push_str(&self.now());
        }
        let key = op_key("mail-texts", self.tenant, &doc.id, &sha, "render", "", &variant);
        let (mut locks, mut conflicts) = (0, 0);
        loop {
            let answer = self.api.module_op("dms", "render", &body, &key);
            if !matches!(&answer, Err(x) if x.is("object.frozen")) {
                self.frozen_row = 0;
            }
            match answer {
                // `dms` 0.5 keeps no text for this media type: no rejection, in no stop rule
                Err(err) if err.is("dms.not_renderable") => {
                    self.r.not_renderable += 1;
                    return self.finish(e, "none:not_renderable");
                }
                // `md` is not declared derived on the frozen attachment, or the account lacks `derive`:
                // the text stays open; three in a row show that every further call would fail as well
                Err(err) if err.is("object.frozen") => {
                    self.log("WARN", "text_open", e, Some(&err));
                    self.r.frozen += 1;
                    self.finish(e, OBJECT_FROZEN)?;
                    self.frozen_row += 1;
                    if self.frozen_row >= FROZEN_IN_A_ROW {
                        return Err(Stop::Fail(Fail::new("texts.frozen_not_derivable")));
                    }
                    return Ok(());
                }
                Ok(reply) => {
                    // from `dms` 0.7 on also a document the account cannot read: no end, a rejected text
                    if reply.body.get("done").and_then(Value::as_str) == Some("document_gone") {
                        self.log("WARN", "text_rejected", e, Some(&ApiError::local(DOCUMENT_GONE)));
                        self.finish(e, &format!("skipped:{DOCUMENT_GONE}"))?;
                        bump(&mut self.r.rejected, DOCUMENT_GONE);
                        self.present_row = 0;
                        self.denied_row = 0;
                        self.rejected_row += 1;
                        if self.rejected_row >= 10 {
                            return Err(Stop::Fail(Fail::new("apply.rejected_in_a_row").at("text")));
                        }
                        return Ok(());
                    }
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
                        self.finish(e, "skipped:locked")?;
                        self.locked_row += 1;
                        if self.locked_row >= LOCKED_IN_A_ROW {
                            return Err(Stop::Fail(Fail::new("apply.locked_in_a_row")));
                        }
                        return Ok(());
                    }
                    self.env.clock.sleep(Duration::from_secs(20));
                }
                Err(err) if err.is("version.changed") => {
                    conflicts += 1;
                    // the document changed: read it again before anything is sent again
                    match self.recheck(e, doc)? {
                        Some("present") => {
                            self.r.present += 1;
                            return self.finish(e, "present");
                        }
                        Some("skipped:changed") => {
                            self.r.changed += 1;
                            return self.finish(e, "skipped:changed");
                        }
                        Some(r) => {
                            self.r.conflict += 1;
                            return self.finish(e, r);
                        }
                        None if conflicts >= 2 => {
                            self.r.conflict += 1;
                            return self.finish(e, "skipped:conflict");
                        }
                        None => {}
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
                        self.locked_row = 0;
                        self.open_row += 1;
                        if self.open_row >= OPEN_IN_A_ROW {
                            return Err(Stop::Fail(Fail::new("apply.open_in_a_row")));
                        }
                        return Ok(());
                    }
                    self.log("WARN", "text_rejected", e, Some(&err));
                    let code = err.code();
                    self.finish(e, &format!("skipped:{code}"))?;
                    e.error_id = Some(code.clone());
                    e.http_status = err.status;
                    e.detail = Some(err.detail().to_string());
                    self.save(e)?;
                    bump(&mut self.r.rejected, &code);
                    self.rejected_row += 1;
                    if err.denied() {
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

/// The key table as the report names it: SHA-256 and lines, or null.
fn keys_json(keys: Option<&Keys>) -> Value {
    keys.map(|k| json!({"sha256": k.sha256, "rows": k.lines})).unwrap_or(Value::Null)
}

/// The report preconditions of `apply`: the newest simulate report of this configuration with the
/// same `--only`, young enough and without errors, made with the same key table against the same
/// kernel, `dms` version and render form. Returns the report and its time.
fn check_report(env: &Env, local: &Local, remote: &Remote, salt: &[u8], keys: Option<&Keys>, form: Form) -> Result<(Value, DateTime<Utc>), Fail> {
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
    if rep.get("keys").unwrap_or(&Value::Null) != &keys_json(keys) {
        return Err(Fail::new("apply.no_report").at("--keys"));
    }
    if rep.get("render_form").and_then(Value::as_str) != Some(form.label()) {
        return Err(Fail::new("apply.no_report").at("render_form"));
    }
    let dms_now = remote.modules.get("dms").map(String::as_str);
    if rep.pointer("/kernel/version").and_then(Value::as_str) != Some(remote.found.kernel.version.as_str())
        || rep.pointer("/modules/dms").and_then(Value::as_str) != dms_now
    {
        return Err(Fail::new("apply.no_report").at("kernel"));
    }
    Ok((rep, rep_at))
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

/// The plan: walk, pair, decide; nothing is written to the target.
#[allow(clippy::too_many_arguments)]
fn plan(
    env: &Env,
    api: &dyn Api,
    state: &State,
    c: &Classified,
    remote: &Remote,
    tc: &AttachmentTexts,
    retry_rejected: bool,
    pending: Option<&HashSet<String>>,
    t: &mut Tally,
    errors: &mut Vec<Value>,
) -> Result<Vec<Work>, Fail> {
    let progress = Progress::new();
    let mut work = Vec::new();
    // target mails whose attachments gave at least one usable pairing; a later mail directory of
    // the same target mail is skipped only then
    let mut done_targets: HashSet<String> = HashSet::new();
    // documents decided with a usable response (also when visited again)
    let mut decided: HashSet<String> = HashSet::new();
    // documents listed as left out (once each, also when visited again)
    let mut listed_left_out: HashSet<String> = HashSet::new();
    for it in &c.items {
        if pending.is_some_and(|p| !p.contains(&it.path_hash)) {
            continue;
        }
        progress.tick(
            &env.log,
            env.clock.now(),
            "texts",
            &format!("mails={} paired={} planned={}", t.mails, t.paired, work.len()),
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
        let target = target_mail(state, c, remote, it)?;
        if let Some((id, _)) = &target
            && done_targets.contains(id)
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
        let mut locals: Vec<(&LocalFile, u64, String, Result<Taken, &'static str>)> = Vec::new();
        for f in &listed.files {
            t.checked += 1;
            let Some((size, sha)) = hash_cached(env, state, &f.path, &mut t.hashing)? else {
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
                    let r = evaluate(p, tc, &f.name);
                    match &r {
                        Ok(x) => {
                            t.usable += 1;
                            t.usable_plain += u64::from(x.plain);
                        }
                        Err(reason) => bump(&mut t.unusable, reason),
                    }
                    r
                }
            };
            locals.push((f, size, sha, resp));
        }
        // target side
        let docs = match read_target(api, &mail_id)? {
            TargetRead::Docs { docs, missing, malformed } => {
                t.target_missing += missing;
                t.target_malformed += malformed;
                docs
            }
            TargetRead::Unreadable => {
                t.target_unreadable += 1;
                continue;
            }
            TargetRead::Malformed => {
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
        let mut usable_pairing = false;
        for doc in &docs {
            let Some(sha) = &doc.sha else {
                t.target_unhashed += 1;
                continue;
            };
            let Some(cands) = by_sha.get(sha.as_str()) else {
                t.unpaired_target += 1;
                continue;
            };
            if decided.contains(&doc.id) {
                continue;
            }
            t.paired += 1;
            // equal bytes: the first candidate with a usable response, else the first
            let pick = cands.iter().copied().find(|&i| locals[i].3.is_ok()).unwrap_or(cands[0]);
            let (f, size, _, resp) = &locals[pick];
            t.by_ext.entry(f.ext.clone()).or_default().paired += 1;
            if resp.is_ok() {
                usable_pairing = true;
                decided.insert(doc.id.clone());
            }
            if doc.has_md {
                t.already_text += 1;
                continue;
            }
            let taken = match resp {
                Ok(x) => x,
                Err(reason) => {
                    bump(&mut t.no_text, reason);
                    // left out although the document has no text: never silent
                    if *reason == "too_large" && listed_left_out.insert(doc.id.clone()) {
                        t.too_large_list.push(json!({"mail": it.path_hash, "sha256": sha}));
                        t.pending.push(json!({"kind": "text_too_large", "mail": it.path_hash, "sha256": sha}));
                    }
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
                // stored, present, done, or no text for the media type: never sent again
                Some("ok" | "present" | "done" | "none:not_renderable") => {
                    t.known += 1;
                    continue;
                }
                Some(r) if text_rejected(r) && !retry_rejected => {
                    t.pending
                        .push(json!({"kind": "text_rejected", "mail": it.path_hash, "sha256": sha, "error_id": r}));
                    t.rejected_before += 1;
                    continue;
                }
                _ => {}
            }
            t.would_write += 1;
            t.would_write_plain += u64::from(taken.plain);
            t.bytes_md += taken.md.len() as u64;
            t.by_ext.entry(f.ext.clone()).or_default().would_write += 1;
            work.push(Work {
                doc: doc.clone(),
                file: (*f).clone(),
                size: *size,
                sha: sha.clone(),
                stage: stage.to_string(),
                key,
                existing,
            });
        }
        if usable_pairing {
            done_targets.insert(mail_id);
        }
    }
    Ok(work)
}

pub(super) fn run(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote, opts: &TextsOpts, apply: bool) -> Result<i32, Fail> {
    // read before any request: a malformed list stops at once
    let pending = match &opts.pending {
        Some(p) => Some(super::load_pending(p, super::PENDING_TEXTS)?),
        None => None,
    };
    let tc = local.cfg.texts.as_ref().ok_or_else(|| Fail::new("config.invalid").at("texts.attachments"))?;
    if !remote.found.has("dms", &["render"]) {
        return Err(Fail::new("target.module_missing").at("dms"));
    }
    let form = render::form_of(&remote.found).ok_or_else(|| Fail::new("texts.render_contract_unknown"))?;
    if apply && !local.state_dir.join("state.sqlite").exists() {
        return Err(Fail::new("apply.no_report"));
    }
    let state = open_state(env, local)?;
    let keys = load_keys(local)?;
    let report_ref = if apply {
        Some(check_report(env, local, remote, &state.salt, keys.as_ref(), form)?)
    } else {
        None
    };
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
    // a pending list: only its mails, and rejected texts among them are sent again
    let retry_rejected = opts.retry_rejected || pending.is_some();
    let work = plan(env, &api, &state, &c, remote, tc, retry_rejected, pending.as_ref(), &mut t, &mut errors)?;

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
        open_row: 0,
        locked_row: 0,
        frozen_row: 0,
        r: Results::default(),
    };
    let mut stopped: Option<Stop> = None;
    let mut drift = Value::Null;
    if let Some((rep, rep_at)) = &report_ref {
        if !errors.is_empty() {
            return Err(Fail::new("apply.report_errors").at("attachments"));
        }
        // drift: texts planned now plus texts finished since the report, against the report
        let n = |k: &str| rep.pointer(&format!("/texts/{k}")).and_then(Value::as_u64).unwrap_or(0);
        let mut expected = n("would_write");
        if opts.retry_rejected {
            expected += n("rejected_before");
        }
        let since = rfc3339(*rep_at);
        let finished = state.texts_done_since(KEY_PREFIX, &since)?;
        // planned again although finished since the report (a rejected text sent again): once
        let again = work
            .iter()
            .filter(|x| x.existing.as_ref().is_some_and(|e| e.stage == "text" && e.updated_at >= since))
            .count() as u64;
        let actual = work.len() as u64 + finished - again.min(finished);
        let allowed = if expected == 0 {
            0
        } else {
            (expected * local.cfg.limits.drift_percent).div_ceil(100)
        };
        drift = json!({"would_write_report": expected, "would_write_now": work.len(), "finished_since_report": finished});
        // a run over a pending list works on a chosen part only
        if pending.is_none() && actual.abs_diff(expected) > allowed {
            return Err(Fail::new("apply.drift"));
        }
        for x in &work {
            // read again: the response may have changed since the plan
            let md = match evaluate(x.file.response.as_deref().unwrap_or(Path::new("")), tc, &x.file.name) {
                Ok(x) => x.md,
                Err(_) => {
                    w.r.response_changed += 1;
                    continue;
                }
            };
            let mut e = x.existing.clone().unwrap_or_else(|| Entry {
                key: x.key.clone(),
                ..Default::default()
            });
            e.path = x.file.path.to_string_lossy().into_owned();
            e.path_hash = path_hash(&state.salt, &x.file.path);
            e.size = x.size;
            e.sha256 = x.sha.clone();
            e.object_id = Some(x.doc.id.clone());
            if let Err(s) = w.write(&mut e, &x.doc, &x.stage, &md) {
                stopped = Some(s);
                break;
            }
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
        "kernel": kernel_json(&remote.found, &remote.upload, Some(form)),
        "modules": remote.modules,
        "render_form": form.label(),
        "target": {"tenant": local.cfg.target.tenant},
        "errors": errors,
        "prediction": if keys.is_some() { "keys" } else { "none" },
        "keys": keys_json(keys.as_ref()),
        "mails": {
            "walked": t.mails, "skipped": t.mails_skipped, "identical": t.identical,
            "matched_state": t.matched_state, "matched_key": t.matched_key, "unmatched": t.unmatched,
            "same_target": t.same_target, "target_unreadable": t.target_unreadable,
            "no_attachment_dir": t.no_attachment_dir, "attachment_dir_unreadable": t.dir_unreadable,
        },
        "attachments": {
            "local": t.local, "of_unmatched_mails": t.of_unmatched, "checked": t.checked, "unreadable": t.unreadable,
            "with_response": t.with_response, "no_response": t.no_response, "usable": t.usable, "usable_plain": t.usable_plain, "unusable": t.unusable,
            "ignored": ignored, "other_entries": t.other_entries,
        },
        "target_attachments": {"read": t.target_docs, "missing": t.target_missing, "malformed": t.target_malformed, "unhashed": t.target_unhashed},
        "pairing": {"paired": t.paired, "unpaired_local": t.unpaired_local, "unpaired_target": t.unpaired_target},
        "texts": {
            "already_text": t.already_text, "no_text": t.no_text, "stage_unsupported": t.stage_unsupported,
            "known": t.known, "rejected_before": t.rejected_before, "would_write": t.would_write, "would_write_plain": t.would_write_plain, "bytes_md": t.bytes_md,
        },
        "by_extension": by_ext,
        "hashing": {
            "originals": {"read": c.hashing.read, "cached": c.hashing.cached},
            "attachments": {"read": t.hashing.read, "cached": t.hashing.cached},
        },
        "results": null,
        "not_imported": {"texts_too_large": {
            "count": t.too_large_list.len(), "limit": tc.max_response_bytes, "entries": &t.too_large_list,
        }},
    });
    if apply {
        let r = &w.r;
        report["results"] = json!({
            "ok": r.ok, "present": r.present, "done": r.done, "not_renderable": r.not_renderable, "frozen": r.frozen,
            "locked": r.locked, "conflict": r.conflict,
            "changed": r.changed, "response_changed": r.response_changed,
            "rejected": r.rejected, "open": r.open, "sent": r.sent, "bytes_sent": r.bytes_sent,
            "retry_rejected": opts.retry_rejected, "drift": drift, "stopped": stopped_code,
        });
    }
    let n_errors = report["errors"].as_array().map(Vec::len).unwrap_or(0);
    // texts left out are never silent: a warning per attachment, and the exit code 1
    let left_out = super::warn_not_imported(env, "skipped.text_too_large", &report["not_imported"]["texts_too_large"]);
    if !apply {
        report["pending"] = super::pending_counts(&t.pending);
        crate::report::write_lines(&local.report_dir, "mail-texts-pending", env.clock.now(), &t.pending)?;
    }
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
        return Ok(if bad > 0 || left_out > 0 { 1 } else { 0 });
    }
    Ok(if n_errors > 0 || left_out > 0 { 1 } else { 0 })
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
            filename_pointer: None,
            tool: "converter".into(),
            tool_version: None,
            ignore_suffixes: vec!["-import.md".into(), ".error.md".into()],
            stages: BTreeMap::new(),
            max_response_bytes: 4096,
            plain_markdown: false,
        }
    }

    #[test]
    fn responses() {
        let c = tc();
        let n = b"a.pdf";
        let ok = json!({"document": {"md_content": "# Title\n\nText", "filename": "A.PDF"}, "status": "success", "errors": []});
        assert_eq!(evaluate_json(&ok, &c, n).unwrap(), "# Title\n\nText");
        let mut v = ok.clone();
        v["status"] = json!("failure");
        assert_eq!(evaluate_json(&v, &c, n), Err("status"));
        let mut v = ok.clone();
        v["errors"] = json!([{"x": 1}]);
        assert_eq!(evaluate_json(&v, &c, n), Err("errors"));
        let mut v = ok.clone();
        v["document"]["md_content"] = json!("  ");
        assert_eq!(evaluate_json(&v, &c, n), Err("empty"));
        let mut v = ok.clone();
        v["document"]["md_content"] = json!("a ![x](data:image/png;base64,AA)");
        assert_eq!(evaluate_json(&v, &c, n), Err("data_image"));
        let mut v = ok.clone();
        v["document"]["md_content"] = json!("a ![x](pic.png)");
        assert_eq!(evaluate_json(&v, &c, n), Err("image_ref"));
        // the file name the response names must be the attachment's (case ignored)
        let c = AttachmentTexts {
            filename_pointer: Some("/document/filename".into()),
            ..tc()
        };
        assert!(evaluate_json(&ok, &c, n).is_ok());
        assert_eq!(evaluate_json(&ok, &c, b"b.pdf"), Err("name_mismatch"));
        let mut v = ok.clone();
        v["document"]["filename"] = json!("/tmp/upload/a.pdf");
        assert!(evaluate_json(&v, &c, n).is_ok());
        v["document"]["filename"] = json!("");
        assert!(evaluate_json(&v, &c, n).is_ok(), "an empty name is no claim");
    }

    fn bytes(tc: &AttachmentTexts, buf: &[u8]) -> Result<Taken, &'static str> {
        evaluate_bytes(buf, tc, b"a.pdf")
    }

    #[test]
    fn plain_markdown() {
        let on = AttachmentTexts {
            plain_markdown: true,
            filename_pointer: Some("/document/filename".into()),
            ..tc()
        };
        let off = tc();
        let md = b"# Title\n\nText of the attachment.\n";
        // a plain Markdown file: taken as a whole when switched on; the pointers do not apply
        assert_eq!(
            bytes(&on, md),
            Ok(Taken {
                md: String::from_utf8(md.to_vec()).unwrap(),
                plain: true
            })
        );
        assert_eq!(bytes(&off, md), Err("not_json"));
        // not UTF-8
        assert_eq!(bytes(&on, b"# Title\n\xff\xfe text"), Err("not_utf8"));
        assert_eq!(bytes(&off, b"# Title\n\xff\xfe text"), Err("not_json"));
        // empty, or nothing but blanks and markup
        assert_eq!(bytes(&on, b""), Err("empty"));
        assert_eq!(bytes(&on, b"  \n\t\n"), Err("empty"));
        // the Markdown checks apply to plain files too
        assert_eq!(bytes(&on, b"a ![x](pic.png)"), Err("image_ref"));
        assert_eq!(bytes(&on, b"a ![x](data:image/png;base64,AA)"), Err("data_image"));
        // valid JSON that is no object is evaluated as JSON either way, never as plain Markdown
        for j in [b"42".as_slice(), b"null", b"true", b"[1, 2]", b"\"# text\""] {
            assert_eq!(bytes(&on, j), Err("status"), "{}", String::from_utf8_lossy(j));
            assert_eq!(bytes(&off, j), Err("status"));
        }
        // an empty or white-space-only file: not_json without the option, empty with it
        for e in [b"".as_slice(), b" \n\t "] {
            assert_eq!(bytes(&off, e), Err("not_json"));
            assert_eq!(bytes(&on, e), Err("empty"));
        }
        // a JSON response is still read as JSON when switched on
        let resp = json!({"document": {"md_content": "# From JSON", "filename": "a.pdf"}, "status": "success", "errors": []});
        let buf = serde_json::to_vec(&resp).unwrap();
        assert_eq!(
            bytes(&on, &buf),
            Ok(Taken {
                md: "# From JSON".into(),
                plain: false
            })
        );
        assert_eq!(bytes(&off, &buf).map(|t| t.plain), Ok(false));
        // a byte order mark is dropped when switched on: JSON stays JSON, Markdown is taken without it
        let bom = |b: &[u8]| [b"\xEF\xBB\xBF".as_slice(), b].concat();
        assert_eq!(bytes(&on, &bom(&buf)).map(|t| t.plain), Ok(false));
        assert_eq!(bytes(&off, &bom(&buf)), Err("not_json"), "unchanged without the option");
        assert_eq!(bytes(&on, &bom(b"# Title\n\nText")).map(|t| t.md), Ok("# Title\n\nText".to_string()));
        assert_eq!(bytes(&on, &bom(b"")), Err("empty"));
        // a truncated or garbled JSON object is never plain Markdown
        assert_eq!(bytes(&on, &buf[..buf.len() - 5]), Err("not_json"));
        assert_eq!(bytes(&on, &bom(b"  \n{\"document\": {\"md_content\": \"x")), Err("not_json"));
        // line ends are kept as they are
        let crlf = b"# Title\r\n\r\nLine one\r\nLine two\r\n";
        assert_eq!(bytes(&on, crlf).map(|t| t.md.into_bytes()), Ok(crlf.to_vec()));
        let mut v = resp.clone();
        v["status"] = json!("failure");
        assert_eq!(bytes(&on, &serde_json::to_vec(&v).unwrap()), Err("status"));
        v = resp.clone();
        v["document"]["filename"] = json!("b.pdf");
        assert_eq!(bytes(&on, &serde_json::to_vec(&v).unwrap()), Err("name_mismatch"));
    }

    #[test]
    fn plain_markdown_size_limit() {
        let d = tempfile::tempdir().unwrap();
        let on = AttachmentTexts {
            plain_markdown: true,
            max_response_bytes: 16,
            ..tc()
        };
        let p = d.path().join("a.pdf.md");
        std::fs::write(&p, b"# Short text").unwrap();
        assert_eq!(evaluate(&p, &on, b"a.pdf").map(|t| t.md), Ok("# Short text".to_string()));
        std::fs::write(&p, b"# A text longer than the bound").unwrap();
        assert_eq!(evaluate(&p, &on, b"a.pdf"), Err("too_large"));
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
        let names: Vec<String> = l.files.iter().map(|f| String::from_utf8_lossy(&f.name).into_owned()).collect();
        assert_eq!(names, vec!["a.pdf", "b.jpg", "c", "notes.md"]);
        assert!(l.files[0].response.is_some() && l.files[1].response.is_none());
        assert_eq!(l.ignored, vec![1, 1]);
        assert_eq!(l.other, 1);
        assert_eq!(l.files.iter().map(|f| f.ext.as_str()).collect::<Vec<_>>(), vec!["pdf", "jpg", "(none)", "md"]);
        assert!(matches!(list_dir(&p.join("absent"), &tc()), DirState::Absent));
    }

    #[test]
    fn hashes_and_types() {
        let h = "AB".repeat(32);
        assert_eq!(norm_hash(&format!("sha256:{h}")), Some("ab".repeat(32)));
        assert_eq!(norm_hash("sha256:abc"), None);
        assert_eq!(ext_of(b".hidden"), "(none)");
        assert_eq!(ext_of(b"x.tar.GZ"), "gz");
        assert_eq!(ext_of(b"x.a b"), "(other)");
        // a dot inside a name gives no part of the name to a report
        assert_eq!(ext_of(b"a.Meier"), "(other)");
        assert_eq!(ext_of(b"invoice.12345"), "(other)");
        assert_eq!(ext_of(b"Scan.PDF"), "pdf");
    }

    #[test]
    fn documents_of_odd_form() {
        let ok = json!({"id": "d", "parts": [{"attributes": {"contentHash": format!("sha256:{}", "a".repeat(64))}}],
                        "texts": [{"type": "dms:md"}], "content": {"mediaType": "application/pdf"}});
        let d = parse_doc(&ok).unwrap();
        assert!(d.has_md && d.sha.is_some());
        assert!(parse_doc(&json!({"id": "d", "texts": []})).is_none());
        assert!(parse_doc(&json!({"parts": [], "texts": []})).is_none());
    }
}
