//! Acceptance cases of the mail import (phases B and C), against the fake kernel. No network, no
//! root, no real data: every mail here is invented.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use chrono::TimeZone;
use common::{Buf, SALT, SERVER, TOKEN, err, sha, tree_sum};
use i3cm_import::common::Env;
use i3cm_import::config::parse_mail;
use i3cm_import::log::{Log, MockClock};
use i3cm_import::mail::{ApplyOpts, Command, SimulateOpts, run};
use i3cm_import::state::{Entry, Owner, State};
use i3cm_import::transport::Transport;
use i3cm_import::transport::mock::{Action, Logged, Mock, Rule, fake_mail_key};
use serde_json::{Value, json};

const TENANT: &str = "example-mail";
const MB_A: &str = "00000000-0000-4000-8000-0000000000a1";
const ROOM_A: &str = "00000000-0000-4000-8000-0000000000a2";
const MB_B: &str = "00000000-0000-4000-8000-0000000000b1";
const ROOM_B: &str = "00000000-0000-4000-8000-0000000000b2";
const ROOM_X: &str = "00000000-0000-4000-8000-0000000000c2";
const NOT_APPROVED: &str = r#"approval: { by: "", date: "", map_sha256: "" }"#;

const MAP: &str = r#"  - { source: "*/alice/INBOX", mailbox: 00000000-0000-4000-8000-0000000000a1 }
  - { source: "*/alice/OUTBOX", mailbox: 00000000-0000-4000-8000-0000000000a1, folder: Sent }
  - { source: "*/alice/DRAFT", mailbox: 00000000-0000-4000-8000-0000000000a1, kind: drafts }
  - { source: "*/bob/*", mailbox: 00000000-0000-4000-8000-0000000000b1 }
"#;

/// An invented mail.
fn eml(tag: &str) -> Vec<u8> {
    format!(
        "From: alice@mail.example\r\nTo: bob@mail.example\r\nSubject: test {tag}\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\nMessage-ID: <{tag}@mail.example>\r\n\r\nBody {tag}\r\n"
    )
    .into_bytes()
}

/// The same mail in other bytes (another variant of the holding): same key, other SHA-256.
fn eml_variant(tag: &str, v: &str) -> Vec<u8> {
    let mut b = format!("X-Variant: {v}\r\n").into_bytes();
    b.extend(eml(tag));
    b
}

fn meta(flags: &[&str]) -> Value {
    let mut f = json!({"seen": false, "replied": false, "flagged": false, "draft": false, "trashed": false, "passed": false});
    for x in flags {
        f[*x] = json!(true);
    }
    json!({"maildir_flags": f})
}

struct MH {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    cur: PathBuf,
    old: PathBuf,
    state_dir: PathBuf,
    report_dir: PathBuf,
    cfg: PathBuf,
    token: PathBuf,
    mock: Rc<Mock>,
    clock: Rc<MockClock>,
    out: Buf,
    err: Buf,
    rehash: std::cell::Cell<bool>,
}

impl MH {
    fn new() -> MH {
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
        };
        h.write(&h.yaml(MAP, ""));
        h
    }

    fn yaml(&self, map: &str, extra: &str) -> String {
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

    fn write(&self, yaml: &str) {
        std::fs::write(&self.cfg, yaml).unwrap();
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.cfg).unwrap()
    }

    fn map_sha(&self) -> String {
        i3cm_import::mail::map_sha256(&self.env(), &self.cfg, None).unwrap()
    }

    /// Sets the approval for the mapping as it is now.
    fn approve(&self) {
        let sha = self.map_sha();
        let t = self.text();
        let start = t.find("approval:").unwrap();
        let end = start + t[start..].find('\n').unwrap();
        let line = format!(r#"approval: {{ by: "owner", date: "2026-01-30", map_sha256: "{sha}" }}"#);
        self.write(&format!("{}{}{}", &t[..start], line, &t[end..]));
    }

    /// A mail directory with original and (optionally) metadata; returns the original's path.
    fn mail(&self, mirror: &Path, rel: &str, data: &[u8], meta: Option<&Value>) -> PathBuf {
        let d = mirror.join(rel);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("original.eml"), data).unwrap();
        if let Some(m) = meta {
            std::fs::write(d.join("metadata.json"), serde_json::to_vec(m).unwrap()).unwrap();
        }
        d.join("original.eml")
    }

    /// A key table for the given originals (with the fake module's keys).
    fn keys(&self, rows: &[&Path]) -> PathBuf {
        let mut s = String::new();
        for p in rows {
            let b = std::fs::read(p).unwrap();
            s.push_str(&format!("{}\t{}\t{}\t{}\t\n", p.display(), b.len(), sha(&b), fake_mail_key(&b)));
        }
        let p = self.root.join("keys.tsv");
        std::fs::write(&p, s).unwrap();
        p
    }

    fn env(&self) -> Env {
        let m = self.mock.clone();
        Env {
            clock: self.clock.clone(),
            log: Log::new(Box::new(self.out.clone()), Box::new(self.err.clone())),
            connect: Box::new(move |_, _| Ok(m.clone() as Rc<dyn Transport>)),
            home: self.root.clone(),
            salt: Some(SALT.to_vec()),
            single_limit: 64 * 1024 * 1024,
            part_size: 8 * 1024 * 1024,
            rehash: self.rehash.get(),
        }
    }

    fn run(&self, cmd: Command) -> i32 {
        run(&self.env(), &cmd, &self.cfg)
    }
    fn check(&self) -> i32 {
        self.run(Command::Check)
    }
    fn simulate(&self) -> i32 {
        self.run(Command::Simulate(SimulateOpts::default()))
    }
    fn simulate_keys(&self, keys: &Path, label: Option<&str>) -> i32 {
        self.run(Command::Simulate(SimulateOpts {
            keys: Some(keys.to_path_buf()),
            keys_label: label.map(str::to_string),
            only: None,
        }))
    }
    fn simulate_only(&self, account: &str) -> i32 {
        self.run(Command::Simulate(SimulateOpts {
            only: Some(account.to_string()),
            ..Default::default()
        }))
    }
    /// Sets the approval for the mapping of one account (as an `--only` simulate shows it).
    fn approve_only(&self, account: &str) {
        let sha = i3cm_import::mail::map_sha256(&self.env(), &self.cfg, Some(account)).unwrap();
        let t = self.text();
        let start = t.find("approval:").unwrap();
        let end = start + t[start..].find('\n').unwrap();
        let line = format!(r#"approval: {{ by: "owner", date: "2026-01-30", map_sha256: "{sha}" }}"#);
        self.write(&format!("{}{}{}", &t[..start], line, &t[end..]));
    }
    fn apply(&self, o: ApplyOpts) -> i32 {
        self.run(Command::Apply(o))
    }
    /// An apply with a limit (first runs need one).
    fn apply_n(&self, n: u64) -> i32 {
        self.apply(ApplyOpts {
            max_mails: Some(n),
            ..Default::default()
        })
    }
    fn apply_crash(&self, o: ApplyOpts) {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.apply(o)));
        assert!(r.is_err(), "expected the simulated crash");
    }

    fn advance(&self, secs: u64) {
        self.clock.advance(std::time::Duration::from_secs(secs));
    }

    fn latest(&self, prefix: &str) -> Value {
        i3cm_import::report::latest(&self.report_dir, prefix).expect("report")
    }

    fn latest_md(&self, prefix: &str) -> String {
        let mut names: Vec<String> = std::fs::read_dir(&self.report_dir)
            .unwrap()
            .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
            .filter(|n| n.starts_with(&format!("{prefix}-")) && n.ends_with(".md"))
            .collect();
        names.sort();
        std::fs::read_to_string(self.report_dir.join(names.pop().unwrap())).unwrap()
    }

    fn log(&self) -> Vec<Logged> {
        self.mock.requests()
    }

    fn imports(&self) -> Vec<Value> {
        self.log()
            .iter()
            .filter(|l| l.is("POST", "/v1/modules/mail/ops/import"))
            .map(|l| l.json())
            .collect()
    }

    fn import_keys(&self) -> Vec<String> {
        self.log()
            .iter()
            .filter(|l| l.is("POST", "/v1/modules/mail/ops/import"))
            .map(|l| l.header("idempotency-key").unwrap_or("").to_string())
            .collect()
    }

    fn uploads_started(&self) -> Vec<Logged> {
        self.log()
            .into_iter()
            .filter(|l| l.method == "POST" && (l.path == "/v1/uploads" || l.path.starts_with("/v1/uploads?")))
            .collect()
    }

    fn no_writes(&self) -> bool {
        self.log().iter().all(|l| {
            l.method == "GET" || l.path == "/v1/objects/batch" || l.path == "/v1/upload-tokens" || (l.method == "DELETE" && l.path == "/v1/uploads/upl_probe")
        })
    }

    fn state(&self) -> State {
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

    fn entry(&self, data: &[u8], mailbox: &str) -> Entry {
        self.state().get(&format!("{}|{mailbox}", sha(data))).unwrap().expect("entry")
    }
}

/// Simulate, approve, apply with a limit.
fn approved_run(h: &MH, n: u64) -> i32 {
    h.approve();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.apply_n(n)
}

// ---------------------------------------------------------------- 40

#[test]
fn case_40_config_mail() {
    let home = Path::new("/home/someone");
    let example = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/mail.yaml")).unwrap();
    let cfg = parse_mail(&example, home).expect("example parses");
    assert_eq!(cfg.source.no_date, i3cm_import::config::NoDate::Skip);
    assert_eq!(cfg.source.original, "original.eml");
    assert_eq!(cfg.limits.max_original_bytes, 16 * 1024 * 1024);
    let bad = |from: &str, to: &str, key: &str| {
        let y = example.replacen(from, to, 1);
        assert_ne!(y, example, "replacement for {key} did not apply");
        let f = parse_mail(&y, home).expect_err(key);
        assert_eq!(f.code, "config.invalid", "{key}");
        assert_eq!(f.context.as_deref(), Some(key));
    };
    bad(r#"source: "*/alice/INBOX""#, r#"source: "alice/INBOX""#, "map[0].source");
    bad(r#"source: "*/alice/INBOX""#, r#"source: "*/alice/INBOX/x""#, "map[0].source");
    bad("{ name: older,", "{ name: current,", "source.mirrors[1].name");
    bad("mailbox: 00000000-0000-4000-8000-0000000000a1 }", "mailbox: alice-box }", "map[0].mailbox");
    bad("max_original_bytes: 16777216", "max_original_bytes: 16777217", "limits.max_original_bytes");
    bad("no_date: skip", "no_date: guess", "source.no_date");
    bad("  tenant: example-mail\n", "  tenant: example-mail\n  colour: blue\n", "target.colour");
    // no_date defaults to skip
    let without = example.replace("  no_date: skip\n", "");
    assert_ne!(without, example);
    assert_eq!(parse_mail(&without, home).unwrap().source.no_date, i3cm_import::config::NoDate::Skip);
    // config_sha256 ignores run limits and the approval
    let base = cfg.sha256();
    let other = parse_mail(&example.replace("max_mails: 0", "max_mails: 20").replace(r#"by: """#, r#"by: "owner""#), home).unwrap();
    assert_eq!(other.sha256(), base);
}

// ---------------------------------------------------------------- 41

#[test]
fn case_41_mapping() {
    let h = MH::new();
    let map = format!(
        "{MAP}  - {{ source: \"current/alice/Archive\", mailbox: {MB_B}, folder: Old }}\n  - {{ source: \"older/carol/*\", skip: \"decided: not imported\" }}\n"
    );
    h.write(&h.yaml(&map, ""));
    h.mail(&h.cur, "alice/Archive/2026/x@mail.example/2026-01-02_a", &eml("arch"), Some(&meta(&[])));
    h.mail(&h.cur, "dave/INBOX/2026/y/2026-01-03_b", &eml("unmapped-1"), Some(&meta(&[])));
    h.mail(&h.cur, "dave/INBOX/2026/y/2026-01-04_c", &eml("unmapped-2"), None);
    h.mail(&h.old, "carol/INBOX/2025-12-01_d", &eml("skipped"), Some(&meta(&[])));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let t = h.latest("mail-mapping");
    let rows = t["rows"].as_array().unwrap();
    let row = |src: &str| rows.iter().find(|r| r["source"] == src).unwrap_or_else(|| panic!("{src}")).clone();
    // the specific line wins over */*/... lines and sets the target folder
    let a = row("current/alice/Archive");
    assert_eq!(a["state"], "mapped");
    assert_eq!(a["line"], 5);
    assert_eq!(a["folder"], "Old");
    assert_eq!(a["mailbox"], MB_B);
    let d = row("current/dave/INBOX");
    assert_eq!(d["state"], "unmapped");
    assert_eq!(d["mails"], 2);
    assert_eq!(d["bytes"], (eml("unmapped-1").len() + eml("unmapped-2").len()) as u64);
    let c = row("older/carol/INBOX");
    assert_eq!(c["state"], "skip");
    assert_eq!(c["reason"], "decided: not imported");
    assert_eq!(c["mails"], 1);

    // folders that are not imported are listed, never opened
    let h2 = MH::new();
    h2.write(&h2.yaml("  - { source: \"older/carol/*\", skip: \"no\" }\n", ""));
    h2.mail(&h2.cur, "dave/INBOX/2026-01-03_b", &eml("u1"), Some(&meta(&["seen"])));
    h2.mail(&h2.old, "carol/INBOX/2026-01-03_b", &eml("u2"), Some(&meta(&["seen"])));
    let before = i3cm_import::source::opens();
    assert_eq!(h2.simulate(), 0, "{}", h2.err.text());
    assert_eq!(i3cm_import::source::opens(), before, "no source file opened");
    let r = h2.latest("mail-simulate");
    assert_eq!(r["unmapped"], json!({"folders": 1, "mails": 1, "bytes": eml("u1").len()}));
    assert_eq!(r["excluded"]["skip"]["mails"], 1);

    // two equally specific lines: config.map_ambiguous, nothing sent
    let h3 = MH::new();
    h3.write(&h3.yaml(
        &format!("  - {{ source: \"*/alice/INBOX\", mailbox: {MB_A} }}\n  - {{ source: \"current/*/INBOX\", mailbox: {MB_B} }}\n"),
        "",
    ));
    h3.mail(&h3.cur, "alice/INBOX/2026-01-03_b", &eml("x"), None);
    assert_eq!(h3.check(), 2);
    assert!(h3.err.text().contains("config.map_ambiguous"), "{}", h3.err.text());
    assert!(h3.log().is_empty());
}

// ---------------------------------------------------------------- 42

#[test]
fn case_42_trash_junk_drafts() {
    let h = MH::new();
    h.mail(&h.cur, "alice/DRAFT/2026-01-03_d", &eml("draft"), Some(&meta(&["draft"])));
    h.mail(&h.cur, "alice/INBOX/2026-01-03_i", &eml("inbox"), Some(&meta(&[])));
    assert_eq!(h.simulate(), 0);
    let r = h.latest("mail-simulate");
    assert_eq!(r["excluded"]["drafts"], json!({"mails": 1, "bytes": eml("draft").len()}));
    assert_eq!(r["counts"]["new"], 1);
    let rows = h.latest("mail-mapping")["rows"].as_array().unwrap().clone();
    let d = rows.iter().find(|r| r["source"] == "current/alice/DRAFT").unwrap();
    assert_eq!(d["state"], "excluded");
    assert_eq!(d["kind"], "drafts");

    // with the switch the drafts are imported
    h.write(&h.yaml(MAP, "").replace("map:\n", "include: { drafts: true }\nmap:\n"));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    assert!(imports.iter().any(|b| b["folder"] == "DRAFT" && b["flags"] == json!(["\\Draft"])));
}

// ---------------------------------------------------------------- 43

#[test]
fn case_43_walk() {
    let h = MH::new();
    let other = h.root.join("mirror-unlisted");
    h.mail(&other, "alice/INBOX/2026-01-01_z", &eml("unlisted"), None);
    h.mail(&h.cur, "alice/INBOX/a/b/c/d/2026-01-05_deep", &eml("deep"), Some(&meta(&[])));
    // a mail directory: nothing below it is a mail of its own
    h.mail(&h.cur, "alice/INBOX/2026-01-06_top/inner", &eml("inner"), None);
    std::fs::write(h.cur.join("alice/INBOX/2026-01-06_top/original.eml"), eml("top")).unwrap();
    // metadata without original
    let lonely = h.cur.join("alice/INBOX/2026-01-07_lonely");
    std::fs::create_dir_all(&lonely).unwrap();
    std::fs::write(lonely.join("metadata.json"), b"{}").unwrap();
    // too large for the configured bound
    h.mail(&h.cur, "alice/INBOX/2026-01-08_big", &vec![b'x'; 2000], None);
    h.write(&h.yaml(MAP, "  max_original_bytes: 1000\n"));
    // a mail left out is never silent: exit code 1
    assert_eq!(h.simulate(), 1, "{}", h.err.text());
    let c = &h.latest("mail-simulate")["counts"];
    assert_eq!(c["seen"], 4, "{c}");
    assert_eq!(c["new"], 2);
    assert_eq!(
        c["skipped"],
        json!({"too_large": 1, "no_original": 1, "unreadable": 0, "metadata_unreadable": 0})
    );
    let rows = h.latest("mail-mapping")["rows"].as_array().unwrap().clone();
    assert!(rows.iter().all(|r| r["source"].as_str().unwrap().starts_with("current/")));
}

#[test]
fn too_large_mails_are_listed_warned_and_end_with_one() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_small", &eml("small"), None);
    let big = h.cur.join("alice/INBOX/2026-01-02_big");
    h.mail(&h.cur, "alice/INBOX/2026-01-02_big", &vec![b'x'; 2000], None);
    h.write(&h.yaml(MAP, "  max_original_bytes: 1000\n"));
    h.approve();
    assert_eq!(h.simulate(), 1, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    let n = &r["not_imported"]["mails_too_large"];
    assert_eq!(n["count"], 1, "{n}");
    assert_eq!(n["bytes"], 2000);
    assert_eq!(n["limit"], 1000);
    let ph = n["entries"][0]["path_hash"].as_str().unwrap().to_string();
    assert_eq!(n["entries"][0]["size"], 2000);
    let log = h.err.text();
    assert!(log.contains(&format!("WARN not_imported path={ph} code=skipped.original_too_large")), "{log}");
    assert!(!log.contains(big.to_str().unwrap()), "no path in the log");
    let md = std::fs::read_dir(&h.report_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .find(|e| e.file_name().to_string_lossy().starts_with("mail-simulate-") && e.file_name().to_string_lossy().ends_with(".md"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .unwrap();
    assert!(md.contains("## Not imported") && md.contains(&ph), "{md}");
    // apply still needs --accept-skips; it imports the rest and ends with 1 again
    assert_eq!(h.apply_n(10), 2);
    assert_eq!(
        h.apply(ApplyOpts {
            max_mails: Some(10),
            accept_skips: true,
            ..Default::default()
        }),
        1,
        "{}",
        h.err.text()
    );
    assert_eq!(h.imports().len(), 1);
    let r = h.latest("mail-apply");
    assert_eq!(r["not_imported"]["mails_too_large"]["count"], 1);
    assert_eq!(r["results"]["rejected"], json!({}));
}

// ---------------------------------------------------------------- 44, 45, 54

#[test]
fn case_54_happy_path_with_flags_and_time() {
    let h = MH::new();
    let mut m = meta(&["seen", "replied", "flagged", "draft", "trashed", "passed"]);
    m["received"] = json!("2026-01-31T11:30:00+01:00");
    let a = eml("all");
    h.mail(&h.cur, "alice/INBOX/2026/x/2026-01-31_all", &a, Some(&m));
    let b = format!("X-Warn: yes\r\n{}", String::from_utf8(eml("plain")).unwrap()).into_bytes();
    h.mail(&h.cur, "alice/OUTBOX/2026/x/2026-01-31_plain", &b, Some(&meta(&[])));
    let mut odd = meta(&[]);
    odd["maildir_flags"]["raw"] = json!("S");
    odd["maildir_flags"]["odd"] = json!(true);
    odd["maildir_flags"]["seen"] = json!("true");
    odd["received"] = json!("yesterday");
    let c = eml("odd");
    h.mail(&h.cur, "bob/INBOX/2026-01-31_odd", &c, Some(&odd));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let ups = h.uploads_started();
    assert_eq!(ups.len(), 3);
    assert!(ups.iter().all(|u| u.path.contains("mediaType=message%2Frfc822")), "{:?}", ups[0].path);
    let imports = h.imports();
    let by_folder = |f: &str| imports.iter().find(|b| b["folder"] == f).unwrap().clone();
    let all = by_folder("INBOX");
    let all = if all["mailbox"] == MB_A {
        all
    } else {
        imports.iter().find(|b| b["mailbox"] == MB_A && b["folder"] == "INBOX").unwrap().clone()
    };
    assert_eq!(
        all.as_object().unwrap().keys().cloned().collect::<Vec<_>>(),
        vec!["filename", "flags", "folder", "mailbox", "receivedAt", "upload"]
    );
    assert_eq!(all["flags"], json!(["\\Seen", "\\Answered", "\\Flagged", "\\Draft", "\\Deleted", "$Forwarded"]));
    assert_eq!(all["receivedAt"], "2026-01-31T10:30:00Z");
    assert_eq!(all["filename"], "original.eml");
    let sent = by_folder("Sent");
    assert!(sent.get("flags").is_none() && sent.get("receivedAt").is_none(), "{sent}");
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["created"], 3);
    assert_eq!(r["results"]["warnings"], 1);
    assert_eq!(r["flags"]["dropped"], json!({"raw": 1, "unknown": 1, "not_boolean": 1}));
    assert_eq!(r["flags"]["set"]["\\Seen"], 1);
    assert_eq!(r["received_at"], json!({"from_metadata": 1, "left_to_module": 2, "unparsable": 1}));
    let text = serde_json::to_string(&r).unwrap() + &h.err.text();
    assert!(!text.contains("MARKER"), "warning text leaked");
    assert!(h.entry(&b, MB_A).detail.unwrap().contains("mail.address_dropped"));
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));
    assert_eq!(h.mock.created_mails().len(), 3);
}

// ---------------------------------------------------------------- 46

#[test]
fn case_46_without_keys() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-03_i", &eml("i"), None);
    assert_eq!(h.simulate(), 0);
    let r = h.latest("mail-simulate");
    assert_eq!(r["prediction"], "none");
    for k in ["duplicate_mailbox", "duplicate_elsewhere", "duplicate_source"] {
        assert!(r["counts"].get(k).is_none(), "{k}");
        assert!(r["lines"][0]["counts"].get(k).is_none(), "{k}");
    }
    assert!(r.get("keys").is_none() && r.get("key_errors").is_none() && r.get("key_stale").is_none());
    assert_eq!(r["counts"]["unpredicted"], 1);
    assert!(h.latest_md("mail-simulate").contains("Duplicates not predicted"));
    assert_eq!(h.mock.count("GET", "/v1/types/mail:Mail"), 0, "no snapshot of the mails");
}

// ---------------------------------------------------------------- 47

#[test]
fn case_47_with_keys() {
    let h = MH::new();
    // in the mailbox's room already
    let d = eml("dup-mailbox");
    let p1 = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &d, None);
    h.mock.add_mail("00000000-0000-4000-9000-0000000000f1", ROOM_A, Some(&fake_mail_key(&d)));
    // in another room
    let e = eml("elsewhere");
    let p2 = h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &e, None);
    h.mock.add_mail("00000000-0000-4000-9000-0000000000f2", ROOM_X, Some(&fake_mail_key(&e)));
    // the same mail in two variants for the same mailbox
    let v1 = eml_variant("twice", "current");
    let v2 = eml_variant("twice", "older");
    let p3 = h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &v1, Some(&meta(&["seen"])));
    let p4 = h.mail(&h.old, "alice/OUTBOX/2026-01-03_c", &v2, None);
    // the same mail for two mailboxes
    let s = eml("shared");
    let p5 = h.mail(&h.cur, "alice/INBOX/2026-01-04_d", &s, None);
    let p6 = h.mail(&h.cur, "bob/INBOX/2026-01-04_d", &s, None);
    h.mock.add_mail("00000000-0000-4000-9000-0000000000f3", ROOM_X, None);
    let keys = h.keys(&[&p1, &p2, &p3, &p4, &p5, &p6]);
    assert_eq!(h.simulate_keys(&keys, Some("mailkey 1.0")), 0, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    let status = |p: &Path| {
        let ph = i3cm_import::paths::path_hash(SALT, p);
        r["entries"].as_array().unwrap().iter().find(|e| e["path_hash"] == ph.as_str()).unwrap()["status"].clone()
    };
    assert_eq!(status(&p1), "duplicate_mailbox");
    assert_eq!(status(&p2), "new:duplicate_elsewhere");
    assert_eq!(status(&p3), "new");
    assert_eq!(status(&p4), "duplicate_source");
    assert_eq!(status(&p5), "new");
    assert_eq!(status(&p6), "new");
    assert_eq!(r["keys"]["label"], "mailkey 1.0");
    assert_eq!(r["keys"]["rows"], 6);
    assert_eq!(r["counts"]["target_unhashed"], 1);
    assert!(h.mock.count("GET", "/v1/types/mail:Mail") > 0);
    // apply: only the new ones are uploaded; the variant of higher rank with its folder and flags
    h.approve();
    assert_eq!(h.simulate_keys(&keys, None), 0);
    assert_eq!(
        h.apply(ApplyOpts {
            keys: Some(keys.clone()),
            max_mails: Some(10),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    let imports = h.imports();
    assert_eq!(imports.len(), 4);
    assert!(imports.iter().any(|b| b["folder"] == "INBOX" && b["flags"] == json!(["\\Seen"])));
    assert!(!imports.iter().any(|b| b["folder"] == "Sent"));
}

// ---------------------------------------------------------------- 48

#[test]
fn case_48_key_table() {
    let h = MH::new();
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    let b = eml("b");
    let pb = h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &b, None);
    let table = format!(
        "{}\t{}\t{}\t\tparse.failed\n{}\t{}\t{}\t{}\t\n",
        pa.display(),
        a.len(),
        sha(&a),
        pb.display(),
        b.len() + 1,
        sha(&b),
        fake_mail_key(&b)
    );
    let keys = h.root.join("keys.tsv");
    std::fs::write(&keys, table).unwrap();
    assert_eq!(h.simulate_keys(&keys, None), 0, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    assert_eq!(r["key_errors"], json!({"parse.failed": 1}));
    assert_eq!(r["key_stale"], 1);
    assert_eq!(r["counts"]["unpredicted"], 2);
    // four fields: keys.invalid with the line number, without the line's content
    std::fs::write(&keys, format!("{}\t1\t\tsecret-marker\n", pa.display())).unwrap();
    std::fs::write(&keys, format!("{}\t1\t\t\t\nsecret-marker\tx\t\t\n", pa.display())).unwrap();
    assert_eq!(h.simulate_keys(&keys, None), 2);
    let e = h.err.text();
    assert!(e.contains("keys.invalid") && e.contains("line 2"), "{e}");
    assert!(!e.contains("secret-marker"));
    // a table below an output path
    std::fs::create_dir_all(&h.report_dir).unwrap();
    let inside = h.report_dir.join("keys.tsv");
    std::fs::write(&inside, "").unwrap();
    assert_eq!(h.simulate_keys(&inside, None), 2);
    assert!(h.err.text().contains("config.overlap"));
}

// ---------------------------------------------------------------- 49, 50

#[test]
fn case_49_50_read_only_and_check() {
    let h = MH::new();
    let p = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), Some(&meta(&["seen"])));
    let keys = h.keys(&[&p]);
    let before = tree_sum(&h.cur);
    h.write(
        &format!("{}  - {{ source: \"*/nobody/*\", mailbox: {MB_A} }}\n", h.yaml(MAP, ""))
            .replace(&format!("  - {{ source: \"*/nobody/*\", mailbox: {MB_A} }}\n"), ""),
    );
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.err.text().contains("config.map_unused"), "lines without folders warn");
    let out = h.out.text();
    assert!(out.contains(&format!("mailbox {MB_A}: room {ROOM_A}")), "{out}");
    assert!(out.contains("map_sha256: ") && out.contains("module mail:"));
    assert!(!h.state_dir.exists(), "check creates nothing");
    assert_eq!(h.simulate_keys(&keys, None), 0);
    assert!(h.no_writes(), "check and simulate only read");
    assert_eq!(before, tree_sum(&h.cur));

    // an unreadable mailbox, and an object that is no mailbox
    let h = MH::new();
    h.mock.fake.borrow_mut().unreadable.insert(MB_B.to_string());
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.mailbox_not_readable"));
    let h = MH::new();
    h.mock.add_mail(MB_B, ROOM_B, None);
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.mailbox_not_readable"));
}

// ---------------------------------------------------------------- 51

#[test]
fn case_51_reports() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026/x/2026-01-05_a", &eml("a"), None);
    h.mail(&h.cur, "alice/INBOX/2025/x/2025-11-30_b", &eml("b"), None);
    h.mail(&h.cur, "alice/INBOX/misc/c", &eml("c"), None);
    h.mail(&h.old, "zed/Lists/2024-02-02_q", &eml("q"), None);
    assert_eq!(h.simulate(), 0);
    let r = serde_json::to_string(&h.latest("mail-simulate")).unwrap() + &h.latest_md("mail-simulate") + &h.err.text();
    for marker in ["alice", "INBOX", "zed", "Lists", "mirror-current", "2026-01-05_a", "original.eml"] {
        assert!(!r.contains(marker), "{marker} in the count report");
    }
    let t = h.latest("mail-mapping");
    assert_eq!(t["map_sha256"], h.map_sha());
    let rows = t["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let a = rows.iter().find(|r| r["source"] == "current/alice/INBOX").unwrap();
    assert_eq!(
        (a["from"].clone(), a["to"].clone(), a["undated"].clone()),
        (json!("2025-11-30"), json!("2026-01-05"), json!(1))
    );
    assert!(rows.iter().any(|r| r["source"] == "older/zed/Lists" && r["state"] == "unmapped"));
    let md = h.latest_md("mail-mapping");
    assert!(md.contains(&h.map_sha()) && md.contains("current/alice/INBOX"));
    // map_sha256 follows map, include, rank, no_date and the pointers, not the limits
    // the configuration part of map_sha256
    let base = parse_mail(&h.text(), &h.root).unwrap().map_sha256();
    let y = h.yaml(MAP, "");
    for changed in [
        y.replace("folder: Sent", "folder: Gesendet"),
        y.replace("map:\n", "include: { junk: true }\nmap:\n"),
        y.replace("    - { name: current", "    - { name: newer"),
        y.replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received, /date]"),
        y.replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received]\n  no_date: mtime"),
        y.replace(
            "  received_at_pointers: [/received]",
            "  received_at_pointers: [/received]\n  flags_pointer: /flags",
        ),
    ] {
        assert_ne!(changed, y);
        assert_ne!(parse_mail(&changed, &h.root).unwrap().map_sha256(), base, "{changed}");
    }
    let swapped = {
        let c = h.cur.display().to_string();
        let o = h.old.display().to_string();
        y.replace(&format!("{{ name: current, dir: {c} }}"), "@@SWAP@@")
            .replace(&format!("{{ name: older, dir: {o} }}"), &format!("{{ name: current, dir: {c} }}"))
            .replace("@@SWAP@@", &format!("{{ name: older, dir: {o} }}"))
    };
    assert_ne!(parse_mail(&swapped, &h.root).unwrap().map_sha256(), base, "rank");
    let limits = y.replace("  drift_percent: 5", "  drift_percent: 7\n  max_mails: 3");
    assert_eq!(parse_mail(&limits, &h.root).unwrap().map_sha256(), base);
}

// ---------------------------------------------------------------- 53

#[test]
fn case_53_approval() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), None);
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("mail.mapping_not_approved"));
    h.approve();
    let t = h.text().replace("folder: Sent", "folder: Gesendet");
    h.write(&t);
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("mail.mapping_changed"));
    assert!(h.log().is_empty(), "no request at all");
}

// ---------------------------------------------------------------- 55

#[test]
fn case_55_duplicate_and_not_unique() {
    let h = MH::new();
    let a = eml("a");
    let b = eml("b");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &b, None);
    // a is in the mailbox already (the tool did not predict it: no key table)
    h.mock.add_mail("00000000-0000-4000-9000-0000000000f1", ROOM_A, Some(&fake_mail_key(&a)));
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Respond(err(409, "integrity.not_unique"))]).with_body("upl_0002"));
    assert_eq!(approved_run(&h, 10), 1, "{}", h.err.text());
    let ea = h.entry(&a, MB_A);
    assert_eq!(ea.import_result.as_deref(), Some("existing"));
    assert_eq!(ea.object_id.as_deref(), Some("00000000-0000-4000-9000-0000000000f1"));
    assert!(ea.upload_id.is_none() && ea.upload_key.is_none());
    // not found without a key: open, the upload discarded, tried again by the next run
    let eb = h.entry(&b, MB_A);
    assert_eq!(eb.stage, "seen");
    assert_eq!(eb.error_id.as_deref(), Some("integrity.not_unique"));
    assert!(eb.import_result.is_none());
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["existing"], 1);
    assert_eq!(r["results"]["open"], json!({"integrity.not_unique": 1}));
    assert_eq!(r["results"]["orphan_uploads"], 2, "kernel 0.11.0 cannot delete");
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply_n(5), 0, "{}", h.err.text());
    assert_eq!(h.entry(&b, MB_A).import_result.as_deref(), Some("created"));

    // with a key the mail is looked up in the mailbox's room
    let h = MH::new();
    let c = eml("c");
    let pc = h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &c, None);
    let keys = h.keys(&[&pc]);
    let id = "00000000-0000-4000-9000-0000000000f9";
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Hook(other_import_won)]));
    h.approve();
    assert_eq!(h.simulate_keys(&keys, None), 0);
    let o = ApplyOpts {
        keys: Some(keys.clone()),
        max_mails: Some(5),
        ..Default::default()
    };
    assert_eq!(h.apply(o), 0, "{}", h.err.text());
    assert_eq!(h.entry(&c, MB_A).object_id.as_deref(), Some(id));
}

/// Another import of the same mail wins at the same time: the mail exists, the answer is
/// `integrity.not_unique`.
fn other_import_won(f: &mut i3cm_import::transport::mock::Fake, req: &i3cm_import::transport::Request) -> Option<i3cm_import::transport::Response> {
    let body: Value = serde_json::from_slice(&req.body).ok()?;
    let data = f.uploads.get(body["upload"].as_str()?)?.data.clone()?;
    let view = i3cm_import::transport::mock::object_view(
        "00000000-0000-4000-9000-0000000000f9",
        ROOM_A,
        "mail:Mail",
        "mail",
        json!({"contentHash": fake_mail_key(&data)}),
        Value::Null,
        json!([]),
    );
    f.objects.insert("00000000-0000-4000-9000-0000000000f9".into(), view);
    Some(i3cm_import::transport::mock::error_response(409, "integrity.not_unique", json!({})))
}

// ---------------------------------------------------------------- 56

#[test]
fn case_56_no_date() {
    let undated = b"From: alice@mail.example\r\nSubject: no date\r\n\r\nBody\r\n".to_vec();
    let h = MH::new();
    let p = h.mail(&h.cur, "alice/INBOX/x", &undated, None);
    assert_eq!(approved_run(&h, 10), 1);
    assert_eq!(h.imports().len(), 1, "no repeat with skip");
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["no_date"], 1);
    assert_eq!(r["results"]["rejected"], json!({"mail.no_date": 1}));
    assert_eq!(h.entry(&undated, MB_A).import_result.as_deref(), Some("rejected"));

    let h = MH::new();
    let p2 = h.mail(&h.cur, "alice/INBOX/x", &undated, None);
    let mtime = std::fs::metadata(&p2).unwrap();
    use std::os::unix::fs::MetadataExt;
    let want = chrono::DateTime::from_timestamp(mtime.mtime(), 0).unwrap();
    h.write(
        &h.yaml(MAP, "")
            .replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received]\n  no_date: mtime"),
    );
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    assert!(imports[0].get("receivedAt").is_none());
    assert_eq!(imports[1]["receivedAt"], i3cm_import::log::rfc3339(want));
    let k = h.import_keys();
    assert_ne!(k[0], k[1], "another idempotency key");
    assert_eq!(h.latest("mail-apply")["results"]["no_date_mtime"], 1);
    let _ = p;
}

// ---------------------------------------------------------------- 57

#[test]
fn case_57_rejected_mails() {
    let h = MH::new();
    for (i, id) in ["mail.too_large", "mail.too_many_parts", "mail.unparsable"].iter().enumerate() {
        h.mail(&h.cur, &format!("alice/INBOX/2026-01-0{}_m", i + 1), &eml(id), None);
        h.mock
            .rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Respond(err(422, id))]).with_body(&format!("upl_000{}", i + 1)));
    }
    assert_eq!(approved_run(&h, 10), 1, "{}", h.err.text());
    let r = h.latest("mail-apply");
    assert_eq!(
        r["results"]["rejected"],
        json!({"mail.too_large": 1, "mail.too_many_parts": 1, "mail.unparsable": 1})
    );
    assert_eq!(r["results"]["orphan_uploads"], 3);

    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_m", &eml("a"), None);
    h.mail(&h.cur, "alice/INBOX/2026-01-02_m", &eml("b"), None);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(404, "mail.not_a_mailbox"))],
    ));
    assert_eq!(approved_run(&h, 10), 3);
    assert_eq!(h.imports().len(), 1, "nothing after the stop");
}

/// A mail with an attachment of `n` bytes, base64 in lines of 76.
fn big_eml(n: usize) -> (Vec<u8>, Vec<u8>) {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data: Vec<u8> = (0..n).map(|i| (i * 7 % 251) as u8).collect();
    let mut enc = Vec::new();
    for ch in data.chunks(3) {
        let b = [ch[0], *ch.get(1).unwrap_or(&0), *ch.get(2).unwrap_or(&0)];
        let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            enc.push(if i <= ch.len() { A[((v >> (18 - 6 * i)) & 63) as usize] } else { b'=' });
        }
    }
    let mut body = b"From: alice@mail.example\r\nTo: bob@mail.example\r\nSubject: big\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\nMessage-ID: <big@mail.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nsee attachment\r\n--b\r\nContent-Type: application/pdf; name=a.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\n".to_vec();
    for line in enc.chunks(76) {
        body.extend_from_slice(line);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--b--\r\n");
    (body, data)
}

#[test]
fn large_mails_go_as_original_stripped_and_parts() {
    let h = MH::new();
    let (raw, data) = big_eml(5 * 1024 * 1024);
    h.mail(&h.cur, "alice/INBOX/2026-01-01_big", &raw, None);
    h.mail(&h.cur, "alice/INBOX/2026-01-02_small", &eml("small"), None);
    // without the switch the large mail is left out
    h.write(&h.yaml(MAP, "  max_original_bytes: 4194304\n"));
    h.approve();
    assert_eq!(h.simulate(), 1);
    assert_eq!(h.latest("mail-simulate")["not_imported"]["mails_too_large"]["count"], 1);
    // with it the mail goes as a large mail
    h.write(&h.yaml(MAP, "  max_original_bytes: 4194304\n  max_large_original_bytes: 104857600\n"));
    h.approve();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.latest("mail-simulate")["not_imported"]["mails_too_large"]["count"], 0);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    let big = imports.iter().find(|b| b.get("stripped").is_some()).expect("a large import");
    let parts = big["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["part"], "2");
    assert_eq!(parts[0]["size"], data.len() as u64);
    assert_eq!(parts[0]["sha256"], sha(&data).as_str());
    assert_ne!(big["stripped"], big["upload"]);
    assert!(imports.iter().any(|b| b.get("stripped").is_none()), "the small mail goes as before");
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["large"], 1);
    assert_eq!(r["results"]["created"], 2);
    // bounds of the switch
    h.write(&h.yaml(MAP, "  max_original_bytes: 4194304\n  max_large_original_bytes: 1000\n"));
    assert_eq!(h.simulate(), 2);
    assert!(h.err.text().contains("limits.max_large_original_bytes"));
}

#[test]
fn pending_list_names_all_left_out_and_apply_pending_takes_only_them() {
    let h = MH::new();
    let a = eml("a");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.mail(&h.cur, "alice/INBOX/2026-01-02_big", &vec![b'x'; 2000], None);
    h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &eml("c"), None);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Respond(err(422, "mail.unparsable"))]).with_body("upl_0001"));
    h.write(&h.yaml(MAP, "  max_original_bytes: 1000\n"));
    h.approve();
    assert_eq!(h.simulate(), 1);
    let skips = ApplyOpts {
        max_mails: Some(10),
        accept_skips: true,
        ..Default::default()
    };
    assert_eq!(h.apply(skips.clone()), 1, "{}", h.err.text());
    assert_eq!(h.imports().len(), 2);
    h.advance(60);
    assert_eq!(h.simulate(), 1);
    let file = std::fs::read_dir(&h.report_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("mail-pending-"))
        .max()
        .unwrap();
    let lines: Vec<Value> = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kinds: Vec<&str> = lines.iter().map(|l| l["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.len(), 2, "{lines:?}");
    assert!(kinds.contains(&"mail_too_large") && kinds.contains(&"mail_rejected"), "{lines:?}");
    let rej = lines.iter().find(|l| l["kind"] == "mail_rejected").unwrap();
    assert_eq!(rej["error_id"], "mail.unparsable");
    assert_eq!(rej["sha256"], sha(&a).as_str());
    assert_eq!(h.latest("mail-simulate")["pending"], json!({"mail_rejected": 1, "mail_too_large": 1}));
    // only the pending mails: the rejected one is tried again without --retry-rejected
    assert_eq!(
        h.apply(ApplyOpts {
            pending: Some(file.clone()),
            ..skips.clone()
        }),
        1,
        "{}",
        h.err.text()
    );
    assert_eq!(h.imports().len(), 3);
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));
    assert_eq!(h.latest("mail-apply")["results"]["pending"], true);
    // a list of the texts command is refused
    std::fs::write(&file, br#"{"kind":"text_rejected","mail":"x","sha256":"y"}"#).unwrap();
    assert_eq!(
        h.apply(ApplyOpts {
            pending: Some(file.clone()),
            ..skips.clone()
        }),
        2
    );
    // a malformed list stops before any request
    std::fs::write(&file, b"not json\n").unwrap();
    h.mock.clear_log();
    assert_eq!(h.apply(ApplyOpts { pending: Some(file), ..skips }), 2);
    assert!(h.err.text().contains("config.invalid"));
    assert!(h.log().is_empty(), "no request before the list is read");
}

// ---------------------------------------------------------------- 58

#[test]
fn case_58_rank_upload_all_only() {
    let h = MH::new();
    let v1 = eml_variant("same", "1");
    let v2 = eml_variant("same", "2");
    let p1 = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &v1, None);
    let p2 = h.mail(&h.old, "alice/INBOX/2026-01-01_a", &v2, None);
    let b = eml("bob");
    let p3 = h.mail(&h.cur, "bob/INBOX/2026-01-01_b", &b, None);
    let keys = h.keys(&[&p1, &p2, &p3]);
    h.approve_only("alice");
    assert_eq!(
        h.run(Command::Simulate(SimulateOpts {
            keys: Some(keys.clone()),
            only: Some("alice".into()),
            ..Default::default()
        })),
        0
    );
    let with_keys = |only: Option<&str>, all: bool| ApplyOpts {
        keys: Some(keys.clone()),
        max_mails: Some(10),
        upload_all: all,
        only: only.map(str::to_string),
        ..Default::default()
    };
    // only alice: one upload (the variant of higher rank), bob untouched
    assert_eq!(h.apply(with_keys(Some("alice"), false)), 0, "{}", h.err.text());
    assert_eq!(h.uploads_started().len(), 1);
    assert_eq!(h.entry(&v1, MB_A).import_result.as_deref(), Some("created"));
    assert!(h.state().get(&format!("{}|{MB_B}", sha(&b))).unwrap().is_none(), "bob not walked");
    h.approve();
    h.advance(60);
    assert_eq!(h.simulate_keys(&keys, None), 0);
    // upload-all: the second variant is uploaded too and booked as existing
    assert_eq!(h.apply(with_keys(None, true)), 0, "{}", h.err.text());
    assert_eq!(h.uploads_started().len(), 3);
    assert_eq!(h.entry(&v2, MB_A).import_result.as_deref(), Some("existing"));
    assert_eq!(h.entry(&b, MB_B).import_result.as_deref(), Some("created"));
}

// ---------------------------------------------------------------- 59

#[test]
fn case_59_crash_and_resume() {
    // crash between upload and import: no new upload, import with the same handle
    let h = MH::new();
    let a = eml("a");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.approve();
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Panic]));
    h.apply_crash(ApplyOpts {
        max_mails: Some(5),
        ..Default::default()
    });
    assert_eq!(h.entry(&a, MB_A).stage, "uploaded");
    assert_eq!(h.apply_n(5), 0, "{}", h.err.text());
    assert_eq!(h.uploads_started().len(), 1);
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));

    // the import answer was stored, the run crashed: the replay is booked, nothing uploaded again
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.approve();
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::ForwardThenPanic]));
    h.apply_crash(ApplyOpts {
        max_mails: Some(5),
        ..Default::default()
    });
    assert_eq!(h.apply_n(5), 0, "{}", h.err.text());
    let k = h.import_keys();
    assert_eq!(k.len(), 2);
    assert_eq!(k[0], k[1], "same key, same body");
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));
    assert_eq!(h.mock.created_mails().len(), 1);

    // in progress: repeated with the same key, then the entry stays open
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    let busy = Action::Respond(err(409, "idempotency.in_progress"));
    h.mock.rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![busy; 6]));
    assert_eq!(approved_run(&h, 5), 1);
    let k = h.import_keys();
    assert_eq!(k.len(), 6);
    assert!(k.iter().all(|x| *x == k[0]));
    assert_eq!(h.entry(&a, MB_A).error_id.as_deref(), Some("idempotency.in_progress"));

    // the upload vanishes: exactly one new upload with a new key, then success
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(410, "upload.expired"))],
    ));
    assert_eq!(approved_run(&h, 5), 0, "{}", h.err.text());
    let ups = h.uploads_started();
    assert_eq!(ups.len(), 2);
    assert_ne!(ups[0].header("idempotency-key"), ups[1].header("idempotency-key"));
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));
}

// ---------------------------------------------------------------- 90

#[test]
fn case_90_first_run_per_mailbox() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), None);
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &eml("b"), None);
    h.approve();
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    assert_eq!(h.apply(ApplyOpts::default()), 2);
    assert!(h.err.text().contains("apply.first_run_unbounded"));
    assert!(h.no_writes());
    assert_eq!(h.apply_n(1), 0, "{}", h.err.text());
    assert_eq!(h.latest("mail-apply")["results"]["stopped"], "limits.max_mails");
    h.advance(60);
    assert_eq!(h.apply(ApplyOpts::default()), 0, "a later run needs no limit: {}", h.err.text());
    assert_eq!(h.mock.created_mails().len(), 2);
    // a second run: everything known, nothing uploaded again
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["counts"]["known"], 2);
    assert_eq!(h.apply(ApplyOpts::default()), 0);
    assert_eq!(h.uploads_started().len(), 2);
}

// ---------------------------------------------------------------- hash cache

#[test]
fn hash_cache_mail() {
    let h = MH::new();
    let p = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), None);
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &eml("b"), None);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["hashing"], json!({"read": 2, "cached": 0}));
    h.advance(1);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["hashing"], json!({"read": 0, "cached": 2}));
    // a changed file is read again
    std::fs::write(&p, eml("a-changed")).unwrap();
    h.advance(1);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["hashing"], json!({"read": 1, "cached": 1}));
    // --rehash reads everything
    h.rehash.set(true);
    h.advance(1);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["hashing"], json!({"read": 2, "cached": 0}));
}

// ---------------------------------------------------------------- ticket path

#[test]
fn mail_on_the_ticket_path() {
    let h = MH::new();
    h.mock.tickets(Some("0.5.0"));
    let a = eml("a");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    // the parameter name of mail:import is never guessed
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("upload.param_unknown"));
    h.write(
        &h.yaml(MAP, "")
            .replace(&format!("  tenant: {TENANT}\n"), &format!("  tenant: {TENANT}\n  ticket_param: ticket\n")),
    );
    h.mock.fake.borrow_mut().ticket_param = "ticket".into();
    assert_eq!(approved_run(&h, 5), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 1);
    assert!(imports[0].get("upload").is_none());
    assert!(imports[0]["ticket"].as_str().unwrap().starts_with("tk_"));
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));
}

#[test]
fn rejected_mails_are_retried_only_on_request() {
    let h = MH::new();
    let a = eml("a");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(400, "mail.bad_params"))],
    ));
    assert_eq!(approved_run(&h, 5), 1);
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["counts"]["rejected"], 1);
    assert_eq!(h.apply_n(5), 0);
    assert_eq!(h.imports().len(), 1);
    assert_eq!(
        h.apply(ApplyOpts {
            retry_rejected: true,
            max_mails: Some(5),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("created"));
}

#[test]
fn identical_bytes_for_one_mailbox_are_one_entry() {
    let h = MH::new();
    let a = eml("a");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.mail(&h.old, "alice/INBOX/2026-01-01_a", &a, None);
    assert_eq!(h.simulate(), 0);
    let c = &h.latest("mail-simulate")["counts"];
    assert_eq!((c["new"].clone(), c["identical"].clone()), (json!(1), json!(1)));
    assert_eq!(approved_run(&h, 5), 0);
    assert_eq!(h.uploads_started().len(), 1);
}

#[test]
fn drift_and_report_preconditions() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), None);
    h.approve();
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("apply.no_report"));
    assert_eq!(h.simulate(), 0);
    // one mail more is within the rounded-up allowance, two are not
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &eml("b"), None);
    h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &eml("c"), None);
    h.mock.clear_log();
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("apply.drift"));
    h.advance(13 * 3600);
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("apply.report_stale"));
    assert!(h.no_writes());
}

// ---------------------------------------------------------------- archive PDFs

fn pdf_bytes(tag: &str) -> Vec<u8> {
    format!("%PDF-1.7\n% archive {tag}\n%%EOF\n").into_bytes()
}

impl MH {
    fn with_archive(&self) {
        let y = self.yaml(MAP, "").replace(
            "  received_at_pointers: [/received]\n",
            "  received_at_pointers: [/received]\n  archive_pdf: copy.pdf\n  archive_meta: { tool: example-archiver, tool_version: \"2.0\", pdf_a: PDF/A-2b }\n",
        );
        self.write(&y);
        self.mock.fake.borrow_mut().version = "0.11.1".into();
    }
    fn archive(&self, original: &Path, data: &[u8]) {
        std::fs::write(original.parent().unwrap().join("copy.pdf"), data).unwrap();
    }
    fn stores(&self) -> Vec<Value> {
        self.log()
            .iter()
            .filter(|l| l.is("POST", "/v1/modules/mail/ops/storeArchivePdf"))
            .map(|l| l.json())
            .collect()
    }
}

#[test]
fn archive_pdfs_follow_their_mails() {
    let h = MH::new();
    h.with_archive();
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.archive(&pa, &pdf_bytes("a"));
    let b = eml("b");
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &b, None);
    let c = eml("c");
    let pc = h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &c, None);
    h.archive(&pc, b"not a pdf");
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    assert_eq!(r["archive_pdf"]["present"], 2);
    assert_eq!(r["archive_pdf"]["missing"], 1);
    assert_eq!(r["archive_pdf"]["bytes"], (pdf_bytes("a").len() + 9) as u64);
    assert_eq!(approved_run(&h, 10), 1, "{}", h.err.text());
    let stores = h.stores();
    assert_eq!(stores.len(), 2);
    let s = stores.iter().find(|s| s["sha256"] == sha(&a).as_str()).unwrap();
    assert_eq!(s["status"], "done");
    assert_eq!(s["mediaType"], "application/pdf");
    assert_eq!(s["filename"], "archive.pdf");
    assert_eq!(s["tool"], "example-archiver");
    assert_eq!(s["toolVersion"], "2.0");
    assert_eq!(s["pdfA"], "PDF/A-2b");
    let ups = h.uploads_started();
    assert!(ups.iter().any(|u| u.path.contains("mediaType=application%2Fpdf")));
    let res = &h.latest("mail-apply")["results"];
    assert_eq!(res["created"], 3);
    assert_eq!(res["archive"]["stored"], 1, "{res}");
    assert_eq!(res["archive"]["missing"], 1);
    assert_eq!(res["archive"]["rejected"], json!({"mail.not_a_pdf": 1}));
    assert_eq!(h.mock.fake.borrow().archive_pdfs.len(), 1);
    // archive entries never count as drift; a second run does nothing
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(ApplyOpts::default()), 0, "{}", h.err.text());
    assert_eq!(h.stores().len(), 2);
}

#[test]
fn too_large_archive_pdfs_are_listed_warned_and_end_with_one() {
    let h = MH::new();
    h.with_archive();
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    // a sparse file one byte over the bound
    let f = std::fs::File::create(pa.parent().unwrap().join("copy.pdf")).unwrap();
    f.set_len(i3cm_import::config::ARCHIVE_PDF_LIMIT + 1).unwrap();
    // the same big file in the trash: never carried, so not left out
    let pt = h.mail(&h.cur, "alice/Trash/2026-01-02_t", &eml("t"), None);
    let f = std::fs::File::create(pt.parent().unwrap().join("copy.pdf")).unwrap();
    f.set_len(i3cm_import::config::ARCHIVE_PDF_LIMIT + 1).unwrap();
    h.approve();
    // simulate already names it: warning, list, exit 1
    assert_eq!(h.simulate(), 1, "{}", h.err.text());
    let s = h.latest("mail-simulate");
    assert_eq!(s["not_imported"]["archive_pdfs_too_large"]["count"], 1, "{}", s["not_imported"]);
    assert_eq!(s["pending"]["archive_pdf_too_large"], 1, "{}", s["pending"]);
    assert_eq!(h.apply_n(10), 1, "{}", h.err.text());
    assert!(h.stores().is_empty());
    let r = h.latest("mail-apply");
    let n = &r["not_imported"]["archive_pdfs_too_large"];
    assert_eq!(n["count"], 1, "{n}");
    assert_eq!(n["entries"][0]["size"], i3cm_import::config::ARCHIVE_PDF_LIMIT + 1);
    let ph = n["entries"][0]["path_hash"].as_str().unwrap();
    assert!(
        h.err
            .text()
            .contains(&format!("WARN not_imported path={ph} code=skipped.archive_pdf_too_large")),
        "{}",
        h.err.text()
    );
    assert_eq!(r["not_imported"]["mails_too_large"]["count"], 0);
}

#[test]
fn archive_backfill_and_kernel_too_old() {
    let h = MH::new();
    h.with_archive();
    // the kernel is too old: the mails are imported, the archive step does not start
    h.mock.fake.borrow_mut().version = "0.11.0".into();
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.archive(&pa, &pdf_bytes("a"));
    let b = eml("b");
    let pb = h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &b, None);
    h.archive(&pb, &pdf_bytes("b"));
    // known before the step starts: a warning and the code in the report, exit code unchanged
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    assert!(h.err.text().contains("WARN archive_stopped code=mail.kernel_too_old"));
    let res = &h.latest("mail-apply")["results"];
    assert_eq!(res["created"], 2);
    assert_eq!(res["archive"]["stopped"], "mail.kernel_too_old");
    assert!(h.stores().is_empty());
    // after the kernel update: --archive-only carries them over, bounded by --max-mails
    h.mock.fake.borrow_mut().version = "0.11.1".into();
    // one mail got its archive PDF by other means meanwhile: it is not replaced
    let ma = h.entry(&a, MB_A).object_id.unwrap();
    h.mock.fake.borrow_mut().objects.get_mut(&ma).unwrap()["parts"][0]["attributes"]["archivePdfAt"] = json!("2026-01-30T00:00:00Z");
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    let only = |n: u64| ApplyOpts {
        archive_only: true,
        max_mails: Some(n),
        ..Default::default()
    };
    assert_eq!(h.apply(only(5)), 0, "{}", h.err.text());
    let res = &h.latest("mail-apply")["results"];
    assert_eq!(res["archive"]["stored"], 1, "{res}");
    assert_eq!(res["archive"]["existing"], 1);
    assert_eq!(res["uploaded"], 0);
    assert_eq!(h.stores().len(), 1);
    assert_eq!(h.mock.created_mails().len(), 2);
    // without the step configured --archive-only is a configuration error
    h.write(&h.yaml(MAP, ""));
    assert_eq!(h.apply(only(5)), 2);
    assert!(h.err.text().contains("source.archive_pdf"));
}

#[test]
fn archive_not_archiver_stops_only_the_step() {
    let h = MH::new();
    h.with_archive();
    for i in 1..=3 {
        let m = eml(&format!("m{i}"));
        let p = h.mail(&h.cur, &format!("alice/INBOX/2026-01-0{i}_m"), &m, None);
        h.archive(&p, &pdf_bytes(&format!("m{i}")));
    }
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        vec![Action::Respond(err(403, "mail.not_archiver"))],
    ));
    assert_eq!(approved_run(&h, 10), 1, "the stopped archive step ends the run with 1");
    let res = &h.latest("mail-apply")["results"];
    assert_eq!(res["created"], 3);
    assert_eq!(res["archive"]["stopped"], "mail.not_archiver");
    assert_eq!(h.stores().len(), 1);
}

// ---------------------------------------------------------------- review fixes

#[test]
fn unreadable_metadata_is_a_skip_absent_metadata_is_counted() {
    let h = MH::new();
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    std::fs::write(pa.parent().unwrap().join("metadata.json"), b"{ not json").unwrap();
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &eml("b"), None);
    h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &eml("c"), Some(&meta(&["seen"])));
    assert_eq!(h.simulate(), 0);
    let r = h.latest("mail-simulate");
    assert_eq!(r["counts"]["skipped"]["metadata_unreadable"], 1);
    assert_eq!(r["metadata_absent"], 1);
    assert_eq!(r["counts"]["new"], 2);
    h.approve();
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("apply.skips"));
    assert_eq!(
        h.apply(ApplyOpts {
            accept_skips: true,
            max_mails: Some(5),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    assert_eq!(h.imports().len(), 2);
}

#[test]
fn a_new_account_under_a_wildcard_needs_a_new_approval() {
    let h = MH::new();
    h.mail(&h.cur, "bob/INBOX/2026-01-01_a", &eml("a"), None);
    h.approve();
    assert_eq!(h.simulate(), 0);
    // a new folder under */bob/*, mapped by the wildcard line, after the approval
    h.mail(&h.cur, "bob/Archive/2026-01-02_b", &eml("b"), None);
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("mail.mapping_changed"));
    // a new folder no line maps does not change the approval
    let h = MH::new();
    h.mail(&h.cur, "bob/INBOX/2026-01-01_a", &eml("a"), None);
    h.approve();
    assert_eq!(h.simulate(), 0);
    h.mail(&h.cur, "zed/INBOX/2026-01-02_b", &eml("b"), None);
    assert_eq!(h.apply_n(5), 0, "{}", h.err.text());
}

#[test]
fn first_run_bound_counts_only_created_mails() {
    let h = MH::new();
    let a = eml("a");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.mock.add_mail("00000000-0000-4000-9000-0000000000f1", ROOM_A, Some(&fake_mail_key(&a)));
    assert_eq!(approved_run(&h, 5), 0, "{}", h.err.text());
    assert_eq!(h.entry(&a, MB_A).import_result.as_deref(), Some("existing"));
    h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &eml("b"), None);
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(ApplyOpts::default()), 2);
    assert!(h.err.text().contains("apply.first_run_unbounded"));
}

#[test]
fn archive_not_waiting_without_archive_is_rejected() {
    let h = MH::new();
    h.with_archive();
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, None);
    h.archive(&pa, &pdf_bytes("a"));
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        vec![Action::Respond(err(409, "mail.not_waiting"))],
    ));
    assert_eq!(approved_run(&h, 5), 1, "{}", h.err.text());
    let res = &h.latest("mail-apply")["results"]["archive"];
    assert_eq!(res["rejected"], json!({"mail.not_waiting": 1}), "{res}");
    assert_eq!(res["existing"], 0);
    // tried again on request
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(
        h.apply(ApplyOpts {
            archive_only: true,
            retry_rejected: true,
            max_mails: Some(5),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    assert_eq!(h.latest("mail-apply")["results"]["archive"]["stored"], 1);
}

#[test]
fn drift_counts_duplicates_with_upload_all() {
    let h = MH::new();
    let mut paths = Vec::new();
    for i in 0..4 {
        let v1 = eml_variant(&format!("m{i}"), "1");
        let v2 = eml_variant(&format!("m{i}"), "2");
        paths.push(h.mail(&h.cur, &format!("alice/INBOX/2026-01-0{}_a", i + 1), &v1, None));
        paths.push(h.mail(&h.old, &format!("alice/INBOX/2026-01-0{}_a", i + 1), &v2, None));
    }
    let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    let keys = h.keys(&refs);
    h.approve();
    assert_eq!(h.simulate_keys(&keys, None), 0);
    let chunk = || ApplyOpts {
        keys: Some(keys.clone()),
        upload_all: true,
        max_mails: Some(3),
        ..Default::default()
    };
    assert_eq!(h.apply(chunk()), 0, "{}", h.err.text());
    assert_eq!(h.apply(chunk()), 0, "{}", h.err.text());
    assert_eq!(h.apply(chunk()), 0, "{}", h.err.text());
    assert_eq!(h.uploads_started().len(), 8);
}

#[test]
fn files_changed_just_now_are_not_cached() {
    let mut h = MH::new();
    h.clock = Rc::new(MockClock::new(chrono::Utc::now()));
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), None);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.advance(1);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["hashing"], json!({"read": 1, "cached": 0}));
}

#[test]
fn yaml_metadata_with_nested_flags() {
    let h = MH::new();
    h.write(&h.yaml(MAP, "").replace(
        "  received_at_pointers: [/received]\n",
        "  received_at_pointers: [/received]\n  metadata: metadata.yaml\n  flags_pointer: /blocks/mail_headers/maildir_flags\n",
    ));
    let yaml = "blocks:\n  mail_headers:\n    maildir_flags:\n      raw: RS\n      draft: false\n      seen: true\n      replied: true\n      flagged: false\n      trashed: false\n      passed: false\n";
    let a = eml("a");
    let pa = h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a, Some(&json!({"no": "flags here"})));
    std::fs::write(pa.parent().unwrap().join("metadata.yaml"), yaml).unwrap();
    // parses, but nothing at the pointer: counted
    let pb = h.mail(&h.cur, "alice/INBOX/2026-01-02_b", &eml("b"), None);
    std::fs::write(pb.parent().unwrap().join("metadata.yaml"), "blocks:\n  other: 1\n").unwrap();
    // does not parse: skipped
    let pc = h.mail(&h.cur, "alice/INBOX/2026-01-03_c", &eml("c"), None);
    std::fs::write(pc.parent().unwrap().join("metadata.yaml"), "blocks: [unclosed\n").unwrap();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    assert_eq!(r["flags"]["absent"], 1, "{}", r["flags"]);
    assert_eq!(r["flags"]["set"]["\\Seen"], 1);
    assert_eq!(r["flags"]["dropped"]["raw"], 1);
    assert_eq!(r["counts"]["skipped"]["metadata_unreadable"], 1);
    h.approve();
    assert_eq!(h.simulate(), 0);
    assert_eq!(
        h.apply(ApplyOpts {
            accept_skips: true,
            max_mails: Some(5),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    assert!(imports.iter().any(|b| b["flags"] == json!(["\\Seen", "\\Answered"])), "{imports:?}");
}

#[test]
fn only_walks_one_account() {
    let h = MH::new();
    let a1 = eml("a1");
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &a1, Some(&meta(&["seen"])));
    h.mail(&h.old, "alice/OUTBOX/2026-01-02_b", &eml("a2"), None);
    h.mail(&h.cur, "bob/INBOX/2026-01-01_x", &eml("b1"), None);
    h.mail(&h.old, "bob/Archive/2026-01-02_y", &eml("b2"), None);
    let only = |n: u64| ApplyOpts {
        only: Some("alice".into()),
        max_mails: Some(n),
        ..Default::default()
    };
    h.approve_only("alice");
    i3cm_import::mirror::record_touched();
    assert_eq!(h.simulate_only("alice"), 0, "{}", h.err.text());
    let touched = i3cm_import::mirror::take_touched();
    assert!(!touched.is_empty());
    assert!(touched.iter().all(|p| !p.to_string_lossy().contains("/bob")), "bob was looked at");
    let r = h.latest("mail-simulate");
    assert_eq!(r["counts"]["seen"], 2);
    assert_eq!(r["only"]["other_accounts"], "not walked");
    assert!(!serde_json::to_string(&r).unwrap().contains("alice"), "the count report names no account");
    let t = h.latest("mail-mapping");
    assert_eq!(t["only"], "alice");
    assert_eq!(t["rows"].as_array().unwrap().len(), 2);
    assert!(!h.err.text().contains("config.map_unused"));
    // apply --only with that report: bob is not walked either
    i3cm_import::mirror::record_touched();
    assert_eq!(h.apply(only(5)), 0, "{}", h.err.text());
    let touched = i3cm_import::mirror::take_touched();
    assert!(touched.iter().all(|p| !p.to_string_lossy().contains("/bob")));
    assert_eq!(h.imports().len(), 2);
    assert!(h.imports().iter().all(|b| b["mailbox"] == MB_A));
    // an apply without --only does not take the --only report (and the approval is for alice only)
    h.advance(60);
    assert_eq!(h.apply_n(5), 2);
    assert!(h.err.text().contains("mail.mapping_changed"));
    // an apply for another account does not take alice's report
    h.approve_only("bob");
    assert_eq!(
        h.apply(ApplyOpts {
            only: Some("bob".into()),
            max_mails: Some(5),
            ..Default::default()
        }),
        2
    );
    assert!(h.err.text().contains("apply.no_report"), "{}", h.err.text());
    // with its own report it runs, and alice's entries do not count as drift for bob
    assert_eq!(
        h.run(Command::Simulate(SimulateOpts {
            only: Some("bob".into()),
            ..Default::default()
        })),
        0
    );
    assert_eq!(
        h.apply(ApplyOpts {
            only: Some("bob".into()),
            max_mails: Some(5),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    assert_eq!(h.mock.created_mails().len(), 4);
}

#[test]
fn full_report_does_not_serve_an_only_apply() {
    let h = MH::new();
    h.mail(&h.cur, "alice/INBOX/2026-01-01_a", &eml("a"), None);
    h.approve_only("alice");
    assert_eq!(h.simulate(), 0);
    assert_eq!(
        h.apply(ApplyOpts {
            only: Some("alice".into()),
            max_mails: Some(5),
            ..Default::default()
        }),
        2
    );
    let e = h.err.text();
    assert!(e.contains("apply.no_report") && e.contains("--only"), "{e}");
}
