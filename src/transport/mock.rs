//! A fake kernel for tests: it logs every request (method, path, headers, body) and answers
//! either from scripted rules or from a small model of the kernel endpoints the tool uses
//! (version, me, modules, uploads of kernel 0.11, upload tokens with sessions and pickup tickets of
//! later kernels, `dms:import`, `dms:render`, objects, lists, batch reads).
//!
//! Error answers carry the marker words `MARKER-DESC` and `MARKER-HINT` in `description` and
//! `hint`, and `MARKER-PARAM` in `params`, so tests can check that none of it leaks.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{NetworkError, Request, Response, Transport};
use crate::config::hex;

/// One logged request.
#[derive(Clone, Debug)]
pub struct Logged {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Logged {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    pub fn is(&self, method: &str, prefix: &str) -> bool {
        self.method == method && self.path.starts_with(prefix)
    }
}

/// What a rule does with a matching request.
#[derive(Clone, Debug)]
pub enum Action {
    /// Answer with this response (the model is not touched).
    Respond(Response),
    /// No answer at all.
    Network,
    /// Let the model answer.
    Forward,
    /// The model runs (and stores an idempotent answer), then the connection breaks.
    ForwardThenNetwork,
    /// The model runs, then the program "crashes" (panic; tests catch it).
    ForwardThenPanic,
    /// The program "crashes" before the request reaches the kernel.
    Panic,
    /// Changes the model; answers with the returned response, or lets the model answer.
    Hook(fn(&mut Fake, &Request) -> Option<Response>),
}

/// A scripted rule: matches method, path prefix and optionally a body fragment; each match takes
/// the next action; the rule is dropped when its actions are used up.
#[derive(Clone, Debug)]
pub struct Rule {
    pub method: &'static str,
    pub path: String,
    pub body_contains: Option<String>,
    pub actions: VecDeque<Action>,
}

impl Rule {
    pub fn new(method: &'static str, path: &str, actions: Vec<Action>) -> Self {
        Rule {
            method,
            path: path.to_string(),
            body_contains: None,
            actions: actions.into(),
        }
    }
    pub fn with_body(mut self, frag: &str) -> Self {
        self.body_contains = Some(frag.to_string());
        self
    }
}

/// An upload in the model.
#[derive(Clone, Debug)]
pub struct MockUpload {
    pub state: String,
    pub sha256: Option<String>,
    pub parts: BTreeMap<u32, Vec<u8>>,
    pub data: Option<Vec<u8>>,
}

/// An object as `GET /v1/objects/{id}` shows it in kernel 0.11 (`ObjectView`).
pub fn object_view(id: &str, room: &str, type_name: &str, display: &str, attributes: Value, content: Value, texts: Value) -> Value {
    json!({"id": id, "room": room, "deleted": false, "created_by": null, "created_at": "2026-01-01T00:00:00Z",
           "types": [{"type": type_name, "implied": false, "displayName": display, "displayDescription": ""}],
           "parts": [{"type": type_name, "attributes": attributes}],
           "content": content, "texts": texts, "_version": 1})
}

fn module(name: &str, ops: &[&str]) -> Value {
    json!({"name": name, "requires": [], "mandatory": name == "base", "developmentOnly": false, "active": true,
           "operations": ops, "code": null, "ui": null, "i18n": []})
}

/// The model of the kernel.
pub struct Fake {
    pub version: String,
    pub revision: String,
    pub tenant: String,
    pub modules: Value,
    /// Upload path of kernel 0.11 present.
    pub v011: bool,
    /// `DELETE /v1/uploads/{id}` present (kernel 0.11.1 and later).
    pub delete: bool,
    /// Upload tokens (kernel 0.12 step 3) present.
    pub v012: bool,
    pub source_id: String,
    pub objects: BTreeMap<String, Value>,
    /// Objects that answer 404 `rights.denied`.
    pub unreadable: HashSet<String>,
    /// Documents created through `dms:import` and the source they hang at.
    pub doc_source: HashMap<String, String>,
    pub uploads: BTreeMap<String, MockUpload>,
    /// key → (scope, fingerprint, stored answer)
    pub idem: HashMap<String, (String, String, Response)>,
    pub next: u64,
    /// `dms.duplicate` without `params.existing` (the caller may not read the document).
    pub hide_existing: bool,
    /// Texts written through `dms:render`: document → (md, mdplain).
    pub md: HashMap<String, (String, String)>,
    /// Answers for `GET /v1/objects/{id}/ends/room`, overriding the model.
    pub ends_room: HashMap<String, Response>,
    /// Ids that lists name but batch reads report as missing.
    pub ghosts: Vec<String>,
    /// Upload address handed out with upload tokens.
    pub upload_url: String,
    /// `expires` of new upload tokens.
    pub token_expires: String,
    /// Upload tokens issued, in order.
    pub tokens: Vec<String>,
    /// Tokens with a lower index answer `upload.token_expired`.
    pub tokens_expired_below: usize,
    /// Open upload sessions: id → parts.
    pub sessions: BTreeMap<String, BTreeMap<u32, Vec<u8>>>,
    /// Pickup tickets: ticket → (sha256, size, taken).
    pub tickets: BTreeMap<String, (String, usize, bool)>,
    /// Name under which `dms:import` takes a ticket.
    pub ticket_param: String,
    /// Mails created through `mail:import`, in order.
    pub mail_order: Vec<String>,
    /// The bytes behind each pickup ticket.
    pub ticket_data: BTreeMap<String, Vec<u8>>,
    /// SHA-256 of the original of each mail created through `mail:import`.
    pub mail_sha: BTreeMap<String, String>,
    /// Archive PDFs stored through `mail:storeArchivePdf`: mail id → archive PDF id.
    pub archive_pdfs: BTreeMap<String, String>,
    /// Ids at named reference ends other than `room`: (object id, end) → ids, in order.
    pub ends: HashMap<(String, String), Vec<String>>,
    /// `dms:render` follows the contract of `dms` 0.5 (no `mdplain`, `contentHash` required).
    pub render_v05: bool,
    /// `dms` 0.6: the scan source is a channel as well (its room at the end `channelRoom`),
    /// `dms:import` takes `channel`, and documents carry no attribute `contentHash`.
    pub dms_v06: bool,
    /// `dms` 0.7: the same content is stored again, also in the same channel (no `dms.duplicate`).
    pub dms_v07: bool,
    /// `POST /v1/tickets/release` present (kernel 0.12.7 and later).
    pub release: bool,
    /// Object views name `rooms` (a list of ids) instead of `room` (kernel 0.12).
    pub rooms_v012: bool,
    /// Further rooms an object lies in besides its own (work rooms), shown with `rooms_v012`.
    pub extra_rooms: HashMap<String, Vec<String>>,
    /// `mail` under kernel 0.12: `mail:import` freezes the mail (except in `Trash`, `Junk`,
    /// `Drafts`) and opens an archive task; `storeArchivePdf` follows the 0.12 contract (frozen
    /// mail, open task, `sha256` optional, a new `mail:ArchivePdf`, the task deleted).
    pub mail_v012: bool,
    /// Archive tasks: mail id → task id.
    pub archive_tasks: BTreeMap<String, String>,
    /// `deposits` named by a dry run of `freezeStock` per frozen mail: (deleted, failed).
    pub deposits_per_mail: (u64, u64),
    /// `mail` 0.14: an original larger than this is stored uncut (`cut: "pending"`, `waiting:
    /// "cut"`, not frozen, no task, the part `mail:CutRecord`, no key; a second one with the same
    /// original in the same room is `mail.duplicate`).
    pub uncut_above: Option<usize>,
    /// `mail` 0.15: `storeArchivePdf` takes a PDF of any size (else at most 16 MiB).
    pub archive_any_size: bool,
    /// `mail` 0.16: mails stay open after the import in every folder (`waiting` names their work),
    /// `mail:import` takes `archivePdf`, and `mail:attachArchivePdf` is there.
    pub mail_v016: bool,
    /// `maxSize` of new upload tokens.
    pub max_size: u64,
}

/// The duplicate key of the fake `mail` module: `mailv2:` and the SHA-256 of the message without
/// its `X-Variant:` lines (so two variants of the same mail differ in bytes, not in key).
pub fn fake_mail_key(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let kept: Vec<&str> = text.split_inclusive('\n').filter(|l| !l.starts_with("X-Variant:")).collect();
    format!("mailv2:{}", sha(kept.concat().as_bytes()))
}

pub struct Mock {
    pub fake: RefCell<Fake>,
    pub rules: RefCell<Vec<Rule>>,
    pub log: RefCell<Vec<Logged>>,
}

/// A JSON answer.
pub fn json_response(status: u16, v: Value) -> Response {
    Response {
        status,
        headers: vec![("content-type".into(), "application/json".into())],
        body: serde_json::to_vec(&v).unwrap_or_default(),
    }
}

/// An error answer in the kernel's form, with marker words in the texts.
pub fn error_response(status: u16, id: &str, params: Value) -> Response {
    let mut params = params;
    if let Value::Object(m) = &mut params {
        m.insert("marker".into(), json!("MARKER-PARAM"));
    }
    json_response(
        status,
        json!({"error_id": id, "description": "MARKER-DESC", "params": params, "hint": "MARKER-HINT"}),
    )
}

fn sha(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

fn query(q: &str) -> HashMap<String, String> {
    q.split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (k.to_string(), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(x) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(x);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Mock {
    /// A kernel `0.11.0` with `dms` (operations `import`, `render`) and `mail`, without `DELETE` on
    /// uploads, holding one scan source in room `room`.
    pub fn new(tenant: &str, source: &str, room: &str) -> Self {
        let mut objects = BTreeMap::new();
        objects.insert(
            source.to_string(),
            object_view(source, room, "dms:ScanSource", "scanner", json!({"name": "scanner"}), Value::Null, json!([])),
        );
        let fake = Fake {
            version: "0.11.0".into(),
            revision: "rev0".into(),
            tenant: tenant.into(),
            modules: json!([
                module("base", &[]),
                module("dms", &["import", "render", "createScanSource"]),
                module("mail", &["import", "storeArchivePdf"])
            ]),
            v011: true,
            delete: false,
            v012: false,
            source_id: source.into(),
            objects,
            unreadable: HashSet::new(),
            doc_source: HashMap::new(),
            uploads: BTreeMap::new(),
            idem: HashMap::new(),
            next: 0,
            hide_existing: false,
            md: HashMap::new(),
            ends_room: HashMap::new(),
            ghosts: Vec::new(),
            upload_url: "http://core.example:8090/upload/t-1".into(),
            token_expires: "2026-01-31T11:00:00Z".into(),
            tokens: Vec::new(),
            tokens_expired_below: 0,
            sessions: BTreeMap::new(),
            tickets: BTreeMap::new(),
            ticket_param: "ticket".into(),
            mail_order: Vec::new(),
            ticket_data: BTreeMap::new(),
            mail_sha: BTreeMap::new(),
            archive_pdfs: BTreeMap::new(),
            ends: HashMap::new(),
            render_v05: false,
            dms_v06: false,
            dms_v07: false,
            release: false,
            rooms_v012: false,
            extra_rooms: HashMap::new(),
            mail_v012: false,
            mail_v016: false,
            archive_tasks: BTreeMap::new(),
            deposits_per_mail: (0, 0),
            uncut_above: None,
            archive_any_size: false,
            max_size: 16u64 << 30,
        };
        Mock {
            fake: RefCell::new(fake),
            rules: RefCell::new(Vec::new()),
            log: RefCell::new(Vec::new()),
        }
    }

    pub fn rule(&self, r: Rule) {
        self.rules.borrow_mut().push(r);
    }

    pub fn requests(&self) -> Vec<Logged> {
        self.log.borrow().clone()
    }

    pub fn count(&self, method: &str, prefix: &str) -> usize {
        self.log.borrow().iter().filter(|l| l.is(method, prefix)).count()
    }

    pub fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }

    /// Adds a document directly (as if it had been there before).
    pub fn add_doc(&self, id: &str, room: Option<&str>, sha256: &str, has_md: bool, archive: bool) {
        let mut attrs = json!({"title": "doc"});
        if !self.fake.borrow().dms_v06 {
            attrs["contentHash"] = json!(format!("sha256:{sha256}"));
        }
        if archive {
            attrs["archiveId"] = json!("archive-1");
        }
        let content = json!({"sha256": sha256, "size": 1, "mediaType": "application/pdf", "filename": "doc.pdf"});
        let texts = if has_md { json!(["dms:md"]) } else { json!([]) };
        let mut obj = object_view(id, room.unwrap_or(""), "dms:Document", "doc", attrs, content, texts);
        if room.is_none() {
            // not a valid kernel answer (the room is required): for the error path
            obj.as_object_mut().map(|m| m.remove("room"));
        }
        self.fake.borrow_mut().objects.insert(id.to_string(), obj);
    }

    /// A kernel with upload tokens and pickup tickets instead of `/v1/uploads`, with `dms` in
    /// version `dms_version` (`None`: the kernel names no version); `dms:render` follows the
    /// contract of `dms` 0.5 when the version is 0.5.x.
    pub fn tickets(&self, dms_version: Option<&str>) {
        let mut f = self.fake.borrow_mut();
        f.version = "0.12.0".into();
        f.v011 = false;
        f.delete = false;
        f.v012 = true;
        // `dms:render` follows the contract of the version named
        let version = dms_version.and_then(crate::api::version_triple);
        f.render_v05 = version.is_some_and(|t| t >= (0, 5, 0));
        f.dms_v06 = version.is_some_and(|t| t >= (0, 6, 0));
        f.dms_v07 = version.is_some_and(|t| t >= (0, 7, 0));
        if f.dms_v06 {
            f.scan_source_becomes_channel();
        }
        if let Some(list) = f.modules.as_array_mut() {
            for m in list {
                if m["name"] == "dms" {
                    m["version"] = dms_version.map(|v| json!(v)).unwrap_or(Value::Null);
                }
            }
        }
    }

    /// Kernel 0.12.7: unused tickets can be released.
    pub fn releases(&self) {
        let mut f = self.fake.borrow_mut();
        f.version = "0.12.7".into();
        f.release = true;
    }

    /// Sets an attribute of the scan source or channel.
    pub fn source_attr(&self, name: &str, v: Value) {
        let mut f = self.fake.borrow_mut();
        let id = f.source_id.clone();
        if let Some(o) = f.objects.get_mut(&id) {
            o["parts"][0]["attributes"][name] = v;
        }
    }

    /// The `mail` module under kernel 0.12 (see [`Fake::mail_v012`]).
    pub fn mail_012(&self) {
        let mut f = self.fake.borrow_mut();
        f.mail_v012 = true;
        if let Some(list) = f.modules.as_array_mut() {
            for m in list {
                if m["name"] == "mail" {
                    m["version"] = json!("0.12.0");
                }
            }
        }
    }

    /// The `mail` module in version 0.14 under kernel 0.12: as [`Mock::mail_012`], and originals
    /// larger than `above` bytes are stored uncut (see [`Fake::uncut_above`]); a mail without a
    /// date is taken with the time of its import (warning `mail.no_date`).
    pub fn mail_014(&self, above: usize) {
        self.mail_012();
        let mut f = self.fake.borrow_mut();
        f.uncut_above = Some(above);
        if let Some(list) = f.modules.as_array_mut() {
            for m in list {
                if m["name"] == "mail" {
                    m["version"] = json!("0.14.1");
                }
            }
        }
    }

    /// The `mail` module in version 0.15: as [`Mock::mail_014`], and `storeArchivePdf` takes a PDF
    /// of any size.
    pub fn mail_015(&self, above: usize) {
        self.mail_014(above);
        let mut f = self.fake.borrow_mut();
        f.archive_any_size = true;
        if let Some(list) = f.modules.as_array_mut() {
            for m in list {
                if m["name"] == "mail" {
                    m["version"] = json!("0.15.0");
                }
            }
        }
    }

    /// The `mail` module in version 0.16: as [`Mock::mail_015`], with mails that freeze last (see
    /// [`Fake::mail_v016`]).
    pub fn mail_016(&self, above: usize) {
        self.mail_015(above);
        let mut f = self.fake.borrow_mut();
        f.mail_v016 = true;
        if let Some(list) = f.modules.as_array_mut() {
            for m in list {
                if m["name"] == "mail" {
                    m["version"] = json!("0.16.0");
                    if let Some(ops) = m["operations"].as_array_mut() {
                        ops.push(json!("attachArchivePdf"));
                    }
                }
            }
        }
    }

    /// `mail` offers `freezeStock` (with `dryRun`).
    pub fn freeze_op(&self) {
        let mut f = self.fake.borrow_mut();
        if let Some(list) = f.modules.as_array_mut() {
            for m in list {
                if m["name"] == "mail"
                    && let Some(ops) = m["operations"].as_array_mut()
                {
                    ops.push(json!("freezeStock"));
                }
            }
        }
    }

    /// Sets `frozen` of a mail (and `waitsFor` of its first part when given).
    pub fn set_frozen(&self, mail: &str, frozen: bool, waits_for: Option<&str>) {
        let mut f = self.fake.borrow_mut();
        let o = f.objects.get_mut(mail).expect("mail");
        o["frozen"] = json!(frozen);
        if let Some(w) = waits_for {
            o["parts"][0]["attributes"]["waitsFor"] = json!(w);
        }
    }

    /// Opens an archive task for a mail (status `open` or `failed`); returns its id.
    pub fn add_task(&self, mail: &str, status: &str) -> String {
        let mut f = self.fake.borrow_mut();
        f.task(mail, status)
    }

    /// Object views name `rooms` instead of `room`, as kernel 0.12 does.
    pub fn rooms(&self) {
        self.fake.borrow_mut().rooms_v012 = true;
    }

    /// Adds a mailbox (`mail:Mailbox`) living in `room`.
    pub fn add_mailbox(&self, id: &str, room: &str) {
        let obj = object_view(
            id,
            room,
            "mail:Mailbox",
            "mailbox",
            json!({"name": "mailbox", "room": room}),
            Value::Null,
            json!([]),
        );
        self.fake.borrow_mut().objects.insert(id.to_string(), obj);
    }

    /// Adds a mail (`mail:Mail`) with this key in `room` (as if it had been imported before).
    pub fn add_mail(&self, id: &str, room: &str, content_hash: Option<&str>) {
        let attrs = match content_hash {
            Some(h) => json!({"contentHash": h, "title": "mail"}),
            None => json!({"title": "mail"}),
        };
        let obj = object_view(id, room, "mail:Mail", "mail", attrs, Value::Null, json!([]));
        self.fake.borrow_mut().objects.insert(id.to_string(), obj);
    }

    /// Adds an attachment (`mail:MailAttachment`, a `dms:Document`) of `mail` living in `room`, with
    /// the content hash `sha256:<sha256>` and the media type.
    pub fn add_attachment(&self, mail: &str, id: &str, room: &str, sha256: &str, media_type: &str, has_md: bool) {
        let attrs = json!({"contentHash": format!("sha256:{sha256}"), "title": "attachment", "mail": mail, "inline": false});
        let content = json!({"sha256": sha256, "size": 1, "mediaType": media_type, "filename": "attachment"});
        let texts = if has_md { json!(["dms:md"]) } else { json!([]) };
        let mut obj = object_view(id, room, "mail:MailAttachment", "attachment", attrs, content, texts);
        if let Some(t) = obj["types"].as_array_mut() {
            t.push(json!({"type": "dms:Document", "implied": true, "displayName": "attachment", "displayDescription": ""}));
        }
        let mut f = self.fake.borrow_mut();
        f.objects.insert(id.to_string(), obj);
        f.ends.entry((mail.to_string(), "attachments".to_string())).or_default().push(id.to_string());
    }

    /// Mails created by `mail:import`, in order.
    pub fn created_mails(&self) -> Vec<String> {
        self.fake.borrow().mail_order.clone()
    }

    /// Documents created by `dms:import`.
    pub fn created_docs(&self) -> Vec<String> {
        let mut v: Vec<String> = self.fake.borrow().doc_source.keys().cloned().collect();
        v.sort();
        v
    }
}

impl Transport for Mock {
    fn send(&self, req: &Request) -> Result<Response, NetworkError> {
        self.log.borrow_mut().push(Logged {
            method: req.method.to_string(),
            path: req.path.clone(),
            headers: req.headers.clone(),
            body: req.body.clone(),
        });
        let action = {
            let mut rules = self.rules.borrow_mut();
            let pos = rules.iter().position(|r| {
                r.method == req.method
                    && req.path.starts_with(&r.path)
                    && r.body_contains.as_ref().is_none_or(|f| String::from_utf8_lossy(&req.body).contains(f.as_str()))
            });
            match pos {
                Some(i) => {
                    let a = rules[i].actions.pop_front();
                    if rules[i].actions.is_empty() {
                        rules.remove(i);
                    }
                    a.unwrap_or(Action::Forward)
                }
                None => Action::Forward,
            }
        };
        match action {
            Action::Respond(r) => Ok(r),
            Action::Network => Err(NetworkError),
            Action::Panic => panic!("simulated crash"),
            Action::Forward => Ok(self.fake.borrow_mut().handle(req)),
            Action::ForwardThenNetwork => {
                let _ = self.fake.borrow_mut().handle(req);
                Err(NetworkError)
            }
            Action::Hook(f) => {
                let mut fake = self.fake.borrow_mut();
                match f(&mut fake, req) {
                    Some(r) => Ok(r),
                    None => Ok(fake.handle(req)),
                }
            }
            Action::ForwardThenPanic => {
                let _ = self.fake.borrow_mut().handle(req);
                panic!("simulated crash")
            }
        }
    }
}

impl Fake {
    fn id(&mut self, prefix: &str) -> String {
        self.next += 1;
        match prefix {
            "doc" => format!("00000000-0000-4000-9000-{:012}", self.next),
            "upl" => format!("upl_{:04}", self.next),
            p => format!("{p}{:04}", self.next),
        }
    }

    /// Runs `work` under an idempotency key, storing successful answers.
    fn idem(&mut self, req: &Request, scope: &str, fp: &str, work: impl FnOnce(&mut Fake) -> Response) -> Response {
        let key = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("idempotency-key"))
            .map(|(_, v)| v.clone());
        if let Some(k) = &key
            && let Some((s, f, r)) = self.idem.get(k)
        {
            if s == scope && f == fp {
                let mut r = r.clone();
                r.headers.push(("idempotent-replay".into(), "true".into()));
                return r;
            }
            return error_response(409, "idempotency.conflict", json!({}));
        }
        let r = work(self);
        if let Some(k) = key
            && (200..300).contains(&r.status)
        {
            self.idem.insert(k, (scope.to_string(), fp.to_string(), r.clone()));
        }
        r
    }

    pub fn handle(&mut self, req: &Request) -> Response {
        let (path, q) = req.path.split_once('?').unwrap_or((req.path.as_str(), ""));
        let q = query(q);
        let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let authed = req
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.starts_with("Bearer "));
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        match (req.method, seg.as_slice()) {
            ("GET", ["v1", "version"]) => json_response(200, json!({"version": self.version, "revision": self.revision})),
            (_, ["upload", tenant, rest @ ..]) if self.v012 => {
                let tenant = tenant.to_string();
                let rest: Vec<String> = rest.iter().map(|x| x.to_string()).collect();
                self.upload(req, &tenant, &rest, &q, &body)
            }
            _ if !authed => error_response(401, "auth.missing", json!({})),
            ("GET", ["v1", "me"]) => json_response(
                200,
                json!({"id": "acc-1", "name": "importer", "_tenant": {"id": "t-1", "name": self.tenant, "development": false}}),
            ),
            ("GET", ["v1", "modules"]) => json_response(200, self.modules.clone()),
            ("POST", ["v1", "upload-tokens"]) => {
                if self.v012 {
                    self.next += 1;
                    let token = format!("utok-{:04}", self.next);
                    self.tokens.push(token.clone());
                    json_response(
                        200,
                        json!({"url": self.upload_url, "token": token, "expires": self.token_expires,
                               "maxPartSize": 64u64 << 20, "maxSize": self.max_size}),
                    )
                } else {
                    error_response(404, "request.unknown_path", json!({}))
                }
            }
            ("POST", ["v1", "tickets", "release"]) if self.release => {
                let t = body["ticket"].as_str().unwrap_or("");
                if !t.starts_with("tk_") {
                    return error_response(400, "request.invalid", json!({}));
                }
                let open = self.tickets.get(t).is_some_and(|(_, _, taken)| !taken);
                if open {
                    self.tickets.remove(t);
                }
                json_response(200, json!({"released": open}))
            }
            (_, ["v1", "uploads", ..]) if !self.v011 => error_response(404, "request.unknown_path", json!({})),
            ("GET", ["v1", "uploads", id]) => match self.uploads.get(*id) {
                None => error_response(404, "upload.not_found", json!({})),
                Some(u) => {
                    let parts: Vec<Value> = if u.state == "open" {
                        u.parts.iter().map(|(n, b)| json!({"part": n, "size": b.len(), "sha256": sha(b)})).collect()
                    } else {
                        vec![]
                    };
                    let size = u.data.as_ref().map(|d| d.len());
                    json_response(
                        200,
                        json!({"id": id, "state": u.state, "sha256": u.sha256, "size": size, "expiresAt": "2026-01-02T00:00:00Z", "parts": parts}),
                    )
                }
            },
            ("DELETE", ["v1", "uploads", id]) => {
                if !self.delete {
                    return error_response(405, "request.method_not_allowed", json!({}));
                }
                match self.uploads.get(*id).map(|u| u.state.clone()) {
                    None => error_response(404, "upload.not_found", json!({})),
                    Some(s) if s == "consumed" => error_response(409, "upload.consumed", json!({})),
                    Some(s) if s == "expired" => error_response(410, "upload.expired", json!({})),
                    Some(_) => {
                        self.uploads.remove(*id);
                        Response {
                            status: 204,
                            headers: vec![],
                            body: vec![],
                        }
                    }
                }
            }
            ("POST", ["v1", "uploads"]) if q.get("single").is_some_and(|v| v == "1") => {
                let actual = sha(&req.body);
                let fp = format!(
                    "{actual}\n{}\n{}",
                    q.get("sha256").cloned().unwrap_or_default(),
                    q.get("mediaType").cloned().unwrap_or_default()
                );
                let given = q.get("sha256").cloned();
                let data = req.body.clone();
                self.idem(req, "upload:single", &fp, move |f| {
                    if given.as_ref().is_some_and(|g| *g != actual) {
                        return error_response(422, "upload.checksum_mismatch", json!({}));
                    }
                    let id = f.id("upl");
                    let size = data.len();
                    f.uploads.insert(
                        id.clone(),
                        MockUpload {
                            state: "complete".into(),
                            sha256: Some(actual.clone()),
                            parts: BTreeMap::new(),
                            data: Some(data),
                        },
                    );
                    json_response(
                        200,
                        json!({"id": id, "state": "complete", "sha256": actual, "size": size, "expiresAt": "2026-01-02T00:00:00Z"}),
                    )
                })
            }
            ("POST", ["v1", "uploads"]) => {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                let given = body.get("sha256").and_then(Value::as_str).map(str::to_string);
                self.idem(req, "upload:open", &fp, move |f| {
                    let id = f.id("upl");
                    f.uploads.insert(
                        id.clone(),
                        MockUpload {
                            state: "open".into(),
                            sha256: given,
                            parts: BTreeMap::new(),
                            data: None,
                        },
                    );
                    json_response(200, json!({"id": id, "state": "open"}))
                })
            }
            ("PUT", ["v1", "uploads", id, "parts", n]) => {
                let n: u32 = n.parse().unwrap_or(0);
                match self.uploads.get_mut(*id) {
                    None => error_response(404, "upload.not_found", json!({})),
                    Some(u) if u.state != "open" => error_response(409, &format!("upload.{}", u.state), json!({})),
                    Some(u) => {
                        if let Some(old) = u.parts.get(&n)
                            && *old != req.body
                        {
                            return error_response(409, "upload.part_conflict", json!({}));
                        }
                        u.parts.insert(n, req.body.clone());
                        json_response(200, json!({"id": id, "part": n, "size": req.body.len(), "sha256": sha(&req.body)}))
                    }
                }
            }
            ("POST", ["v1", "uploads", id, "complete"]) => {
                let id = id.to_string();
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                let parts = body.get("parts").and_then(Value::as_u64).unwrap_or(0) as u32;
                let scope = format!("upload:complete:{id}");
                self.idem(req, &scope, &fp, move |f| {
                    let Some(u) = f.uploads.get_mut(&id) else {
                        return error_response(404, "upload.not_found", json!({}));
                    };
                    if u.state == "complete" {
                        return json_response(200, json!({"id": id, "state": "complete", "sha256": u.sha256}));
                    }
                    if u.state != "open" {
                        return error_response(409, &format!("upload.{}", u.state), json!({}));
                    }
                    let missing: Vec<String> = (1..=parts).filter(|n| !u.parts.contains_key(n)).map(|n| n.to_string()).collect();
                    if !missing.is_empty() {
                        return error_response(422, "upload.incomplete", json!({"missing": missing.join(",")}));
                    }
                    let data: Vec<u8> = u.parts.values().flatten().copied().collect();
                    let actual = sha(&data);
                    if u.sha256.as_ref().is_some_and(|g| *g != actual) {
                        return error_response(422, "upload.checksum_mismatch", json!({}));
                    }
                    u.state = "complete".into();
                    u.sha256 = Some(actual.clone());
                    u.data = Some(data);
                    json_response(200, json!({"id": id, "state": "complete", "sha256": actual}))
                })
            }
            ("POST", ["v1", "modules", "dms", "ops", "import"]) => {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                self.idem(req, "op:dms:import", &fp, move |f| f.dms_import(&body))
            }
            ("POST", ["v1", "modules", "dms", "ops", "render"]) => {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                self.idem(req, "op:dms:render", &fp, move |f| f.dms_render(&body))
            }
            ("POST", ["v1", "modules", "mail", "ops", "import"]) => {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                self.idem(req, "op:mail:import", &fp, move |f| f.mail_import(&body))
            }
            ("POST", ["v1", "modules", "mail", "ops", "freezeStock"])
                if self.modules.as_array().is_some_and(|l| {
                    l.iter()
                        .any(|m| m["name"] == "mail" && m["operations"].as_array().is_some_and(|o| o.contains(&json!("freezeStock"))))
                }) =>
            {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                self.idem(req, "op:mail:freezeStock", &fp, move |f| f.freeze_stock(&body))
            }
            ("POST", ["v1", "modules", "mail", "ops", "storeArchivePdf"]) => {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                self.idem(req, "op:mail:storeArchivePdf", &fp, move |f| f.store_archive_pdf(&body))
            }
            ("POST", ["v1", "modules", "mail", "ops", "attachArchivePdf"]) if self.mail_v016 => {
                let fp = String::from_utf8_lossy(&req.body).into_owned();
                self.idem(req, "op:mail:attachArchivePdf", &fp, move |f| f.attach_archive_pdf(&body))
            }
            ("POST", ["v1", "modules", ..]) => error_response(404, "module.unknown_operation", json!({})),
            ("GET", ["v1", "objects", id]) => {
                if self.unreadable.contains(*id) {
                    return error_response(404, "rights.denied", json!({}));
                }
                match self.objects.get(*id) {
                    Some(o) => json_response(200, self.view(id, o)),
                    None => error_response(404, "object.not_found", json!({})),
                }
            }
            ("GET", ["v1", "objects", id, "ends", "room"]) => {
                if let Some(r) = self.ends_room.get(*id) {
                    return r.clone();
                }
                let own = self
                    .objects
                    .get(*id)
                    .and_then(|o| o.get("room").cloned().or_else(|| o.pointer("/rooms/0").cloned()));
                match own {
                    Some(room) => json_response(200, json!([{"id": room, "displayName": "room", "types": ["base:Room"]}])),
                    None => json_response(200, json!([])),
                }
            }
            ("GET", ["v1", "objects", id, "ends", end]) => {
                let Some(all) = self.ends.get(&(id.to_string(), end.to_string())) else {
                    return match self.objects.get(*id) {
                        Some(_) => json_response(200, json!([])),
                        None => error_response(404, "object.not_found", json!({})),
                    };
                };
                let limit: usize = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
                let offset: usize = q.get("offset").and_then(|l| l.parse().ok()).unwrap_or(0);
                let page: Vec<Value> = all
                    .iter()
                    .skip(offset)
                    .take(limit)
                    .map(|i| json!({"id": i, "displayName": "attachment", "types": ["mail:MailAttachment"]}))
                    .collect();
                json_response(200, Value::Array(page))
            }
            ("GET", ["v1", "types", t, "objects"]) => {
                let limit: usize = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
                let after = q.get("after").cloned().unwrap_or_default();
                let mut all: Vec<String> = self
                    .objects
                    .iter()
                    .filter(|(id, o)| !self.unreadable.contains(id.as_str()) && o["types"].as_array().is_some_and(|ts| ts.iter().any(|x| x["type"] == *t)))
                    .map(|(id, _)| id.clone())
                    .collect();
                if *t == "dms:Document" {
                    all.extend(self.ghosts.iter().cloned());
                }
                all.sort();
                let ids: Vec<Value> = all
                    .into_iter()
                    .filter(|id| id.as_str() > after.as_str())
                    .take(limit)
                    .map(|id| json!({"id": id, "displayName": "doc", "types": [t]}))
                    .collect();
                json_response(200, Value::Array(ids))
            }
            ("POST", ["v1", "objects", "batch"]) => {
                let ids: Vec<String> = body["ids"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                if ids.len() > 200 {
                    return error_response(400, "objects.too_many", json!({}));
                }
                let mut objects = Vec::new();
                let mut missing = Vec::new();
                for id in ids {
                    match self.objects.get(&id) {
                        Some(o) if !self.unreadable.contains(&id) => objects.push(self.view(&id, o)),
                        _ => missing.push(json!(id)),
                    }
                }
                json_response(200, json!({"objects": objects, "missing": missing}))
            }
            _ => error_response(404, "request.unknown_path", json!({})),
        }
    }

    /// A new archive task for a mail, with the end `archiveTask` of the mail.
    pub fn task(&mut self, mail: &str, status: &str) -> String {
        let t = self.id("task-");
        let view = object_view(
            &t,
            "mail-work-archive",
            "mail:ArchiveTask",
            "task",
            json!({"status": status, "source": mail}),
            Value::Null,
            json!([]),
        );
        self.objects.insert(t.clone(), view);
        self.archive_tasks.insert(mail.to_string(), t.clone());
        self.ends.insert((mail.to_string(), "archiveTask".to_string()), vec![t.clone()]);
        t
    }

    /// An object as the kernel shows it: with `rooms_v012`, `room` becomes `rooms` (its own room
    /// and the further rooms); an object that already names `rooms` is shown as it is.
    fn view(&self, id: &str, o: &Value) -> Value {
        let mut o = o.clone();
        if self.rooms_v012
            && o.get("rooms").is_none()
            && let Some(m) = o.as_object_mut()
            && let Some(room) = m.remove("room")
        {
            let mut rooms = vec![room];
            rooms.extend(self.extra_rooms.get(id).into_iter().flatten().map(|r| json!(r)));
            m.insert("rooms".into(), Value::Array(rooms));
        }
        o
    }

    /// The lifecycle hook of `dms` 0.6: every scan source becomes a channel with the same id.
    fn scan_source_becomes_channel(&mut self) {
        let id = self.source_id.clone();
        let Some(o) = self.objects.get_mut(&id) else { return };
        let room = o["room"].as_str().unwrap_or("").to_string();
        o["types"] = json!([{"type": "dms:ScanSource"}, {"type": "dms:Channel"}]);
        o["parts"] = json!([{"type": "dms:Channel", "attributes": {"name": "scanner", "kind": "scanner", "state": "active"}},
                            {"type": "dms:ScanSource", "attributes": {}}]);
        self.ends.insert((id, "channelRoom".into()), vec![room]);
    }

    fn dms_import(&mut self, body: &Value) -> Response {
        let named = if self.dms_v06 && body.get("channel").is_some() { "channel" } else { "source" };
        let source = body[named].as_str().unwrap_or("");
        if source != self.source_id {
            return error_response(404, if self.dms_v06 { "dms.bad_channel" } else { "dms.bad_source" }, json!({}));
        }
        if self.dms_v06 {
            let state = self.objects[source]["parts"][0]["attributes"]["state"].as_str().unwrap_or("active");
            if matches!(state, "paused" | "retired") {
                return error_response(409, &format!("dms.channel_{state}"), json!({}));
            }
        }
        // (handle, sha256, size, is a ticket)
        let (handle, hash, size, ticket) = if self.v012 {
            let Some(t) = body[self.ticket_param.as_str()]
                .as_str()
                .filter(|_| self.ticket_param == "upload" || body.get("upload").is_none())
            else {
                return error_response(400, "dms.bad_params", json!({}));
            };
            match self.tickets.get(t) {
                Some((h, z, false)) => (t.to_string(), h.clone(), *z, true),
                _ => return error_response(409, "ticket.invalid", json!({})),
            }
        } else {
            let Some(upl) = body["upload"].as_str() else {
                return error_response(400, "dms.bad_params", json!({}));
            };
            let Some(u) = self.uploads.get(upl).cloned() else {
                return error_response(404, "upload.not_found", json!({}));
            };
            match u.state.as_str() {
                "complete" => {}
                "consumed" => return error_response(409, "upload.consumed", json!({})),
                "expired" => return error_response(410, "upload.expired", json!({})),
                _ => return error_response(409, "upload.incomplete", json!({})),
            }
            let size = u.data.as_ref().map(|d| d.len()).unwrap_or(0);
            (upl.to_string(), u.sha256.clone().unwrap_or_default(), size, false)
        };
        let ch = format!("sha256:{hash}");
        let same: Vec<String> = self
            .objects
            .iter()
            .filter(|(_, o)| {
                o["parts"][0]["attributes"]["contentHash"] == ch.as_str()
                    || (o["parts"][0]["type"] == "dms:Document" && o["content"]["sha256"] == hash.as_str())
            })
            .map(|(id, _)| id.clone())
            .collect();
        // documents of this source: imported by it, or placed in its room without an archive id
        let room = self.objects[source]["room"].clone();
        let of_source = |id: &String| {
            self.doc_source.get(id).is_some_and(|s| s == source)
                || (self.objects[id]["room"] == room && self.objects[id]["parts"][0]["attributes"].get("archiveId").is_none())
        };
        if !self.dms_v07
            && let Some(existing) = same.iter().find(|id| of_source(id))
        {
            let params = if self.hide_existing { json!({}) } else { json!({"existing": existing}) };
            return error_response(409, "dms.duplicate", params);
        }
        let id = self.id("doc");
        let filename = body["filename"].as_str().unwrap_or("").to_string();
        let content = json!({"sha256": hash, "size": size, "mediaType": body["mediaType"], "filename": filename});
        let mut attrs = json!({"title": filename});
        if !self.dms_v06 {
            attrs["contentHash"] = json!(ch);
        }
        let view = object_view(&id, room.as_str().unwrap_or(""), "dms:Document", &filename, attrs, content, json!([]));
        self.objects.insert(id.clone(), view);
        self.doc_source.insert(id.clone(), source.to_string());
        if ticket {
            if let Some(x) = self.tickets.get_mut(&handle) {
                x.2 = true;
            }
        } else if let Some(x) = self.uploads.get_mut(&handle) {
            x.state = "consumed".into();
        }
        match same.first() {
            Some(other) => json_response(200, json!({"id": id, "duplicateOf": other})),
            None => json_response(200, json!({"id": id})),
        }
    }

    /// `mail:import`: the original from an upload handle (or ticket), duplicates by key per room,
    /// `mail.no_date` without `Date`, `Received` and `receivedAt`.
    fn mail_import(&mut self, body: &Value) -> Response {
        let mailbox = body["mailbox"].as_str().unwrap_or("").to_string();
        let room = match self.objects.get(&mailbox) {
            Some(o) if o["types"][0]["type"] == "mail:Mailbox" && !self.unreadable.contains(&mailbox) => o["room"].as_str().unwrap_or("").to_string(),
            _ => return error_response(404, "mail.not_a_mailbox", json!({})),
        };
        let (handle, data, ticket) = if self.v012 {
            let Some(t) = body[self.ticket_param.as_str()]
                .as_str()
                .filter(|_| self.ticket_param == "upload" || body.get("upload").is_none())
            else {
                return error_response(400, "mail.bad_params", json!({}));
            };
            match self.tickets.get(t) {
                Some((_, _, false)) => {}
                _ => return error_response(409, "ticket.invalid", json!({})),
            }
            let Some(data) = self.ticket_data.get(t).cloned() else {
                return error_response(409, "ticket.invalid", json!({}));
            };
            (t.to_string(), data, true)
        } else {
            let Some(upl) = body["upload"].as_str() else {
                return error_response(400, "mail.bad_params", json!({}));
            };
            let Some(u) = self.uploads.get(upl).cloned() else {
                return error_response(404, "upload.not_found", json!({}));
            };
            match u.state.as_str() {
                "complete" => {}
                "consumed" => return error_response(409, "upload.consumed", json!({})),
                "expired" => return error_response(410, "upload.expired", json!({})),
                _ => return error_response(409, "upload.incomplete", json!({})),
            }
            (upl.to_string(), u.data.clone().unwrap_or_default(), false)
        };
        let brought = match self.brought_pdf(&body["archivePdf"]) {
            Ok(b) => b,
            Err(r) => return r,
        };
        if self.uncut_above.is_some_and(|n| data.len() > n) {
            return self.mail_import_uncut(&room, &handle, &data, body, brought);
        }
        let text = String::from_utf8_lossy(&data).into_owned();
        let has_date = text.lines().any(|l| l.starts_with("Date:") || l.starts_with("Received:"));
        // from 0.14 on taken with the time of the import; `X-Undated`: the module reads no date
        let import_time = self.uncut_above.is_some() && (!has_date || text.contains("X-Undated:")) && body.get("receivedAt").is_none();
        if !has_date && !import_time && body.get("receivedAt").is_none() {
            return error_response(422, "mail.no_date", json!({}));
        }
        if !text.contains("Subject:") {
            return error_response(422, "mail.unparsable", json!({}));
        }
        let key = fake_mail_key(&data);
        let same: Vec<(String, String)> = self
            .objects
            .iter()
            .filter(|(_, o)| o["types"][0]["type"] == "mail:Mail" && o["parts"][0]["attributes"]["contentHash"] == key.as_str())
            .map(|(id, o)| (id.clone(), o["room"].as_str().unwrap_or("").to_string()))
            .collect();
        if let Some((existing, _)) = same.iter().find(|(_, r)| *r == room) {
            return error_response(409, "mail.duplicate", json!({"existing": existing}));
        }
        let id = self.id("doc");
        let attrs = json!({"contentHash": key, "title": "mail", "folder": body["folder"], "flags": body["flags"], "receivedAt": body["receivedAt"]});
        let content = if self.mail_v012 {
            json!({"sha256": sha(&data), "size": data.len()})
        } else {
            Value::Null
        };
        let mut view = object_view(&id, &room, "mail:Mail", "mail", attrs, content, json!([]));
        // kernel 0.12: frozen on import, except in trash, junk and drafts folders
        let special = matches!(
            body["folder"].as_str().map(|f| f.trim().to_lowercase()).as_deref(),
            Some("trash" | "junk" | "drafts")
        );
        let frozen = self.mail_v012.then_some(!special && !self.mail_v016);
        if let Some(fz) = frozen {
            view["frozen"] = json!(fz);
        }
        self.objects.insert(id.clone(), view);
        if frozen == Some(true) {
            self.task(&id, "open");
        }
        self.mail_order.push(id.clone());
        self.mail_sha.insert(id.clone(), sha(&data));
        if ticket {
            if let Some(x) = self.tickets.get_mut(&handle) {
                x.2 = true;
            }
        } else if let Some(x) = self.uploads.get_mut(&handle) {
            x.state = "consumed".into();
        }
        let warnings = if import_time {
            json!([{"error_id": "mail.no_date", "params": {"detail": "the time of the import counts"}}])
        } else if text.contains("X-Warn:") {
            json!([{"error_id": "mail.address_dropped", "params": {"address": "MARKER-PARAM"}}])
        } else {
            json!([])
        };
        let mut answer = json!({"mail": id, "attachments": [], "embedded": [], "duplicateOf": same.first().map(|(i, _)| i.clone()), "warnings": warnings});
        if let Some(fz) = frozen {
            answer["frozen"] = json!(fz);
            answer["waiting"] = if fz { Value::Null } else { json!("folder") };
        }
        if self.mail_v016 {
            self.settle_016(&id, brought, &mut answer);
        }
        json_response(200, answer)
    }

    /// `mail:import` of `mail` 0.14 for an original it does not read: stored as it is, without key,
    /// waiting for the cut; the same original in the same room is `mail.duplicate`.
    fn mail_import_uncut(&mut self, room: &str, ticket: &str, data: &[u8], body: &Value, brought: Option<(String, Vec<u8>)>) -> Response {
        let h = sha(data);
        if let Some(existing) = self
            .mail_sha
            .iter()
            .find(|(id, s)| **s == h && self.objects.get(*id).is_some_and(|o| o["room"] == room))
            .map(|(id, _)| id.clone())
        {
            return error_response(409, "mail.duplicate", json!({"existing": existing}));
        }
        let id = self.id("doc");
        let attrs = json!({"title": "mail", "folder": body["folder"], "flags": body["flags"], "receivedAt": body["receivedAt"]});
        let mut view = object_view(&id, room, "mail:Mail", "mail", attrs, json!({"sha256": h, "size": data.len()}), json!([]));
        view["frozen"] = json!(false);
        if let Some(ps) = view["parts"].as_array_mut() {
            ps.push(json!({"type": "mail:CutRecord", "attributes": {"cutStatus": "pending", "cutRound": 1}}));
        }
        self.objects.insert(id.clone(), view);
        self.mail_order.push(id.clone());
        self.mail_sha.insert(id.clone(), h);
        if let Some(x) = self.tickets.get_mut(ticket) {
            x.2 = true;
        }
        let mut answer = json!({"mail": id, "attachments": [], "embedded": [], "duplicateOf": null, "frozen": false, "waiting": "cut",
                                "cut": "pending", "warnings": []});
        if self.mail_v016 {
            self.settle_016(&id, brought, &mut answer);
            // the module stores the archive PDF, but its answer does not name it here
            if let Some(o) = answer.as_object_mut() {
                o.remove("archivePdf");
            }
        }
        json_response(200, answer)
    }

    /// `archivePdf {ticket, sha256}` as `mail` 0.16 checks it: the ticket and its bytes (`None`
    /// without the parameter; earlier versions do not know it).
    fn brought_pdf(&self, p: &Value) -> Result<Option<(String, Vec<u8>)>, Response> {
        if p.is_null() {
            return Ok(None);
        }
        let bad = |param: &str| error_response(400, "mail.bad_params", json!({"param": param}));
        if !self.mail_v016 {
            return Err(bad("archivePdf"));
        }
        let Some(t) = p["ticket"].as_str() else { return Err(bad("ticket")) };
        let Some(want) = p["sha256"].as_str().filter(|s| s.len() == 64) else {
            return Err(bad("archivePdf.sha256"));
        };
        let data = match (self.tickets.get(t), self.ticket_data.get(t)) {
            (Some((_, _, false)), Some(d)) => d.clone(),
            _ => return Err(error_response(409, "ticket.invalid", json!({}))),
        };
        if !data.starts_with(b"%PDF-") {
            return Err(error_response(422, "mail.not_a_pdf", json!({})));
        }
        if sha(&data) != want {
            return Err(error_response(409, "mail.content_changed", json!({})));
        }
        Ok(Some((t.to_string(), data)))
    }

    /// What `mail` 0.16 does after storing a mail: its archive PDF when one came along, else the
    /// archive order when nothing else waits.
    fn settle_016(&mut self, id: &str, brought: Option<(String, Vec<u8>)>, answer: &mut Value) {
        match brought {
            Some((t, data)) => {
                answer["archivePdf"] = json!(self.new_archive_pdf(id, &t, &data));
                if answer["cut"].is_null() {
                    answer["waiting"] = Value::Null;
                }
            }
            None if answer["cut"].is_null() => {
                answer["waiting"] = json!("archive");
                if let Some(ps) = self.objects.get_mut(id).and_then(|o| o["parts"].as_array_mut()) {
                    ps.push(json!({"type": "mail:ArchiveOrder", "attributes": {}}));
                }
            }
            None => {}
        }
    }

    /// A frozen `mail:ArchivePdf` beside its mail; uses the ticket up and ends the archive order.
    fn new_archive_pdf(&mut self, mail: &str, ticket: &str, data: &[u8]) -> String {
        let room = self.objects[mail]["room"].as_str().unwrap_or("").to_string();
        let pdf = self.id("doc");
        let content = json!({"sha256": sha(data), "size": data.len()});
        let mut view = object_view(
            &pdf,
            &room,
            "mail:ArchivePdf",
            "archive",
            json!({"title": "archive", "source": mail}),
            content,
            json!([]),
        );
        view["frozen"] = json!(true);
        self.objects.insert(pdf.clone(), view);
        self.ends.entry((mail.to_string(), "archiveCopies".to_string())).or_default().push(pdf.clone());
        self.archive_pdfs.insert(mail.to_string(), pdf.clone());
        if let Some(ps) = self.objects.get_mut(mail).and_then(|o| o["parts"].as_array_mut()) {
            ps.retain(|p| p["type"] != "mail:ArchiveOrder");
        }
        if let Some(x) = self.tickets.get_mut(ticket) {
            x.2 = true;
        }
        pdf
    }

    /// `mail:attachArchivePdf {mail, ticket, sha256}` of `mail` 0.16: a mail that has its archive PDF
    /// keeps it, and the ticket stays unused.
    fn attach_archive_pdf(&mut self, body: &Value) -> Response {
        let id = body["mail"].as_str().unwrap_or("").to_string();
        match self.objects.get(&id) {
            Some(o) if o["types"][0]["type"] == "mail:Mail" && !self.unreadable.contains(&id) => {}
            _ => return error_response(404, "mail.not_a_mail", json!({})),
        }
        let brought = match self.brought_pdf(&json!({"ticket": body["ticket"], "sha256": body["sha256"]})) {
            Ok(b) => b,
            Err(r) => return r,
        };
        if let Some(old) = self.archive_pdfs.get(&id) {
            return json_response(200, json!({"mail": id, "archivePdf": old, "existing": true}));
        }
        let Some((t, data)) = brought else {
            return error_response(400, "mail.bad_params", json!({"param": "ticket"}));
        };
        let pdf = self.new_archive_pdf(&id, &t, &data);
        json_response(200, json!({"mail": id, "archivePdf": pdf, "existing": false}))
    }

    /// `mail:storeArchivePdf`: the PDF from an upload handle (or ticket) for a mail without an
    /// archive PDF; the mail's original must have the given SHA-256.
    fn store_archive_pdf(&mut self, body: &Value) -> Response {
        if self.mail_v012 {
            return self.store_archive_pdf_012(body);
        }
        let id = body["id"].as_str().unwrap_or("").to_string();
        if body["status"] != "done" || body["mediaType"] != "application/pdf" || !body["sha256"].is_string() {
            return error_response(400, "mail.bad_params", json!({}));
        }
        if crate::api::version_triple(&self.version).is_none_or(|t| t < (0, 11, 1)) {
            return error_response(409, "mail.kernel_too_old", json!({}));
        }
        let room = match self.objects.get(&id) {
            Some(o) if o["types"][0]["type"] == "mail:Mail" && !self.unreadable.contains(&id) => o["room"].as_str().unwrap_or("").to_string(),
            _ => return error_response(404, "object.not_found", json!({})),
        };
        let archived = self.objects[&id]["parts"][0]["attributes"].get("archivePdfAt").is_some_and(|v| !v.is_null());
        if archived {
            return error_response(409, "mail.not_waiting", json!({}));
        }
        if let Some(want) = self.mail_sha.get(&id)
            && body["sha256"].as_str() != Some(want.as_str())
        {
            return error_response(409, "mail.content_changed", json!({}));
        }
        let (handle, data, ticket) = if self.v012 {
            let Some(t) = body[self.ticket_param.as_str()]
                .as_str()
                .filter(|_| self.ticket_param == "upload" || body.get("upload").is_none())
            else {
                return error_response(400, "mail.bad_params", json!({}));
            };
            match (self.tickets.get(t), self.ticket_data.get(t)) {
                (Some((_, _, false)), Some(d)) => (t.to_string(), d.clone(), true),
                _ => return error_response(409, "ticket.invalid", json!({})),
            }
        } else {
            let Some(upl) = body["upload"].as_str() else {
                return error_response(400, "mail.bad_params", json!({}));
            };
            let Some(u) = self.uploads.get(upl).cloned() else {
                return error_response(404, "upload.not_found", json!({}));
            };
            match u.state.as_str() {
                "complete" => {}
                "consumed" => return error_response(409, "upload.consumed", json!({})),
                "expired" => return error_response(410, "upload.expired", json!({})),
                _ => return error_response(409, "upload.incomplete", json!({})),
            }
            (upl.to_string(), u.data.clone().unwrap_or_default(), false)
        };
        if data.len() > 16 * 1024 * 1024 {
            return error_response(413, "mail.too_large", json!({}));
        }
        if !data.starts_with(b"%PDF-") {
            return error_response(422, "mail.not_a_pdf", json!({}));
        }
        let pdf = self.id("doc");
        let view = object_view(&pdf, &room, "mail:ArchivePdf", "archive", json!({"title": "archive"}), Value::Null, json!([]));
        self.objects.insert(pdf.clone(), view);
        if let Some(o) = self.objects.get_mut(&id) {
            o["parts"][0]["attributes"]["archivePdfAt"] = json!("2026-01-31T10:00:00Z");
        }
        self.archive_pdfs.insert(id.clone(), pdf.clone());
        if ticket {
            if let Some(x) = self.tickets.get_mut(&handle) {
                x.2 = true;
            }
        } else if let Some(x) = self.uploads.get_mut(&handle) {
            x.state = "consumed".into();
        }
        json_response(200, json!({"mail": id, "archivePdf": pdf, "replaced": 0}))
    }

    /// `mail:freezeStock {limit?, after?, dryRun?}`: checks up to `limit` mails in the order of the
    /// id after `after`; freezes those not frozen (not in Trash, Junk, Drafts; a waiting TNEF
    /// attachment counts as `waiting`), opens a task for every one frozen without an archive PDF.
    /// `next` is the id of the last mail checked, `null` at the end. A dry run changes nothing and
    /// repeats `dryRun: true` with `deposits`.
    fn freeze_stock(&mut self, body: &Value) -> Response {
        if body
            .as_object()
            .is_some_and(|m| m.keys().any(|k| !["limit", "after", "dryRun"].contains(&k.as_str())))
        {
            return error_response(400, "mail.bad_params", json!({}));
        }
        let dry = body.get("dryRun") == Some(&json!(true));
        let limit = body["limit"].as_u64().unwrap_or(100).min(200) as usize;
        let after = body["after"].as_str().unwrap_or("").to_string();
        let mut ids: Vec<String> = self
            .objects
            .iter()
            .filter(|(id, o)| o["types"][0]["type"] == "mail:Mail" && id.as_str() > after.as_str())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        let more = ids.len() > limit;
        ids.truncate(limit);
        let (mut frozen, mut waiting, mut skipped) = (0u64, 0u64, 0u64);
        for id in &ids {
            let o = &self.objects[id];
            let folder = o["parts"][0]["attributes"]["folder"].as_str().map(|f| f.trim().to_lowercase());
            if o.get("frozen") == Some(&json!(true)) {
                continue;
            }
            if matches!(folder.as_deref(), Some("trash" | "junk" | "drafts")) {
                skipped += 1;
            } else if o["parts"][0]["attributes"]["waitsFor"] == "tnef"
                || o["parts"].as_array().is_some_and(|ps| ps.iter().any(|p| p["type"] == "mail:CutRecord"))
            {
                // waiting for TNEF parts, or stored uncut and waiting for its cut
                waiting += 1;
            } else {
                frozen += 1;
                if !dry {
                    let has_pdf = o["parts"][0]["attributes"].get("archivePdfAt").is_some_and(|v| !v.is_null());
                    self.objects.get_mut(id).unwrap()["frozen"] = json!(true);
                    if !has_pdf && !self.archive_tasks.contains_key(id) {
                        self.task(id, "open");
                    }
                }
            }
        }
        let next = if more {
            ids.last().map(|i| json!(i)).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let mut answer = json!({"frozen": frozen, "waiting": waiting, "skipped": skipped, "next": next});
        if dry {
            answer["dryRun"] = json!(true);
            answer["deposits"] = json!({"deleted": frozen * self.deposits_per_mail.0, "failed": frozen * self.deposits_per_mail.1});
        }
        json_response(200, answer)
    }

    /// `mail:storeArchivePdf` under kernel 0.12: the mail must be frozen and have an open task (a
    /// `failed` task has left the work room: `rights.denied`); `sha256`, when sent, must be the
    /// original's; a new frozen `mail:ArchivePdf`, the task deleted.
    fn store_archive_pdf_012(&mut self, body: &Value) -> Response {
        let id = body["id"].as_str().unwrap_or("").to_string();
        if body["status"] != "done" || body["mediaType"] != "application/pdf" || body.get("sha256").is_some_and(|v| !v.is_string()) {
            return error_response(400, "mail.bad_params", json!({}));
        }
        let room = match self.objects.get(&id) {
            Some(o) if o["types"][0]["type"] == "mail:Mail" && !self.unreadable.contains(&id) => o["room"].as_str().unwrap_or("").to_string(),
            _ => return error_response(404, "object.not_found", json!({})),
        };
        if self.objects[&id].get("frozen") != Some(&json!(true)) {
            return error_response(409, "mail.not_frozen", json!({}));
        }
        let task = self.archive_tasks.get(&id).cloned();
        match task.as_ref().map(|t| self.objects[t]["parts"][0]["attributes"]["status"].clone()) {
            None => return error_response(409, "mail.not_waiting", json!({})),
            Some(s) if s == "failed" => return error_response(403, "rights.denied", json!({})),
            Some(_) => {}
        }
        let have = self.objects[&id]["content"]["sha256"]
            .as_str()
            .map(str::to_string)
            .or_else(|| self.mail_sha.get(&id).cloned());
        if let Some(want) = body["sha256"].as_str()
            && have.as_deref() != Some(want)
        {
            return error_response(409, "mail.content_changed", json!({}));
        }
        let Some(t) = body[self.ticket_param.as_str()]
            .as_str()
            .filter(|_| self.ticket_param == "upload" || body.get("upload").is_none())
        else {
            return error_response(400, "mail.bad_params", json!({}));
        };
        let data = match (self.tickets.get(t), self.ticket_data.get(t)) {
            (Some((_, _, false)), Some(d)) => d.clone(),
            _ => return error_response(409, "ticket.invalid", json!({})),
        };
        if !self.archive_any_size && data.len() > 16 * 1024 * 1024 {
            return error_response(413, "mail.too_large", json!({}));
        }
        if !data.starts_with(b"%PDF-") {
            return error_response(422, "mail.not_a_pdf", json!({}));
        }
        let pdf = self.id("doc");
        let mut view = object_view(
            &pdf,
            &room,
            "mail:ArchivePdf",
            "archive",
            json!({"title": "archive", "source": id}),
            json!({"sha256": sha(&data), "size": data.len()}),
            json!([]),
        );
        view["frozen"] = json!(true);
        self.objects.insert(pdf.clone(), view);
        if let Some(t) = task {
            self.objects.remove(&t);
            self.archive_tasks.remove(&id);
            self.ends.remove(&(id.clone(), "archiveTask".to_string()));
        }
        self.ends.entry((id.clone(), "archiveCopies".to_string())).or_default().push(pdf.clone());
        self.archive_pdfs.insert(id.clone(), pdf.clone());
        if let Some(x) = self.tickets.get_mut(t) {
            x.2 = true;
        }
        json_response(200, json!({"mail": id, "archivePdf": pdf}))
    }

    /// A new pickup ticket for stored bytes: `{sha256, size, ticket}`.
    fn ticket_for(&mut self, data: &[u8]) -> Response {
        let t = self.id("tk_");
        let h = sha(data);
        self.tickets.insert(t.clone(), (h.clone(), data.len(), false));
        self.ticket_data.insert(t.clone(), data.to_vec());
        json_response(200, json!({"sha256": h, "size": data.len(), "ticket": t}))
    }

    /// The upload endpoint `/upload/{tenant}…` with `Authorization: Upload <token>`.
    fn upload(&mut self, req: &Request, tenant: &str, rest: &[String], q: &HashMap<String, String>, body: &Value) -> Response {
        let auth = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let Some(tok) = auth.strip_prefix("Upload ") else {
            return error_response(401, "upload.bad_token", json!({}));
        };
        let Some(i) = self.tokens.iter().position(|t| t == tok) else {
            return error_response(401, "upload.bad_token", json!({}));
        };
        if i < self.tokens_expired_below {
            return error_response(401, "upload.token_expired", json!({}));
        }
        if tenant != "t-1" {
            return error_response(401, "upload.wrong_tenant", json!({}));
        }
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        match (req.method, rest.as_slice()) {
            ("POST", []) => {
                if !q.get("single").is_some_and(|v| v == "1") {
                    return error_response(400, "upload.bad_request", json!({}));
                }
                if q.get("sha256").is_some_and(|g| *g != sha(&req.body)) {
                    return error_response(422, "upload.checksum_mismatch", json!({}));
                }
                let data = req.body.clone();
                self.ticket_for(&data)
            }
            ("POST", ["sessions"]) => {
                let id = self.id("s");
                self.sessions.insert(id.clone(), BTreeMap::new());
                json_response(200, json!({"id": id, "expiresAt": "2026-02-01T10:00:00Z"}))
            }
            ("GET", ["sessions", s]) => match self.sessions.get(*s) {
                None => error_response(404, "upload.session_not_found", json!({})),
                Some(p) => {
                    let parts: Vec<Value> = p.iter().map(|(n, b)| json!({"part": n, "size": b.len()})).collect();
                    let bytes: usize = p.values().map(Vec::len).sum();
                    json_response(200, json!({"id": s, "bytes": bytes, "expiresAt": "2026-02-01T10:00:00Z", "parts": parts}))
                }
            },
            ("PUT", ["sessions", s, "parts", n]) => {
                let n: u32 = n.parse().unwrap_or(0);
                match self.sessions.get_mut(*s) {
                    None => error_response(404, "upload.session_not_found", json!({})),
                    Some(p) => {
                        p.insert(n, req.body.clone());
                        json_response(200, json!({"id": s, "part": n, "size": req.body.len()}))
                    }
                }
            }
            ("POST", ["sessions", s, "complete"]) => {
                let Some(p) = self.sessions.get(*s) else {
                    return error_response(404, "upload.session_not_found", json!({}));
                };
                let top = body["parts"].as_u64().unwrap_or(0) as u32;
                let top = top.max(p.keys().copied().max().unwrap_or(0)).max(1);
                let missing: Vec<String> = (1..=top).filter(|n| !p.contains_key(n)).map(|n| n.to_string()).collect();
                if !missing.is_empty() {
                    return error_response(422, "upload.incomplete", json!({"missing": missing.join(",")}));
                }
                let data: Vec<u8> = p.values().flatten().copied().collect();
                if body["sha256"].as_str().is_some_and(|g| g != sha(&data)) {
                    return error_response(422, "upload.checksum_mismatch", json!({}));
                }
                self.sessions.remove(*s);
                self.ticket_for(&data)
            }
            _ => error_response(404, "request.unknown_path", json!({})),
        }
    }

    fn dms_render(&mut self, body: &Value) -> Response {
        let id = body["id"].as_str().unwrap_or("").to_string();
        let Some(obj) = self.objects.get_mut(&id) else {
            return error_response(404, "object.not_found", json!({}));
        };
        if obj["texts"].as_array().is_some_and(|t| t.iter().any(|x| x == "dms:md")) {
            return error_response(409, "dms.md_present", json!({}));
        }
        if body["outcome"] != "ok" {
            return error_response(400, "dms.bad_params", json!({}));
        }
        let md = body["md"].as_str().unwrap_or("");
        let mdplain = if self.render_v05 {
            // dms 0.5 and 0.6: derives mdplain itself and checks the content hash of the document as read
            if body.get("mdplain").is_some() {
                return error_response(400, "dms.bad_params", json!({}));
            }
            let have = obj["parts"]
                .as_array()
                .and_then(|ps| ps.iter().find_map(|p| p.pointer("/attributes/contentHash").and_then(Value::as_str)))
                .map(str::to_string)
                .or_else(|| obj["content"]["sha256"].as_str().map(|h| format!("sha256:{h}")));
            if body["contentHash"].as_str() != have.as_deref() {
                return error_response(409, "dms.content_changed", json!({}));
            }
            md.to_string()
        } else {
            body["mdplain"].as_str().unwrap_or("").to_string()
        };
        if md.is_empty() || mdplain.is_empty() {
            return error_response(422, "dms.render_ok_without_texts", json!({}));
        }
        if md.contains("data:") {
            return error_response(422, "dms.md_inline_image", json!({}));
        }
        obj["texts"] = json!(["dms:md"]);
        self.md.insert(id.clone(), (md.to_string(), mdplain));
        json_response(200, json!({"id": id, "tries": 1}))
    }
}
