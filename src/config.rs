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
    t.allow(&["server", "tenant", "token_file", "source", "source_room", "ticket_param"])?;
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
    let source = t.str_req("source")?;
    if !is_uuid(&source) {
        return Err(invalid("target.source"));
    }
    let source_room = t.str_opt("source_room")?;
    if source_room.as_deref().is_some_and(|r| !is_uuid(r)) {
        return Err(invalid("target.source_room"));
    }
    let ticket_param = t.str_opt("ticket_param")?;
    // a plain field name, and none the import request already uses
    if ticket_param.as_deref().is_some_and(|p| {
        !p.starts_with(|c: char| c.is_ascii_alphabetic())
            || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || p.len() > 64
            || ["mediaType", "filename", "source"].contains(&p)
    }) {
        return Err(invalid("target.ticket_param"));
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

    let default_base = home.join(".local/share/i3cm-import").join(&tenant);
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

    let mut limits = Limits {
        max_files: 0,
        max_bytes: 0,
        max_open_uploads: 80,
        report_max_age_h: 12,
        drift_percent: 5,
    };
    if let Some(l) = root.node("limits")? {
        l.allow(&["max_files", "max_bytes", "max_open_uploads", "report_max_age_h", "drift_percent"])?;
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

fn text_source(n: &Node<'_>, home: &Path) -> Result<TextSource, Fail> {
    n.allow(&["dir", "form", "stage", "tool", "schema_version", "fields"])?;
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
                    "schema_version": s.schema_version,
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
