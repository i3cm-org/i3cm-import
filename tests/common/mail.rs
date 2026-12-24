//! The harness of the mail tests: two mirror trees in a temporary directory, the fake kernel with
//! two mailboxes, a mock clock.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::{Buf, SALT, SERVER, TOKEN, sha};
use chrono::TimeZone;
use i3cm_import::common::Env;
use i3cm_import::log::{Log, MockClock};
use i3cm_import::mail::{ApplyOpts, Command, SimulateOpts, run};
use i3cm_import::state::{Entry, Owner, State};
use i3cm_import::transport::Transport;
use i3cm_import::transport::mock::{Logged, Mock, fake_mail_key};
use serde_json::{Value, json};

pub const TENANT: &str = "example-mail";
pub const MB_A: &str = "00000000-0000-4000-8000-0000000000a1";
pub const ROOM_A: &str = "00000000-0000-4000-8000-0000000000a2";
pub const MB_B: &str = "00000000-0000-4000-8000-0000000000b1";
pub const ROOM_B: &str = "00000000-0000-4000-8000-0000000000b2";
pub const ROOM_X: &str = "00000000-0000-4000-8000-0000000000c2";
pub const NOT_APPROVED: &str = r#"approval: { by: "", date: "", map_sha256: "" }"#;

pub const MAP: &str = r#"  - { source: "*/alice/INBOX", mailbox: 00000000-0000-4000-8000-0000000000a1 }
  - { source: "*/alice/OUTBOX", mailbox: 00000000-0000-4000-8000-0000000000a1, folder: Sent }
  - { source: "*/alice/DRAFT", mailbox: 00000000-0000-4000-8000-0000000000a1, kind: drafts }
  - { source: "*/bob/*", mailbox: 00000000-0000-4000-8000-0000000000b1 }
"#;

/// An invented mail.
pub fn eml(tag: &str) -> Vec<u8> {
    format!(
        "From: alice@mail.example\r\nTo: bob@mail.example\r\nSubject: test {tag}\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\nMessage-ID: <{tag}@mail.example>\r\n\r\nBody {tag}\r\n"
    )
    .into_bytes()
}

/// The same mail in other bytes (another variant of the holding): same key, other SHA-256.
pub fn eml_variant(tag: &str, v: &str) -> Vec<u8> {
    let mut b = format!("X-Variant: {v}\r\n").into_bytes();
    b.extend(eml(tag));
    b
}

pub fn meta(flags: &[&str]) -> Value {
    let mut f = json!({"seen": false, "replied": false, "flagged": false, "draft": false, "trashed": false, "passed": false});
    for x in flags {
        f[*x] = json!(true);
    }
    json!({"maildir_flags": f})
}

pub struct MH {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub cur: PathBuf,
    pub old: PathBuf,
    pub state_dir: PathBuf,
    pub report_dir: PathBuf,
    pub cfg: PathBuf,
    pub token: PathBuf,
    pub mock: Rc<Mock>,
    pub clock: Rc<MockClock>,
    pub out: Buf,
    pub err: Buf,
    pub rehash: std::cell::Cell<bool>,
    pub single_limit: std::cell::Cell<u64>,
}

impl MH {
    pub fn new() -> MH {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let cur = root.join("mirror-current");
        let old = root.join("mirror-older");
        std::fs::create_dir_all(&cur).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        let token = root.join("token");
        std::fs::write(&token, format!("{TOKEN}\n")).unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mock = Rc::new(Mock::new(
            TENANT,
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
        ));
        mock.add_mailbox(MB_A, ROOM_A);
        mock.add_mailbox(MB_B, ROOM_B);
        let h = MH {
            state_dir: root.join("out/state"),
            report_dir: root.join("out/reports"),
            cfg: root.join("mail.yaml"),
            _tmp: tmp,
            root,
            cur,
            old,
            token,
            mock,
            clock: Rc::new(MockClock::new(chrono::Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap())),
            out: Buf::default(),
            err: Buf::default(),
            rehash: std::cell::Cell::new(false),
            single_limit: std::cell::Cell::new(64 * 1024 * 1024),
        };
        h.write(&h.yaml(MAP, ""));
        h
    }

    pub fn yaml(&self, map: &str, extra: &str) -> String {
        format!(
            r#"version: 1
kind: mail
target:
  server: {SERVER}
  tenant: {TENANT}
  token_file: {token}
source:
  form: mirror
  mirrors:
    - {{ name: current, dir: {cur} }}
    - {{ name: older, dir: {old} }}
  received_at_pointers: [/received]
map:
{map}{NOT_APPROVED}
state_dir: {state}
report_dir: {reports}
limits:
  report_max_age_h: 12
  drift_percent: 5
{extra}"#,
            token = self.token.display(),
            cur = self.cur.display(),
            old = self.old.display(),
            state = self.state_dir.display(),
            reports = self.report_dir.display(),
        )
    }

    pub fn write(&self, yaml: &str) {
        std::fs::write(&self.cfg, yaml).unwrap();
    }

    pub fn text(&self) -> String {
        std::fs::read_to_string(&self.cfg).unwrap()
    }

    pub fn map_sha(&self) -> String {
        i3cm_import::mail::map_sha256(&self.env(), &self.cfg, None).unwrap()
    }

    /// Sets the approval for the mapping as it is now.
    pub fn approve(&self) {
        let sha = self.map_sha();
        let t = self.text();
        let start = t.find("approval:").unwrap();
        let end = start + t[start..].find('\n').unwrap();
        let line = format!(r#"approval: {{ by: "owner", date: "2026-01-30", map_sha256: "{sha}" }}"#);
        self.write(&format!("{}{}{}", &t[..start], line, &t[end..]));
    }

    /// A mail directory with original and (optionally) metadata; returns the original's path.
    pub fn mail(&self, mirror: &Path, rel: &str, data: &[u8], meta: Option<&Value>) -> PathBuf {
        let d = mirror.join(rel);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("original.eml"), data).unwrap();
        if let Some(m) = meta {
            std::fs::write(d.join("metadata.json"), serde_json::to_vec(m).unwrap()).unwrap();
        }
        d.join("original.eml")
    }

    /// A key table for the given originals (with the fake module's keys).
    pub fn keys(&self, rows: &[&Path]) -> PathBuf {
        let mut s = String::new();
        for p in rows {
            let b = std::fs::read(p).unwrap();
            s.push_str(&format!("{}\t{}\t{}\t{}\t\n", p.display(), b.len(), sha(&b), fake_mail_key(&b)));
        }
        let p = self.root.join("keys.tsv");
        std::fs::write(&p, s).unwrap();
        p
    }

    pub fn env(&self) -> Env {
        let m = self.mock.clone();
        Env {
            clock: self.clock.clone(),
            log: Log::new(Box::new(self.out.clone()), Box::new(self.err.clone())),
            connect: Box::new(move |_, _| Ok(m.clone() as Rc<dyn Transport>)),
            home: self.root.clone(),
            salt: Some(SALT.to_vec()),
            single_limit: self.single_limit.get(),
            part_size: 8 * 1024 * 1024,
            rehash: self.rehash.get(),
        }
    }

    pub fn run(&self, cmd: Command) -> i32 {
        run(&self.env(), &cmd, &self.cfg)
    }
    pub fn check(&self) -> i32 {
        self.run(Command::Check)
    }
    pub fn simulate(&self) -> i32 {
        self.run(Command::Simulate(SimulateOpts::default()))
    }
    pub fn simulate_keys(&self, keys: &Path, label: Option<&str>) -> i32 {
        self.run(Command::Simulate(SimulateOpts {
            keys: Some(keys.to_path_buf()),
            keys_label: label.map(str::to_string),
            only: None,
        }))
    }
    pub fn simulate_only(&self, account: &str) -> i32 {
        self.run(Command::Simulate(SimulateOpts {
            only: Some(account.to_string()),
            ..Default::default()
        }))
    }
    /// Sets the approval for the mapping of one account (as an `--only` simulate shows it).
    pub fn approve_only(&self, account: &str) {
        let sha = i3cm_import::mail::map_sha256(&self.env(), &self.cfg, Some(account)).unwrap();
        let t = self.text();
        let start = t.find("approval:").unwrap();
        let end = start + t[start..].find('\n').unwrap();
        let line = format!(r#"approval: {{ by: "owner", date: "2026-01-30", map_sha256: "{sha}" }}"#);
        self.write(&format!("{}{}{}", &t[..start], line, &t[end..]));
    }
    pub fn apply(&self, o: ApplyOpts) -> i32 {
        self.run(Command::Apply(o))
    }
    /// An apply with a limit (first runs need one).
    pub fn apply_n(&self, n: u64) -> i32 {
        self.apply(ApplyOpts {
            max_mails: Some(n),
            ..Default::default()
        })
    }
    pub fn apply_crash(&self, o: ApplyOpts) {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.apply(o)));
        assert!(r.is_err(), "expected the simulated crash");
    }

    pub fn advance(&self, secs: u64) {
        self.clock.advance(std::time::Duration::from_secs(secs));
    }

    pub fn latest(&self, prefix: &str) -> Value {
        i3cm_import::report::latest(&self.report_dir, prefix).expect("report")
    }

    pub fn latest_md(&self, prefix: &str) -> String {
        let mut names: Vec<String> = std::fs::read_dir(&self.report_dir)
            .unwrap()
            .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
            .filter(|n| n.starts_with(&format!("{prefix}-")) && n.ends_with(".md"))
            .collect();
        names.sort();
        std::fs::read_to_string(self.report_dir.join(names.pop().unwrap())).unwrap()
    }

    pub fn log(&self) -> Vec<Logged> {
        self.mock.requests()
    }

    pub fn imports(&self) -> Vec<Value> {
        self.log()
            .iter()
            .filter(|l| l.is("POST", "/v1/modules/mail/ops/import"))
            .map(|l| l.json())
            .collect()
    }

    pub fn import_keys(&self) -> Vec<String> {
        self.log()
            .iter()
            .filter(|l| l.is("POST", "/v1/modules/mail/ops/import"))
            .map(|l| l.header("idempotency-key").unwrap_or("").to_string())
            .collect()
    }

    pub fn uploads_started(&self) -> Vec<Logged> {
        self.log()
            .into_iter()
            .filter(|l| l.method == "POST" && (l.path == "/v1/uploads" || l.path.starts_with("/v1/uploads?")))
            .collect()
    }

    pub fn no_writes(&self) -> bool {
        self.log().iter().all(|l| {
            l.method == "GET" || l.path == "/v1/objects/batch" || l.path == "/v1/upload-tokens" || (l.method == "DELETE" && l.path == "/v1/uploads/upl_probe")
        })
    }

    pub fn state(&self) -> State {
        let target = format!("{SERVER}#mail");
        State::open(
            &self.state_dir,
            &Owner {
                kind: "mail",
                tenant: TENANT,
                target: &target,
                tool_version: "0.1.0",
            },
            None,
        )
        .unwrap()
    }

    pub fn entry(&self, data: &[u8], mailbox: &str) -> Entry {
        self.state().get(&format!("{}|{mailbox}", sha(data))).unwrap().expect("entry")
    }
}

/// Simulate, approve, apply with a limit.
pub fn approved_run(h: &MH, n: u64) -> i32 {
    h.approve();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.apply_n(n)
}
