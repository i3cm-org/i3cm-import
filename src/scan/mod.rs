//! Commands for scans: `check`, `simulate`, `apply`.

mod apply;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Value, json};

use crate::api::{Api, ApiError, Class, Client, KernelApi, KernelVersion, version_triple};
use crate::config::{ScanConfig, load_scan};
use crate::errors::Fail;
use crate::log::{Clock, Event, Log, Progress, rfc3339};
use crate::paths::{check_overlap, dev_ino, path_hash, resolve};
use crate::source::{Found, MAX_FILE, WalkSpec, hash_file, walk};
use crate::state::{Entry, Owner, State};
use crate::textindex::{Lookup, REASONS, TextIndex};
use crate::transport::Transport;
use crate::upload::{PART_SIZE, SINGLE_LIMIT};

pub const TOOL_NAME: &str = "i3cm-import";
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Opens a transport to `target.server`.
pub type Connect = Box<dyn Fn(&str) -> Rc<dyn Transport>>;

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
}

impl Env {
    /// The environment of the program: system clock, stdout/stderr, HTTP.
    pub fn system(home: PathBuf) -> Self {
        Env {
            clock: Rc::new(crate::log::SystemClock),
            log: Log::stdio(),
            connect: Box::new(|server| Rc::new(crate::transport::http::Http::new(server))),
            home,
            salt: None,
            single_limit: SINGLE_LIMIT,
            part_size: PART_SIZE,
        }
    }
}

/// Options of `scan apply`.
#[derive(Clone, Debug, Default)]
pub struct ApplyOpts {
    pub accept_skips: bool,
    pub retry_rejected: bool,
    pub max_files: Option<u64>,
    pub max_bytes: Option<u64>,
}

#[derive(Clone, Debug)]
pub enum Command {
    Check,
    Simulate,
    Apply(ApplyOpts),
}

/// Runs a scan command; returns the exit code.
pub fn run(env: &Env, cmd: &Command, config: &Path) -> i32 {
    match run_inner(env, cmd, config) {
        Ok(code) => code,
        Err(f) => {
            env.log.fail(env.clock.now(), &f);
            f.exit
        }
    }
}

/// Local checks: configuration, overlap, token file, readable directories.
pub(crate) struct Local {
    pub cfg: ScanConfig,
    pub config_sha: String,
    pub token: String,
    pub roots: Vec<PathBuf>,
    pub state_dir: PathBuf,
    pub report_dir: PathBuf,
}

fn local_checks(env: &Env, config: &Path) -> Result<Local, Fail> {
    let cfg = load_scan(config, &env.home)?;
    let config_sha = cfg.sha256();
    let state_dir = resolve(&cfg.state_dir);
    let report_dir = resolve(&cfg.report_dir);
    let roots: Vec<PathBuf> = cfg.source.dirs.iter().map(|d| resolve(d)).collect();
    let mut sources: Vec<(String, PathBuf)> = roots.iter().enumerate().map(|(i, p)| (format!("source.dirs[{i}]"), p.clone())).collect();
    for (i, t) in cfg.texts.sources.iter().enumerate() {
        sources.push((format!("texts.sources[{i}].dir"), resolve(&t.dir)));
    }
    check_overlap(
        &[("state_dir".to_string(), state_dir.clone()), ("report_dir".to_string(), report_dir.clone())],
        &sources,
    )?;

    // the same check by device and inode (bind mounts, symlinked parents): no output directory
    // may lie inside a source root
    let src_ids: Vec<((u64, u64), &String)> = sources.iter().filter_map(|(k, p)| dev_ino(p).map(|d| (d, k))).collect();
    for (ok, out) in [("state_dir", &state_dir), ("report_dir", &report_dir)] {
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

    let meta = std::fs::metadata(&cfg.target.token_file).map_err(|_| Fail::new("config.token_missing"))?;
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(Fail::new("config.token_mode"));
    }
    let token = std::fs::read_to_string(&cfg.target.token_file).map_err(|_| Fail::new("config.token_missing"))?;
    let token = token.lines().next().unwrap_or("").trim().to_string();
    if token.is_empty() {
        return Err(Fail::new("config.token_missing"));
    }

    for (key, p) in &sources {
        if std::fs::read_dir(p).is_err() {
            return Err(Fail::new("source.unreadable").at(key.clone()));
        }
    }
    Ok(Local {
        cfg,
        config_sha,
        token,
        roots,
        state_dir,
        report_dir,
    })
}

/// The upload path the kernel offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UploadPath {
    /// `POST /v1/uploads` (kernel 0.11).
    V011,
    /// Upload tokens and pickup tickets; `param` is the name under which `dms:import` takes the ticket.
    V012 { param: String },
}

impl UploadPath {
    fn label(&self) -> &'static str {
        match self {
            UploadPath::V011 => "v0.11",
            UploadPath::V012 { .. } => "v0.12",
        }
    }
}

/// What the kernel checks found.
#[derive(Clone, Debug)]
pub(crate) struct Remote {
    pub kernel: KernelVersion,
    pub upload: UploadPath,
    pub delete: bool,
    pub modules: BTreeMap<String, String>,
    pub source_room: String,
}

fn stop(e: &ApiError) -> Fail {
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
            } else if (e.status == Some(404) && e.is("request.unknown_path")) || e.status == Some(405) {
                Ok(Probe::Absent)
            } else if matches!(e.status, Some(401 | 403)) || e.class() == Class::Transient {
                Err(stop(&e))
            } else {
                Err(Fail::halt("upload.unsupported_kernel", e.status))
            }
        }
    }
}

fn remote_checks(c: &Client<'_>, cfg: &ScanConfig) -> Result<Remote, Fail> {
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
    if me.tenant != cfg.target.tenant {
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
                    crate::upload::upload_path(&cfg.target.server, url).map_err(|e| stop(&e))?;
                }
                (true, false)
            }
            Probe::Absent => return Err(Fail::new("upload.unsupported_kernel")),
        },
    };
    // modules
    let modules = api.modules().map_err(|e| stop(&e))?;
    let dms_ok = modules
        .iter()
        .any(|m| m.name == "dms" && m.active && ["import", "render"].iter().all(|o| m.operations.iter().any(|x| x == o)));
    if !dms_ok {
        return Err(Fail::new("target.module_missing").at("dms"));
    }
    let mut versions = BTreeMap::new();
    for name in ["dms", "mail"] {
        let v = modules
            .iter()
            .find(|m| m.name == name)
            .and_then(|m| m.version.clone())
            .unwrap_or_else(|| "unknown".to_string());
        versions.insert(name.to_string(), v);
    }
    let upload = if tickets {
        let dms_version = versions.get("dms").map(String::as_str);
        if cfg.target.ticket_param.is_some() && dms_version.and_then(version_triple).is_some_and(|t| t < (0, 5, 0)) {
            c.log.event(
                c.clock.now(),
                "WARN",
                "check",
                Event {
                    code: Some("config.ticket_param_old_module"),
                    ..Default::default()
                },
            );
        }
        UploadPath::V012 {
            param: ticket_param(cfg.target.ticket_param.as_deref(), dms_version)?,
        }
    } else {
        UploadPath::V011
    };
    // scan source and its room
    let obj = match api.get_object(&cfg.target.source) {
        Ok(o) => o,
        Err(e) if matches!(e.class(), Class::Halt | Class::Transient) => return Err(stop(&e)),
        Err(_) => return Err(Fail::new("target.source_not_readable")),
    };
    // `types` of an object view lists every type of the object, implied ones included
    let types = obj
        .get("types")
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::halt("response.malformed", None))?;
    let is_source = types.iter().any(|t| t.get("type").and_then(Value::as_str) == Some("dms:ScanSource"));
    if !is_source {
        return Err(Fail::new("target.source_not_readable"));
    }
    let source_room = match &cfg.target.source_room {
        Some(r) => r.clone(),
        None => {
            let room = obj
                .get("room")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
                .ok_or_else(|| Fail::new("target.source_room_unknown"))?
                .to_string();
            match api.end_ids(&cfg.target.source, "room") {
                Ok(ids) if !ids.is_empty() && ids[0] != room => return Err(Fail::new("target.source_room_unknown")),
                Err(e) if e.class() == Class::Halt => return Err(stop(&e)),
                _ => {}
            }
            room
        }
    };
    Ok(Remote {
        kernel,
        upload,
        delete,
        modules: versions,
        source_room,
    })
}

/// The name under which `dms:import` takes a pickup ticket: `target.ticket_param` when set, else
/// `ticket` for `dms` 0.5.0 and later; otherwise the tool does not guess (`upload.param_unknown`).
fn ticket_param(configured: Option<&str>, dms_version: Option<&str>) -> Result<String, Fail> {
    if let Some(p) = configured {
        return Ok(p.to_string());
    }
    match dms_version.and_then(version_triple) {
        Some(t) if t >= (0, 5, 0) => Ok("ticket".to_string()),
        _ => Err(Fail::new("upload.param_unknown")),
    }
}

fn print_check(log: &Log, r: &Remote) {
    log.out(&format!("kernel: {} (revision {})", r.kernel.version, r.kernel.revision));
    log.out(&format!("upload_path: {}", r.upload.label()));
    if let UploadPath::V012 { param } = &r.upload {
        log.out(&format!("ticket_param: {param}"));
    }
    log.out(&format!("delete: {}", if r.delete { "yes" } else { "no" }));
    for (m, v) in &r.modules {
        log.out(&format!("module {m}: {v}"));
    }
    log.out(&format!("source_room: {}", r.source_room));
}

fn run_inner(env: &Env, cmd: &Command, config: &Path) -> Result<i32, Fail> {
    let local = local_checks(env, config)?;
    let transport = (env.connect)(&local.cfg.target.server);
    let client = Client::new(&*transport, local.token.clone(), &*env.clock, &env.log);
    let remote = remote_checks(&client, &local.cfg)?;
    match cmd {
        Command::Check => {
            print_check(&env.log, &remote);
            Ok(0)
        }
        Command::Simulate => simulate(env, &client, &local, &remote),
        Command::Apply(opts) => apply::apply(env, &client, &local, &remote, opts),
    }
}

/// The target snapshot.
#[derive(Default)]
pub(crate) struct Snapshot {
    /// contentHash (hex) → (document id, has `dms:md`), for documents in the room of the scan source
    /// without `archiveId`.
    pub in_source: HashMap<String, (String, bool)>,
    pub elsewhere: HashSet<String>,
    /// Documents outside the room of the scan source without `contentHash` (not comparable).
    pub unhashed: u64,
    pub errors: Vec<Value>,
}

/// Ends the snapshot early: a malformed answer is an error of the run, never "nothing there".
fn snapshot_error(snap: &mut Snapshot, e: &ApiError, context: &str) -> Result<(), Fail> {
    if e.is("response.malformed") {
        snap.errors.push(json!({"code": "snapshot.malformed", "context": context}));
        Ok(())
    } else {
        Err(stop(e))
    }
}

pub(crate) fn pull(env: &Env, api: &dyn Api, room: &str) -> Result<Snapshot, Fail> {
    const PAGE: u32 = 500;
    let progress = Progress::new();
    let mut snap = Snapshot::default();
    let mut ids: Vec<String> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = match api.list_ids("dms:Document", after.as_deref(), PAGE) {
            Ok(p) => p,
            Err(e) => {
                snapshot_error(&mut snap, &e, "list")?;
                return Ok(snap);
            }
        };
        let n = page.len();
        // keyset paging by id: each page must be ascending and start after the last id
        let ascending = page.windows(2).all(|w| w[0] < w[1]) && page.first().is_none_or(|f| after.as_ref().is_none_or(|a| f > a));
        if n > PAGE as usize || !ascending {
            snap.errors.push(json!({"code": "snapshot.malformed", "context": "paging"}));
            return Ok(snap);
        }
        after = page.last().cloned().or(after);
        ids.extend(page);
        progress.tick(&env.log, env.clock.now(), "snapshot", &format!("ids={}", ids.len()));
        if n < PAGE as usize {
            break;
        }
    }
    for (i, chunk) in ids.chunks(200).enumerate() {
        let objects = match api.batch(chunk) {
            Ok(o) => o,
            Err(e) => {
                snapshot_error(&mut snap, &e, "batch")?;
                return Ok(snap);
            }
        };
        progress.tick(&env.log, env.clock.now(), "snapshot", &format!("read={}", (i + 1) * 200));
        for o in objects {
            let Some(id) = o.get("id").and_then(Value::as_str).map(str::to_string) else {
                snap.errors.push(json!({"code": "snapshot.malformed", "context": "batch"}));
                return Ok(snap);
            };
            let Some(parts) = o.get("parts").and_then(Value::as_array) else {
                snap.errors.push(json!({"code": "snapshot.malformed", "context": "batch", "object": id}));
                return Ok(snap);
            };
            let attr = |name: &str| {
                parts
                    .iter()
                    .find_map(|p| p.pointer(&format!("/attributes/{name}")).filter(|v| !v.is_null()).cloned())
            };
            let Some(r) = o.get("room").and_then(Value::as_str) else {
                snap.errors.push(json!({"code": "snapshot.no_room", "object": id}));
                continue;
            };
            let in_room = r == room && attr("archiveId").is_none();
            let hash = match attr("contentHash") {
                None => None,
                Some(Value::String(h)) => Some(h.trim_start_matches("sha256:").to_ascii_lowercase()),
                Some(_) => {
                    snap.errors.push(json!({"code": "snapshot.malformed", "context": "contentHash", "object": id}));
                    continue;
                }
            };
            let Some(hash) = hash else {
                if in_room {
                    snap.errors.push(json!({"code": "snapshot.no_hash", "object": id}));
                } else {
                    snap.unhashed += 1;
                }
                continue;
            };
            // `texts` lists the text kinds present (kernel 0.11: an array of names)
            let Some(texts) = o.get("texts").and_then(Value::as_array) else {
                snap.errors.push(json!({"code": "snapshot.malformed", "context": "texts", "object": id}));
                continue;
            };
            let has_md = texts.iter().any(|x| x.as_str() == Some("dms:md"));
            if in_room {
                snap.in_source.entry(hash).or_insert((id, has_md));
            } else {
                snap.elsewhere.insert(hash);
            }
        }
    }
    Ok(snap)
}

/// Classification of a walked file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Skipped(&'static str),
    DuplicateSource,
    Known,
    Rejected,
    DuplicateTarget,
    New { elsewhere: bool },
}

impl Status {
    fn label(&self) -> String {
        match self {
            Status::Skipped(r) => format!("skipped:{r}"),
            Status::DuplicateSource => "duplicate_source".into(),
            Status::Known => "known".into(),
            Status::Rejected => "rejected".into(),
            Status::DuplicateTarget => "duplicate_target".into(),
            Status::New { elsewhere: true } => "new:duplicate_elsewhere".into(),
            Status::New { elsewhere: false } => "new".into(),
        }
    }
}

pub(crate) struct Item {
    pub found: Found,
    pub sha: Option<String>,
    pub size: u64,
    pub path_hash: String,
    pub status: Status,
    /// `usable:<i>`, `none:<reason>` or `none:missing` for new files.
    pub text: Option<String>,
    /// The text index verdict for new files, kept so the index is consulted once per file.
    pub text_note: Option<TextNote>,
}

/// What the text index said about a new file (without the text itself).
#[derive(Clone, Debug)]
pub(crate) enum TextNote {
    Usable { source_index: usize, tool: String, tool_version: String },
    Unusable(&'static str),
    Missing,
}

/// The walk, hashing and classification shared by `simulate` and `apply`.
pub(crate) struct Scan {
    pub items: Vec<Item>,
    pub walk: crate::source::Walk,
    pub snapshot: Snapshot,
    pub index: TextIndex,
    pub text_candidates: (u64, u64),
}

pub(crate) fn scan(env: &Env, api: &dyn Api, local: &Local, remote: &Remote, state: &State) -> Result<Scan, Fail> {
    let guard: Vec<(u64, u64)> = [&local.state_dir, &local.report_dir].iter().filter_map(|p| dev_ino(p)).collect();
    let spec = WalkSpec {
        roots: &local.roots,
        extensions: &local.cfg.source.extensions,
        exclude_dirs: &local.cfg.source.exclude_dirs,
        guard: &guard,
    };
    let progress = Progress::new();
    let w = walk(&spec, |w| {
        progress.tick(
            &env.log,
            env.clock.now(),
            "walk",
            &format!("files={} other={}", w.files.len(), w.other_files.values().sum::<u64>()),
        )
    })?;
    let index = TextIndex::build(&local.cfg.texts).map_err(|_| Fail::new("source.unreadable").at("texts.sources"))?;
    let snapshot = pull(env, api, &remote.source_room)?;

    let mut items = Vec::new();
    let mut seen_hashes: HashSet<String> = HashSet::new();
    let mut candidates = (0u64, 0u64);
    for (i, f) in w.files.iter().enumerate() {
        progress.tick(&env.log, env.clock.now(), "hash", &format!("done={i} of={}", w.files.len()));
        let ph = path_hash(&state.salt, &f.abs);
        let (sha, size, status) = if f.size > MAX_FILE {
            (None, f.size, Status::Skipped("too_large"))
        } else {
            match hash_file(&f.abs) {
                Err(_) => (None, f.size, Status::Skipped("unreadable")),
                Ok((0, _)) => (None, 0, Status::Skipped("empty")),
                Ok((n, _)) if n > MAX_FILE => (None, n, Status::Skipped("too_large")),
                Ok((n, h)) => {
                    let st = if !seen_hashes.insert(h.clone()) {
                        Status::DuplicateSource
                    } else {
                        let e = state.get(&h)?;
                        match e {
                            Some(e) if e.stage == "imported" || e.stage == "text" => Status::Known,
                            Some(e) if e.import_result.as_deref() == Some("rejected") => Status::Rejected,
                            // an import was sent by an earlier run that ended before noting the answer:
                            // the document in the target may be ours, so the entry stays in work
                            Some(e) if e.import_sent_at.is_some() => Status::New {
                                elsewhere: snapshot.elsewhere.contains(&h),
                            },
                            _ if snapshot.in_source.contains_key(&h) => Status::DuplicateTarget,
                            _ => Status::New {
                                elsewhere: snapshot.elsewhere.contains(&h),
                            },
                        }
                    };
                    (Some(h), n, st)
                }
            }
        };
        let mut text = None;
        let mut text_note = None;
        if let Some(h) = &sha {
            match &status {
                Status::New { .. } => {
                    let note = match index.lookup(h, size) {
                        Lookup::Usable(t) => TextNote::Usable {
                            source_index: t.source_index,
                            tool: t.tool,
                            tool_version: t.tool_version,
                        },
                        Lookup::Unusable(r) => TextNote::Unusable(r),
                        Lookup::Missing => TextNote::Missing,
                    };
                    text = Some(match &note {
                        TextNote::Usable { source_index, .. } => format!("usable:{source_index}"),
                        TextNote::Unusable(r) => format!("none:{r}"),
                        TextNote::Missing => "none:missing".to_string(),
                    });
                    text_note = Some(note);
                    state.insert_seen(&Entry {
                        key: h.clone(),
                        path: f.abs.to_string_lossy().into_owned(),
                        path_hash: ph.clone(),
                        size,
                        sha256: h.clone(),
                        stage: "seen".into(),
                        updated_at: rfc3339(env.clock.now()),
                        ..Default::default()
                    })?;
                }
                Status::DuplicateTarget => {
                    if let (Lookup::Usable(_), Some((_, has_md))) = (index.lookup(h, size), snapshot.in_source.get(h)) {
                        if *has_md {
                            candidates.0 += 1;
                        } else {
                            candidates.1 += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        items.push(Item {
            found: f.clone(),
            sha,
            size,
            path_hash: ph,
            status,
            text,
            text_note,
        });
    }
    Ok(Scan {
        items,
        walk: w,
        snapshot,
        index,
        text_candidates: candidates,
    })
}

/// The common part of the scan reports.
pub(crate) fn report_base(env: &Env, command: &str, local: &Local, remote: &Remote, s: &Scan, salt: &[u8]) -> Value {
    let mut counts = json!({
        "seen": s.items.len(), "new": 0, "known": 0, "rejected": 0,
        "duplicate_target": 0, "duplicate_elsewhere": 0, "duplicate_source": 0,
        "skipped": {"unreadable": 0, "too_large": 0, "empty": 0},
        "symlink": s.walk.symlink, "excluded_dirs": s.walk.excluded_dirs, "name_lossy": s.walk.name_lossy,
        "other_files": s.walk.other_files, "target_unhashed": s.snapshot.unhashed,
    });
    let mut bytes_new = 0u64;
    let mut usable: BTreeMap<(usize, String, String), u64> = BTreeMap::new();
    let mut unusable: BTreeMap<&str, u64> = REASONS.iter().map(|r| (*r, 0)).collect();
    let mut missing = 0u64;
    let inc = |v: &mut Value, k: &str| {
        let x = v[k].as_u64().unwrap_or(0);
        v[k] = json!(x + 1);
    };
    for it in &s.items {
        match &it.status {
            Status::Skipped(r) => inc(&mut counts["skipped"], r),
            Status::DuplicateSource => inc(&mut counts, "duplicate_source"),
            Status::Known => inc(&mut counts, "known"),
            Status::Rejected => inc(&mut counts, "rejected"),
            Status::DuplicateTarget => inc(&mut counts, "duplicate_target"),
            Status::New { elsewhere } => {
                inc(&mut counts, "new");
                if *elsewhere {
                    inc(&mut counts, "duplicate_elsewhere");
                }
                bytes_new += it.size;
                match &it.text_note {
                    Some(TextNote::Usable {
                        source_index,
                        tool,
                        tool_version,
                    }) => *usable.entry((*source_index, tool.clone(), tool_version.clone())).or_insert(0) += 1,
                    Some(TextNote::Unusable(r)) => *unusable.entry(r).or_insert(0) += 1,
                    Some(TextNote::Missing) => missing += 1,
                    None => {}
                }
            }
        }
    }
    let mut errors: Vec<Value> = s.snapshot.errors.clone();
    for d in &s.walk.unreadable_dirs {
        errors.push(json!({"code": "source.dir_unreadable", "path_hash": path_hash(salt, d)}));
    }
    let mut kernel =
        json!({"version": remote.kernel.version, "revision": remote.kernel.revision, "upload_path": remote.upload.label(), "delete": remote.delete});
    if let UploadPath::V012 { param } = &remote.upload {
        kernel["ticket_param"] = json!(param);
    }
    let entries: Vec<Value> = s
        .items
        .iter()
        .map(|it| json!({"path_hash": it.path_hash, "sha256": it.sha, "status": it.status.label(), "text": it.text}))
        .collect();
    json!({
        "tool": {"name": TOOL_NAME, "version": TOOL_VERSION},
        "command": command,
        "at": rfc3339(env.clock.now()),
        "config_sha256": local.config_sha,
        "kernel": kernel,
        "modules": remote.modules,
        "target": {"tenant": local.cfg.target.tenant, "source": local.cfg.target.source, "source_room": remote.source_room},
        "errors": errors,
        "counts": counts,
        "texts": {
            "usable": usable.into_iter().map(|((i, tool, tv), n)| json!({"source_index": i, "tool": tool, "tool_version": tv, "count": n})).collect::<Vec<_>>(),
            "unusable": unusable,
            "missing": missing,
            "unindexed": s.index.unindexed,
        },
        "text_candidates": {"replace": s.text_candidates.0, "missing": s.text_candidates.1},
        "bytes_new": bytes_new,
        "results": null,
        "entries": entries,
    })
}

fn simulate(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote) -> Result<i32, Fail> {
    let state = open_state(env, local)?;
    let api = KernelApi { c: client };
    let s = scan(env, &api, local, remote, &state)?;
    let report = report_base(env, "scan simulate", local, remote, &s, &state.salt);
    let errors = report["errors"].as_array().map(|a| a.len()).unwrap_or(0);
    crate::report::write(&local.report_dir, "scan-simulate", env.clock.now(), &report)?;
    env.log.event(
        env.clock.now(),
        "INFO",
        "report",
        Event {
            context: Some("scan-simulate"),
            ..Default::default()
        },
    );
    Ok(if errors > 0 { 1 } else { 0 })
}

pub(crate) fn open_state(env: &Env, local: &Local) -> Result<State, Fail> {
    let target = format!("{}#{}", local.cfg.target.server, local.cfg.target.source);
    let owner = Owner {
        kind: "scan",
        tenant: &local.cfg.target.tenant,
        target: &target,
        tool_version: TOOL_VERSION,
    };
    let state = State::open(&local.state_dir, &owner, env.salt.as_deref())?;
    crate::state::make_dir(&local.report_dir).map_err(|_| Fail::new("state.io"))?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_param_choice() {
        assert_eq!(ticket_param(Some("pickup"), None).unwrap(), "pickup");
        assert_eq!(ticket_param(Some("pickup"), Some("0.5.0")).unwrap(), "pickup");
        assert_eq!(ticket_param(None, Some("0.5.0")).unwrap(), "ticket");
        assert_eq!(ticket_param(None, Some("v0.6.2-3-gabc")).unwrap(), "ticket");
        for v in [None, Some("unknown"), Some("0.4.9")] {
            assert_eq!(ticket_param(None, v).unwrap_err().code, "upload.param_unknown");
        }
    }
}
