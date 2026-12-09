//! `import.yaml`: reading and checking the configuration.
//!
//! Keys are fixed and English; an unknown key is an error. Every error names the key path, never
//! a value. A leading `~` in a path stands for the home directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};
use serde_yaml_ng::{Mapping, Value};
use sha2::{Digest, Sha256};

use crate::errors::Fail;

/// Default for `texts.max_bytes`.
pub const TEXT_MAX_DEFAULT: u64 = 4 * 1024 * 1024;
/// Upper bound for `texts.max_bytes` (what module code may read or pass).
pub const TEXT_MAX_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Target {
    pub server: String,
    pub tenant: String,
    pub token_file: PathBuf,
    pub source: String,
    pub source_room: Option<String>,
    pub ticket_param: Option<String>,
    /// Extra trusted root certificates (PEM) besides the built-in web roots.
    pub ca_file: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct SourceCfg {
    pub dirs: Vec<PathBuf>,
    /// Lower-case extension without dot → media type.
    pub extensions: BTreeMap<String, String>,
    pub exclude_dirs: Vec<String>,
}

/// JSON pointers (RFC 6901) into the sidecar JSON of a text.
#[derive(Clone, Debug)]
pub struct Fields {
    pub schema: Option<String>,
    pub sha256: String,
    pub bytes: String,
    pub tool_version: String,
    pub backend: Option<String>,
    pub data_image: Option<String>,
    pub text_loss: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TextSource {
    pub dir: PathBuf,
    pub form: String,
    pub stage: String,
    pub tool: String,
    pub schema_version: Option<Json>,
    /// End of a sidecar's file name; the Markdown file is the rest of the name plus `.md`.
    pub sidecar_suffix: String,
    pub fields: Fields,
}

#[derive(Clone, Debug)]
pub struct Texts {
    pub max_bytes: u64,
    pub sources: Vec<TextSource>,
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_files: u64,
    pub max_bytes: u64,
    pub max_open_uploads: u64,
    /// On the ticket path: the own bound on the bytes of unconsumed tickets.
    pub max_staged_bytes: u64,
    pub report_max_age_h: u64,
    pub drift_percent: u64,
}

/// A checked scan configuration with defaults resolved.
#[derive(Clone, Debug)]
pub struct ScanConfig {
    pub target: Target,
    pub source: SourceCfg,
    pub texts: Texts,
    pub state_dir: PathBuf,
    pub report_dir: PathBuf,
    pub limits: Limits,
}

fn invalid(path: &str) -> Fail {
    Fail::new("config.invalid").at(path)
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

/// A mapping with its key path.
struct Node<'a> {
    map: &'a Mapping,
    path: String,
}

impl<'a> Node<'a> {
    fn of(v: &'a Value, path: &str) -> Result<Self, Fail> {
        match v {
            Value::Mapping(m) => Ok(Node {
                map: m,
                path: path.to_string(),
            }),
            _ => Err(invalid(if path.is_empty() { "(root)" } else { path })),
        }
    }

    fn allow(&self, keys: &[&str]) -> Result<(), Fail> {
        for k in self.map.keys() {
            match k.as_str() {
                Some(s) if keys.contains(&s) => {}
                Some(s) => return Err(invalid(&join(&self.path, s))),
                None => return Err(invalid(&join(&self.path, "(non-string key)"))),
            }
        }
        Ok(())
    }

    fn key(&self, k: &str) -> String {
        join(&self.path, k)
    }

    fn get(&self, k: &str) -> Option<&'a Value> {
        match self.map.get(k) {
            None | Some(Value::Null) => None,
            Some(v) => Some(v),
        }
    }

    fn req(&self, k: &str) -> Result<&'a Value, Fail> {
        self.get(k).ok_or_else(|| invalid(&self.key(k)))
    }

    fn str_req(&self, k: &str) -> Result<String, Fail> {
        match self.req(k)? {
            Value::String(s) if !s.is_empty() => Ok(s.clone()),
            _ => Err(invalid(&self.key(k))),
        }
    }

    fn str_opt(&self, k: &str) -> Result<Option<String>, Fail> {
        match self.get(k) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
            Some(_) => Err(invalid(&self.key(k))),
        }
    }

    fn u64_opt(&self, k: &str) -> Result<Option<u64>, Fail> {
        match self.get(k) {
            None => Ok(None),
            Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| invalid(&self.key(k))),
            Some(_) => Err(invalid(&self.key(k))),
        }
    }

    fn node(&self, k: &str) -> Result<Option<Node<'a>>, Fail> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => Node::of(v, &self.key(k)).map(Some),
        }
    }
}

/// `~` or `~/…` at the start → home directory.
pub fn expand(p: &str, home: &Path) -> PathBuf {
    if p == "~" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// Object ids are UUIDs (8-4-4-4-12 hexadecimal digits).
pub fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    parts.len() == 5 && parts.iter().zip(lens).all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_pointer(s: &str) -> bool {
    s.is_empty() || s.starts_with('/')
}

fn check_server(s: &str) -> bool {
    let rest = if let Some(r) = s.strip_prefix("http://") {
        r
    } else if let Some(r) = s.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    !rest.is_empty() && !rest.contains(['/', '?', '#', '@', ' '])
}

/// Reads and checks a scan configuration.
pub fn load_scan(file: &Path, home: &Path) -> Result<ScanConfig, Fail> {
    let text = std::fs::read_to_string(file).map_err(|_| invalid("(file)"))?;
    parse_scan(&text, home)
}

/// Checks a scan configuration given as YAML text.
pub fn parse_scan(text: &str, home: &Path) -> Result<ScanConfig, Fail> {
    let v: Value = serde_yaml_ng::from_str(text).map_err(|_| invalid("(syntax)"))?;
    let root = Node::of(&v, "")?;
    root.allow(&["version", "kind", "target", "source", "texts", "state_dir", "report_dir", "limits"])?;
    match root.req("version")? {
        Value::Number(n) if n.as_u64() == Some(1) => {}
        _ => return Err(invalid("version")),
    }
    if root.str_req("kind")? != "scan" {
        return Err(invalid("kind"));
    }

    let t = root.node("target")?.ok_or_else(|| invalid("target"))?;
    t.allow(&["server", "tenant", "token_file", "source", "source_room", "ticket_param", "ca_file"])?;
    let (server, tenant, token_file, ticket_param, ca_file) = target_common(&t, home, &["mediaType", "filename", "source"])?;
    let source = t.str_req("source")?;
    if !is_uuid(&source) {
        return Err(invalid("target.source"));
    }
    let source_room = t.str_opt("source_room")?;
    if source_room.as_deref().is_some_and(|r| !is_uuid(r)) {
        return Err(invalid("target.source_room"));
    }

    let s = root.node("source")?.ok_or_else(|| invalid("source"))?;
    s.allow(&["dirs", "extensions", "exclude_dirs"])?;
    let dirs = match s.req("dirs")? {
        Value::Sequence(seq) if !seq.is_empty() => {
            let mut out = Vec::new();
            for (i, d) in seq.iter().enumerate() {
                let key = format!("source.dirs[{i}]");
                let p = d.as_str().filter(|x| !x.is_empty()).ok_or_else(|| invalid(&key))?;
                let p = expand(p, home);
                if !p.is_absolute() {
                    return Err(invalid(&key));
                }
                out.push(p);
            }
            out
        }
        _ => return Err(invalid("source.dirs")),
    };
    let mut extensions = BTreeMap::new();
    match s.node("extensions")? {
        None => {
            extensions.insert("pdf".to_string(), "application/pdf".to_string());
        }
        Some(n) => {
            for (k, val) in n.map {
                let k = k.as_str().ok_or_else(|| invalid("source.extensions"))?;
                let key = format!("source.extensions.{k}");
                if k.is_empty() || k.contains(['.', '/']) {
                    return Err(invalid(&key));
                }
                let mt = val.as_str().filter(|m| m.contains('/')).ok_or_else(|| invalid(&key))?;
                extensions.insert(k.to_lowercase(), mt.to_string());
            }
            if extensions.is_empty() {
                return Err(invalid("source.extensions"));
            }
        }
    }
    let mut exclude_dirs = Vec::new();
    if let Some(v) = s.get("exclude_dirs") {
        let seq = v.as_sequence().ok_or_else(|| invalid("source.exclude_dirs"))?;
        for (i, e) in seq.iter().enumerate() {
            // a name, or a relative path of names: no leading or trailing `/`, no empty, `.` or `..`
            // segment (such an entry could never match)
            let e = e
                .as_str()
                .filter(|x| x.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != ".."))
                .ok_or_else(|| invalid(&format!("source.exclude_dirs[{i}]")))?;
            exclude_dirs.push(e.to_string());
        }
    }

    let mut texts = Texts {
        max_bytes: TEXT_MAX_DEFAULT,
        sources: Vec::new(),
    };
    if let Some(tx) = root.node("texts")? {
        tx.allow(&["max_bytes", "sources"])?;
        if let Some(m) = tx.u64_opt("max_bytes")? {
            if m == 0 || m > TEXT_MAX_LIMIT {
                return Err(invalid("texts.max_bytes"));
            }
            texts.max_bytes = m;
        }
        if let Some(v) = tx.get("sources") {
            let seq = v.as_sequence().ok_or_else(|| invalid("texts.sources"))?;
            for (i, e) in seq.iter().enumerate() {
                let n = Node::of(e, &format!("texts.sources[{i}]"))?;
                texts.sources.push(text_source(&n, home)?);
            }
        }
    }

    let (state_dir, report_dir) = out_dirs(&root, home, &tenant)?;

    let mut limits = Limits {
        max_files: 0,
        max_bytes: 0,
        max_open_uploads: 80,
        max_staged_bytes: STAGED_DEFAULT,
        report_max_age_h: 12,
        drift_percent: 5,
    };
    if let Some(l) = root.node("limits")? {
        l.allow(&[
            "max_files",
            "max_bytes",
            "max_open_uploads",
            "max_staged_bytes",
            "report_max_age_h",
            "drift_percent",
        ])?;
        limits.max_staged_bytes = staged_bytes(&l)?;
        if let Some(x) = l.u64_opt("max_files")? {
            limits.max_files = x;
        }
        if let Some(x) = l.u64_opt("max_bytes")? {
            limits.max_bytes = x;
        }
        if let Some(x) = l.u64_opt("max_open_uploads")? {
            if x == 0 || x > 95 {
                return Err(invalid("limits.max_open_uploads"));
            }
            limits.max_open_uploads = x;
        }
        if let Some(x) = l.u64_opt("report_max_age_h")? {
            if x == 0 {
                return Err(invalid("limits.report_max_age_h"));
            }
            limits.report_max_age_h = x;
        }
        if let Some(x) = l.u64_opt("drift_percent")? {
            if x > 100 {
                return Err(invalid("limits.drift_percent"));
            }
            limits.drift_percent = x;
        }
    }

    Ok(ScanConfig {
        target: Target {
            server,
            tenant,
            token_file,
            source,
            source_room,
            ticket_param,
            ca_file,
        },
        source: SourceCfg {
            dirs,
            extensions,
            exclude_dirs,
        },
        texts,
        state_dir,
        report_dir,
        limits,
    })
}

/// `target.server`, `target.tenant`, `target.token_file` and `target.ticket_param`; `taken` are the
/// fields the import request already uses (not allowed as the ticket parameter).
#[allow(clippy::type_complexity)]
fn target_common(t: &Node<'_>, home: &Path, taken: &[&str]) -> Result<(String, String, PathBuf, Option<String>, Option<PathBuf>), Fail> {
    let server = t.str_req("server")?;
    if !check_server(&server) {
        return Err(invalid("target.server"));
    }
    let server = server.trim_end_matches('/').to_string();
    let tenant = t.str_req("tenant")?;
    if tenant.contains('/') || tenant.starts_with('.') {
        return Err(invalid("target.tenant"));
    }
    let token_file = expand(&t.str_req("token_file")?, home);
    let ticket_param = t.str_opt("ticket_param")?;
    // a plain field name, and none the import request already uses
    if ticket_param.as_deref().is_some_and(|p| {
        !p.starts_with(|c: char| c.is_ascii_alphabetic()) || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || p.len() > 64 || taken.contains(&p)
    }) {
        return Err(invalid("target.ticket_param"));
    }
    let ca_file = t.str_opt("ca_file")?.map(|f| expand(&f, home));
    Ok((server, tenant, token_file, ticket_param, ca_file))
}

/// `state_dir` and `report_dir` with their defaults below `~/.local/share/i3cm-import/<tenant>`.
fn out_dirs(root: &Node<'_>, home: &Path, tenant: &str) -> Result<(PathBuf, PathBuf), Fail> {
    let default_base = home.join(".local/share/i3cm-import").join(tenant);
    let state_dir = match root.str_opt("state_dir")? {
        Some(p) => expand(&p, home),
        None => default_base.join("state"),
    };
    let report_dir = match root.str_opt("report_dir")? {
        Some(p) => expand(&p, home),
        None => default_base.join("reports"),
    };
    if !state_dir.is_absolute() {
        return Err(invalid("state_dir"));
    }
    if !report_dir.is_absolute() {
        return Err(invalid("report_dir"));
    }
    Ok((state_dir, report_dir))
}

fn text_source(n: &Node<'_>, home: &Path) -> Result<TextSource, Fail> {
    n.allow(&["dir", "form", "stage", "tool", "schema_version", "sidecar_suffix", "fields"])?;
    let dir = expand(&n.str_req("dir")?, home);
    if !dir.is_absolute() {
        return Err(invalid(&n.key("dir")));
    }
    let form = n.str_req("form")?;
    if form != "sidecar_json" {
        return Err(invalid(&n.key("form")));
    }
    let stage = n.str_req("stage")?;
    if stage != "docling" {
        return Err(invalid(&n.key("stage")));
    }
    let tool = n.str_req("tool")?;
    let schema_version = match n.get("schema_version") {
        None => None,
        Some(v) => Some(serde_json::to_value(v).map_err(|_| invalid(&n.key("schema_version")))?),
    };
    let sidecar_suffix = n.str_opt("sidecar_suffix")?.unwrap_or_else(|| ".json".to_string());
    if !sidecar_suffix.starts_with('.') || !sidecar_suffix.ends_with(".json") || sidecar_suffix.contains('/') || sidecar_suffix.chars().any(char::is_control) {
        return Err(invalid(&n.key("sidecar_suffix")));
    }
    let f = n.node("fields")?.ok_or_else(|| invalid(&n.key("fields")))?;
    f.allow(&["schema", "sha256", "bytes", "tool_version", "backend", "data_image", "text_loss"])?;
    let ptr_req = |k: &str| -> Result<String, Fail> {
        let p = f.str_req(k)?;
        if is_pointer(&p) { Ok(p) } else { Err(invalid(&f.key(k))) }
    };
    let ptr_opt = |k: &str| -> Result<Option<String>, Fail> {
        match f.str_opt(k)? {
            Some(p) if !is_pointer(&p) => Err(invalid(&f.key(k))),
            x => Ok(x),
        }
    };
    let fields = Fields {
        schema: ptr_opt("schema")?,
        sha256: ptr_req("sha256")?,
        bytes: ptr_req("bytes")?,
        tool_version: ptr_req("tool_version")?,
        backend: ptr_opt("backend")?,
        data_image: ptr_opt("data_image")?,
        text_loss: ptr_opt("text_loss")?,
    };
    if schema_version.is_some() && fields.schema.is_none() {
        return Err(invalid(&f.key("schema")));
    }
    Ok(TextSource {
        dir,
        form,
        stage,
        tool,
        schema_version,
        sidecar_suffix,
        fields,
    })
}

impl ScanConfig {
    /// The configuration as JSON with resolved defaults, without the run limits
    /// (`limits.max_files`, `limits.max_bytes`); keys are sorted.
    pub fn canonical(&self) -> Json {
        let t = &self.target;
        let sources: Vec<Json> = self
            .texts
            .sources
            .iter()
            .map(|s| {
                json!({
                    "dir": s.dir.to_string_lossy(), "form": s.form, "stage": s.stage, "tool": s.tool,
                    "schema_version": s.schema_version, "sidecar_suffix": s.sidecar_suffix,
                    "fields": {
                        "schema": s.fields.schema, "sha256": s.fields.sha256, "bytes": s.fields.bytes,
                        "tool_version": s.fields.tool_version, "backend": s.fields.backend,
                        "data_image": s.fields.data_image, "text_loss": s.fields.text_loss,
                    }
                })
            })
            .collect();
        json!({
            "version": 1,
            "kind": "scan",
            "target": {
                "server": t.server, "tenant": t.tenant, "token_file": t.token_file.to_string_lossy(),
                "source": t.source, "source_room": t.source_room, "ticket_param": t.ticket_param,
            },
            "source": {
                "dirs": self.source.dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect::<Vec<_>>(),
                "extensions": self.source.extensions,
                "exclude_dirs": self.source.exclude_dirs,
            },
            "texts": { "max_bytes": self.texts.max_bytes, "sources": sources },
            "state_dir": self.state_dir.to_string_lossy(),
            "report_dir": self.report_dir.to_string_lossy(),
            "limits": {
                "max_open_uploads": self.limits.max_open_uploads,
                "report_max_age_h": self.limits.report_max_age_h,
                "drift_percent": self.limits.drift_percent,
            },
        })
    }

    /// SHA-256 over [`ScanConfig::canonical`].
    pub fn sha256(&self) -> String {
        let s = serde_json::to_string(&self.canonical()).unwrap_or_default();
        hex(&Sha256::digest(s.as_bytes()))
    }
}

/// Default for `limits.max_original_bytes` and its upper bound (the largest original the `mail`
/// module reads).
pub const MAIL_ORIGINAL_LIMIT: u64 = 16 * 1024 * 1024;

/// Upper bound of `limits.max_large_original_bytes`: a large mail is cut in memory.
pub const LARGE_ORIGINAL_LIMIT: u64 = 1024 * 1024 * 1024;

/// One variant of the mail holding (a mirror root), in order of rank.
#[derive(Clone, Debug)]
pub struct Mirror {
    pub name: String,
    pub dir: PathBuf,
}

/// What to do with a mail the module refuses with `mail.no_date`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoDate {
    /// Reject it (the default).
    Skip,
    /// Try once more with the modification time of the original as `receivedAt`.
    Mtime,
}

impl NoDate {
    pub fn label(self) -> &'static str {
        match self {
            NoDate::Skip => "skip",
            NoDate::Mtime => "mtime",
        }
    }
}

#[derive(Clone, Debug)]
pub struct MailSource {
    pub mirrors: Vec<Mirror>,
    /// File name of the original in a mail directory.
    pub original: String,
    /// File name of the metadata in a mail directory.
    pub metadata: String,
    pub flags_pointer: String,
    pub received_at_pointers: Vec<String>,
    pub no_date: NoDate,
    /// The archive PDF beside the original, carried over after the import; `None`: step off.
    pub archive_pdf: Option<ArchivePdf>,
    /// Carry an archive PDF over also to a mail of the target whose original has other bytes
    /// (another variant of the same mail), without `sha256` (kernel 0.12 contract only).
    pub archive_accept_other_variant: bool,
}

/// The archive PDF of a mail directory and what the configuration says about how it was made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchivePdf {
    /// File name in a mail directory.
    pub file: String,
    pub tool: Option<String>,
    pub tool_version: Option<String>,
    pub pdf_a: Option<String>,
}

/// Default of `limits.max_staged_bytes` (4 GiB).
pub const STAGED_DEFAULT: u64 = 4 * 1024 * 1024 * 1024;
/// Upper bound of `limits.max_staged_bytes`: the kernel's default bound on unconsumed upload bytes
/// per account (8 GiB).
pub const STAGED_MAX: u64 = 8 * 1024 * 1024 * 1024;

/// `limits.max_staged_bytes`: at least 1, at most [`STAGED_MAX`].
fn staged_bytes(l: &Node<'_>) -> Result<u64, Fail> {
    match l.u64_opt("max_staged_bytes")? {
        None => Ok(STAGED_DEFAULT),
        Some(x) if (1..=STAGED_MAX).contains(&x) => Ok(x),
        Some(_) => Err(invalid("limits.max_staged_bytes")),
    }
}

/// Largest archive PDF the `mail` module stores.
pub const ARCHIVE_PDF_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default)]
pub struct Include {
    pub trash: bool,
    pub junk: bool,
    pub drafts: bool,
}

impl Include {
    /// Whether lines of this kind are imported.
    pub fn allows(&self, kind: &str) -> bool {
        match kind {
            "trash" => self.trash,
            "junk" => self.junk,
            "drafts" => self.drafts,
            _ => true,
        }
    }
}

/// One line of `map`: `<mirror>/<account>/<folder>`, each part a name or `*`.
#[derive(Clone, Debug)]
pub struct MapLine {
    /// Position in `map` (0-based); reports count lines from 1.
    pub index: usize,
    pub parts: [String; 3],
    pub mailbox: Option<String>,
    /// Target folder; `None`: the folder name of the source.
    pub folder: Option<String>,
    /// `normal`, `trash`, `junk` or `drafts`.
    pub kind: String,
    /// Reason of a `skip` line.
    pub skip: Option<String>,
}

impl MapLine {
    pub fn source(&self) -> String {
        self.parts.join("/")
    }
    pub fn stars(&self) -> usize {
        self.parts.iter().filter(|p| *p == "*").count()
    }
    pub fn matches(&self, mirror: &str, account: &str, folder: &str) -> bool {
        [mirror, account, folder].iter().zip(&self.parts).all(|(x, p)| p == "*" || p == x)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Approval {
    pub by: String,
    pub date: String,
    pub map_sha256: String,
    /// `approval.freeze_stock.by`: who decided that this account freezes the holding.
    pub freeze_by: String,
    /// `approval.freeze_stock.date`.
    pub freeze_date: String,
}

#[derive(Clone, Debug)]
pub struct MailLimits {
    pub max_mails: u64,
    pub max_bytes: u64,
    pub max_original_bytes: u64,
    /// Originals above `max_original_bytes` up to this size go as large mails (original, `stripped`
    /// copy and large parts); 0: off, larger originals are left out.
    pub max_large_original_bytes: u64,
    pub max_open_uploads: u64,
    /// On the ticket path: the own bound on the bytes of unconsumed tickets.
    pub max_staged_bytes: u64,
    /// Mails rejected with `mail.no_date` per run before the run stops (0: no bound).
    pub max_no_date: u64,
    pub report_max_age_h: u64,
    pub drift_percent: u64,
}

impl MailLimits {
    /// The largest original that is imported at all (as a whole or as a large mail).
    pub fn original_bound(&self) -> u64 {
        self.max_original_bytes.max(self.max_large_original_bytes)
    }
}

#[derive(Clone, Debug)]
pub struct MailTarget {
    pub server: String,
    pub tenant: String,
    pub token_file: PathBuf,
    pub ticket_param: Option<String>,
    /// Extra trusted root certificates (PEM) besides the built-in web roots.
    pub ca_file: Option<PathBuf>,
}

/// Default for `texts.attachments.max_response_bytes`.
pub const RESPONSE_MAX_DEFAULT: u64 = 4 * 1024 * 1024;

/// The stage families `dms:render` knows; `none` in `stages` switches a media type off.
pub const STAGE_NAMES: [&str; 5] = ["docling", "ocr", "convert", "text", "none"];

/// `texts.attachments` of a mail configuration: where the texts already made for the attachments
/// of a mail directory lie and how to read them (`mail texts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentTexts {
    /// Name of the directory inside a mail directory that holds the attachment files.
    pub dir: String,
    /// End of the name of a response file: `<attachment name><suffix>`.
    pub response_suffix: String,
    /// JSON pointers into a response file.
    pub md_pointer: String,
    pub status_pointer: Option<String>,
    /// The value at `status_pointer` that means success.
    pub ok_status: Option<String>,
    pub errors_pointer: Option<String>,
    /// JSON pointer to the file name the response was made for; when it names one, it must equal
    /// the attachment's name (case ignored).
    pub filename_pointer: Option<String>,
    /// `tool` and `toolVersion` of the render request.
    pub tool: String,
    pub tool_version: Option<String>,
    /// Ends of file names in the attachment directory that are neither attachments nor responses
    /// (other derived files); counted, never read.
    pub ignore_suffixes: Vec<String>,
    /// Media type (lower case, without parameters) → stage, added to or replacing the built-in
    /// table; `none` switches a media type off.
    pub stages: BTreeMap<String, String>,
    pub max_response_bytes: u64,
    /// A response file that is not a JSON object is taken as plain Markdown as a whole.
    pub plain_markdown: bool,
}

impl AttachmentTexts {
    /// The stage for a media type: the configured table first, then the built-in one (`docling` for
    /// PDF and the Office Open XML formats); `None`: no stage fits.
    pub fn stage_for(&self, media_type: &str) -> Option<&str> {
        const BUILT_IN: [&str; 4] = [
            "application/pdf",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ];
        let mt = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        match self.stages.get(&mt) {
            Some(s) if s == "none" => None,
            Some(s) => Some(s.as_str()),
            None if BUILT_IN.contains(&mt.as_str()) => Some("docling"),
            None => None,
        }
    }

    fn canonical(&self) -> Json {
        let mut v = json!({
            "dir": self.dir, "response_suffix": self.response_suffix, "md_pointer": self.md_pointer,
            "status_pointer": self.status_pointer, "ok_status": self.ok_status, "errors_pointer": self.errors_pointer,
            "filename_pointer": self.filename_pointer, "tool": self.tool, "tool_version": self.tool_version, "ignore_suffixes": self.ignore_suffixes,
            "stages": self.stages, "max_response_bytes": self.max_response_bytes,
        });
        // only when on, so that configurations without it keep their `config_sha256`
        if self.plain_markdown {
            v["plain_markdown"] = json!(true);
        }
        v
    }
}

/// A checked mail configuration with defaults resolved.
#[derive(Clone, Debug)]
pub struct MailConfig {
    pub target: MailTarget,
    pub source: MailSource,
    pub include: Include,
    pub map: Vec<MapLine>,
    pub approval: Approval,
    pub state_dir: PathBuf,
    pub report_dir: PathBuf,
    pub limits: MailLimits,
    /// `texts.attachments`, for `mail texts`.
    pub texts: Option<AttachmentTexts>,
}

/// Reads `texts.attachments`.
fn attachment_texts(n: &Node<'_>, original: &str, metadata: &str) -> Result<AttachmentTexts, Fail> {
    n.allow(&[
        "dir",
        "response_suffix",
        "md_pointer",
        "status_pointer",
        "ok_status",
        "errors_pointer",
        "filename_pointer",
        "tool",
        "tool_version",
        "ignore_suffixes",
        "stages",
        "max_response_bytes",
        "plain_markdown",
    ])?;
    let dir = n.str_opt("dir")?.unwrap_or_else(|| "attachments".to_string());
    if !plain_name(&dir) || dir == original || dir == metadata {
        return Err(invalid(&n.key("dir")));
    }
    let suffix_ok = |s: &str| !s.is_empty() && s.len() <= 64 && !s.contains('/') && !s.chars().any(char::is_control);
    let response_suffix = n.str_opt("response_suffix")?.unwrap_or_else(|| ".json".to_string());
    if !suffix_ok(&response_suffix) {
        return Err(invalid(&n.key("response_suffix")));
    }
    let ptr_opt = |k: &str| -> Result<Option<String>, Fail> {
        match n.str_opt(k)? {
            Some(p) if !is_pointer(&p) => Err(invalid(&n.key(k))),
            x => Ok(x),
        }
    };
    let md_pointer = ptr_opt("md_pointer")?.ok_or_else(|| invalid(&n.key("md_pointer")))?;
    let status_pointer = ptr_opt("status_pointer")?;
    let ok_status = n.str_opt("ok_status")?;
    if status_pointer.is_some() != ok_status.is_some() {
        return Err(invalid(&n.key(if status_pointer.is_some() { "ok_status" } else { "status_pointer" })));
    }
    let errors_pointer = ptr_opt("errors_pointer")?;
    let filename_pointer = ptr_opt("filename_pointer")?;
    let text_ok = |s: &str| s.len() <= 200 && !s.chars().any(char::is_control);
    let tool = n.str_req("tool")?;
    if !text_ok(&tool) {
        return Err(invalid(&n.key("tool")));
    }
    let tool_version = n.str_opt("tool_version")?;
    if tool_version.as_deref().is_some_and(|v| !text_ok(v)) {
        return Err(invalid(&n.key("tool_version")));
    }
    let mut ignore_suffixes = Vec::new();
    if let Some(v) = n.get("ignore_suffixes") {
        let seq = v.as_sequence().ok_or_else(|| invalid(&n.key("ignore_suffixes")))?;
        for (i, e) in seq.iter().enumerate() {
            let s = e
                .as_str()
                .filter(|s| suffix_ok(s) && *s != response_suffix)
                .ok_or_else(|| invalid(&format!("{}[{i}]", n.key("ignore_suffixes"))))?;
            ignore_suffixes.push(s.to_string());
        }
    }
    let mut stages = BTreeMap::new();
    if let Some(m) = n.node("stages")? {
        for (k, v) in m.map {
            let (Some(k), Some(v)) = (k.as_str(), v.as_str()) else {
                return Err(invalid(&m.key("(entry)")));
            };
            let mt = k.trim().to_ascii_lowercase();
            let valid_mt = mt.split_once('/').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('/'))
                && mt.chars().all(|c| c.is_ascii_alphanumeric() || "/.+-_".contains(c));
            if !valid_mt || !STAGE_NAMES.contains(&v) {
                return Err(invalid(&m.key(k)));
            }
            stages.insert(mt, v.to_string());
        }
    }
    let max_response_bytes = match n.u64_opt("max_response_bytes")? {
        None => RESPONSE_MAX_DEFAULT,
        Some(x) if x == 0 || x > TEXT_MAX_LIMIT => return Err(invalid(&n.key("max_response_bytes"))),
        Some(x) => x,
    };
    let plain_markdown = match n.get("plain_markdown") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(invalid(&n.key("plain_markdown"))),
    };
    Ok(AttachmentTexts {
        dir,
        response_suffix,
        md_pointer,
        status_pointer,
        ok_status,
        errors_pointer,
        filename_pointer,
        tool,
        tool_version,
        ignore_suffixes,
        stages,
        max_response_bytes,
        plain_markdown,
    })
}

/// A plain file name: not empty, no `/`, not `.` or `..`.
fn plain_name(s: &str) -> bool {
    !s.is_empty() && !s.contains('/') && s != "." && s != ".." && !s.contains('\0')
}

/// Reads and checks a mail configuration.
pub fn load_mail(file: &Path, home: &Path) -> Result<MailConfig, Fail> {
    let text = std::fs::read_to_string(file).map_err(|_| invalid("(file)"))?;
    parse_mail(&text, home)
}

/// Checks a mail configuration given as YAML text.
pub fn parse_mail(text: &str, home: &Path) -> Result<MailConfig, Fail> {
    let v: Value = serde_yaml_ng::from_str(text).map_err(|_| invalid("(syntax)"))?;
    let root = Node::of(&v, "")?;
    root.allow(&[
        "version",
        "kind",
        "target",
        "source",
        "include",
        "map",
        "approval",
        "state_dir",
        "report_dir",
        "limits",
        "texts",
    ])?;
    match root.req("version")? {
        Value::Number(n) if n.as_u64() == Some(1) => {}
        _ => return Err(invalid("version")),
    }
    if root.str_req("kind")? != "mail" {
        return Err(invalid("kind"));
    }

    let t = root.node("target")?.ok_or_else(|| invalid("target"))?;
    t.allow(&["server", "tenant", "token_file", "ticket_param", "ca_file"])?;
    let (server, tenant, token_file, ticket_param, ca_file) = target_common(
        &t,
        home,
        &["mailbox", "room", "filename", "folder", "flags", "receivedAt", "base64", "stripped", "parts"],
    )?;

    let s = root.node("source")?.ok_or_else(|| invalid("source"))?;
    s.allow(&[
        "form",
        "mirrors",
        "original",
        "metadata",
        "flags_pointer",
        "received_at_pointers",
        "no_date",
        "archive_pdf",
        "archive_meta",
        "archive_accept_other_variant",
    ])?;
    if s.str_req("form")? != "mirror" {
        return Err(invalid("source.form"));
    }
    let mut mirrors: Vec<Mirror> = Vec::new();
    match s.req("mirrors")? {
        Value::Sequence(seq) if !seq.is_empty() => {
            for (i, e) in seq.iter().enumerate() {
                let n = Node::of(e, &format!("source.mirrors[{i}]"))?;
                n.allow(&["name", "dir"])?;
                let name = n.str_req("name")?;
                if !plain_name(&name) || name == "*" || mirrors.iter().any(|m| m.name == name) {
                    return Err(invalid(&n.key("name")));
                }
                let dir = expand(&n.str_req("dir")?, home);
                if !dir.is_absolute() {
                    return Err(invalid(&n.key("dir")));
                }
                mirrors.push(Mirror { name, dir });
            }
        }
        _ => return Err(invalid("source.mirrors")),
    }
    let original = s.str_opt("original")?.unwrap_or_else(|| "original.eml".to_string());
    if !plain_name(&original) {
        return Err(invalid("source.original"));
    }
    let metadata = s.str_opt("metadata")?.unwrap_or_else(|| "metadata.json".to_string());
    if !plain_name(&metadata) || metadata == original {
        return Err(invalid("source.metadata"));
    }
    let flags_pointer = match s.get("flags_pointer") {
        None => "/maildir_flags".to_string(),
        Some(Value::String(p)) if is_pointer(p) => p.clone(),
        Some(_) => return Err(invalid("source.flags_pointer")),
    };
    let mut received_at_pointers = Vec::new();
    if let Some(v) = s.get("received_at_pointers") {
        let seq = v.as_sequence().ok_or_else(|| invalid("source.received_at_pointers"))?;
        for (i, e) in seq.iter().enumerate() {
            let p = e
                .as_str()
                .filter(|p| !p.is_empty() && is_pointer(p))
                .ok_or_else(|| invalid(&format!("source.received_at_pointers[{i}]")))?;
            received_at_pointers.push(p.to_string());
        }
    }
    let archive_pdf = match s.str_opt("archive_pdf")? {
        None => {
            if s.get("archive_meta").is_some() {
                return Err(invalid("source.archive_meta"));
            }
            None
        }
        Some(file) => {
            if !plain_name(&file) || file == original || file == metadata {
                return Err(invalid("source.archive_pdf"));
            }
            let mut a = ArchivePdf { file, ..Default::default() };
            if let Some(m) = s.node("archive_meta")? {
                m.allow(&["tool", "tool_version", "pdf_a"])?;
                for (k, slot) in [("tool", &mut a.tool), ("tool_version", &mut a.tool_version), ("pdf_a", &mut a.pdf_a)] {
                    let v = m.str_opt(k)?;
                    if v.as_ref().is_some_and(|x| x.len() > 200 || x.chars().any(char::is_control)) {
                        return Err(invalid(&m.key(k)));
                    }
                    *slot = v;
                }
            }
            Some(a)
        }
    };
    let archive_accept_other_variant = match s.get("archive_accept_other_variant") {
        None => false,
        Some(Value::Bool(b)) if archive_pdf.is_some() || !*b => *b,
        Some(_) => return Err(invalid("source.archive_accept_other_variant")),
    };
    let no_date = match s.str_opt("no_date")?.as_deref() {
        None | Some("skip") => NoDate::Skip,
        Some("mtime") => NoDate::Mtime,
        Some(_) => return Err(invalid("source.no_date")),
    };

    let mut include = Include::default();
    if let Some(n) = root.node("include")? {
        n.allow(&["trash", "junk", "drafts"])?;
        let flag = |k: &str| -> Result<bool, Fail> {
            match n.get(k) {
                None => Ok(false),
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(invalid(&n.key(k))),
            }
        };
        include = Include {
            trash: flag("trash")?,
            junk: flag("junk")?,
            drafts: flag("drafts")?,
        };
    }

    let mut map = Vec::new();
    match root.req("map")? {
        Value::Sequence(seq) => {
            for (i, e) in seq.iter().enumerate() {
                let n = Node::of(e, &format!("map[{i}]"))?;
                n.allow(&["source", "mailbox", "folder", "kind", "skip"])?;
                let src = n.str_req("source")?;
                let parts: Vec<&str> = src.split('/').collect();
                if parts.len() != 3 || parts.iter().any(|p| !plain_name(p)) {
                    return Err(invalid(&n.key("source")));
                }
                let skip = n.str_opt("skip")?;
                let mailbox = n.str_opt("mailbox")?;
                let folder = n.str_opt("folder")?;
                let kind = n.str_opt("kind")?;
                if skip.is_some() {
                    // a skip line names nothing else
                    for (k, present) in [("mailbox", mailbox.is_some()), ("folder", folder.is_some()), ("kind", kind.is_some())] {
                        if present {
                            return Err(invalid(&n.key(k)));
                        }
                    }
                } else {
                    match &mailbox {
                        Some(m) if is_uuid(m) => {}
                        _ => return Err(invalid(&n.key("mailbox"))),
                    }
                }
                let kind = kind.unwrap_or_else(|| "normal".to_string());
                if !["normal", "trash", "junk", "drafts"].contains(&kind.as_str()) {
                    return Err(invalid(&n.key("kind")));
                }
                if folder.as_deref().is_some_and(|f| f.chars().any(char::is_control)) {
                    return Err(invalid(&n.key("folder")));
                }
                map.push(MapLine {
                    index: i,
                    parts: [parts[0].to_string(), parts[1].to_string(), parts[2].to_string()],
                    mailbox,
                    folder,
                    kind,
                    skip,
                });
            }
        }
        _ => return Err(invalid("map")),
    }

    let mut approval = Approval::default();
    if let Some(n) = root.node("approval")? {
        n.allow(&["by", "date", "map_sha256", "freeze_stock"])?;
        // empty strings are allowed here: they mean "not approved yet"
        let text = |k: &str| -> Result<String, Fail> {
            match n.get(k) {
                None => Ok(String::new()),
                Some(Value::String(x)) => Ok(x.trim().to_string()),
                Some(_) => Err(invalid(&n.key(k))),
            }
        };
        approval = Approval {
            by: text("by")?,
            date: text("date")?,
            map_sha256: text("map_sha256")?.to_ascii_lowercase(),
            ..Default::default()
        };
        // the own consent to freeze the holding (`mail apply --freeze-stock`); like `approval` not
        // part of `config_sha256` or `map_sha256`
        if let Some(f) = n.node("freeze_stock")? {
            f.allow(&["by", "date"])?;
            for (k, slot) in [("by", &mut approval.freeze_by), ("date", &mut approval.freeze_date)] {
                *slot = match f.get(k) {
                    None => String::new(),
                    Some(Value::String(x)) => x.trim().to_string(),
                    Some(_) => return Err(invalid(&f.key(k))),
                };
            }
        }
    }

    let (state_dir, report_dir) = out_dirs(&root, home, &tenant)?;

    let mut limits = MailLimits {
        max_mails: 0,
        max_bytes: 0,
        max_original_bytes: MAIL_ORIGINAL_LIMIT,
        max_large_original_bytes: 0,
        max_open_uploads: 80,
        max_staged_bytes: STAGED_DEFAULT,
        max_no_date: 100,
        report_max_age_h: 12,
        drift_percent: 5,
    };
    if let Some(l) = root.node("limits")? {
        l.allow(&[
            "max_mails",
            "max_bytes",
            "max_original_bytes",
            "max_large_original_bytes",
            "max_open_uploads",
            "max_staged_bytes",
            "max_no_date",
            "report_max_age_h",
            "drift_percent",
        ])?;
        if let Some(x) = l.u64_opt("max_mails")? {
            limits.max_mails = x;
        }
        limits.max_staged_bytes = staged_bytes(&l)?;
        if let Some(x) = l.u64_opt("max_no_date")? {
            limits.max_no_date = x;
        }
        if let Some(x) = l.u64_opt("max_bytes")? {
            limits.max_bytes = x;
        }
        if let Some(x) = l.u64_opt("max_original_bytes")? {
            if x == 0 || x > MAIL_ORIGINAL_LIMIT {
                return Err(invalid("limits.max_original_bytes"));
            }
            limits.max_original_bytes = x;
        }
        if let Some(x) = l.u64_opt("max_large_original_bytes")? {
            if x != 0 && (x <= limits.max_original_bytes || x > LARGE_ORIGINAL_LIMIT) {
                return Err(invalid("limits.max_large_original_bytes"));
            }
            limits.max_large_original_bytes = x;
        }
        if let Some(x) = l.u64_opt("max_open_uploads")? {
            if x == 0 || x > 95 {
                return Err(invalid("limits.max_open_uploads"));
            }
            limits.max_open_uploads = x;
        }
        if let Some(x) = l.u64_opt("report_max_age_h")? {
            if x == 0 {
                return Err(invalid("limits.report_max_age_h"));
            }
            limits.report_max_age_h = x;
        }
        if let Some(x) = l.u64_opt("drift_percent")? {
            if x > 100 {
                return Err(invalid("limits.drift_percent"));
            }
            limits.drift_percent = x;
        }
    }

    let texts = match root.node("texts")? {
        None => None,
        Some(t) => {
            t.allow(&["attachments"])?;
            match t.node("attachments")? {
                Some(a) => Some(attachment_texts(&a, &original, &metadata)?),
                None => None,
            }
        }
    };

    Ok(MailConfig {
        target: MailTarget {
            server,
            tenant,
            token_file,
            ticket_param,
            ca_file,
        },
        source: MailSource {
            mirrors,
            original,
            metadata,
            flags_pointer,
            received_at_pointers,
            no_date,
            archive_pdf,
            archive_accept_other_variant,
        },
        include,
        map,
        approval,
        state_dir,
        report_dir,
        limits,
        texts,
    })
}

impl MailConfig {
    /// The parts that decide what goes where and how, as JSON with sorted keys: mirror names in
    /// order of rank, `source.no_date`, the metadata pointers, `include` and `map`.
    pub fn mapping_canonical(&self) -> Json {
        let map: Vec<Json> = self
            .map
            .iter()
            .map(|l| json!({"source": l.source(), "mailbox": l.mailbox, "folder": l.folder, "kind": l.kind, "skip": l.skip}))
            .collect();
        json!({
            "mirrors": self.source.mirrors.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
            "no_date": self.source.no_date.label(),
            "flags_pointer": self.source.flags_pointer,
            "received_at_pointers": self.source.received_at_pointers,
            "include": {"trash": self.include.trash, "junk": self.include.junk, "drafts": self.include.drafts},
            "map": map,
        })
    }

    /// `map_sha256`: SHA-256 over [`MailConfig::mapping_canonical`].
    pub fn map_sha256(&self) -> String {
        let s = serde_json::to_string(&self.mapping_canonical()).unwrap_or_default();
        hex(&Sha256::digest(s.as_bytes()))
    }

    /// The configuration as JSON with resolved defaults, without the run limits
    /// (`limits.max_mails`, `limits.max_bytes`) and without `approval`; keys are sorted.
    pub fn canonical(&self) -> Json {
        let t = &self.target;
        let mut v = json!({
            "version": 1,
            "kind": "mail",
            "target": {"server": t.server, "tenant": t.tenant, "token_file": t.token_file.to_string_lossy(), "ticket_param": t.ticket_param},
            "source": {
                "form": "mirror",
                "mirrors": self.source.mirrors.iter().map(|m| json!({"name": m.name, "dir": m.dir.to_string_lossy()})).collect::<Vec<_>>(),
                "original": self.source.original,
                "metadata": self.source.metadata,
                "archive_pdf": self.source.archive_pdf.as_ref().map(|a| json!({
                    "file": a.file, "tool": a.tool, "tool_version": a.tool_version, "pdf_a": a.pdf_a,
                })),
            },
            "mapping": self.mapping_canonical(),
            "state_dir": self.state_dir.to_string_lossy(),
            "report_dir": self.report_dir.to_string_lossy(),
            "limits": {
                "max_original_bytes": self.limits.max_original_bytes,
                "max_open_uploads": self.limits.max_open_uploads,
                "report_max_age_h": self.limits.report_max_age_h,
                "drift_percent": self.limits.drift_percent,
            },
        });
        // only when set, so that configurations without it keep their `config_sha256`
        if self.limits.max_large_original_bytes > 0 {
            v["limits"]["max_large_original_bytes"] = json!(self.limits.max_large_original_bytes);
        }
        if self.source.archive_accept_other_variant {
            v["source"]["archive_accept_other_variant"] = json!(true);
        }
        if let Some(a) = &self.texts {
            v["texts"] = json!({"attachments": a.canonical()});
        }
        v
    }

    /// `config_sha256`: SHA-256 over [`MailConfig::canonical`].
    pub fn sha256(&self) -> String {
        let s = serde_json::to_string(&self.canonical()).unwrap_or_default();
        hex(&Sha256::digest(s.as_bytes()))
    }
}

/// Lower-case hexadecimal.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_form() {
        assert!(is_uuid("00000000-0000-4000-8000-000000000001"));
        assert!(!is_uuid("00000000-0000-4000-8000-00000000001"));
        assert!(!is_uuid("source-1"));
    }

    #[test]
    fn server_form() {
        assert!(check_server("http://core.example:8090"));
        assert!(check_server("https://core.example/"));
        assert!(!check_server("ftp://core.example"));
        assert!(!check_server("http://core.example/api"));
    }

    #[test]
    fn tilde() {
        assert_eq!(expand("~/x", Path::new("/h")), PathBuf::from("/h/x"));
        assert_eq!(expand("/a/~", Path::new("/h")), PathBuf::from("/a/~"));
    }
}
