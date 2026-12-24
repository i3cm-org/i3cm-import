//! What the scan and mail commands share: the environment, the local checks of output paths and
//! the token file, the kernel checks with the detection of the upload path, and hashing with the
//! hash cache of the state.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::Value;

use crate::api::{Api, ApiError, Class, Client, KernelApi, KernelVersion, ModuleInfo};
use crate::errors::Fail;
use crate::log::{Clock, Log};
use crate::paths::{check_overlap, dev_ino};
use crate::source::{Stamp, hash_open, hash_reader};
use crate::state::State;
use crate::transport::Transport;
use crate::upload::{PART_SIZE, SINGLE_LIMIT, Uploader, UploaderV011, UploaderV012};

pub const TOOL_NAME: &str = "i3cm-import";
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Opens a transport to `target.server`, trusting the roots of `target.ca_file` besides the
/// built-in ones.
pub type Connect = Box<dyn Fn(&str, Option<&Path>) -> Result<Rc<dyn Transport>, Fail>>;

/// Everything a command needs from outside: clock, output, network, home directory.
pub struct Env {
    pub clock: Rc<dyn Clock>,
    pub log: Log,
    /// Opens a transport to `target.server`.
    pub connect: Connect,
    pub home: PathBuf,
    /// Salt for a new state (tests); `None` draws 16 random bytes.
    pub salt: Option<Vec<u8>>,
    pub single_limit: u64,
    pub part_size: u64,
    /// Ignore the hash cache of the state and hash every file again (`--rehash`).
    pub rehash: bool,
}

impl Env {
    /// The environment of the program: system clock, stdout/stderr, HTTP.
    pub fn system(home: PathBuf) -> Self {
        Env {
            clock: Rc::new(crate::log::SystemClock),
            log: Log::stdio(),
            connect: Box::new(|server, ca| Ok(Rc::new(crate::transport::http::Http::new(server, ca)?))),
            home,
            salt: None,
            single_limit: SINGLE_LIMIT,
            part_size: PART_SIZE,
            rehash: false,
        }
    }
}

/// The overlap guard: no output path may lie in, contain or equal a source path, compared on
/// resolved paths and again by device and inode of every ancestor of an output path (bind mounts,
/// symlinked parents). Paths must be resolved.
pub(crate) fn check_paths(outputs: &[(String, PathBuf)], sources: &[(String, PathBuf)]) -> Result<(), Fail> {
    check_overlap(outputs, sources)?;
    let src_ids: Vec<((u64, u64), &String)> = sources.iter().filter_map(|(k, p)| dev_ino(p).map(|d| (d, k))).collect();
    for (ok, out) in outputs {
        let mut p = out.as_path();
        while !p.exists() {
            match p.parent() {
                Some(q) => p = q,
                None => break,
            }
        }
        let mut cur = std::fs::canonicalize(p).ok();
        while let Some(c) = cur {
            if let Some(d) = dev_ino(&c)
                && let Some((_, sk)) = src_ids.iter().find(|(x, _)| *x == d)
            {
                return Err(Fail::new("config.overlap").at(format!("{ok} / {sk}")));
            }
            cur = c.parent().map(Path::to_path_buf);
        }
    }
    Ok(())
}

/// Reads the token: the file must exist, have no group or other permission bits and hold the token
/// on its first line.
pub(crate) fn read_token(file: &Path) -> Result<String, Fail> {
    let meta = std::fs::metadata(file).map_err(|_| Fail::new("config.token_missing"))?;
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(Fail::new("config.token_mode"));
    }
    let token = std::fs::read_to_string(file).map_err(|_| Fail::new("config.token_missing"))?;
    let token = token.lines().next().unwrap_or("").trim().to_string();
    if token.is_empty() {
        return Err(Fail::new("config.token_missing"));
    }
    Ok(token)
}

/// The upload path the kernel offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UploadPath {
    /// `POST /v1/uploads` (kernel 0.11).
    V011,
    /// Upload tokens and pickup tickets; `param` is the name under which the module operation
    /// takes the ticket.
    V012 { param: String },
}

impl UploadPath {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            UploadPath::V011 => "v0.11",
            UploadPath::V012 { .. } => "v0.12",
        }
    }
}

/// A stop caused by a kernel answer (exit code 3).
pub(crate) fn stop(e: &ApiError) -> Fail {
    Fail::halt(&e.code(), e.status)
}

enum Probe {
    /// Present; for a probe whose success means "present", with the answer.
    Present(Option<crate::transport::Response>),
    Absent,
}

fn probe(c: &Client<'_>, method: &'static str, path: &str, success_present: bool) -> Result<Probe, Fail> {
    let body = if method == "POST" { b"{}".to_vec() } else { Vec::new() };
    let headers: &[(&str, &str)] = if method == "POST" { &[("Content-Type", "application/json")] } else { &[] };
    match c.retry(|| c.once(method, path, headers, body.clone(), true)) {
        Ok(r) if success_present => Ok(Probe::Present(Some(r))),
        Ok(r) => Err(Fail::halt("upload.unsupported_kernel", Some(r.status))),
        Err(e) => {
            // an `upload.*` error shows the path of 0.11; for the token probe only success counts
            if !success_present && e.error_id.as_deref().is_some_and(|id| id.starts_with("upload.")) {
                Ok(Probe::Present(None))
            } else if (e.status == Some(404) && (e.is("request.unknown_path") || e.error_id.is_none())) || e.status == Some(405) {
                // kernel 0.12 answers a path it does not route with a bare 404 (no error body)
                Ok(Probe::Absent)
            } else if matches!(e.status, Some(401 | 403)) || e.class() == Class::Transient {
                Err(stop(&e))
            } else {
                Err(Fail::halt("upload.unsupported_kernel", e.status))
            }
        }
    }
}

/// What the kernel checks found that every command needs.
#[derive(Clone, Debug)]
pub(crate) struct KernelFound {
    pub kernel: KernelVersion,
    /// The ticket path (upload tokens) instead of `POST /v1/uploads`.
    pub tickets: bool,
    pub delete: bool,
    pub modules: Vec<ModuleInfo>,
}

impl KernelFound {
    /// Versions of the named modules as the kernel names them, else `unknown`.
    pub(crate) fn versions(&self, names: &[&str]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|name| {
                let v = self
                    .modules
                    .iter()
                    .find(|m| m.name == *name)
                    .and_then(|m| m.version.clone())
                    .unwrap_or_else(|| "unknown".to_string());
                (name.to_string(), v)
            })
            .collect()
    }

    /// The module is active and offers every named operation.
    pub(crate) fn has(&self, module: &str, ops: &[&str]) -> bool {
        self.modules
            .iter()
            .any(|m| m.name == module && m.active && ops.iter().all(|o| m.operations.iter().any(|x| x == o)))
    }
}

/// Version, account and tenant, the upload path probes and the module list, in this order, before
/// anything is written anywhere.
pub(crate) fn kernel_checks(c: &Client<'_>, server: &str, tenant: &str) -> Result<KernelFound, Fail> {
    let api = KernelApi { c };
    // 1. version
    let kernel = match api.version() {
        Ok(v) => v,
        Err(e) if e.status == Some(0) => return Err(Fail::new("target.unreachable")),
        Err(e) => return Err(stop(&e)),
    };
    match kernel.triple() {
        Some(t) if t >= (0, 11, 0) => {}
        _ => return Err(Fail::new("target.kernel_too_old")),
    }
    // 2. me
    let me = api.me().map_err(|e| stop(&e))?;
    if me.tenant != tenant {
        return Err(Fail::new("target.wrong_tenant"));
    }
    // 3.-5. upload paths
    let v011 = probe(c, "GET", "/v1/uploads/upl_probe", false)?;
    let (tickets, delete) = match v011 {
        Probe::Present(_) => (false, matches!(probe(c, "DELETE", "/v1/uploads/upl_probe", false)?, Probe::Present(_))),
        Probe::Absent => match probe(c, "POST", "/v1/upload-tokens", true)? {
            // the token is dropped at once; only its upload address is checked
            Probe::Present(r) => {
                if let Some(r) = r {
                    let v = crate::api::parse(&r).map_err(|e| stop(&e))?;
                    let url = v.get("url").and_then(Value::as_str).ok_or_else(|| Fail::halt("response.malformed", None))?;
                    crate::upload::upload_path(server, url).map_err(|e| stop(&e))?;
                }
                (true, false)
            }
            Probe::Absent => return Err(Fail::new("upload.unsupported_kernel")),
        },
    };
    let modules = api.modules().map_err(|e| stop(&e))?;
    Ok(KernelFound {
        kernel,
        tickets,
        delete,
        modules,
    })
}

/// The uploader for the detected path.
pub(crate) fn uploader<'a>(env: &Env, client: &'a Client<'a>, server: &str, path: &UploadPath, delete: bool) -> Box<dyn Uploader + 'a> {
    match path {
        UploadPath::V011 => Box::new(UploaderV011::new(client, env.single_limit, env.part_size, delete)),
        UploadPath::V012 { param } => Box::new(UploaderV012::new(client, server, param, env.single_limit, env.part_size)),
    }
}

/// How many files were read and hashed, and how many hashes came from the cache.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HashTally {
    pub read: u64,
    pub cached: u64,
}

/// Size and SHA-256 of a source file, from the hash cache of the state when the file's size,
/// modification time, change time, device and inode are those recorded with the hash; otherwise
/// read and hashed, and the cache updated when the file did not change while it was read.
/// `Ok(None)`: the file cannot be read. The file is always opened, so an unreadable file is found
/// also when its hash is cached.
pub(crate) fn hash_cached(env: &Env, state: &State, path: &Path, tally: &mut HashTally) -> Result<Option<(u64, String)>, Fail> {
    let Ok((mut f, stamp)) = hash_open(path) else {
        return Ok(None);
    };
    let key = path.to_string_lossy();
    if !env.rehash
        && let Some(h) = state.cache_get(&key, &stamp)?
    {
        tally.cached += 1;
        return Ok(Some((stamp.size, h)));
    }
    let Ok((n, h)) = hash_reader(&mut f) else {
        return Ok(None);
    };
    tally.read += 1;
    // only a file that did not change while it was read goes into the cache, and only when its
    // times are not within 2 seconds of now: a change in the same clock tick would keep its stamp
    let now_ns = env.clock.now().timestamp_nanos_opt().unwrap_or(i64::MAX);
    let settled = |t: i64| t.abs_diff(now_ns) > 2_000_000_000;
    if let Ok(m) = f.metadata()
        && Stamp::of(&m) == stamp
        && n == stamp.size
        && settled(stamp.mtime_ns)
        && settled(stamp.ctime_ns)
    {
        state.cache_put(&key, &stamp, &h, &crate::log::rfc3339(env.clock.now()))?;
    }
    Ok(Some((n, h)))
}

/// The run limit of a run: the smaller non-zero value of configuration and command line.
pub(crate) fn min_limit(a: u64, b: Option<u64>) -> u64 {
    match (a, b) {
        (0, None) => 0,
        (0, Some(b)) => b,
        (a, None) => a,
        (a, Some(0)) => a,
        (a, Some(b)) => a.min(b),
    }
}

/// The `kernel` part of a report; `render_form` names the form of `dms:render` the command uses
/// (`null` when it has no text step).
pub(crate) fn kernel_json(k: &KernelFound, upload: &UploadPath, render_form: Option<crate::render::Form>) -> Value {
    let mut v = serde_json::json!({"version": k.kernel.version, "revision": k.kernel.revision, "upload_path": upload.label(), "delete": k.delete,
                                   "render_form": render_form.map(crate::render::Form::label)});
    if let UploadPath::V012 { param } = upload {
        v["ticket_param"] = serde_json::json!(param);
    }
    v
}

/// The lines `check` prints for the kernel: version, upload path, ticket parameter, delete, modules.
pub(crate) fn print_kernel(log: &Log, k: &KernelFound, upload: &UploadPath, modules: &BTreeMap<String, String>) {
    log.out(&format!("kernel: {} (revision {})", k.kernel.version, k.kernel.revision));
    log.out(&format!("upload_path: {}", upload.label()));
    if let UploadPath::V012 { param } = upload {
        log.out(&format!("ticket_param: {param}"));
    }
    log.out(&format!("delete: {}", if k.delete { "yes" } else { "no" }));
    for (m, v) in modules {
        log.out(&format!("module {m}: {v}"));
    }
}

/// Reads one object for a check: a halting or transient error stops, any other error is `code`.
pub(crate) fn read_checked(api: &dyn Api, id: &str, code: &str) -> Result<Value, Fail> {
    match api.get_object(id) {
        Ok(o) => Ok(o),
        Err(e) if matches!(e.class(), Class::Halt | Class::Transient) => Err(stop(&e)),
        Err(_) => Err(Fail::new(code)),
    }
}

/// The object view names the type (`types` lists every type of the object, implied ones included).
pub(crate) fn has_type(obj: &Value, type_name: &str) -> Result<bool, Fail> {
    let types = obj
        .get("types")
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::halt("response.malformed", None))?;
    Ok(types.iter().any(|t| t.get("type").and_then(Value::as_str) == Some(type_name)))
}

/// The rooms an object view names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Rooms {
    /// The readable rooms of the object (kernel 0.12 `rooms`, or the one `room` of kernel 0.11). An
    /// empty list means the object lies only in rooms this account cannot read.
    Known(Vec<String>),
    /// The object names neither `rooms` nor `room`.
    Unknown,
    /// `rooms` has another form than a list of ids or of objects with `id`.
    Malformed,
}

/// The rooms of an object: the entries of `rooms` (each an id, or an object with `id`); without
/// `rooms`, the one id of `room`; without either, unknown. `rooms` of any other form, `null`
/// included, is malformed (never read as "no rooms").
pub(crate) fn rooms_of(o: &Value) -> Rooms {
    match o.get("rooms") {
        None => match o.get("room").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            Some(r) => Rooms::Known(vec![r.to_string()]),
            None => Rooms::Unknown,
        },
        Some(Value::Array(a)) => {
            let mut out = Vec::with_capacity(a.len());
            for x in a {
                let id = match x {
                    Value::String(s) => Some(s.as_str()),
                    Value::Object(_) => x.get("id").and_then(Value::as_str),
                    _ => None,
                };
                match id.filter(|s| !s.is_empty()) {
                    Some(s) => out.push(s.to_string()),
                    None => return Rooms::Malformed,
                }
            }
            Rooms::Known(out)
        }
        Some(_) => Rooms::Malformed,
    }
}

/// The room of a holder object (a scan source, a mailbox): the first id of its reference end
/// `room` when the object's rooms contain it; when the end is empty or cannot be read, the one room
/// the object names. Any other case is `unknown` (an own code); a halting or transient error stops.
pub(crate) fn holder_room(api: &dyn Api, id: &str, obj: &Value, unknown: &str) -> Result<String, Fail> {
    let rooms = match rooms_of(obj) {
        Rooms::Known(v) => v,
        Rooms::Unknown => Vec::new(),
        Rooms::Malformed => return Err(Fail::halt("response.malformed", None)),
    };
    match api.end_ids(id, "room") {
        Ok(ids) if !ids.is_empty() => {
            if rooms.contains(&ids[0]) {
                Ok(ids[0].clone())
            } else {
                Err(Fail::new(unknown))
            }
        }
        Err(e) if !e.is("response.malformed") && matches!(e.class(), Class::Halt | Class::Transient) => Err(stop(&e)),
        _ if rooms.len() == 1 => Ok(rooms[0].clone()),
        _ => Err(Fail::new(unknown)),
    }
}

/// The room of an inbound channel (`dms:Channel`): its end `channelRoom`, and nothing else. The
/// rooms the channel object itself lies in say nothing about where its documents go, and a channel
/// without a room takes none.
pub(crate) fn channel_room(api: &dyn Api, id: &str, unknown: &str) -> Result<String, Fail> {
    match api.end_ids(id, "channelRoom") {
        Ok(ids) if ids.len() == 1 => Ok(ids[0].clone()),
        Err(e) if matches!(e.class(), Class::Halt | Class::Transient) => Err(stop(&e)),
        _ => Err(Fail::new(unknown)),
    }
}

/// A SHA-256 with or without the prefix `sha256:`, as 64 lower-case hexadecimal digits.
pub(crate) fn norm_hash(v: &str) -> Option<String> {
    let s = v.trim().to_ascii_lowercase();
    let h = s.strip_prefix("sha256:").unwrap_or(&s);
    (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_string())
}

/// The kernel's own hash of an object's content (`content.sha256`): `None` when the view names none,
/// `Some(None)` when it is no SHA-256. It goes before the attribute `dms:Document.contentHash`,
/// which `dms` 0.6 no longer writes.
pub(crate) fn content_sha(o: &Value) -> Option<Option<String>> {
    let v = o.pointer("/content/sha256").filter(|v| !v.is_null())?;
    Some(v.as_str().and_then(norm_hash))
}

/// Whether the kernel part of a report matches the kernel found now: kernel version, upload path,
/// render form (a missing one counts as `null`), and the versions of `dms` and `mail`. A report
/// made against another kernel or module version does not serve an `apply`.
pub(crate) fn same_kernel(report: &Value, kernel_now: &Value, modules_now: &BTreeMap<String, String>) -> bool {
    let at = |v: &Value, p: &str| v.pointer(p).cloned().unwrap_or(Value::Null);
    ["/version", "/upload_path", "/render_form"]
        .iter()
        .all(|p| at(report, &format!("/kernel{p}")) == at(kernel_now, p))
        && ["dms", "mail"]
            .iter()
            .all(|m| report.pointer(&format!("/modules/{m}")).and_then(Value::as_str) == modules_now.get(*m).map(String::as_str))
}
