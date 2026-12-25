//! Commands for mails from mirror trees: `check`, `simulate`, `apply`, and `texts` (Markdown
//! already made for mail attachments).

mod apply;
pub mod big;
pub mod freeze;
mod texts;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::api::{Api, ApiError, Client, KernelApi};
use crate::common::{
    Env, HashTally, KernelFound, Rooms, TOOL_NAME, TOOL_VERSION, UploadPath, check_paths, has_type, hash_cached, holder_room, kernel_checks, kernel_json,
    print_kernel, read_checked, read_token, rooms_of, stop,
};
use crate::config::{MailConfig, load_mail};
use crate::errors::Fail;
use crate::keys::{Keys, error_label, norm};
use crate::log::{Event, Progress, rfc3339};
use crate::mailmap::{FolderState, resolve, state_of};
use crate::mirror::{FolderRef, FolderWalk, Listing, MailDir, list, walk_folder};
use crate::paths::{dev_ino, path_hash, resolve as resolve_path};
use crate::source::open_read;
use crate::state::{Entry, Owner, State};

/// Media type of an original.
pub const RFC822: &str = "message/rfc822";
/// Largest metadata file read.
pub const METADATA_MAX: u64 = 4 * 1024 * 1024;

/// The flags of the metadata and the flags they become in the target, in the order they are sent.
pub const FLAG_TABLE: [(&str, &str); 6] = [
    ("seen", "\\Seen"),
    ("replied", "\\Answered"),
    ("flagged", "\\Flagged"),
    ("draft", "\\Draft"),
    ("trashed", "\\Deleted"),
    ("passed", "$Forwarded"),
];

/// Options of `mail simulate`.
#[derive(Clone, Debug, Default)]
pub struct SimulateOpts {
    pub keys: Option<PathBuf>,
    pub keys_label: Option<String>,
    /// Walk only this account (the first level below a mirror), in every mirror.
    pub only: Option<String>,
}

/// Options of `mail apply`.
#[derive(Clone, Debug, Default)]
pub struct ApplyOpts {
    pub keys: Option<PathBuf>,
    pub upload_all: bool,
    pub accept_skips: bool,
    pub retry_rejected: bool,
    pub max_mails: Option<u64>,
    pub max_bytes: Option<u64>,
    /// Only carry archive PDFs over to mails imported earlier; import no mail.
    pub archive_only: bool,
    /// Only the mails of this account (the first level below a mirror root).
    pub only: Option<String>,
    /// With `archive_only`: freeze the mails of the tenant with `mail:freezeStock` while carrying
    /// archive PDFs over (see [`freeze::EFFECTS`]).
    pub freeze_stock: bool,
    /// The budget of mails `freezeStock` checks in this run (required with `freeze_stock`).
    pub max_freeze: Option<u64>,
    /// A pending list (`mail-pending-*.jsonl`): only its mails and archive PDFs are worked on,
    /// rejected ones among them are tried again.
    pub pending: Option<PathBuf>,
}

/// Options of `mail check`.
#[derive(Clone, Debug, Default)]
pub struct CheckOpts {
    /// The dry run of `freezeStock`: numbers only, nothing written.
    pub freeze_preview: bool,
    /// The budget of mails the dry run checks (required with `freeze_preview`).
    pub max_freeze: Option<u64>,
}

/// Options of `mail texts simulate` and `mail texts apply` (the run options apply only to `apply`).
#[derive(Clone, Debug, Default)]
pub struct TextsOpts {
    pub keys: Option<PathBuf>,
    /// Only the mails of this account (the first level below a mirror root).
    pub only: Option<String>,
    pub retry_rejected: bool,
    /// Send at most N texts in this run.
    pub max_docs: Option<u64>,
    /// Send at most N bytes of Markdown in this run.
    pub max_bytes: Option<u64>,
    /// A pending list (`mail-texts-pending-*.jsonl`): only the attachments of its mails are worked
    /// on, rejected texts among them are sent again.
    pub pending: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum Command {
    Check,
    /// `mail check` with options (`--freeze-preview`).
    CheckWith(CheckOpts),
    Simulate(SimulateOpts),
    Apply(ApplyOpts),
    /// `mail texts simulate`.
    TextsSimulate(TextsOpts),
    /// `mail texts apply`.
    TextsApply(TextsOpts),
}

/// Runs a mail command; returns the exit code.
pub fn run(env: &Env, cmd: &Command, config: &Path) -> i32 {
    match run_inner(env, cmd, config) {
        Ok(code) => code,
        Err(f) => {
            env.log.fail(env.clock.now(), &f);
            f.exit
        }
    }
}

/// A folder with what the mapping says about it.
#[derive(Clone, Debug)]
pub(crate) struct Folder {
    pub r: FolderRef,
    pub state: FolderState,
}

/// Local checks: configuration, overlap, token file, readable mirrors, the mapping.
pub(crate) struct Local {
    pub cfg: MailConfig,
    pub config_sha: String,
    pub map_sha: String,
    pub token: String,
    pub roots: Vec<PathBuf>,
    pub state_dir: PathBuf,
    pub report_dir: PathBuf,
    pub keys_path: Option<PathBuf>,
    pub listing: Listing,
    pub folders: Vec<Folder>,
    /// Lines of `map` that match no folder.
    pub unused: Vec<usize>,
    /// `--only`: the one account walked in every mirror.
    pub only: Option<String>,
}

impl Local {
    fn guard(&self) -> Vec<(u64, u64)> {
        [&self.state_dir, &self.report_dir].iter().filter_map(|p| dev_ino(p)).collect()
    }
}

fn local_checks(env: &Env, config: &Path, keys: Option<&Path>, only: Option<&str>) -> Result<Local, Fail> {
    let cfg = load_mail(config, &env.home)?;
    if let Some(a) = only
        && (a.is_empty() || a.contains('/') || a == "." || a == ".." || a.contains('\0'))
    {
        return Err(Fail::new("config.invalid").at("--only"));
    }
    let config_sha = cfg.sha256();
    let state_dir = resolve_path(&cfg.state_dir);
    let report_dir = resolve_path(&cfg.report_dir);
    let roots: Vec<PathBuf> = cfg.source.mirrors.iter().map(|m| resolve_path(&m.dir)).collect();
    let mut sources: Vec<(String, PathBuf)> = roots.iter().enumerate().map(|(i, p)| (format!("source.mirrors[{i}].dir"), p.clone())).collect();
    let keys_path = keys.map(|k| resolve_path(&if k.is_absolute() { k.to_path_buf() } else { env.home.join(k) }));
    if let Some(k) = &keys_path {
        sources.push(("--keys".to_string(), k.clone()));
    }
    check_paths(
        &[("state_dir".to_string(), state_dir.clone()), ("report_dir".to_string(), report_dir.clone())],
        &sources,
    )?;
    let token = read_token(&cfg.target.token_file)?;
    for (i, p) in roots.iter().enumerate() {
        if std::fs::read_dir(p).is_err() {
            return Err(Fail::new("source.unreadable").at(format!("source.mirrors[{i}].dir")));
        }
    }
    if let Some(k) = &keys_path
        && std::fs::metadata(k).map(|m| !m.is_file()).unwrap_or(true)
    {
        return Err(Fail::new("source.unreadable").at("--keys"));
    }
    let guard: Vec<(u64, u64)> = [&state_dir, &report_dir].iter().filter_map(|p| dev_ino(p)).collect();
    let listing = list(&roots, &guard, only)?;
    let mut used = vec![false; cfg.map.len()];
    let mut folders = Vec::new();
    for f in &listing.folders {
        let name = &cfg.source.mirrors[f.mirror].name;
        let line = resolve(&cfg.map, name, &f.account, &f.folder)?;
        if let Some(l) = line {
            used[l.index] = true;
        }
        folders.push(Folder {
            r: f.clone(),
            state: state_of(line, &cfg.include),
        });
    }
    let map_sha = mapping_sha(&cfg, &folders, only);
    // with --only the lines of other accounts match nothing by design: no warning then
    let unused: Vec<usize> = if only.is_some() {
        Vec::new()
    } else {
        used.iter().enumerate().filter(|(_, u)| !**u).map(|(i, _)| i).collect()
    };
    for i in &unused {
        env.log.event(
            env.clock.now(),
            "WARN",
            "check",
            Event {
                code: Some("config.map_unused"),
                context: Some(&format!("map[{i}]")),
                ..Default::default()
            },
        );
    }
    Ok(Local {
        cfg,
        config_sha,
        map_sha,
        token,
        roots,
        state_dir,
        report_dir,
        keys_path,
        listing,
        folders,
        unused,
        only: only.map(str::to_string),
    })
}

/// The `only` field of a count report: the account of `--only` as a salted hash, or null.
pub(crate) fn only_key(salt: &[u8], only: Option<&str>) -> Value {
    match only {
        Some(a) => json!({"account": path_hash(salt, Path::new(a)), "other_accounts": "not walked"}),
        None => Value::Null,
    }
}

/// `map_sha256`: SHA-256 over the mapping of the configuration and the list of mapped folders as
/// found (source, line, mailbox, target folder, kind). A folder that a wildcard line maps after the
/// approval (a new account, say) changes it, so it needs a new approval; a new folder that no line
/// maps does not.
fn mapping_sha(cfg: &MailConfig, folders: &[Folder], only: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    let mapped: Vec<Value> = folders
        .iter()
        .filter_map(|f| match f.state {
            FolderState::Mapped(i) => {
                let l = &cfg.map[i];
                Some(json!([
                    format!("{}/{}/{}", cfg.source.mirrors[f.r.mirror].name, f.r.account, f.r.folder),
                    i,
                    l.mailbox,
                    l.folder.clone().unwrap_or_else(|| f.r.folder.clone()),
                    l.kind
                ]))
            }
            _ => None,
        })
        .collect();
    let mut v = json!({"mapping": cfg.mapping_canonical(), "folders": mapped});
    if let Some(a) = only {
        v["only"] = json!(a);
    }
    crate::config::hex(&Sha256::digest(serde_json::to_string(&v).unwrap_or_default().as_bytes()))
}

/// `map_sha256` of a configuration and the mirror trees as they are now, without any request to the
/// kernel (the value `check` and `simulate` print and `approval.map_sha256` must hold).
pub fn map_sha256(env: &Env, config: &Path, only: Option<&str>) -> Result<String, Fail> {
    local_checks(env, config, None, only).map(|l| l.map_sha)
}

/// What the kernel checks found.
pub(crate) struct Remote {
    pub found: KernelFound,
    pub upload: UploadPath,
    pub modules: BTreeMap<String, String>,
    /// Mailbox id → its room.
    pub rooms: BTreeMap<String, String>,
    /// The `mail` module takes an original of any size as one upload and cuts what it cannot read
    /// itself later (module 0.14 and later, on the ticket path): the tool never cuts a mail and
    /// leaves no original out for its size.
    pub uncut: bool,
    /// `mail:storeArchivePdf` takes an archive PDF of any size the kernel takes (module 0.15 and
    /// later, on the ticket path): no archive PDF is left out for its size.
    pub archive_any_size: bool,
    /// The `mail` module freezes its mails last and takes a ready archive PDF with `mail:import`
    /// and `mail:attachArchivePdf` (0.16 and later, told by that operation, on the ticket path):
    /// an open mail is the normal case, in every folder, and the tool freezes nothing.
    pub pdf_with_import: bool,
}

impl Remote {
    /// Whether mails of a map line of this kind get archive PDFs: before `mail` 0.16 mails in
    /// trash, junk and drafts never freeze and get none.
    pub(crate) fn gets_archive_pdf(&self, kind: &str) -> bool {
        self.pdf_with_import || kind == "normal"
    }

    /// The largest original imported; `None` when the module takes any size.
    pub(crate) fn original_bound(&self, cfg: &MailConfig) -> Option<u64> {
        (!self.uncut).then(|| cfg.limits.original_bound())
    }

    /// The largest archive PDF carried over; `None` when the module takes any size.
    pub(crate) fn archive_pdf_bound(&self) -> Option<u64> {
        (!self.archive_any_size).then_some(crate::config::ARCHIVE_PDF_LIMIT)
    }

    /// Whether an archive PDF of this size is left out.
    pub(crate) fn archive_pdf_too_large(&self, size: u64) -> bool {
        self.archive_pdf_bound().is_some_and(|b| size > b)
    }
}

/// Whether the `mail` module is at least `first` on the ticket path. A pre-release of `first`
/// (`0.14.0-rc1`) is below it; one of a later version (`0.14.1-rc.1`) is above it.
fn mail_at_least(upload: &UploadPath, modules: &BTreeMap<String, String>, first: (u64, u64, u64)) -> bool {
    let Some(v) = modules.get("mail") else { return false };
    let Some(t) = crate::api::version_triple(v) else { return false };
    let v = v.trim_start_matches('v');
    let core_len = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.').count();
    let pre_release = v[core_len..].starts_with('-');
    matches!(upload, UploadPath::V012 { .. }) && (t > first || (t == first && !pre_release))
}

/// Whether the `mail` module of this version takes originals of any size uncut (0.14 and later),
/// which it does only through an upload on the ticket path.
pub(crate) fn takes_uncut(upload: &UploadPath, modules: &BTreeMap<String, String>) -> bool {
    mail_at_least(upload, modules, (0, 14, 0))
}

/// Whether `mail:storeArchivePdf` takes archive PDFs of any size (0.15 and later, ticket path).
pub(crate) fn takes_large_archive_pdfs(upload: &UploadPath, modules: &BTreeMap<String, String>) -> bool {
    mail_at_least(upload, modules, (0, 15, 0))
}

/// `need_upload`: the command uploads (`mail:import`); on the ticket path its parameter name must be
/// configured then. `mail texts` uploads nothing.
fn remote_checks(c: &Client<'_>, cfg: &MailConfig, need_upload: bool) -> Result<Remote, Fail> {
    let api = KernelApi { c };
    let found = kernel_checks(c, &cfg.target.server, &cfg.target.tenant)?;
    if !found.has("mail", &["import"]) {
        return Err(Fail::new("target.module_missing").at("mail"));
    }
    let modules = found.versions(&["dms", "mail"]);
    // on the ticket path the parameter name of `mail:import` is never guessed
    let upload = if found.tickets {
        match &cfg.target.ticket_param {
            Some(p) => UploadPath::V012 { param: p.clone() },
            None if !need_upload => UploadPath::V012 { param: "none".to_string() },
            None => return Err(Fail::new("upload.param_unknown")),
        }
    } else {
        UploadPath::V011
    };
    let mut rooms = BTreeMap::new();
    for l in &cfg.map {
        let Some(mb) = &l.mailbox else { continue };
        if rooms.contains_key(mb) {
            continue;
        }
        let obj = read_checked(&api, mb, "target.mailbox_not_readable")?;
        if !has_type(&obj, "mail:Mailbox")? {
            return Err(Fail::new("target.mailbox_not_readable").at(format!("map[{}].mailbox", l.index)));
        }
        let room = holder_room(&api, mb, &obj, "target.mailbox_not_readable").map_err(|f| {
            if f.code == "target.mailbox_not_readable" {
                f.at(format!("map[{}].mailbox", l.index))
            } else {
                f
            }
        })?;
        rooms.insert(mb.clone(), room);
    }
    let uncut = takes_uncut(&upload, &modules);
    let archive_any_size = takes_large_archive_pdfs(&upload, &modules);
    let pdf_with_import = found.tickets && found.has("mail", &["attachArchivePdf"]);
    Ok(Remote {
        found,
        upload,
        modules,
        rooms,
        uncut,
        archive_any_size,
        pdf_with_import,
    })
}

fn run_inner(env: &Env, cmd: &Command, config: &Path) -> Result<i32, Fail> {
    let (keys, only) = match cmd {
        Command::Check | Command::CheckWith(_) => (None, None),
        Command::Simulate(o) => (o.keys.as_deref(), o.only.as_deref()),
        Command::Apply(o) => (o.keys.as_deref(), o.only.as_deref()),
        Command::TextsSimulate(o) | Command::TextsApply(o) => (o.keys.as_deref(), o.only.as_deref()),
    };
    let local = local_checks(env, config, keys, only)?;
    match cmd {
        Command::CheckWith(o) => {
            if o.max_freeze.is_some() && !o.freeze_preview {
                return Err(Fail::new("config.invalid").at("--max-freeze"));
            }
            if o.freeze_preview && o.max_freeze.unwrap_or(0) == 0 {
                return Err(Fail::new("archive.freeze_unbounded"));
            }
        }
        Command::Apply(o) => {
            if o.max_freeze.is_some() && !o.freeze_stock {
                return Err(Fail::new("config.invalid").at("--max-freeze"));
            }
            // the consent to freeze the holding, in a fixed order, before any request
            if o.freeze_stock {
                // freezeStock acts on the whole tenant: it cannot be bounded to one account
                if o.only.is_some() {
                    return Err(Fail::new("config.invalid").at("--only with --freeze-stock"));
                }
                if !o.archive_only {
                    return Err(Fail::new("archive.freeze_unsupported").at("--archive-only"));
                }
                if o.max_freeze.unwrap_or(0) == 0 {
                    return Err(Fail::new("archive.freeze_unbounded"));
                }
                let a = &local.cfg.approval;
                if a.freeze_by.is_empty() || a.freeze_date.is_empty() {
                    return Err(Fail::new("archive.freeze_not_approved"));
                }
            }
            if o.archive_only && local.cfg.source.archive_pdf.is_none() {
                return Err(Fail::new("config.invalid").at("source.archive_pdf"));
            }
            // a pending list is read before any request: a malformed one stops at once
            if let Some(p) = &o.pending {
                load_pending(p, PENDING_MAIL)?;
            }
            approval(&local)?;
        }
        Command::TextsSimulate(_) | Command::TextsApply(_) => {
            if local.cfg.texts.is_none() {
                return Err(Fail::new("config.invalid").at("texts.attachments"));
            }
            if let Command::TextsApply(o) = cmd
                && let Some(p) = &o.pending
            {
                load_pending(p, PENDING_TEXTS)?;
            }
            if matches!(cmd, Command::TextsApply(_)) {
                approval(&local)?;
            }
        }
        _ => {}
    }
    let texts = matches!(cmd, Command::TextsSimulate(_) | Command::TextsApply(_));
    let preview = matches!(cmd, Command::CheckWith(o) if o.freeze_preview);
    let transport = (env.connect)(&local.cfg.target.server, local.cfg.target.ca_file.as_deref())?;
    let client = Client::new(&*transport, local.token.clone(), &*env.clock, &env.log);
    let remote = remote_checks(&client, &local.cfg, !texts && !preview)?;
    if !texts {
        check_kinds(env, &local, matches!(cmd, Command::Apply(_)) && remote.found.tickets)?;
    }
    match cmd {
        Command::Check => {
            print_check(&env.log, &local, &remote);
            Ok(0)
        }
        Command::CheckWith(o) => {
            print_check(&env.log, &local, &remote);
            match o.max_freeze {
                Some(n) if o.freeze_preview => freeze::preview(env, &client, &local, &remote, n),
                _ => Ok(0),
            }
        }
        Command::Simulate(o) => simulate(env, &client, &local, &remote, o),
        Command::Apply(o) => apply::apply(env, &client, &local, &remote, o),
        Command::TextsSimulate(o) => texts::run(env, &client, &local, &remote, o, false),
        Command::TextsApply(o) => texts::run(env, &client, &local, &remote, o, true),
    }
}

/// The kind a target folder name means to the `mail` module, which freezes a mail unless its
/// folder is `Trash`, `Junk` or `Drafts` (compared without case and surrounding white space).
fn special_folder(name: &str) -> Option<&'static str> {
    match name.trim().to_lowercase().as_str() {
        "trash" => Some("trash"),
        "junk" => Some("junk"),
        "drafts" => Some("drafts"),
        _ => None,
    }
}

/// Whether a folder that is imported has a target folder that does not fit the kind of its line:
/// `trash`, `junk`, `drafts` need the folder of that name, `normal` none of the three.
fn folder_mismatch(cfg: &MailConfig, f: &Folder) -> bool {
    let FolderState::Mapped(i) = f.state else { return false };
    let line = &cfg.map[i];
    let target = line.folder.as_deref().unwrap_or(&f.r.folder);
    match line.kind.as_str() {
        "normal" => special_folder(target).is_some(),
        k => special_folder(target) != Some(k),
    }
}

/// The map lines whose imported folders do not fit their kind: (line index, number of folders).
pub(crate) fn kind_mismatches(local: &Local) -> Vec<(usize, u64)> {
    let mut n: BTreeMap<usize, u64> = BTreeMap::new();
    for f in &local.folders {
        if folder_mismatch(&local.cfg, f)
            && let Some(i) = f.state.line()
        {
            *n.entry(i).or_insert(0) += 1;
        }
    }
    n.into_iter().collect()
}

/// The context of `config.kind_folder_mismatch` for one line: line number, number of folders, and
/// the remedy that fits the line (without names).
fn mismatch_context(cfg: &MailConfig, (i, n): (usize, u64)) -> String {
    let remedy = if cfg.map[i].parts[2].contains('*') {
        "add an own, more specific line for the folder with folder and kind (folder in this line would apply to every folder it matches)"
    } else {
        "set folder in this line"
    };
    format!("line {}, folders {n}, remedy: {remedy}", i + 1)
}

/// `config.kind_folder_mismatch`: a warning in `check` and `simulate` and on the upload path of kernel
/// 0.11; on the ticket path `mail apply` stops (exit 2) before anything is written, since a mail
/// would freeze under the wrong folder for good, or stay unprotected and without an archive PDF.
fn check_kinds(env: &Env, local: &Local, stop_apply: bool) -> Result<(), Fail> {
    let m = kind_mismatches(local);
    if m.is_empty() {
        return Ok(());
    }
    let contexts: Vec<String> = m.iter().map(|x| mismatch_context(&local.cfg, *x)).collect();
    if stop_apply {
        return Err(Fail::new("config.kind_folder_mismatch").at(contexts.join("; ")));
    }
    for c in &contexts {
        env.log.event(
            env.clock.now(),
            "WARN",
            "check",
            Event {
                code: Some("config.kind_folder_mismatch"),
                context: Some(c),
                ..Default::default()
            },
        );
    }
    Ok(())
}

/// The approval of the mapping: set, and for the mapping as it is now.
fn approval(local: &Local) -> Result<(), Fail> {
    let a = &local.cfg.approval;
    if a.by.is_empty() || a.date.is_empty() || a.map_sha256.is_empty() {
        return Err(Fail::new("mail.mapping_not_approved"));
    }
    if a.map_sha256 != local.map_sha {
        return Err(Fail::new("mail.mapping_changed"));
    }
    Ok(())
}

fn print_check(log: &crate::log::Log, local: &Local, r: &Remote) {
    print_kernel(log, &r.found, &r.upload, &r.modules);
    for (mb, room) in &r.rooms {
        log.out(&format!("mailbox {mb}: room {room}"));
    }
    let mut n: BTreeMap<&str, u64> = ["mapped", "unmapped", "skip", "excluded"].iter().map(|k| (*k, 0)).collect();
    for f in &local.folders {
        *n.entry(f.state.label()).or_insert(0) += 1;
    }
    log.out(&format!(
        "folders: {} (mapped {}, unmapped {}, skip {}, excluded {})",
        local.folders.len(),
        n["mapped"],
        n["unmapped"],
        n["skip"],
        n["excluded"]
    ));
    log.out(&format!("map_sha256: {}", local.map_sha));
}

/// The mails of the target: per normalised key, the readable rooms and the id of each mail with
/// that key.
#[derive(Default)]
pub(crate) struct MailSnap {
    pub by_key: HashMap<String, Vec<(Vec<String>, String)>>,
    /// Mails without `contentHash` (nested mails have none).
    pub unhashed: u64,
    /// Mails that name an empty list of rooms (only in rooms this account cannot read).
    pub roomless: u64,
    pub errors: Vec<Value>,
}

impl MailSnap {
    /// The id of a mail with this key that lies in this room (also when it lies in further rooms).
    pub fn in_room(&self, key: &str, room: &str) -> Option<&str> {
        self.by_key
            .get(key)?
            .iter()
            .find(|(r, _)| r.iter().any(|x| x == room))
            .map(|(_, id)| id.as_str())
    }
    /// A mail with this key lies outside this room (an empty list of rooms counts as outside).
    pub fn elsewhere(&self, key: &str, room: &str) -> bool {
        self.by_key.get(key).is_some_and(|v| v.iter().any(|(r, _)| !r.iter().any(|x| x == room)))
    }
}

fn snap_error(snap: &mut MailSnap, e: &ApiError, context: &str) -> Result<(), Fail> {
    if e.is("response.malformed") {
        snap.errors.push(json!({"code": "snapshot.malformed", "context": context}));
        Ok(())
    } else {
        Err(stop(e))
    }
}

/// Lists every readable `mail:Mail` (pages of 500 by id) and reads them in batches of 200.
pub(crate) fn pull_mails(env: &Env, api: &dyn Api) -> Result<MailSnap, Fail> {
    const PAGE: u32 = 500;
    let progress = Progress::new();
    let mut snap = MailSnap::default();
    let mut ids: Vec<String> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = match api.list_ids("mail:Mail", after.as_deref(), PAGE) {
            Ok(p) => p,
            Err(e) => {
                snap_error(&mut snap, &e, "list")?;
                return Ok(snap);
            }
        };
        let n = page.len();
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
                snap_error(&mut snap, &e, "batch")?;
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
            let room = match rooms_of(&o) {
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
            if room.is_empty() {
                snap.roomless += 1;
            }
            let hash = parts
                .iter()
                .find_map(|p| p.pointer("/attributes/contentHash").filter(|v| !v.is_null()).cloned());
            match hash {
                None => snap.unhashed += 1,
                Some(Value::String(h)) => snap.by_key.entry(norm(&h)).or_default().push((room, id)),
                Some(_) => snap.errors.push(json!({"code": "snapshot.malformed", "context": "contentHash", "object": id})),
            }
        }
    }
    Ok(snap)
}

/// Classification of a mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Skipped(&'static str),
    /// The same bytes for the same mailbox came earlier in the walk.
    Identical,
    Known,
    Rejected,
    DuplicateSource,
    DuplicateMailbox,
    New {
        elsewhere: bool,
        unpredicted: bool,
    },
}

impl Status {
    fn label(&self) -> String {
        match self {
            Status::Skipped(r) => format!("skipped:{r}"),
            Status::Identical => "identical".into(),
            Status::Known => "known".into(),
            Status::Rejected => "rejected".into(),
            Status::DuplicateSource => "duplicate_source".into(),
            Status::DuplicateMailbox => "duplicate_mailbox".into(),
            Status::New { elsewhere: true, .. } => "new:duplicate_elsewhere".into(),
            Status::New { unpredicted: true, .. } => "new:unpredicted".into(),
            Status::New { .. } => "new".into(),
        }
    }
}

/// A mail of a mapped folder.
pub(crate) struct Item {
    /// Index of the map line.
    pub line: usize,
    pub mailbox: String,
    pub mirror: usize,
    pub account: String,
    pub dir: MailDir,
    pub path_hash: String,
    pub sha: Option<String>,
    pub size: u64,
    pub status: Status,
    pub flags: Vec<&'static str>,
    pub received_at: Option<String>,
    /// `folder` in the target.
    pub target_folder: String,
    /// The valid key of the mail (normalised), if the table has one.
    pub key: Option<String>,
    /// The archive PDF beside the original (path and size), when the step is on and it exists.
    pub archive: Option<(PathBuf, u64)>,
}

impl Item {
    pub fn state_key(&self) -> Option<String> {
        self.sha.as_ref().map(|s| format!("{s}|{}", self.mailbox))
    }
}

/// Counters per map line, per folder and in total.
#[derive(Clone, Debug, Default)]
pub(crate) struct Counts {
    pub seen: u64,
    pub new: u64,
    pub known: u64,
    pub rejected: u64,
    pub unpredicted: u64,
    pub duplicate_mailbox: u64,
    pub duplicate_elsewhere: u64,
    pub duplicate_source: u64,
    pub identical: u64,
    pub too_large: u64,
    pub no_original: u64,
    pub unreadable: u64,
    pub metadata_unreadable: u64,
    pub bytes_new: u64,
}

impl Counts {
    fn add(&mut self, s: &Status, size: u64) {
        self.seen += 1;
        match s {
            Status::Skipped("too_large") => self.too_large += 1,
            Status::Skipped("no_original") => self.no_original += 1,
            Status::Skipped("metadata_unreadable") => self.metadata_unreadable += 1,
            Status::Skipped(_) => self.unreadable += 1,
            Status::Identical => self.identical += 1,
            Status::Known => self.known += 1,
            Status::Rejected => self.rejected += 1,
            Status::DuplicateSource => self.duplicate_source += 1,
            Status::DuplicateMailbox => self.duplicate_mailbox += 1,
            Status::New { elsewhere, unpredicted } => {
                self.new += 1;
                self.bytes_new += size;
                if *elsewhere {
                    self.duplicate_elsewhere += 1;
                }
                if *unpredicted {
                    self.unpredicted += 1;
                }
            }
        }
    }

    fn skipped(&self) -> u64 {
        self.too_large + self.no_original + self.unreadable + self.metadata_unreadable
    }

    /// The counts as a report shows them; without a prediction the duplicate counts are absent.
    fn json(&self, prediction: bool) -> Value {
        let mut v = json!({
            "seen": self.seen, "new": self.new, "known": self.known, "rejected": self.rejected,
            "unpredicted": self.unpredicted, "identical": self.identical,
            "skipped": {"too_large": self.too_large, "no_original": self.no_original, "unreadable": self.unreadable, "metadata_unreadable": self.metadata_unreadable},
        });
        if prediction {
            v["duplicate_mailbox"] = json!(self.duplicate_mailbox);
            v["duplicate_elsewhere"] = json!(self.duplicate_elsewhere);
            v["duplicate_source"] = json!(self.duplicate_source);
        }
        v
    }
}

/// Flags and received times found in the metadata.
#[derive(Default)]
pub(crate) struct MetaTally {
    pub set: BTreeMap<&'static str, u64>,
    pub raw: u64,
    pub unknown: u64,
    pub not_boolean: u64,
    pub from_metadata: u64,
    pub left_to_module: u64,
    pub unparsable: u64,
    pub metadata_unreadable: u64,
    pub metadata_absent: u64,
    /// Metadata read, but nothing (or no object) at `source.flags_pointer`.
    pub flags_absent: u64,
}

/// The flags of a mail from its metadata: only keys of [`FLAG_TABLE`] whose value is JSON `true`,
/// in the order of the table. `raw`, unknown keys and values that are not booleans are counted and
/// dropped.
pub(crate) fn flags_of(meta: &Value, pointer: &str, t: &mut MetaTally) -> Vec<&'static str> {
    let Some(obj) = meta.pointer(pointer).and_then(Value::as_object) else {
        // counted, so that a wrong pointer cannot drop every flag unnoticed
        t.flags_absent += 1;
        return Vec::new();
    };
    let mut on: HashSet<&str> = HashSet::new();
    for (k, v) in obj {
        if k == "raw" {
            t.raw += 1;
        } else if let Some((name, _)) = FLAG_TABLE.iter().find(|(n, _)| n == k) {
            match v {
                Value::Bool(true) => {
                    on.insert(name);
                }
                Value::Bool(false) => {}
                _ => t.not_boolean += 1,
            }
        } else {
            t.unknown += 1;
        }
    }
    FLAG_TABLE.iter().filter(|(n, _)| on.contains(n)).map(|(_, f)| *f).collect()
}

/// Bytes of an original [`undated`] reads at most; header blocks are far smaller.
const HEADER_LIMIT: u64 = 4 << 20;

/// Whether the `mail` module finds no time of receipt in an original: `Received` and `Date` are
/// missing or give no valid time. From `mail` 0.16 on (`any_hop`) any `Received` field with a valid
/// time counts, before only the last one (the oldest hop). Read with the parser the module uses, so
/// both judge alike. A file that cannot be read does not count as undated (the upload books it), nor
/// does a header block over the bound (the module decides).
pub(crate) fn undated(original: &Path, any_hop: bool) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    if open_read(original).and_then(|f| f.take(HEADER_LIMIT).read_to_end(&mut head)).is_err() {
        return false;
    }
    let ends = |e: &[u8]| head.windows(e.len()).any(|w| w == e);
    if head.len() as u64 == HEADER_LIMIT && !ends(b"\n\n") && !ends(b"\n\r\n") {
        return false;
    }
    let Some(message) = mail_parser::MessageParser::default().parse_headers(&head) else {
        return true;
    };
    let valid = |d: mail_parser::DateTime| d.is_valid() && chrono::DateTime::from_timestamp(d.to_timestamp(), 0).is_some();
    let root = message.root();
    let received = if any_hop {
        root.all_received().any(|r| r.date().is_some_and(valid))
    } else {
        root.received().and_then(|r| r.date()).is_some_and(valid)
    };
    !(received || root.date().is_some_and(valid))
}

/// The received time from the metadata: the first value at the pointers, in order, that is an RFC
/// 3339 time, in UTC (`2026-01-31T10:00:00Z`). The second value says whether a present value could
/// not be read.
pub(crate) fn received_at_of(meta: &Value, pointers: &[String]) -> (Option<String>, bool) {
    let mut unparsable = false;
    for p in pointers {
        match meta.pointer(p) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => match chrono::DateTime::parse_from_rfc3339(s.trim()) {
                Ok(t) => return (Some(rfc3339(t.with_timezone(&chrono::Utc))), unparsable),
                Err(_) => unparsable = true,
            },
            Some(_) => unparsable = true,
        }
    }
    (None, unparsable)
}

/// The metadata of a mail directory.
pub(crate) enum Metadata {
    /// No metadata file: the mail is imported without flags and received time.
    Absent,
    /// Present but not readable, larger than [`METADATA_MAX`], or not JSON: the mail is skipped.
    Unreadable,
    Read(Value),
}

/// Whether a metadata file name means YAML (`.yaml`, `.yml`, any case); everything else is JSON.
pub(crate) fn is_yaml(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".yaml") || n.ends_with(".yml")
}

/// Reads the metadata of a mail directory (at most [`METADATA_MAX`] bytes, JSON or YAML).
fn read_metadata(dir: &Path, name: &str) -> Metadata {
    use std::io::Read;
    let path = dir.join(name);
    if let Err(e) = crate::mirror::lstat(&path)
        && e.kind() == std::io::ErrorKind::NotFound
    {
        return Metadata::Absent;
    }
    let read = || -> Option<Value> {
        let mut f = open_read(&path).ok()?;
        let m = f.metadata().ok()?;
        if !m.is_file() || m.len() > METADATA_MAX {
            return None;
        }
        let mut buf = Vec::with_capacity(m.len() as usize);
        f.by_ref().take(METADATA_MAX + 1).read_to_end(&mut buf).ok()?;
        if buf.len() as u64 > METADATA_MAX {
            return None;
        }
        if is_yaml(name) {
            // YAML in the same value model as JSON, so the JSON pointers apply unchanged
            serde_yaml_ng::from_str::<Value>(std::str::from_utf8(&buf).ok()?).ok()
        } else {
            serde_json::from_slice(&buf).ok()
        }
    };
    match read() {
        Some(v) => Metadata::Read(v),
        None => Metadata::Unreadable,
    }
}

/// Per folder: the walk and the counts of its mails.
pub(crate) struct FolderResult {
    pub walk: FolderWalk,
    pub counts: Counts,
}

/// The walk, metadata, hashing and classification shared by `simulate` and `apply`.
pub(crate) struct Classified {
    pub items: Vec<Item>,
    pub folders: Vec<FolderResult>,
    pub snapshot: Option<MailSnap>,
    pub meta: MetaTally,
    pub hashing: HashTally,
    pub key_errors: BTreeMap<String, u64>,
    pub key_stale: u64,
    /// Rows of the key table that matched a walked mail.
    pub key_matched: u64,
    /// Archive PDFs of the mapped mails (when the step is on).
    pub archive: ArchiveTally,
    pub unreadable_dirs: Vec<PathBuf>,
}

/// Archive PDFs beside the originals of mapped mails.
#[derive(Default)]
pub(crate) struct ArchiveTally {
    pub present: u64,
    pub bytes: u64,
    pub missing: u64,
    pub too_large: u64,
    /// Present in lines of kind `trash`, `junk`, `drafts` that are imported: under kernel 0.12 these
    /// mails never freeze, their archive PDFs are passed over.
    pub excluded_folder: u64,
}

/// `with_dups`: also record duplicates in the state (apply with `--upload-all`). `record`: record
/// new mails in the state at all (`mail texts` records none).
#[allow(clippy::too_many_arguments)]
pub(crate) fn classify(
    env: &Env,
    api: &dyn Api,
    local: &Local,
    remote: &Remote,
    state: &State,
    keys: Option<&Keys>,
    with_dups: bool,
    record: bool,
) -> Result<Classified, Fail> {
    let cfg = &local.cfg;
    // the largest original taken; none when the module takes any size
    let bound = remote.original_bound(cfg).unwrap_or(u64::MAX);
    let guard = local.guard();
    let progress = Progress::new();
    let mut walked = 0u64;
    let mut folders = Vec::new();
    let mut unreadable_dirs = local.listing.unreadable_dirs.clone();
    for f in &local.folders {
        let keep = matches!(f.state, FolderState::Mapped(_));
        let w = walk_folder(&f.r, &cfg.source.original, &cfg.source.metadata, keep, &guard, |_| {
            walked += 1;
            progress.tick(&env.log, env.clock.now(), "walk", &format!("mails={walked}"));
        })?;
        unreadable_dirs.extend(w.unreadable_dirs.iter().cloned());
        folders.push(FolderResult {
            walk: w,
            counts: Counts::default(),
        });
    }
    let snapshot = match keys {
        Some(_) => Some(pull_mails(env, api)?),
        None => None,
    };

    let mut meta = MetaTally::default();
    let mut hashing = HashTally::default();
    let mut key_errors: BTreeMap<String, u64> = BTreeMap::new();
    let mut key_stale = 0u64;
    let mut key_matched = 0u64;
    let mut archive = ArchiveTally::default();
    let mut items = Vec::new();
    let mut seen_bytes: HashSet<String> = HashSet::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let total: usize = folders.iter().map(|f| f.walk.mails.len()).sum();
    let mut done = 0usize;
    let bulk = state.bulk()?;
    for (fi, f) in local.folders.iter().enumerate() {
        let FolderState::Mapped(li) = f.state else { continue };
        let line = &cfg.map[li];
        let mailbox = line.mailbox.clone().unwrap_or_default();
        let room = remote.rooms.get(&mailbox).cloned().unwrap_or_default();
        let target_folder = line.folder.clone().unwrap_or_else(|| f.r.folder.clone());
        let mails = std::mem::take(&mut folders[fi].walk.mails);
        for d in mails {
            progress.tick(
                &env.log,
                env.clock.now(),
                "hash",
                &format!("done={done} of={total} read={} cached={}", hashing.read, hashing.cached),
            );
            done += 1;
            let ph = path_hash(&state.salt, &d.original);
            let mut flags = Vec::new();
            let mut received_at = None;
            let (sha, size, mut status) = if !d.has_original {
                (None, 0, Some(Status::Skipped("no_original")))
            } else if d.size > bound {
                (None, d.size, Some(Status::Skipped("too_large")))
            } else {
                match read_metadata(&d.dir, &cfg.source.metadata) {
                    // flags and received time would be lost for good with a frozen mail: skipped
                    Metadata::Unreadable => {
                        meta.metadata_unreadable += 1;
                        (None, d.size, Some(Status::Skipped("metadata_unreadable")))
                    }
                    md => {
                        if let Metadata::Read(m) = md {
                            flags = flags_of(&m, &cfg.source.flags_pointer, &mut meta);
                            let (r, bad) = received_at_of(&m, &cfg.source.received_at_pointers);
                            received_at = r;
                            if bad {
                                meta.unparsable += 1;
                            }
                        } else {
                            meta.metadata_absent += 1;
                        }
                        if received_at.is_some() {
                            meta.from_metadata += 1;
                        } else {
                            meta.left_to_module += 1;
                        }
                        for fl in &flags {
                            *meta.set.entry(fl).or_insert(0) += 1;
                        }
                        match hash_cached(env, state, &d.original, &mut hashing)? {
                            None => (None, d.size, Some(Status::Skipped("unreadable"))),
                            Some((n, _)) if n > bound => (None, n, Some(Status::Skipped("too_large"))),
                            Some((n, h)) => (Some(h), n, None),
                        }
                    }
                }
            };
            // the key of the table: valid when size and SHA-256 match the walk
            let mut key = None;
            if let (Some(k), Some(h)) = (keys, &sha)
                && let Some(row) = k.rows.get(&d.original)
            {
                key_matched += 1;
                if !row.error.is_empty() {
                    *key_errors.entry(error_label(&row.error)).or_insert(0) += 1;
                } else if row.size != size || row.sha256 != *h {
                    key_stale += 1;
                } else if !row.key.is_empty() {
                    key = Some(row.key.clone());
                }
            }
            if status.is_none()
                && let Some(h) = &sha
            {
                let skey = format!("{h}|{mailbox}");
                status = Some(if !seen_bytes.insert(skey.clone()) {
                    Status::Identical
                } else {
                    match state.get(&skey)? {
                        Some(e) if e.stage == "imported" || e.stage == "text" => Status::Known,
                        Some(e) if e.import_result.as_deref() == Some("rejected") => Status::Rejected,
                        // an import was sent by an earlier run that ended before noting the answer
                        Some(e) if e.import_sent_at.is_some() => Status::New {
                            elsewhere: false,
                            unpredicted: key.is_none(),
                        },
                        _ => match (&key, &snapshot) {
                            (Some(k), _) if !seen_keys.insert(format!("{k}|{mailbox}")) => Status::DuplicateSource,
                            (Some(k), Some(s)) if s.in_room(k, &room).is_some() => Status::DuplicateMailbox,
                            (Some(k), Some(s)) => Status::New {
                                elsewhere: s.elsewhere(k, &room),
                                unpredicted: false,
                            },
                            _ => Status::New {
                                elsewhere: false,
                                unpredicted: true,
                            },
                        },
                    }
                });
                // the key counts as seen for later variants also when this mail is known
                if let Some(k) = &key {
                    seen_keys.insert(format!("{k}|{mailbox}"));
                }
            }
            let status = status.unwrap_or(Status::Skipped("unreadable"));
            let record = record
                && match &status {
                    Status::New { .. } => true,
                    Status::DuplicateSource | Status::DuplicateMailbox => with_dups,
                    _ => false,
                };
            if record && let Some(h) = &sha {
                state.insert_seen(&Entry {
                    key: format!("{h}|{mailbox}"),
                    path: d.original.to_string_lossy().into_owned(),
                    path_hash: ph.clone(),
                    size,
                    sha256: h.clone(),
                    stage: "seen".into(),
                    updated_at: rfc3339(env.clock.now()),
                    ..Default::default()
                })?;
            }
            // the archive PDF is only looked at (lstat), not read
            let mut archive_pdf = None;
            if let Some(a) = &cfg.source.archive_pdf
                && d.has_original
            {
                let p = d.dir.join(&a.file);
                match crate::mirror::lstat(&p) {
                    Ok(m) if m.file_type().is_file() => {
                        archive.present += 1;
                        archive.bytes += m.len();
                        if !remote.gets_archive_pdf(&line.kind) {
                            archive.excluded_folder += 1;
                        }
                        if remote.archive_pdf_too_large(m.len()) {
                            archive.too_large += 1;
                        }
                        archive_pdf = Some((p, m.len()));
                    }
                    _ => archive.missing += 1,
                }
            }
            folders[fi].counts.add(&status, size);
            items.push(Item {
                line: li,
                mailbox: mailbox.clone(),
                mirror: f.r.mirror,
                account: f.r.account.clone(),
                dir: d,
                path_hash: ph,
                sha,
                size,
                status,
                flags,
                received_at,
                target_folder: target_folder.clone(),
                key,
                archive: archive_pdf,
            });
        }
    }
    drop(bulk);
    Ok(Classified {
        items,
        folders,
        snapshot,
        meta,
        hashing,
        key_errors,
        key_stale,
        key_matched,
        archive,
        unreadable_dirs,
    })
}

/// The count report of `simulate` and `apply`.
/// The mails left out because their original is larger than `limits.max_original_bytes`: never
/// silent, listed by path hash and size.
/// The archive PDFs left out because they are larger than 16 MiB (only below mail 0.15 on the ticket path): in folders that get archive PDFs
/// (not trash, junk, drafts), for mails not left out themselves; listed by path hash and size.
pub(crate) fn too_large_archive_pdfs(c: &Classified, cfg: &MailConfig, remote: &Remote) -> Value {
    let list: Vec<Value> = c
        .items
        .iter()
        .filter(|it| remote.gets_archive_pdf(&cfg.map[it.line].kind) && !matches!(it.status, Status::Skipped(_)))
        .filter_map(|it| it.archive.as_ref().map(|(_, size)| (it, *size)))
        .filter(|(_, size)| remote.archive_pdf_too_large(*size))
        .map(|(it, size)| json!({"path_hash": it.path_hash, "size": size}))
        .collect();
    let bytes: u64 = list.iter().filter_map(|x| x["size"].as_u64()).sum();
    json!({"count": list.len(), "bytes": bytes, "limit": remote.archive_pdf_bound(), "entries": list})
}

pub(crate) fn too_large_mails(c: &Classified, limit: Option<u64>) -> Value {
    let list: Vec<Value> = c
        .items
        .iter()
        .filter(|it| matches!(it.status, Status::Skipped("too_large")))
        .map(|it| json!({"path_hash": it.path_hash, "size": it.size}))
        .collect();
    let bytes: u64 = list.iter().filter_map(|x| x["size"].as_u64()).sum();
    json!({"count": list.len(), "bytes": bytes, "limit": limit, "entries": list})
}

/// The kinds of a pending list of `mail apply`.
pub(crate) const PENDING_MAIL: &str = "mail_|archive_pdf_";
/// The kinds of a pending list of `mail texts apply`.
pub(crate) const PENDING_TEXTS: &str = "text_";

/// Reads a pending list (JSON Lines): the path hashes of its mails (`path_hash`, or `mail` for
/// texts). A line that is no JSON object with one of them, or whose `kind` does not start with one
/// of `kinds` (separated by `|`), is `config.invalid` at `--pending`.
pub(crate) fn load_pending(path: &Path, kinds: &str) -> Result<HashSet<String>, Fail> {
    let text = std::fs::read_to_string(path).map_err(|_| Fail::new("config.invalid").at("--pending"))?;
    let mut set = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line).map_err(|_| Fail::new("config.invalid").at(format!("--pending line {}", i + 1)))?;
        // a list of the other command (texts against mails or back) is refused
        let kind_ok = v
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| kinds.split('|').any(|p| k.starts_with(p)));
        if !kind_ok {
            return Err(Fail::new("config.invalid").at(format!("--pending line {}", i + 1)));
        }
        let ph = v
            .get("path_hash")
            .or_else(|| v.get("mail"))
            .and_then(Value::as_str)
            .ok_or_else(|| Fail::new("config.invalid").at(format!("--pending line {}", i + 1)))?;
        set.insert(ph.to_string());
    }
    Ok(set)
}

/// The pending list of a mail walk: every mail and archive PDF still left out or rejected, one
/// JSON object per line (hashes, sizes and error codes only).
fn pending_lines(c: &Classified, state: &State, cfg: &MailConfig, remote: &Remote) -> Result<Vec<Value>, Fail> {
    let mut out = Vec::new();
    for it in &c.items {
        match &it.status {
            Status::Skipped("too_large") => {
                out.push(json!({"kind": "mail_too_large", "path_hash": it.path_hash, "size": it.size, "line": it.line + 1}));
            }
            Status::Rejected => {
                let error_id = match it.state_key() {
                    Some(k) => state.get(&k)?.and_then(|e| e.error_id),
                    None => None,
                };
                out.push(json!({"kind": "mail_rejected", "path_hash": it.path_hash, "sha256": it.sha, "error_id": error_id, "line": it.line + 1}));
            }
            _ => {}
        }
        // where no archive PDF goes (trash, junk and drafts before `mail` 0.16) nothing is pending
        if !remote.gets_archive_pdf(&cfg.map[it.line].kind) {
            continue;
        }
        // a mail left out itself never reaches the archive step: its archive PDF waits with it
        if matches!(it.status, Status::Skipped(_)) {
            continue;
        }
        if let Some((_, size)) = &it.archive
            && remote.archive_pdf_too_large(*size)
        {
            out.push(json!({"kind": "archive_pdf_too_large", "path_hash": it.path_hash, "size": size, "line": it.line + 1}));
        } else if it.archive.is_some()
            && let Some(k) = it.state_key()
            && let Some(e) = state.get(&format!("{k}|archive"))?
            && e.import_result.as_deref() == Some("rejected")
        {
            out.push(json!({"kind": "archive_pdf_rejected", "path_hash": it.path_hash, "error_id": e.error_id, "line": it.line + 1}));
        }
    }
    Ok(out)
}

/// Counts of a pending list by kind.
pub(crate) fn pending_counts(lines: &[Value]) -> Value {
    let mut m: BTreeMap<String, u64> = BTreeMap::new();
    for l in lines {
        *m.entry(l["kind"].as_str().unwrap_or("-").to_string()).or_insert(0) += 1;
    }
    json!(m)
}

/// One warning line per item left out, and the number of them.
pub(crate) fn warn_not_imported(env: &Env, code: &str, list: &Value) -> u64 {
    let entries = list["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    for e in entries {
        env.log.event(
            env.clock.now(),
            "WARN",
            "not_imported",
            Event {
                path_hash: e["path_hash"].as_str().or_else(|| e["mail"].as_str()),
                code: Some(code),
                ..Default::default()
            },
        );
    }
    entries.len() as u64
}

pub(crate) fn report_base(env: &Env, command: &str, local: &Local, remote: &Remote, c: &Classified, salt: &[u8], keys: Option<(&Keys, Option<&str>)>) -> Value {
    let prediction = keys.is_some();
    let cfg = &local.cfg;
    let mut total = Counts::default();
    let mut lines: BTreeMap<usize, Counts> = BTreeMap::new();
    for it in &c.items {
        total.add(&it.status, it.size);
        lines.entry(it.line).or_default().add(&it.status, it.size);
    }
    let lines_json: Vec<Value> = cfg
        .map
        .iter()
        .filter(|l| l.skip.is_none())
        .map(|l| {
            let n = lines.get(&l.index).cloned().unwrap_or_default();
            json!({"line": l.index + 1, "mailbox": l.mailbox, "kind": l.kind, "included": cfg.include.allows(&l.kind),
                   "counts": n.json(prediction), "bytes_new": n.bytes_new})
        })
        .collect();
    let mut unmapped = (0u64, 0u64, 0u64);
    let mut excluded: BTreeMap<String, (u64, u64)> = ["skip", "trash", "junk", "drafts"].iter().map(|k| (k.to_string(), (0, 0))).collect();
    let mut symlink = local.listing.symlink;
    let mut name_lossy = local.listing.name_lossy;
    for (f, r) in local.folders.iter().zip(&c.folders) {
        symlink += r.walk.symlink;
        name_lossy += r.walk.name_lossy;
        match f.state {
            FolderState::Unmapped => {
                unmapped.0 += 1;
                unmapped.1 += r.walk.count;
                unmapped.2 += r.walk.bytes;
            }
            FolderState::Skip(_) => {
                let x = excluded.entry("skip".into()).or_default();
                x.0 += r.walk.count;
                x.1 += r.walk.bytes;
            }
            FolderState::Excluded(i) => {
                let x = excluded.entry(cfg.map[i].kind.clone()).or_default();
                x.0 += r.walk.count;
                x.1 += r.walk.bytes;
            }
            FolderState::Mapped(_) => {}
        }
    }
    let mut counts = total.json(prediction);
    counts["symlink"] = json!(symlink);
    counts["name_lossy"] = json!(name_lossy);
    counts["other_files"] = json!(local.listing.other_files);
    if let Some(s) = &c.snapshot {
        counts["target_unhashed"] = json!(s.unhashed);
        counts["target_roomless"] = json!(s.roomless);
    }
    let mut errors: Vec<Value> = c.snapshot.as_ref().map(|s| s.errors.clone()).unwrap_or_default();
    for d in &c.unreadable_dirs {
        errors.push(json!({"code": "source.dir_unreadable", "path_hash": path_hash(salt, d)}));
    }
    let entries: Vec<Value> = c
        .items
        .iter()
        .map(|it| json!({"path_hash": it.path_hash, "sha256": it.sha, "line": it.line + 1, "status": it.status.label()}))
        .collect();
    let m = &c.meta;
    let mut set: BTreeMap<&str, u64> = FLAG_TABLE.iter().map(|(_, f)| (*f, 0)).collect();
    for (k, v) in &m.set {
        set.insert(k, *v);
    }
    let mut r = json!({
        "tool": {"name": TOOL_NAME, "version": TOOL_VERSION},
        "command": command,
        "at": rfc3339(env.clock.now()),
        "config_sha256": local.config_sha,
        "map_sha256": local.map_sha,
        // `--only`: the walked account as a salted hash (the count report names no account);
        // other accounts were not walked and are not counted
        "only": only_key(salt, local.only.as_deref()),
        "kernel": kernel_json(&remote.found, &remote.upload, None),
        "modules": remote.modules,
        "target": {"tenant": cfg.target.tenant, "mailboxes": remote.rooms},
        "errors": errors,
        "prediction": if prediction { "keys" } else { "none" },
        "counts": counts,
        "lines": lines_json,
        "unmapped": {"folders": unmapped.0, "mails": unmapped.1, "bytes": unmapped.2},
        "excluded": excluded.iter().map(|(k, (n, b))| (k.clone(), json!({"mails": n, "bytes": b}))).collect::<serde_json::Map<_, _>>(),
        "flags": {"set": set, "dropped": {"raw": m.raw, "unknown": m.unknown, "not_boolean": m.not_boolean}, "absent": m.flags_absent},
        "received_at": {"from_metadata": m.from_metadata, "left_to_module": m.left_to_module, "unparsable": m.unparsable},
        "metadata_unreadable": m.metadata_unreadable,
        "metadata_absent": m.metadata_absent,
        "bytes_new": total.bytes_new,
        "kind_folder_mismatch": {
            "folders": kind_mismatches(local).iter().map(|(_, n)| n).sum::<u64>(),
            "lines": kind_mismatches(local).iter().map(|(i, _)| i + 1).collect::<Vec<_>>(),
        },
        "hashing": {"read": c.hashing.read, "cached": c.hashing.cached},
        "results": null,
        "not_imported": json!({"mails_too_large": too_large_mails(c, remote.original_bound(cfg))}),
        "entries": entries,
    });
    if cfg.source.archive_pdf.is_some() {
        r["not_imported"]["archive_pdfs_too_large"] = too_large_archive_pdfs(c, cfg, remote);
        let a = &c.archive;
        r["archive_pdf"] =
            json!({"present": a.present, "bytes": a.bytes, "missing": a.missing, "too_large": a.too_large, "excluded_folder": a.excluded_folder});
    }
    if let Some((k, label)) = keys {
        r["keys"] = json!({"sha256": k.sha256, "rows": k.lines, "matched": c.key_matched, "label": label});
        r["key_errors"] = json!(c.key_errors);
        r["key_stale"] = json!(c.key_stale);
    }
    r
}

/// The mapping table: one row per folder found, with plain account and folder names (for the owner
/// of the mail; it stays in `report_dir`).
fn mapping_table(env: &Env, local: &Local, c: &Classified, prediction: bool) -> (Value, String) {
    let cfg = &local.cfg;
    let mut rows = Vec::new();
    let mut md = format!(
        "# Mapping table\n\nmap_sha256: `{}`\n\nDecide on every row, then set `approval.by`, `approval.date` and `approval.map_sha256` (the value above). \
         Rows with the state `excluded` (trash, junk, drafts) are imported only when the matching `include` switch is `true`. \
         The same bytes again for the same mailbox (also in another folder) are imported once, into the folder of the first one in rank order; the column Identical counts the others. \
         A folder that a line with `*` maps later (a new account) changes map_sha256 and needs a new approval. \
         The module freezes every imported mail except in folders named Trash, Junk or Drafts: a row marked \"kind does not fit the target folder\" \
         needs `folder` in its line, or an own, more specific line when its line has `*` in the folder part; on kernels with upload tickets \
         `mail apply` refuses to run until it is fixed.{}\n\n\
         | Source | State | Line | Mailbox | Target folder | Kind | Mails | Bytes | From | To | Undated | New | Known | Rejected | Identical | Skipped |{}\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|{}\n",
        local.map_sha,
        if prediction { "" } else { " Duplicates not predicted." },
        if prediction {
            " Dup. mailbox | Dup. elsewhere | Dup. source | Unpredicted |"
        } else {
            ""
        },
        if prediction { "---|---|---|---|" } else { "" },
    );
    for (f, r) in local.folders.iter().zip(&c.folders) {
        let source = format!("{}/{}/{}", cfg.source.mirrors[f.r.mirror].name, f.r.account, f.r.folder);
        let line = f.state.line().map(|i| &cfg.map[i]);
        let mut row = json!({
            "source": source, "state": f.state.label(), "mails": r.walk.count, "bytes": r.walk.bytes,
            "from": r.walk.from, "to": r.walk.to, "undated": r.walk.undated,
        });
        if let Some(l) = line {
            row["line"] = json!(l.index + 1);
            match &f.state {
                FolderState::Skip(_) => row["reason"] = json!(l.skip),
                _ => {
                    row["mailbox"] = json!(l.mailbox);
                    row["folder"] = json!(l.folder.clone().unwrap_or_else(|| f.r.folder.clone()));
                    row["kind"] = json!(l.kind);
                }
            }
        }
        if folder_mismatch(cfg, f) {
            row["kind_folder_mismatch"] = json!(true);
        }
        if matches!(f.state, FolderState::Mapped(_)) {
            let n = &r.counts;
            row["new"] = json!(n.new);
            row["known"] = json!(n.known);
            row["rejected"] = json!(n.rejected);
            row["identical"] = json!(n.identical);
            row["skipped"] = json!(n.skipped());
            if prediction {
                row["duplicate_mailbox"] = json!(n.duplicate_mailbox);
                row["duplicate_elsewhere"] = json!(n.duplicate_elsewhere);
                row["duplicate_source"] = json!(n.duplicate_source);
                row["unpredicted"] = json!(n.unpredicted);
            }
        }
        let cell = |k: &str| match row.get(k) {
            None | Some(Value::Null) => "-".to_string(),
            Some(Value::String(s)) => s.replace('|', "\\|"),
            Some(v) => v.to_string(),
        };
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            cell("source"),
            if let Some(reason) = row.get("reason").and_then(Value::as_str) {
                format!("skip ({})", reason.replace('|', "\\|"))
            } else if row.get("kind_folder_mismatch").is_some() {
                format!("{} (kind does not fit the target folder)", cell("state"))
            } else {
                cell("state")
            },
            cell("line"),
            cell("mailbox"),
            cell("folder"),
            cell("kind"),
            cell("mails"),
            cell("bytes"),
            cell("from"),
            cell("to"),
            cell("undated"),
            cell("new"),
            cell("known"),
            cell("rejected"),
            cell("identical"),
            cell("skipped"),
        ));
        if prediction {
            md.push_str(&format!(
                " {} | {} | {} | {} |",
                cell("duplicate_mailbox"),
                cell("duplicate_elsewhere"),
                cell("duplicate_source"),
                cell("unpredicted")
            ));
        }
        md.push('\n');
        rows.push(row);
    }
    let unused: Vec<usize> = local.unused.iter().map(|i| i + 1).collect();
    if !unused.is_empty() {
        md.push_str(&format!("\nMap lines that match no folder: {unused:?}\n"));
    }
    if let Some(a) = &local.only {
        md.push_str(&format!(
            "\nOnly the account `{a}` was walked (in every mirror); other accounts were not looked at and are not listed. \
             This map_sha256 fits only an apply with the same --only.\n"
        ));
    }
    let v = json!({
        "tool": {"name": TOOL_NAME, "version": TOOL_VERSION},
        "command": "mail simulate",
        "at": rfc3339(env.clock.now()),
        "map_sha256": local.map_sha,
        "only": local.only,
        "prediction": if prediction { "keys" } else { "none" },
        "rows": rows,
        "unused_lines": unused,
    });
    (v, md)
}

fn load_keys(local: &Local) -> Result<Option<Keys>, Fail> {
    let Some(p) = &local.keys_path else { return Ok(None) };
    let mirrors: Vec<(PathBuf, PathBuf)> = local
        .cfg
        .source
        .mirrors
        .iter()
        .zip(&local.roots)
        .map(|(m, r)| (m.dir.clone(), r.clone()))
        .collect();
    crate::keys::load(p, &mirrors).map(Some)
}

fn simulate(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote, opts: &SimulateOpts) -> Result<i32, Fail> {
    let keys = load_keys(local)?;
    let state = open_state(env, local)?;
    let api = KernelApi { c: client };
    let c = classify(env, &api, local, remote, &state, keys.as_ref(), false, true)?;
    let report = report_base(
        env,
        "mail simulate",
        local,
        remote,
        &c,
        &state.salt,
        keys.as_ref().map(|k| (k, opts.keys_label.as_deref())),
    );
    let errors = report["errors"].as_array().map(|a| a.len()).unwrap_or(0);
    // content left out is never silent: a warning per mail, and the exit code 1
    let left_out = warn_not_imported(env, "skipped.original_too_large", &report["not_imported"]["mails_too_large"])
        + warn_not_imported(env, "skipped.archive_pdf_too_large", &report["not_imported"]["archive_pdfs_too_large"]);
    // everything still pending, over all runs, for a later `apply --pending`
    let pending = pending_lines(&c, &state, &local.cfg, remote)?;
    let mut report = report;
    report["pending"] = pending_counts(&pending);
    crate::report::write_lines(&local.report_dir, "mail-pending", env.clock.now(), &pending)?;
    crate::report::write(&local.report_dir, "mail-simulate", env.clock.now(), &report)?;
    let (table, md) = mapping_table(env, local, &c, keys.is_some());
    crate::report::write_md(&local.report_dir, "mail-mapping", env.clock.now(), &table, &md)?;
    env.log.event(
        env.clock.now(),
        "INFO",
        "report",
        Event {
            context: Some("mail-simulate"),
            ..Default::default()
        },
    );
    Ok(if errors > 0 || left_out > 0 { 1 } else { 0 })
}

pub(crate) fn open_state(env: &Env, local: &Local) -> Result<State, Fail> {
    let target = format!("{}#mail", local.cfg.target.server);
    let owner = Owner {
        kind: "mail",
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
    fn uncut_from_mail_0_14_on_the_ticket_path() {
        let v012 = UploadPath::V012 { param: "upload".into() };
        let m = |v: &str| BTreeMap::from([("mail".to_string(), v.to_string())]);
        assert!(!takes_uncut(&v012, &m("0.14.0-rc1")));
        assert!(!takes_uncut(&v012, &m("0.14.0-dev")));
        assert!(takes_uncut(&v012, &m("0.14.0")));
        assert!(takes_uncut(&v012, &m("0.14.0+build.7")));
        assert!(takes_uncut(&v012, &m("0.14.1-rc.1")));
        assert!(takes_uncut(&v012, &m("v0.15.0")));
        assert!(!takes_uncut(&v012, &m("0.13.9")));
        assert!(!takes_uncut(&v012, &m("unknown")));
        assert!(!takes_uncut(&v012, &BTreeMap::new()), "no mail module");
        assert!(!takes_uncut(&UploadPath::V011, &m("0.14.0")), "kernel 0.11 path");
    }

    #[test]
    fn archive_pdfs_of_any_size_from_mail_0_15_on_the_ticket_path() {
        let v012 = UploadPath::V012 { param: "upload".into() };
        let m = |v: &str| BTreeMap::from([("mail".to_string(), v.to_string())]);
        assert!(!takes_large_archive_pdfs(&v012, &m("0.15.0-rc1")));
        assert!(!takes_large_archive_pdfs(&v012, &m("0.15.0-dev")));
        assert!(takes_large_archive_pdfs(&v012, &m("0.15.0")));
        assert!(takes_large_archive_pdfs(&v012, &m("0.15.1-rc.1")));
        assert!(takes_large_archive_pdfs(&v012, &m("0.16.0")));
        assert!(!takes_large_archive_pdfs(&v012, &m("0.14.9")));
        assert!(!takes_large_archive_pdfs(&v012, &m("unknown")));
        assert!(!takes_large_archive_pdfs(&v012, &BTreeMap::new()), "no mail module");
        assert!(!takes_large_archive_pdfs(&UploadPath::V011, &m("0.15.0")), "kernel 0.11 path");
    }

    #[test]
    fn flags_only_from_true() {
        let mut t = MetaTally::default();
        let m = json!({"f": {"seen": true, "replied": false, "flagged": "true", "raw": "S", "odd": true, "passed": true}});
        assert_eq!(flags_of(&m, "/f", &mut t), vec!["\\Seen", "$Forwarded"]);
        assert_eq!((t.raw, t.unknown, t.not_boolean), (1, 1, 1));
        assert!(flags_of(&m, "/missing", &mut t).is_empty());
        assert_eq!(t.flags_absent, 1);
    }

    #[test]
    fn received_at_in_utc() {
        let m = json!({"a": "not a time", "b": "2026-01-31T11:00:00+01:00"});
        assert_eq!(received_at_of(&m, &["/a".into(), "/b".into()]), (Some("2026-01-31T10:00:00Z".into()), true));
        assert_eq!(received_at_of(&m, &["/x".into()]), (None, false));
    }

    #[test]
    fn undated_reads_the_header_block_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("original.eml");
        for (raw, want) in [
            ("Subject: a\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\n\r\nB\r\n", false),
            ("Subject: a\nRECEIVED: from x by y; Sat, 31 Jan 2026 10:00:00 +0000\n\nB\n", false),
            ("Subject: a\nReceived: from x\n\nB\n", true),
            (
                "From x@mail.example Sat Jan 31 10:00:00 2026\nSubject: a\nDate: Sat, 31 Jan 2026 10:00:00 +0000\n\nB\n",
                false,
            ),
            ("Subject: a\r\nDate: unreadable\r\n\r\nB\r\n", true),
            ("Subject: a\r\nDate\r\n\r\nB\r\n", true),
            (" Date: Sat, 31 Jan 2026 10:00:00 +0000\r\nSubject: a\r\n\r\nB\r\n", false),
            ("Subject: a\r\ndate :\r\n Sat, 31 Jan 2026 10:00:00 +0000\r\n\r\nB\r\n", false),
            ("Subject: a\r\n\r\nDate: in the body\r\n", true),
            ("Subject: a\r\n Date: folded\r\nX-Date: b\r\n\r\nB\r\n", true),
            ("Subject: a", true),
            ("", true),
        ] {
            std::fs::write(&p, raw).unwrap();
            assert_eq!(undated(&p, false), want, "{raw:?}");
            assert_eq!(undated(&p, true), want, "{raw:?}");
        }
        // only the newest hop names a time: enough from `mail` 0.16 on
        std::fs::write(
            &p,
            "Received: from a by b; Sat, 31 Jan 2026 10:00:00 +0000\nReceived: from x\nSubject: a\n\nB\n",
        )
        .unwrap();
        assert_eq!((undated(&p, false), undated(&p, true)), (true, false));
        assert!(!undated(&dir.path().join("missing"), true));
        let mut long = b"Subject: a\r\n".to_vec();
        long.resize(HEADER_LIMIT as usize + 1, b'x');
        std::fs::write(&p, &long).unwrap();
        assert!(!undated(&p, true), "a header block over the bound is left to the module");
        long[10..14].copy_from_slice(b"\r\n\r\n");
        std::fs::write(&p, &long).unwrap();
        assert!(undated(&p, true));
    }
}
