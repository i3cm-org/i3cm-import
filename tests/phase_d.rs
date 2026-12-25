//! Acceptance cases of the text step for mail attachments (`mail texts`), against the fake kernel.
//! No network, no root, no real data: every mail, attachment and text here is invented.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use chrono::TimeZone;
use common::{Buf, SALT, SERVER, TOKEN, err, sha, tree_sum};
use i3cm_import::common::Env;
use i3cm_import::log::{Log, MockClock};
use i3cm_import::mail::{ApplyOpts, Command, SimulateOpts, TextsOpts, run};
use i3cm_import::state::{Owner, State};
use i3cm_import::transport::Transport;
use i3cm_import::transport::mock::{Action, Logged, Mock, Rule, fake_mail_key, json_response};
use serde_json::{Value, json};

const TENANT: &str = "example-mail";
const MB_A: &str = "00000000-0000-4000-8000-0000000000a1";
const ROOM_A: &str = "00000000-0000-4000-8000-0000000000a2";
const MB_B: &str = "00000000-0000-4000-8000-0000000000b1";
const ROOM_B: &str = "00000000-0000-4000-8000-0000000000b2";

const MAP: &str = r#"  - { source: "*/alice/*", mailbox: 00000000-0000-4000-8000-0000000000a1 }
  - { source: "*/bob/*", mailbox: 00000000-0000-4000-8000-0000000000b1 }
"#;

const TEXTS: &str = r#"texts:
  attachments:
    dir: attachments
    response_suffix: ".md"
    md_pointer: /document/md_content
    status_pointer: /status
    ok_status: success
    errors_pointer: /errors
    tool: example-converter
    tool_version: "1.0"
    ignore_suffixes: ["-import.md", ".error.md"]
"#;

fn eml(tag: &str) -> Vec<u8> {
    format!(
        "From: alice@mail.example\r\nTo: bob@mail.example\r\nSubject: test {tag}\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\nMessage-ID: <{tag}@mail.example>\r\n\r\nBody {tag}\r\n"
    )
    .into_bytes()
}

/// Bytes of an invented attachment.
fn att(tag: &str) -> Vec<u8> {
    format!("synthetic attachment {tag}\n").into_bytes()
}

/// A response file in the form of the configuration above.
fn response(md: &str, status: &str, errors: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "document": {"filename": "x", "md_content": md, "json_content": {}, "html_content": "", "text_content": md},
        "status": status, "errors": errors, "processing_time": 1.5, "timings": {}, "confidence": {}
    }))
    .unwrap()
}

fn ok_response(md: &str) -> Vec<u8> {
    response(md, "success", json!([]))
}

struct DH {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    cur: PathBuf,
    state_dir: PathBuf,
    report_dir: PathBuf,
    cfg: PathBuf,
    token: PathBuf,
    mock: Rc<Mock>,
    clock: Rc<MockClock>,
    out: Buf,
    err: Buf,
}

impl DH {
    fn new() -> DH {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let cur = root.join("mirror");
        std::fs::create_dir_all(&cur).unwrap();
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
        let h = DH {
            state_dir: root.join("out/state"),
            report_dir: root.join("out/reports"),
            cfg: root.join("mail.yaml"),
            _tmp: tmp,
            root,
            cur,
            token,
            mock,
            clock: Rc::new(MockClock::new(chrono::Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap())),
            out: Buf::default(),
            err: Buf::default(),
        };
        h.write(&h.yaml("", TEXTS));
        h
    }

    fn yaml(&self, target_extra: &str, extra: &str) -> String {
        format!(
            r#"version: 1
kind: mail
target:
  server: {SERVER}
  tenant: {TENANT}
  token_file: {token}
{target_extra}source:
  form: mirror
  mirrors:
    - {{ name: current, dir: {cur} }}
map:
{MAP}approval: {{ by: "", date: "", map_sha256: "" }}
state_dir: {state}
report_dir: {reports}
limits:
  report_max_age_h: 12
{extra}"#,
            token = self.token.display(),
            cur = self.cur.display(),
            state = self.state_dir.display(),
            reports = self.report_dir.display(),
        )
    }

    fn write(&self, yaml: &str) {
        std::fs::write(&self.cfg, yaml).unwrap();
    }

    fn approve(&self) {
        let sha = i3cm_import::mail::map_sha256(&self.env(), &self.cfg, None).unwrap();
        let t = std::fs::read_to_string(&self.cfg).unwrap();
        let start = t.find("approval:").unwrap();
        let end = start + t[start..].find('\n').unwrap();
        let line = format!(r#"approval: {{ by: "owner", date: "2026-01-30", map_sha256: "{sha}" }}"#);
        self.write(&format!("{}{}{}", &t[..start], line, &t[end..]));
    }

    /// A mail directory with its original; returns the directory.
    fn mail(&self, rel: &str, data: &[u8]) -> PathBuf {
        let d = self.cur.join(rel);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("original.eml"), data).unwrap();
        d
    }

    /// A file in the attachment directory of a mail directory.
    fn file(&self, mail_dir: &Path, name: &str, data: &[u8]) {
        let d = mail_dir.join("attachments");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(name), data).unwrap();
    }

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
            rehash: false,
        }
    }

    fn run(&self, cmd: Command) -> i32 {
        run(&self.env(), &cmd, &self.cfg)
    }

    /// Imports the mails of the mirror through this tool (simulate, approve, apply).
    fn import_mails(&self) {
        self.approve();
        assert_eq!(self.run(Command::Simulate(SimulateOpts::default())), 0, "{}", self.err.text());
        assert_eq!(
            self.run(Command::Apply(ApplyOpts {
                max_mails: Some(50),
                ..Default::default()
            })),
            0,
            "{}",
            self.err.text()
        );
    }

    fn simulate(&self, o: TextsOpts) -> i32 {
        self.run(Command::TextsSimulate(o))
    }

    fn apply(&self, o: TextsOpts) -> i32 {
        self.run(Command::TextsApply(o))
    }

    fn latest(&self, prefix: &str) -> Value {
        i3cm_import::report::latest(&self.report_dir, prefix).expect("report")
    }

    fn renders(&self) -> Vec<Logged> {
        self.mock
            .requests()
            .into_iter()
            .filter(|l| l.is("POST", "/v1/modules/dms/ops/render"))
            .collect()
    }

    fn no_writes(&self) -> bool {
        self.mock.requests().iter().all(|l| {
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

    /// The id of the mail this tool imported from these bytes into mailbox A.
    fn imported_mail(&self, data: &[u8]) -> String {
        self.state()
            .get(&format!("{}|{MB_A}", sha(data)))
            .unwrap()
            .and_then(|e| e.object_id)
            .expect("imported mail")
    }
}

/// One mail of alice imported by this tool, with attachments of every kind, and one mail of bob
/// imported by another importer (found through the key table).
struct Scene {
    h: DH,
    keys: PathBuf,
    md_a: String,
    md_h: String,
}

fn scene() -> Scene {
    let h = DH::new();
    let m1 = eml("one");
    let d1 = h.mail("alice/INBOX/2026-01-01_one", &m1);
    h.import_mails();
    let mail1 = h.imported_mail(&m1);
    let md_a = "# Offer\n\nThe offer text.".to_string();
    // a.pdf: usable response, document without text → written
    h.file(&d1, "a.pdf", &att("a"));
    h.file(&d1, "a.pdf.md", &ok_response(&md_a));
    h.file(&d1, "a.pdf-import.md", b"derived, ignored");
    // b.jpg: usable response, but no stage for images by default
    h.file(&d1, "b.jpg", &att("b"));
    h.file(&d1, "b.jpg.md", &ok_response("A photo text"));
    // c.docx: the converter failed
    h.file(&d1, "c.docx", &att("c"));
    h.file(&d1, "c.docx.md", &response("", "failure", json!(["conversion failed"])));
    // d.pdf: no response at all
    h.file(&d1, "d.pdf", &att("d"));
    h.file(&d1, "d.pdf.error.md", b"error note, ignored");
    // e.pdf: the document has a text already
    h.file(&d1, "e.pdf", &att("e"));
    h.file(&d1, "e.pdf.md", &ok_response("never sent"));
    // f.pdf: only local (the same name as a target document does not matter)
    h.file(&d1, "f.pdf", &att("f"));
    h.file(&d1, "f.pdf.md", &ok_response("never sent either"));
    // s.pdf: a response that is not JSON
    h.file(&d1, "s.pdf", &att("s"));
    h.file(&d1, "s.pdf.md", b"# not json");
    let pdf = "application/pdf";
    let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000001", ROOM_A, &sha(&att("a")), pdf, false);
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000002", ROOM_A, &sha(&att("b")), "image/jpeg", false);
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000003", ROOM_A, &sha(&att("c")), docx, false);
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000004", ROOM_A, &sha(&att("d")), pdf, false);
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000005", ROOM_A, &sha(&att("e")), pdf, true);
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000006", ROOM_A, &sha(&att("s")), pdf, false);
    // only in the target, named like a local file
    h.mock
        .add_attachment(&mail1, "00000000-0000-4000-a000-000000000007", ROOM_A, &sha(&att("other f")), pdf, false);

    // bob's mail, imported by another importer
    let m2 = eml("two");
    let d2 = h.mail("bob/INBOX/2026-01-02_two", &m2);
    let mail2 = "00000000-0000-4000-9000-0000000000e2";
    h.mock.add_mail(mail2, ROOM_B, Some(&fake_mail_key(&m2)));
    let md_h = "Invoice 42\n\nTotal: 10".to_string();
    h.file(&d2, "h.pdf", &att("h"));
    h.file(&d2, "h.pdf.md", &ok_response(&md_h));
    h.mock
        .add_attachment(mail2, "00000000-0000-4000-a000-000000000008", ROOM_B, &sha(&att("h")), pdf, false);
    let keys = h.keys(&[&d2.join("original.eml")]);
    // the new folder of bob changes map_sha256
    h.approve();
    h.mock.clear_log();
    Scene { h, keys, md_a, md_h }
}

fn with_keys(keys: &Path) -> TextsOpts {
    TextsOpts {
        keys: Some(keys.to_path_buf()),
        ..Default::default()
    }
}

#[test]
fn simulate_pairs_by_hash_and_counts() {
    let s = scene();
    let h = &s.h;
    let before = tree_sum(&h.cur);
    assert_eq!(h.simulate(with_keys(&s.keys)), 0, "{}", h.err.text());
    assert!(h.no_writes(), "simulate wrote to the target");
    assert_eq!(tree_sum(&h.cur), before, "the source changed");
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["errors"], json!([]));
    assert_eq!(r["render_form"], "dms-0.4");
    assert_eq!(r["mails"]["matched_state"], 1);
    assert_eq!(r["mails"]["matched_key"], 1);
    assert_eq!(r["mails"]["unmatched"], 0);
    let a = &r["attachments"];
    assert_eq!(a["local"], 8);
    assert_eq!(a["checked"], 8);
    assert_eq!(a["with_response"], 7);
    assert_eq!(a["no_response"], 1);
    assert_eq!(a["usable"], 5);
    assert_eq!(a["usable_plain"], 0, "plain Markdown only when switched on");
    assert_eq!(a["unusable"], json!({"not_json": 1, "status": 1}));
    assert_eq!(a["ignored"], json!({"-import.md": 1, ".error.md": 1}));
    assert_eq!(r["target_attachments"]["read"], 8);
    assert_eq!(r["pairing"], json!({"paired": 7, "unpaired_local": 1, "unpaired_target": 1}));
    let t = &r["texts"];
    assert_eq!(t["already_text"], 1);
    assert_eq!(t["no_text"], json!({"no_response": 1, "not_json": 1, "status": 1}));
    assert_eq!(t["stage_unsupported"], 1);
    assert_eq!(t["would_write"], 2);
    assert_eq!(t["would_write_plain"], 0);
    assert_eq!(t["bytes_md"], (s.md_a.len() + s.md_h.len()) as u64);
    assert_eq!(r["by_extension"]["pdf"]["local"], 6);
    assert_eq!(r["by_extension"]["pdf"]["would_write"], 2);
    assert_eq!(r["by_extension"]["jpg"]["paired"], 1);
    // no file names, folder or account names in the report
    let text = serde_json::to_string(&r).unwrap() + &h.err.text();
    for leak in ["a.pdf", "h.pdf", "INBOX", "alice", "bob", "Offer"] {
        assert!(!text.contains(leak), "{leak} in report or log");
    }
    // without the key table bob's mail is not found
    assert_eq!(h.simulate(TextsOpts::default()), 0);
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["mails"]["unmatched"], 1);
    assert_eq!(r["attachments"]["of_unmatched_mails"], 1);
    assert_eq!(r["texts"]["would_write"], 1);
}

#[test]
fn apply_writes_only_missing_texts_and_resumes() {
    let s = scene();
    let h = &s.h;
    // no simulate report yet
    assert_eq!(h.apply(with_keys(&s.keys)), 2);
    assert!(h.err.text().contains("apply.no_report"));
    assert_eq!(h.simulate(with_keys(&s.keys)), 0);
    // the first run needs a bound
    assert_eq!(h.apply(with_keys(&s.keys)), 2);
    assert!(h.err.text().contains("apply.first_run_unbounded"));
    assert!(h.renders().is_empty());
    let one = TextsOpts {
        max_docs: Some(1),
        ..with_keys(&s.keys)
    };
    assert_eq!(h.apply(one), 0, "{}", h.err.text());
    let rs = h.renders();
    assert_eq!(rs.len(), 1);
    let b = rs[0].json();
    assert_eq!(b["id"], "00000000-0000-4000-a000-000000000001");
    assert_eq!(b["stage"], "docling");
    assert_eq!(b["outcome"], "ok");
    assert_eq!(b["tool"], "example-converter");
    assert_eq!(b["toolVersion"], "1.0");
    assert_eq!(b["md"], s.md_a.as_str());
    assert!(b["mdplain"].is_string() && b.get("contentHash").is_none());
    assert_eq!(b["chars"], s.md_a.chars().count());
    let r = h.latest("mail-texts-apply");
    assert_eq!(r["results"]["ok"], 1);
    assert_eq!(r["results"]["stopped"], "max_docs");
    // the next run continues without a bound
    assert_eq!(h.apply(with_keys(&s.keys)), 0, "{}", h.err.text());
    let rs = h.renders();
    assert_eq!(rs.len(), 2);
    assert_eq!(rs[1].json()["id"], "00000000-0000-4000-a000-000000000008");
    assert_eq!(rs[1].json()["md"], s.md_h.as_str());
    let r = h.latest("mail-texts-apply");
    assert_eq!(r["results"]["ok"], 1);
    assert_eq!(r["texts"]["already_text"], 2, "the first text is now in the target");
    // a third run sends nothing
    assert_eq!(h.apply(with_keys(&s.keys)), 0);
    assert_eq!(h.renders().len(), 2);
    let r = h.latest("mail-texts-apply");
    assert_eq!(r["texts"]["would_write"], 0);
    assert_eq!(r["texts"]["already_text"], 3);
    // the state knows both
    let st = h.state();
    let e = st
        .get(&format!("text|{}|00000000-0000-4000-a000-000000000001", sha(&att("a"))))
        .unwrap()
        .unwrap();
    assert_eq!(e.text_result.as_deref(), Some("ok"));
    assert!(e.done_at.is_none());
    // the mail import is not disturbed: its drift and first-run rules ignore text entries
    assert_eq!(st.imported_with_suffix(&format!("|{MB_A}")).unwrap(), 1);
}

#[test]
fn apply_needs_approval_and_texts_config() {
    let s = scene();
    let h = &s.h;
    let t = std::fs::read_to_string(&h.cfg).unwrap();
    let start = t.find("approval:").unwrap();
    let end = start + t[start..].find('\n').unwrap();
    h.write(&format!("{}approval: {{ by: \"\", date: \"\", map_sha256: \"\" }}{}", &t[..start], &t[end..]));
    assert_eq!(h.apply(with_keys(&s.keys)), 2);
    assert!(h.err.text().contains("mail.mapping_not_approved"));
    h.write(&h.yaml("", ""));
    assert_eq!(h.simulate(TextsOpts::default()), 2);
    assert!(h.err.text().contains("config.invalid"));
    assert!(h.mock.requests().is_empty(), "nothing sent before the local checks pass");
}

#[test]
fn dms_05_contract_and_configured_image_stage() {
    let h = DH::new();
    h.mock.tickets(Some("0.5.0"));
    h.mock.fake.borrow_mut().render_v05 = true;
    // stages: images go to the OCR family by configuration
    let texts = format!("{TEXTS}    stages: {{ image/jpeg: ocr }}\n");
    h.write(&h.yaml("", &texts));
    let m = eml("t");
    let d = h.mail("bob/INBOX/2026-01-03_t", &m);
    let mail = "00000000-0000-4000-9000-0000000000e3";
    h.mock.add_mail(mail, ROOM_B, Some(&fake_mail_key(&m)));
    h.file(&d, "p.pdf", &att("p"));
    h.file(&d, "p.pdf.md", &ok_response("Paper"));
    h.file(&d, "q.jpg", &att("q"));
    h.file(&d, "q.jpg.md", &ok_response("Picture"));
    h.mock
        .add_attachment(mail, "00000000-0000-4000-a000-000000000011", ROOM_B, &sha(&att("p")), "application/pdf", false);
    h.mock
        .add_attachment(mail, "00000000-0000-4000-a000-000000000012", ROOM_B, &sha(&att("q")), "image/jpeg; x=y", false);
    let keys = h.keys(&[&d.join("original.eml")]);
    h.approve();
    // on the ticket path no ticket parameter is needed: nothing is uploaded
    assert_eq!(h.simulate(with_keys(&keys)), 0, "{}", h.err.text());
    assert_eq!(h.latest("mail-texts-simulate")["render_form"], "dms-0.5");
    assert_eq!(
        h.apply(TextsOpts {
            max_docs: Some(5),
            ..with_keys(&keys)
        }),
        0,
        "{}",
        h.err.text()
    );
    let rs = h.renders();
    assert_eq!(rs.len(), 2);
    for r in &rs {
        let b = r.json();
        assert!(b.get("mdplain").is_none(), "{b}");
        assert!(b["contentHash"].as_str().unwrap().starts_with("sha256:"));
    }
    assert_eq!(rs[1].json()["stage"], "ocr");
    assert_eq!(h.latest("mail-texts-apply")["results"]["ok"], 2);
    assert_eq!(h.mock.count("POST", "/v1/uploads"), 0);
}

#[test]
fn unknown_dms_version_is_not_guessed() {
    let h = DH::new();
    h.mock.tickets(Some("0.8.0"));
    h.mail("bob/INBOX/2026-01-03_t", &eml("t"));
    assert_eq!(h.simulate(TextsOpts::default()), 2);
    assert!(h.err.text().contains("texts.render_contract_unknown"));
    let h = DH::new();
    h.mock.tickets(None);
    assert_eq!(h.simulate(TextsOpts::default()), 2);
    assert!(h.err.text().contains("texts.render_contract_unknown"));
}

#[test]
fn rejected_texts_retry_only_on_request_and_present_is_kept() {
    let s = scene();
    let h = &s.h;
    assert_eq!(h.simulate(with_keys(&s.keys)), 0);
    // the first text is rejected, the second already present when sent
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![Action::Respond(err(422, "dms.stage_mismatch")), Action::Respond(err(409, "dms.md_present"))],
    ));
    let o = TextsOpts {
        max_docs: Some(10),
        ..with_keys(&s.keys)
    };
    assert_eq!(h.apply(o.clone()), 1, "{}", h.err.text());
    let r = h.latest("mail-texts-apply");
    assert_eq!(r["results"]["rejected"], json!({"dms.stage_mismatch": 1}));
    assert_eq!(r["results"]["present"], 1);
    assert_eq!(h.renders().len(), 2);
    // without --retry-rejected nothing is sent again
    assert_eq!(h.apply(o.clone()), 0);
    assert_eq!(h.renders().len(), 2);
    let r = h.latest("mail-texts-apply");
    assert_eq!(r["texts"]["rejected_before"], 1);
    assert_eq!(r["texts"]["known"], 1);
    // with it the rejected one is sent again
    assert_eq!(h.apply(TextsOpts { retry_rejected: true, ..o }), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 3);
    assert_eq!(h.latest("mail-texts-apply")["results"]["ok"], 1);
}

#[test]
fn only_one_account_and_hash_cache_for_attachments() {
    let s = scene();
    let h = &s.h;
    assert_eq!(
        h.simulate(TextsOpts {
            only: Some("bob".into()),
            ..with_keys(&s.keys)
        }),
        0,
        "{}",
        h.err.text()
    );
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["mails"]["walked"], 1);
    assert_eq!(r["texts"]["would_write"], 1);
    assert!(r["only"].is_object());
    assert_eq!(r["hashing"]["attachments"]["read"], 1);
    // an apply without --only does not take that report
    assert_eq!(
        h.apply(TextsOpts {
            max_docs: Some(5),
            ..with_keys(&s.keys)
        }),
        2
    );
    assert!(h.err.text().contains("apply.no_report"));
    // the second walk takes the hashes from the cache
    assert_eq!(
        h.simulate(TextsOpts {
            only: Some("bob".into()),
            ..with_keys(&s.keys)
        }),
        0
    );
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["hashing"]["attachments"]["cached"], 1);
    assert_eq!(r["hashing"]["attachments"]["read"], 0);
}

#[test]
fn three_denials_in_a_row_stop_the_run() {
    let h = DH::new();
    let m = eml("t");
    let d = h.mail("bob/INBOX/2026-01-03_t", &m);
    let mail = "00000000-0000-4000-9000-0000000000e4";
    h.mock.add_mail(mail, ROOM_B, Some(&fake_mail_key(&m)));
    for (i, tag) in ["x", "y", "z", "w"].iter().enumerate() {
        h.file(&d, &format!("{tag}.pdf"), &att(tag));
        h.file(&d, &format!("{tag}.pdf.md"), &ok_response(&format!("Text {tag}")));
        h.mock.add_attachment(
            mail,
            &format!("00000000-0000-4000-a000-00000000002{i}"),
            ROOM_B,
            &sha(&att(tag)),
            "application/pdf",
            false,
        );
    }
    let keys = h.keys(&[&d.join("original.eml")]);
    h.approve();
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![
            Action::Respond(err(403, "rights.denied")),
            Action::Respond(err(403, "rights.denied")),
            Action::Respond(err(403, "rights.denied")),
        ],
    ));
    // 403 with rights.denied is a rejection of the text, not a halt
    let code = h.apply(TextsOpts {
        max_docs: Some(10),
        ..with_keys(&keys)
    });
    assert_eq!(code, 3, "{}", h.err.text());
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
    assert_eq!(h.renders().len(), 3);
    assert_eq!(h.latest("mail-texts-apply")["results"]["stopped"], "apply.rejected_in_a_row");
}

#[test]
fn example_config_has_attachment_texts() {
    let example = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/mail.yaml")).unwrap();
    let cfg = i3cm_import::config::parse_mail(&example, Path::new("/home/someone")).expect("example parses");
    let t = cfg.texts.expect("texts.attachments in the example");
    assert_eq!(t.stage_for("application/pdf"), Some("docling"));
    assert_eq!(t.stage_for("image/jpeg"), None);
    // configurations without the section keep their config_sha256
    let without: String = example.split("\ntexts:").next().unwrap().to_string() + "\n";
    let a = i3cm_import::config::parse_mail(&without, Path::new("/home/someone")).unwrap();
    assert!(a.texts.is_none());
    // plain_markdown: absent and false keep config_sha256, true changes it
    let home = Path::new("/home/someone");
    let base = i3cm_import::config::parse_mail(&example, home).unwrap().sha256();
    let off = example.clone() + "    plain_markdown: false\n";
    let off = i3cm_import::config::parse_mail(&off, home).unwrap();
    assert!(!off.texts.as_ref().unwrap().plain_markdown);
    assert_eq!(off.sha256(), base);
    let on = i3cm_import::config::parse_mail(&(example.clone() + "    plain_markdown: true\n"), home).unwrap();
    assert!(on.texts.as_ref().unwrap().plain_markdown);
    assert_ne!(on.sha256(), base);
    assert!(i3cm_import::config::parse_mail(&(example + "    plain_markdown: \"yes\"\n"), home).is_err());
}

#[test]
fn too_large_responses_are_listed_warned_and_end_with_one() {
    let s = scene();
    let h = &s.h;
    let cfg = std::fs::read_to_string(&h.cfg).unwrap();
    h.write(&format!("{cfg}    max_response_bytes: 1048576\n"));
    let d1 = h.cur.join("alice/INBOX/2026-01-01_one");
    h.file(&d1, "w.pdf", &att("w"));
    h.file(&d1, "w.pdf.md", &vec![b' '; 1048577]);
    // its document in the target has no text yet
    let mail1 = h.imported_mail(&eml("one"));
    h.mock.add_attachment(
        &mail1,
        "00000000-0000-4000-a000-000000000009",
        ROOM_A,
        &sha(&att("w")),
        "application/pdf",
        false,
    );
    assert_eq!(h.simulate(with_keys(&s.keys)), 1, "{}", h.err.text());
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["attachments"]["unusable"]["too_large"], 1);
    let n = &r["not_imported"]["texts_too_large"];
    assert_eq!(n["count"], 1, "{n}");
    assert_eq!(n["limit"], 1048576);
    assert_eq!(n["entries"][0]["sha256"], sha(&att("w")).as_str());
    let ph = n["entries"][0]["mail"].as_str().unwrap().to_string();
    assert!(
        h.err.text().contains(&format!("WARN not_imported path={ph} code=skipped.text_too_large")),
        "{}",
        h.err.text()
    );
    assert_eq!(r["pending"]["text_too_large"], 1);
    // a malformed pending list stops before any request
    let list = h.root.join("pending.jsonl");
    std::fs::write(&list, b"{}\n").unwrap();
    h.mock.clear_log();
    assert_eq!(
        h.apply(TextsOpts {
            pending: Some(list),
            max_docs: Some(10),
            ..with_keys(&s.keys)
        }),
        2
    );
    assert!(h.err.text().contains("config.invalid"));
    assert!(h.mock.requests().is_empty(), "no request before the list is read");
}

#[test]
fn too_large_response_of_a_document_with_text_is_not_listed() {
    let s = scene();
    let h = &s.h;
    let cfg = std::fs::read_to_string(&h.cfg).unwrap();
    h.write(&format!("{cfg}    max_response_bytes: 1048576\n"));
    // e.pdf: its document already has a text in the target
    let d1 = h.cur.join("alice/INBOX/2026-01-01_one");
    h.file(&d1, "e.pdf.md", &vec![b' '; 1048577]);
    assert_eq!(h.simulate(with_keys(&s.keys)), 0, "{}", h.err.text());
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["not_imported"]["texts_too_large"]["count"], 0);
}

#[test]
fn plain_markdown_files_are_taken_when_switched_on() {
    let s = scene();
    let h = &s.h;
    // s.pdf.md holds plain Markdown instead of a JSON response
    let cfg = std::fs::read_to_string(&h.cfg).unwrap();
    h.write(&format!("{cfg}    plain_markdown: true\n"));
    // local only: a plain file that is not UTF-8, and a truncated JSON response
    let d1 = h.cur.join("alice/INBOX/2026-01-01_one");
    h.file(&d1, "u.pdf", &att("u"));
    h.file(&d1, "u.pdf.md", b"# Title\n\xff\xfe broken");
    h.file(&d1, "v.pdf", &att("v"));
    h.file(&d1, "v.pdf.md", b"{\"document\": {\"md_content\": \"cut");
    assert_eq!(h.simulate(with_keys(&s.keys)), 0, "{}", h.err.text());
    assert!(h.no_writes());
    let r = h.latest("mail-texts-simulate");
    let a = &r["attachments"];
    assert_eq!(a["usable"], 6);
    assert_eq!(a["usable_plain"], 1);
    assert_eq!(a["unusable"], json!({"not_json": 1, "not_utf8": 1, "status": 1}));
    let t = &r["texts"];
    assert_eq!(t["no_text"], json!({"no_response": 1, "status": 1}));
    assert_eq!(t["would_write"], 3);
    assert_eq!(t["would_write_plain"], 1);
    assert_eq!(t["bytes_md"], (s.md_a.len() + s.md_h.len() + "# not json".len()) as u64);
    assert_eq!(
        h.apply(TextsOpts {
            max_docs: Some(10),
            ..with_keys(&s.keys)
        }),
        0,
        "{}",
        h.err.text()
    );
    let rs = h.renders();
    assert_eq!(rs.len(), 3);
    let b = rs
        .iter()
        .map(|r| r.json())
        .find(|b| b["id"] == "00000000-0000-4000-a000-000000000006")
        .expect("plain text sent");
    assert_eq!(b["md"], "# not json");
    assert_eq!(b["tool"], "example-converter");
    assert_eq!(b["toolVersion"], "1.0");
    assert_eq!(h.latest("mail-texts-apply")["results"]["ok"], 3);
}

/// A mail of bob imported by another importer with `n` attachments that each have a usable text;
/// returns the key table.
fn bob_with(h: &DH, mail: &str, n: usize) -> PathBuf {
    let m = eml(mail);
    let d = h.mail(&format!("bob/INBOX/2026-01-05_{}", &mail[mail.len() - 4..]), &m);
    h.mock.add_mail(mail, ROOM_B, Some(&fake_mail_key(&m)));
    for i in 0..n {
        let tag = format!("{mail}-{i}");
        h.file(&d, &format!("f{i}.pdf"), &att(&tag));
        h.file(&d, &format!("f{i}.pdf.md"), &ok_response(&format!("Text {i}")));
        h.mock.add_attachment(
            mail,
            &format!("00000000-0000-4000-a000-{:012}", 100 + i),
            ROOM_B,
            &sha(&att(&tag)),
            "application/pdf",
            false,
        );
    }
    let keys = h.keys(&[&d.join("original.eml")]);
    h.approve();
    keys
}

#[test]
fn apply_gate_compares_key_table_and_drift() {
    let s = scene();
    let h = &s.h;
    // simulated without the key table, applied with it
    assert_eq!(h.simulate(TextsOpts::default()), 0);
    let o = TextsOpts {
        max_docs: Some(10),
        ..with_keys(&s.keys)
    };
    assert_eq!(h.apply(o.clone()), 2);
    assert!(h.err.text().contains("apply.no_report"));
    assert!(h.renders().is_empty());
    // two more texts appear after the report: more than drift_percent allows
    assert_eq!(h.simulate(with_keys(&s.keys)), 0);
    let d2 = h.cur.join("bob/INBOX/2026-01-02_two");
    for tag in ["x1", "x2"] {
        h.file(&d2, &format!("{tag}.pdf"), &att(tag));
        h.file(&d2, &format!("{tag}.pdf.md"), &ok_response("More"));
        h.mock.add_attachment(
            "00000000-0000-4000-9000-0000000000e2",
            &format!("00000000-0000-4000-a000-0000000000{tag}"),
            ROOM_B,
            &sha(&att(tag)),
            "application/pdf",
            false,
        );
    }
    assert_eq!(h.apply(o.clone()), 2);
    assert!(h.err.text().contains("apply.drift"));
    assert!(h.renders().is_empty());
    // a fresh report fits
    assert_eq!(h.simulate(with_keys(&s.keys)), 0);
    assert_eq!(h.apply(o), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 4);
}

#[test]
fn five_locked_or_open_documents_in_a_row_stop() {
    let h = DH::new();
    let keys = bob_with(&h, "00000000-0000-4000-9000-0000000000e5", 6);
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        (0..15).map(|_| Action::Respond(err(423, "lock.held"))).collect(),
    ));
    let o = TextsOpts {
        max_docs: Some(10),
        ..with_keys(&keys)
    };
    assert_eq!(h.apply(o.clone()), 3, "{}", h.err.text());
    assert!(h.err.text().contains("apply.locked_in_a_row"));
    assert_eq!(h.renders().len(), 15);
    assert_eq!(h.latest("mail-texts-apply")["results"]["locked"], 5);
    // left open five times in a row
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        (0..5).map(|_| Action::Respond(err(409, "idempotency.conflict"))).collect(),
    ));
    assert_eq!(h.apply(o), 3, "{}", h.err.text());
    assert!(h.err.text().contains("apply.open_in_a_row"));
    assert_eq!(h.latest("mail-texts-apply")["results"]["open"], json!({"idempotency.conflict": 5}));
}

/// The document gets a text from elsewhere while the request is on its way.
fn text_arrives(f: &mut i3cm_import::transport::mock::Fake, req: &i3cm_import::transport::Request) -> Option<i3cm_import::transport::Response> {
    let body: Value = serde_json::from_slice(&req.body).ok()?;
    let o = f.objects.get_mut(body["id"].as_str()?)?;
    o["texts"] = json!(["dms:md"]);
    Some(err(409, "version.changed"))
}

/// The document gets other content while the request is on its way.
fn content_changes(f: &mut i3cm_import::transport::mock::Fake, req: &i3cm_import::transport::Request) -> Option<i3cm_import::transport::Response> {
    let body: Value = serde_json::from_slice(&req.body).ok()?;
    let o = f.objects.get_mut(body["id"].as_str()?)?;
    o["parts"][0]["attributes"]["contentHash"] = json!(format!("sha256:{}", "0".repeat(64)));
    o["content"]["sha256"] = json!("0".repeat(64));
    Some(err(409, "version.changed"))
}

#[test]
fn version_changed_reads_the_document_again() {
    let h = DH::new();
    let keys = bob_with(&h, "00000000-0000-4000-9000-0000000000e6", 3);
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![
            Action::Hook(text_arrives),
            Action::Hook(content_changes),
            Action::Respond(err(409, "version.changed")),
        ],
    ));
    assert_eq!(
        h.apply(TextsOpts {
            max_docs: Some(10),
            ..with_keys(&keys)
        }),
        0,
        "{}",
        h.err.text()
    );
    let r = h.latest("mail-texts-apply");
    assert_eq!(r["results"]["present"], 1, "{r}");
    assert_eq!(r["results"]["changed"], 1);
    // unchanged after the conflict: sent once more and stored
    assert_eq!(r["results"]["ok"], 1);
    assert_eq!(h.renders().len(), 4);
    assert!(h.mock.count("GET", "/v1/objects/00000000-0000-4000-a000-") >= 3);
}

#[test]
fn an_odd_attachment_object_is_counted_not_fatal() {
    let h = DH::new();
    let mail = "00000000-0000-4000-9000-0000000000e7";
    let keys = bob_with(&h, mail, 1);
    {
        let mut f = h.mock.fake.borrow_mut();
        let odd = "00000000-0000-4000-a000-0000000000ff";
        f.objects
            .insert(odd.into(), json!({"id": odd, "room": ROOM_B, "types": [{"type": "mail:MailAttachment"}]}));
        f.ends.get_mut(&(mail.to_string(), "attachments".to_string())).unwrap().push(odd.into());
    }
    assert_eq!(h.simulate(with_keys(&keys)), 0, "{}", h.err.text());
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["errors"], json!([]));
    assert_eq!(r["target_attachments"]["malformed"], 1);
    assert_eq!(r["texts"]["would_write"], 1);
}

#[test]
fn a_second_mail_directory_of_the_same_mail_is_tried_when_the_first_gave_nothing() {
    let h = DH::new();
    let mail = "00000000-0000-4000-9000-0000000000e8";
    let a = eml("same");
    let mut b = b"X-Variant: older\r\n".to_vec();
    b.extend(eml("same"));
    // the first copy has no attachment directory, the second one has the texts
    let da = h.mail("bob/INBOX/2026-01-06_a", &a);
    let db = h.mail("bob/INBOX/2026-01-06_b", &b);
    h.mock.add_mail(mail, ROOM_B, Some(&fake_mail_key(&a)));
    h.file(&db, "p.pdf", &att("p"));
    h.file(&db, "p.pdf.md", &ok_response("Paper"));
    h.mock
        .add_attachment(mail, "00000000-0000-4000-a000-000000000031", ROOM_B, &sha(&att("p")), "application/pdf", false);
    let key = fake_mail_key(&a);
    let mut rows = String::new();
    for (p, data) in [(da.join("original.eml"), &a), (db.join("original.eml"), &b)] {
        rows.push_str(&format!("{}\t{}\t{}\t{}\t\n", p.display(), data.len(), sha(data), key));
    }
    let keys = h.root.join("keys.tsv");
    std::fs::write(&keys, rows).unwrap();
    h.approve();
    assert_eq!(h.simulate(with_keys(&keys)), 0, "{}", h.err.text());
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["mails"]["matched_key"], 2);
    assert_eq!(r["mails"]["same_target"], 0);
    assert_eq!(r["texts"]["would_write"], 1);
}

// ---------------------------------------------------------------- kernel 0.12: 123, T3, T4

fn apply_keys(h: &DH, keys: &Path) -> i32 {
    h.apply(TextsOpts {
        max_docs: Some(10),
        ..with_keys(keys)
    })
}

/// `mail texts` against kernel 0.12 with `dms` 0.5: objects name `rooms`.
fn texts_012(n: usize) -> (DH, PathBuf, String) {
    let h = DH::new();
    h.mock.tickets(Some("0.5.0"));
    h.mock.rooms();
    let m = eml("t12");
    let d = h.mail("bob/INBOX/2026-01-03_t12", &m);
    let mail = "00000000-0000-4000-9000-0000000000f1";
    h.mock.add_mail(mail, ROOM_B, Some(&fake_mail_key(&m)));
    // the mail lies in a work room as well
    h.mock.fake.borrow_mut().extra_rooms.insert(mail.into(), vec!["mail-work-archive".into()]);
    for i in 0..n {
        let tag = format!("k{i}");
        h.file(&d, &format!("{tag}.pdf"), &att(&tag));
        h.file(&d, &format!("{tag}.pdf.md"), &ok_response(&format!("Text {tag}")));
        h.mock.add_attachment(
            mail,
            &format!("00000000-0000-4000-a000-0000000003{i:02}"),
            ROOM_B,
            &sha(&att(&tag)),
            "application/pdf",
            false,
        );
    }
    let keys = h.keys(&[&d.join("original.eml")]);
    h.approve();
    (h, keys, mail.to_string())
}

#[test]
fn case_123_mail_texts_under_kernel_012() {
    // the snapshot reads rooms; not_renderable is counted, no rejection, never sent again
    let (h, keys, _) = texts_012(3);
    assert_eq!(h.simulate(with_keys(&keys)), 0, "{}", h.err.text());
    let r = h.latest("mail-texts-simulate");
    assert_eq!(r["mails"]["matched_key"], 1, "the mail is found in the room of its mailbox: {}", r["mails"]);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![Action::Respond(err(409, "dms.not_renderable")), Action::Respond(err(409, "dms.not_renderable"))],
    ));
    assert_eq!(apply_keys(&h, &keys), 0, "{}", h.err.text());
    let res = h.latest("mail-texts-apply")["results"].clone();
    assert_eq!(
        (res["not_renderable"].clone(), res["ok"].clone(), res["rejected"].clone()),
        (json!(2), json!(1), json!({}))
    );
    h.clock.advance(std::time::Duration::from_secs(60));
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.clear_log();
    assert_eq!(apply_keys(&h, &keys), 0, "{}", h.err.text());
    assert!(h.renders().is_empty(), "not_renderable is never sent again");

    // three rights.denied in a row end the run
    let (h, keys, _) = texts_012(4);
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    let denied = || Action::Respond(err(403, "rights.denied"));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![denied(), denied(), denied()]));
    assert_eq!(apply_keys(&h, &keys), 3);
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
}

#[test]
fn object_frozen_on_attachment_texts() {
    // frozen, frozen, ok, frozen: the run goes on; the open texts go again in the next run
    let (h, keys, _) = texts_012(4);
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    let frozen = || Action::Respond(err(409, "object.frozen"));
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![frozen(), frozen(), Action::Forward, frozen()],
    ));
    assert_eq!(apply_keys(&h, &keys), 0, "{}", h.err.text());
    let res = h.latest("mail-texts-apply")["results"].clone();
    assert_eq!(
        (res["frozen"].clone(), res["ok"].clone(), res["rejected"].clone()),
        (json!(3), json!(1), json!({}))
    );
    h.clock.advance(std::time::Duration::from_secs(60));
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.clear_log();
    assert_eq!(apply_keys(&h, &keys), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 3, "without --retry-rejected");
    assert_eq!(h.latest("mail-texts-apply")["results"]["ok"], 3);

    // three in a row end the run
    let (h, keys, _) = texts_012(4);
    assert_eq!(h.simulate(with_keys(&keys)), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![frozen(), frozen(), frozen()]));
    assert_eq!(apply_keys(&h, &keys), 3);
    assert!(h.err.text().contains("texts.frozen_not_derivable"));
    assert_eq!(h.renders().len(), 3);
}

/// From `dms` 0.7 on the mark also stands for a document the account cannot read.
#[test]
fn a_document_gone_is_a_rejected_text_and_goes_again_under_a_new_key() {
    let s = scene();
    let h = &s.h;
    assert_eq!(h.simulate(with_keys(&s.keys)), 0);
    let gone = Action::Respond(json_response(200, json!({"id": "x", "done": "document_gone"})));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![gone]));
    let o = TextsOpts {
        max_docs: Some(10),
        ..with_keys(&s.keys)
    };
    assert_eq!(h.apply(o.clone()), 1, "{}", h.err.text());
    assert_eq!(h.latest("mail-texts-apply")["results"]["rejected"]["texts.document_gone"], 1);
    let keys = || -> Vec<String> {
        let all = h.mock.requests();
        let sent = all.iter().filter(|r| r.path.ends_with("/ops/render"));
        sent.map(|r| r.header("idempotency-key").unwrap().to_string()).collect()
    };
    let first = keys();
    h.clock.advance(std::time::Duration::from_secs(60));
    assert_eq!(h.apply(TextsOpts { retry_rejected: true, ..o }), 0, "{}", h.err.text());
    let all = keys();
    assert_eq!(all.len(), first.len() + 1);
    assert!(!first.contains(all.last().unwrap()));
}
