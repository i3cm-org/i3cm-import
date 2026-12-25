//! Commands for scans: `check`, `simulate`, `apply`.

mod apply;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::api::{Api, ApiError, Client, KernelApi, KernelVersion, version_triple};
pub(crate) use crate::common::UploadPath;
pub use crate::common::{Connect, Env, TOOL_NAME, TOOL_VERSION};
use crate::common::{
    HashTally, Rooms, channel_room, check_paths, content_sha, has_type, hash_cached, holder_room, kernel_checks, print_kernel, read_checked, read_token,
    rooms_of, stop,
};
use crate::config::{ScanConfig, load_scan};
use crate::errors::Fail;
use crate::log::{Event, Progress, rfc3339};
use crate::paths::{dev_ino, path_hash, resolve};
use crate::render::{Form, form_of};
use crate::source::{Found, MAX_FILE, WalkSpec, walk};
use crate::state::{Entry, Owner, State};
use crate::textindex::{Lookup, REASONS, TextIndex};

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
    check_paths(
        &[("state_dir".to_string(), state_dir.clone()), ("report_dir".to_string(), report_dir.clone())],
        &sources,
    )?;
    let token = read_token(&cfg.target.token_file)?;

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

/// What the kernel checks found.
#[derive(Clone, Debug)]
pub(crate) struct Remote {
    pub kernel: KernelVersion,
    pub upload: UploadPath,
    pub delete: bool,
    pub modules: BTreeMap<String, String>,
    pub source_room: String,
    /// The target is an inbound channel (`dms` 0.6): `dms:import` names it `channel`, else `source`.
    pub channel: bool,
    /// `dms:import` stores a content the target holds already once more (`dms` 0.7) instead of refusing
    /// it with `dms.duplicate`; also assumed on the ticket path when the module names no usable version.
    pub stores_again: bool,
    /// The form of `dms:render` for the text step; `None` when no text source is configured.
    pub render_form: Option<Form>,
}

impl Remote {
    /// The `kernel` part of the reports.
    pub(crate) fn kernel_json(&self) -> Value {
        let mut kernel = json!({"version": self.kernel.version, "revision": self.kernel.revision, "upload_path": self.upload.label(),
                                "delete": self.delete, "render_form": self.render_form.map(Form::label)});
        if let UploadPath::V012 { param } = &self.upload {
            kernel["ticket_param"] = json!(param);
        }
        kernel
    }
}

fn remote_checks(c: &Client<'_>, cfg: &ScanConfig) -> Result<Remote, Fail> {
    let api = KernelApi { c };
    let found = kernel_checks(c, &cfg.target.server, &cfg.target.tenant)?;
    if !found.has("dms", &["import", "render"]) {
        return Err(Fail::new("target.module_missing").at("dms"));
    }
    let versions = found.versions(&["dms", "mail"]);
    let tickets = found.tickets;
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
    // the form of `dms:render` follows the `dms` version; with text sources it must be known
    // before anything is written
    let render_form = if cfg.texts.sources.is_empty() {
        None
    } else {
        Some(form_of(&found).ok_or_else(|| Fail::new("texts.render_contract_unknown").at("dms"))?)
    };
    // scan source and its room
    let obj = read_checked(&api, &cfg.target.source, "target.source_not_readable")?;
    // since `dms` 0.6 a scan source is an inbound channel with the same id; one that did not become
    // a channel takes no documents any more
    let channel = has_type(&obj, "dms:Channel")?;
    let channels_only = versions.get("dms").and_then(|v| version_triple(v)).is_some_and(|t| t >= (0, 6, 0));
    if !channel && (channels_only || !has_type(&obj, "dms:ScanSource")?) {
        return Err(Fail::new("target.source_not_readable"));
    }
    if channel {
        channel_open(&obj)?;
    }
    let stores_again = match versions.get("dms").and_then(|v| version_triple(v)) {
        Some(t) => t >= (0, 7, 0),
        None => tickets,
    };
    let source_room = match &cfg.target.source_room {
        Some(r) => r.clone(),
        None if channel => channel_room(&api, &cfg.target.source, "target.source_room_unknown")?,
        None => holder_room(&api, &cfg.target.source, &obj, "target.source_room_unknown")?,
    };
    Ok(Remote {
        kernel: found.kernel,
        upload,
        delete: found.delete,
        modules: versions,
        source_room,
        channel,
        stores_again,
        render_form,
    })
}

/// Whether an inbound channel takes documents of `dms:import`: neither paused nor retired
/// (`failing` takes them as usual), and not a channel of another module, which names its own types in
/// `ingestTypes` (a mailbox; an empty list counts as none).
fn channel_open(obj: &Value) -> Result<(), Fail> {
    let parts = obj.get("parts").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let channel = parts.iter().find(|p| p["type"] == "dms:Channel").and_then(|p| p.get("attributes"));
    let types = channel.and_then(|a| a["ingestTypes"].as_array());
    if types.is_some_and(|ts| !ts.is_empty() && !ts.iter().any(|t| t == "dms:Document")) {
        return Err(Fail::new("target.source_not_readable"));
    }
    match channel.and_then(|a| a["state"].as_str()) {
        Some(s @ ("paused" | "retired")) => Err(Fail::new("target.channel_closed").at(s)),
        _ => Ok(()),
    }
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

fn print_check(log: &crate::log::Log, r: &Remote) {
    let found = crate::common::KernelFound {
        kernel: r.kernel.clone(),
        tickets: matches!(r.upload, UploadPath::V012 { .. }),
        delete: r.delete,
        modules: Vec::new(),
    };
    print_kernel(log, &found, &r.upload, &r.modules);
    log.out(&format!("source_type: {}", if r.channel { "dms:Channel" } else { "dms:ScanSource" }));
    log.out(&format!("source_room: {}", r.source_room));
    log.out(&format!("render_form: {}", r.render_form.map(Form::label).unwrap_or("none (no text sources)")));
}

fn run_inner(env: &Env, cmd: &Command, config: &Path) -> Result<i32, Fail> {
    let local = local_checks(env, config)?;
    let transport = (env.connect)(&local.cfg.target.server, local.cfg.target.ca_file.as_deref())?;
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
    /// content hash (hex) → (document id, has `dms:md`) of every document in the room of the scan
    /// source without `archiveId`; from `dms` 0.7 on several may have the same content.
    pub in_source: HashMap<String, Vec<(String, bool)>>,
    pub elsewhere: HashSet<String>,
    /// Documents outside the room of the scan source without a content hash (not comparable).
    pub unhashed: u64,
    /// Documents that name an empty list of rooms (they lie only in rooms this account cannot
    /// read): counted as "elsewhere".
    pub roomless: u64,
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
            let rooms = match rooms_of(&o) {
                Rooms::Known(r) => r,
                Rooms::Unknown => {
                    snap.errors.push(json!({"code": "snapshot.no_room", "object": id}));
                    continue;
                }
                Rooms::Malformed => {
                    snap.errors.push(json!({"code": "snapshot.malformed", "context": "rooms", "object": id}));
                    continue;
                }
            };
            if rooms.is_empty() {
                snap.roomless += 1;
            }
            // a document may lie in further rooms (work rooms) besides the room of the source
            let in_room = rooms.iter().any(|r| r == room) && attr("archiveId").is_none();
            let hash = match (content_sha(&o), attr("contentHash")) {
                (Some(Some(h)), _) => Some(h),
                (None, None) => None,
                (None, Some(Value::String(h))) => Some(h.trim_start_matches("sha256:").to_ascii_lowercase()),
                _ => {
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
                snap.in_source.entry(hash).or_default().push((id, has_md));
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
    /// A document this tool created in an earlier run without a text, for which a usable text
    /// exists now and which has no text in the target: the text step runs for it again.
    pub late_text: bool,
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
    pub hashing: HashTally,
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
    let mut hashing = HashTally::default();
    let bulk = state.bulk()?;
    for (i, f) in w.files.iter().enumerate() {
        progress.tick(
            &env.log,
            env.clock.now(),
            "hash",
            &format!("done={i} of={} read={} cached={}", w.files.len(), hashing.read, hashing.cached),
        );
        let ph = path_hash(&state.salt, &f.abs);
        let mut late_text = false;
        let (sha, size, status) = if f.size > MAX_FILE {
            (None, f.size, Status::Skipped("too_large"))
        } else {
            match hash_cached(env, state, &f.abs, &mut hashing)? {
                None => (None, f.size, Status::Skipped("unreadable")),
                Some((0, _)) => (None, 0, Status::Skipped("empty")),
                Some((n, _)) if n > MAX_FILE => (None, n, Status::Skipped("too_large")),
                Some((n, h)) => {
                    let st = if !seen_hashes.insert(h.clone()) {
                        Status::DuplicateSource
                    } else {
                        let e = state.get(&h)?;
                        match e {
                            Some(e) if e.stage == "imported" || e.stage == "text" => {
                                late_text = late_text_due(&e, &snapshot, &index, n);
                                Status::Known
                            }
                            Some(e) if e.import_result.as_deref() == Some("rejected") => Status::Rejected,
                            // an import was sent by an earlier run that ended before noting the answer:
                            // the document in the target may be ours, so the entry stays in work
                            Some(e) if e.import_sent_at.is_some() || e.first_sent_at.is_some() => Status::New {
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
                    if let (Lookup::Usable(_), Some(docs)) = (index.lookup(h, size), snapshot.in_source.get(h)) {
                        if docs.iter().all(|(_, has_md)| *has_md) {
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
            late_text,
        });
    }
    drop(bulk);
    Ok(Scan {
        items,
        walk: w,
        snapshot,
        index,
        text_candidates: candidates,
        hashing,
    })
}

/// Whether a known entry gets a text after all: the entry ended without a usable text
/// (`none:<reason>`), its document was created by this tool, the document is still in the scan
/// source without a text, and a usable text exists now.
fn late_text_due(e: &Entry, snapshot: &Snapshot, index: &TextIndex, size: u64) -> bool {
    e.stage == "text"
        // a media type the module keeps no text for stays without one
        && e.text_result.as_deref().is_some_and(|t| t.starts_with("none:") && t != "none:not_renderable")
        // `existing` gets as far as `none:` only after an import without an answer: perhaps ours
        && matches!(e.import_result.as_deref(), Some("created" | "duplicate_elsewhere" | "existing"))
        && snapshot
            .in_source
            .get(&e.sha256)
            .is_some_and(|docs| docs.iter().any(|(id, has_md)| !has_md && e.object_id.as_ref().is_none_or(|own| own == id)))
        && matches!(index.lookup(&e.sha256, size), Lookup::Usable(_))
}

/// The common part of the scan reports.
pub(crate) fn report_base(env: &Env, command: &str, local: &Local, remote: &Remote, s: &Scan, salt: &[u8]) -> Value {
    let mut counts = json!({
        "seen": s.items.len(), "new": 0, "known": 0, "rejected": 0,
        "duplicate_target": 0, "duplicate_elsewhere": 0, "duplicate_source": 0,
        "skipped": {"unreadable": 0, "too_large": 0, "empty": 0},
        "symlink": s.walk.symlink, "excluded_dirs": s.walk.excluded_dirs, "name_lossy": s.walk.name_lossy,
        "other_files": s.walk.other_files, "target_unhashed": s.snapshot.unhashed,
        "target_roomless": s.snapshot.roomless,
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
    let kernel = remote.kernel_json();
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
            "no_markdown": s.index.no_markdown,
            "late": s.items.iter().filter(|i| i.late_text).count(),
        },
        "text_candidates": {"replace": s.text_candidates.0, "missing": s.text_candidates.1},
        "bytes_new": bytes_new,
        "hashing": {"read": s.hashing.read, "cached": s.hashing.cached},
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
