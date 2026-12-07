//! Acceptance cases for mails against a kernel 0.12 (rooms, frozen imports, the archive step under
//! frozen mails), against the fake kernel. No network, no real data: every mail here is invented.

mod common;

use common::mail::*;
use common::{err, sha};
use i3cm_import::mail::{ApplyOpts, SimulateOpts};
use i3cm_import::transport::mock::{Action, Rule, json_response};
use serde_json::{Value, json};

/// A mail harness against a kernel with upload tickets and objects with `rooms`;
/// `target.ticket_param` is set to `upload`.
fn k012() -> MH {
    let h = MH::new();
    h.mock.tickets(Some("0.5.0"));
    h.mock.rooms();
    h.mock.mail_012();
    h.mock.fake.borrow_mut().ticket_param = "upload".into();
    h.write(&with_ticket_param(&h.text(), "upload"));
    h
}

fn with_ticket_param(yaml: &str, p: &str) -> String {
    yaml.replacen("  token_file:", &format!("  ticket_param: {p}\n  token_file:"), 1)
}

/// Replaces the room of an object by `rooms` with the given value.
fn set_rooms(h: &MH, id: &str, rooms: Value) {
    let mut f = h.mock.fake.borrow_mut();
    let o = f.objects.get_mut(id).expect("object");
    o.as_object_mut().unwrap().remove("room");
    o["rooms"] = rooms;
}

// ---------------------------------------------------------------- 101

#[test]
fn case_101_room_of_a_mailbox() {
    let end = |h: &MH, v: i3cm_import::transport::Response| {
        h.mock.fake.borrow_mut().ends_room.insert(MB_A.to_string(), v);
    };
    let room_end = |id: &str| json_response(200, json!([{"id": id, "displayName": "room", "types": ["base:Room"]}]));

    let h = k012();
    set_rooms(&h, MB_A, json!([ROOM_X, ROOM_A]));
    end(&h, room_end(ROOM_A));
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains(&format!("mailbox {MB_A}: room {ROOM_A}")));

    let h = k012();
    set_rooms(&h, MB_A, json!([ROOM_A]));
    end(&h, room_end(ROOM_X));
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.mailbox_not_readable"));

    let h = k012();
    set_rooms(&h, MB_A, json!([{"id": ROOM_A}]));
    end(&h, err(404, "rights.denied"));
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains(&format!("mailbox {MB_A}: room {ROOM_A}")));

    let h = k012();
    set_rooms(&h, MB_A, json!([ROOM_A, ROOM_X]));
    end(&h, err(404, "rights.denied"));
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.mailbox_not_readable"));
    assert!(h.no_writes());
}

#[test]
fn mail_reports_name_the_kernel_and_no_render_form() {
    let h = k012();
    h.mail(&h.cur, "alice/INBOX/1", &eml("r1"), None);
    h.approve();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    assert_eq!(r["kernel"]["render_form"], Value::Null);
    assert_eq!(r["kernel"]["upload_path"], "v0.12");
    let _ = (ApplyOpts::default(), SimulateOpts::default(), Rule::new("GET", "/", vec![Action::Forward]));
}

const A: &str = "00000000-0000-4000-8000-0000000000a1";

/// A map line for alice's folder `folder` into mailbox A, with extra fields (`folder: x, kind: y`).
fn line(folder: &str, extra: &str) -> String {
    let extra = if extra.is_empty() { String::new() } else { format!(", {extra}") };
    format!("  - {{ source: \"*/alice/{folder}\", mailbox: {A}{extra} }}\n")
}

/// Writes the configuration with this map and these extra top-level lines, keeping the ticket
/// parameter of the harness.
fn config(h: &MH, map: &str, extra: &str) {
    h.write(&with_ticket_param(&h.yaml(map, extra), "upload"));
}

/// A mail without `Date` and `Received`.
fn eml_nodate(tag: &str) -> Vec<u8> {
    format!("From: a@mail.example\r\nSubject: undated {tag}\r\nMessage-ID: <{tag}@mail.example>\r\n\r\nBody\r\n").into_bytes()
}

/// A mail the fake module cannot parse (no `Subject`).
fn eml_unparsable(tag: &str) -> Vec<u8> {
    format!("From: a@mail.example\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\nMessage-ID: <{tag}@mail.example>\r\n\r\nBody\r\n").into_bytes()
}

fn approved(h: &MH) {
    h.approve();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
}

// ---------------------------------------------------------------- 102

#[test]
fn case_102_bound_on_staged_bytes() {
    // a recent orphan of 1000 bytes and a bound just below orphan + the next mail
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    let m = eml("s1");
    h.mail(&h.cur, "alice/INBOX/1", &m, None);
    approved(&h);
    let max = 1000 + m.len() as u64 - 1;
    config(&h, &line("INBOX", ""), &format!("  max_staged_bytes: {max}\n  max_open_uploads: 1\n"));
    approved(&h);
    h.state().add_orphan("tk_old", "2026-01-31T09:00:00Z", "rejected", 1000).unwrap();
    h.mock.clear_log();
    assert_eq!(h.apply_n(10), 3);
    assert!(
        h.err.text().contains("apply.open_uploads") && h.err.text().contains("limits.max_staged_bytes"),
        "{}",
        h.err.text()
    );
    assert!(h.log().iter().all(|l| !l.path.starts_with("/upload/")), "stopped before the upload");

    // an orphan older than 24 hours does not count; max_open_uploads does not apply on this path
    let h = k012();
    config(&h, &line("INBOX", ""), &format!("  max_staged_bytes: {max}\n  max_open_uploads: 1\n"));
    h.mail(&h.cur, "alice/INBOX/1", &m, None);
    approved(&h);
    h.state().add_orphan("tk_older", "2026-01-30T09:00:00Z", "rejected", 1000).unwrap();
    h.state().add_orphan("tk_small", "2026-01-31T09:00:00Z", "rejected", 1).unwrap();
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(h.imports().len(), 1);

    // with no unconsumed ticket held, an upload larger than the bound goes out
    let h = k012();
    config(&h, &line("INBOX", ""), "  max_staged_bytes: 1\n");
    h.mail(&h.cur, "alice/INBOX/1", &eml("s1"), None);
    h.mail(&h.cur, "alice/INBOX/2", &eml("s2"), None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(h.imports().len(), 2, "each ticket is consumed before the next upload");

    // kernel 0.11: max_open_uploads still applies
    let h = MH::new();
    h.write(&h.yaml(&line("INBOX", ""), "  max_open_uploads: 1\n"));
    h.mail(&h.cur, "alice/INBOX/1", &eml("s1"), None);
    approved(&h);
    h.state().add_orphan("upl_9", "2026-01-31T09:00:00Z", "rejected", 1).unwrap();
    assert_eq!(h.apply_n(10), 3);
    assert!(h.err.text().contains("apply.open_uploads"));
}

// ---------------------------------------------------------------- 107 (mail)

#[test]
fn case_107_cannot_freeze_stops() {
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    let m = eml("c1");
    h.mail(&h.cur, "alice/INBOX/1", &m, None);
    h.mail(&h.cur, "alice/INBOX/2", &eml("c2"), None);
    approved(&h);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(422, "mail.cannot_freeze"))],
    ));
    assert_eq!(h.apply_n(10), 3);
    assert!(h.err.text().contains("mail.cannot_freeze"));
    assert!(h.log().last().unwrap().is("POST", "/v1/modules/mail/ops/import"), "no request after the stop");
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].3, m.len() as u64, "the ticket is counted with its size");
}

// ---------------------------------------------------------------- 108

#[test]
fn case_108_frozen_on_import() {
    let h = k012();
    config(
        &h,
        &format!("{}{}", line("INBOX", ""), line("Drafts", "kind: drafts")),
        "include: { drafts: true }\n",
    );
    let (a, b) = (eml("f1"), eml("f2"));
    h.mail(&h.cur, "alice/INBOX/1", &a, None);
    h.mail(&h.cur, "alice/Drafts/1", &b, None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let ea = h.entry(&a, MB_A);
    assert_eq!((ea.frozen, ea.waiting.as_deref()), (Some(true), None));
    let eb = h.entry(&b, MB_A);
    assert_eq!((eb.frozen, eb.waiting.as_deref()), (Some(false), Some("folder")));
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["frozen"], 1);
    assert_eq!(r["results"]["not_frozen"], json!({"folder": 1, "tnef": 0, "other": 0}));

    // kernel 0.11: no fields, no counters
    let h = MH::new();
    h.write(&h.yaml(&line("INBOX", ""), ""));
    let a = eml("f1");
    h.mail(&h.cur, "alice/INBOX/1", &a, None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(h.entry(&a, MB_A).frozen, None);
    let r = h.latest("mail-apply");
    assert!(r["results"].get("frozen").is_none() && r["results"].get("not_frozen").is_none());
}

// ---------------------------------------------------------------- 109

#[test]
fn case_109_kind_and_target_folder() {
    let bad = format!("{}{}", line("DRAFT", "folder: Entwuerfe, kind: drafts"), line("INBOX", "folder: trash"));
    let h = k012();
    config(&h, &bad, "include: { drafts: true }\n");
    h.mail(&h.cur, "alice/DRAFT/1", &eml("k1"), None);
    h.mail(&h.cur, "alice/INBOX/1", &eml("k2"), None);
    assert_eq!(h.check(), 0);
    let e = h.err.text();
    assert!(
        e.contains("config.kind_folder_mismatch") && e.contains("at=line 1, folders 1") && e.contains("at=line 2, folders 1"),
        "{e}"
    );
    assert!(!e.contains("Entwuerfe") && !e.contains("DRAFT"), "no names in the log");
    approved(&h);
    let r = h.latest("mail-simulate");
    assert_eq!(r["kind_folder_mismatch"], json!({"folders": 2, "lines": [1, 2]}));
    let table = h.latest_md("mail-mapping");
    assert_eq!(table.matches("kind does not fit the target folder").count(), 3, "two rows and the explanation");
    h.mock.clear_log();
    assert_eq!(h.apply_n(10), 2);
    assert!(h.err.text().contains("config.kind_folder_mismatch"));
    assert!(h.no_writes());

    // with folder: Drafts (and " drafts " with white space) and a normal folder, apply runs
    let good = format!("{}{}", line("DRAFT", "folder: \" drafts \", kind: drafts"), line("INBOX", "folder: Inbox"));
    let h = k012();
    config(&h, &good, "include: { drafts: true }\n");
    h.mail(&h.cur, "alice/DRAFT/1", &eml("k1"), None);
    h.mail(&h.cur, "alice/INBOX/1", &eml("k2"), None);
    approved(&h);
    assert!(!h.err.text().contains("config.kind_folder_mismatch"));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());

    // kernel 0.11: a warning only
    let h = MH::new();
    h.write(&h.yaml(&bad, "include: { drafts: true }\n"));
    h.mail(&h.cur, "alice/DRAFT/1", &eml("k1"), None);
    h.mail(&h.cur, "alice/INBOX/1", &eml("k2"), None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert!(h.err.text().contains("config.kind_folder_mismatch"));
}

// ---------------------------------------------------------------- 110

#[test]
fn case_110_no_date_outside_the_row() {
    // twelve undated mails in a row (no_date: skip) do not end the run
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    for i in 0..12 {
        h.mail(&h.cur, &format!("alice/INBOX/{i:02}"), &eml_nodate(&i.to_string()), None);
    }
    approved(&h);
    assert_eq!(h.apply_n(100), 1, "{}", h.err.text());
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["no_date"], 12);
    assert_eq!(r["results"]["stopped"], Value::Null);

    // nine unparsable, three undated between them, then one more unparsable: the row of ten ends it
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    let mut n = 0;
    let mut put = |data: Vec<u8>| {
        h.mail(&h.cur, &format!("alice/INBOX/{n:02}"), &data, None);
        n += 1;
    };
    for i in 0..5 {
        put(eml_unparsable(&format!("u{i}")));
    }
    for i in 0..3 {
        put(eml_nodate(&format!("n{i}")));
    }
    for i in 5..11 {
        put(eml_unparsable(&format!("u{i}")));
    }
    approved(&h);
    assert_eq!(h.apply_n(100), 3);
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
    assert_eq!(h.imports().len(), 13);

    // limits.max_no_date: 5 ends the run after the fifth; 0 never; the key leaves config_sha256 alone
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    for i in 0..8 {
        h.mail(&h.cur, &format!("alice/INBOX/{i:02}"), &eml_nodate(&i.to_string()), None);
    }
    approved(&h);
    let before = h.latest("mail-simulate")["config_sha256"].clone();
    config(&h, &line("INBOX", ""), "  max_no_date: 5\n");
    h.approve();
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["config_sha256"], before);
    assert_eq!(h.apply_n(100), 3);
    assert!(h.err.text().contains("apply.no_date_limit"));
    let r = h.latest("mail-apply");
    assert_eq!(r["results"]["no_date"], 5);
    assert_eq!(r["results"]["stopped"], "apply.no_date_limit");

    let h = k012();
    config(&h, &line("INBOX", ""), "  max_no_date: 0\n");
    for i in 0..8 {
        h.mail(&h.cur, &format!("alice/INBOX/{i:02}"), &eml_nodate(&i.to_string()), None);
    }
    approved(&h);
    assert_eq!(h.apply_n(100), 1);
    assert_eq!(h.latest("mail-apply")["results"]["no_date"], 8);
    assert!(
        i3cm_import::config::parse_mail(&h.text().replace("  max_no_date: 0\n", ""), &h.root)
            .unwrap()
            .limits
            .max_no_date
            == 100
    );

    // no_date: mtime with a repeat that succeeds counts only no_date_mtime
    let h = k012();
    let y = h
        .yaml(&line("INBOX", ""), "  max_no_date: 1\n")
        .replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received]\n  no_date: mtime");
    h.write(&with_ticket_param(&y, "upload"));
    for i in 0..3 {
        h.mail(&h.cur, &format!("alice/INBOX/{i:02}"), &eml_nodate(&i.to_string()), None);
    }
    approved(&h);
    assert_eq!(h.apply_n(100), 0, "{}", h.err.text());
    let r = h.latest("mail-apply");
    assert_eq!((r["results"]["no_date_mtime"].clone(), r["results"]["no_date"].clone()), (json!(3), json!(0)));
}

// ---------------------------------------------------------------- 127

#[test]
fn case_127_ticket_param_for_mails() {
    let h = k012();
    h.write(&h.yaml(&line("INBOX", ""), ""));
    h.mail(&h.cur, "alice/INBOX/1", &eml("p1"), None);
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("upload.param_unknown"));
    h.approve();
    assert_eq!(h.apply_n(10), 3);
    assert!(h.no_writes());

    // `upload` carries the ticket
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    h.mail(&h.cur, "alice/INBOX/1", &eml("p1"), None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert!(h.imports()[0]["upload"].as_str().unwrap().starts_with("tk_"));

    // `ticket`: no field `upload`
    let h = k012();
    h.mock.fake.borrow_mut().ticket_param = "ticket".into();
    h.write(&with_ticket_param(&h.yaml(&line("INBOX", ""), ""), "ticket"));
    h.mail(&h.cur, "alice/INBOX/1", &eml("p1"), None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let imp = &h.imports()[0];
    assert!(imp["ticket"].as_str().unwrap().starts_with("tk_") && imp.get("upload").is_none());
}

// ---------------------------------------------------------------- 132

#[test]
fn case_132_mail_snapshot_with_rooms() {
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    let (a, b, c) = (eml("m1"), eml("m2"), eml("m3"));
    let pa = h.mail(&h.cur, "alice/INBOX/1", &a, None);
    let pb = h.mail(&h.cur, "alice/INBOX/2", &b, None);
    let pc = h.mail(&h.cur, "alice/INBOX/3", &c, None);
    let k = |d: &[u8]| i3cm_import::transport::mock::fake_mail_key(d);
    h.mock.add_mail("00000000-0000-4000-9000-00000000e001", ROOM_A, Some(&k(&a)));
    h.mock.add_mail("00000000-0000-4000-9000-00000000e002", ROOM_X, Some(&k(&b)));
    // the mailbox's room and a work room; only other rooms
    h.mock
        .fake
        .borrow_mut()
        .extra_rooms
        .insert("00000000-0000-4000-9000-00000000e001".into(), vec!["mail-work-archive".into()]);
    let keys = h.keys(&[&pa, &pb, &pc]);
    h.approve();
    assert_eq!(h.simulate_keys(&keys, None), 0, "{}", h.err.text());
    let r = h.latest("mail-simulate");
    let st = |d: &[u8]| {
        let s = sha(d);
        r["entries"].as_array().unwrap().iter().find(|e| e["sha256"] == s.as_str()).unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(st(&a), "duplicate_mailbox");
    assert_eq!(st(&b), "new:duplicate_elsewhere");
    assert_eq!(st(&c), "new");

    // a mail with neither rooms nor room: snapshot.no_room
    h.mock.add_mail("00000000-0000-4000-9000-00000000e003", ROOM_A, Some(&k(&c)));
    {
        let mut f = h.mock.fake.borrow_mut();
        let o = f.objects.get_mut("00000000-0000-4000-9000-00000000e003").unwrap().as_object_mut().unwrap();
        o.remove("room");
    }
    assert_eq!(h.simulate_keys(&keys, None), 1);
    let errs = h.latest("mail-simulate")["errors"].clone();
    assert!(errs.as_array().unwrap().iter().any(|e| e["code"] == "snapshot.no_room"), "{errs}");
}

// ---------------------------------------------------------------- 133

#[test]
fn case_133_kind_special_cases() {
    // kind drafts without include.drafts: never checked
    let h = k012();
    config(&h, &line("DRAFT", "folder: Anything, kind: drafts"), "");
    h.mail(&h.cur, "alice/DRAFT/1", &eml("x1"), None);
    assert_eq!(h.check(), 0);
    assert!(!h.err.text().contains("config.kind_folder_mismatch"));

    // a wildcard line meets a folder `Trash` of the source: warning and stop; the remedy names an own line
    let wild = format!("  - {{ source: \"*/alice/*\", mailbox: {A} }}\n");
    let h = k012();
    config(&h, &wild, "");
    h.mail(&h.cur, "alice/INBOX/1", &eml("x1"), None);
    h.mail(&h.cur, "alice/Trash/1", &eml("x2"), None);
    assert_eq!(h.check(), 0);
    let e = h.err.text();
    assert!(
        e.contains("config.kind_folder_mismatch") && e.contains("more specific line") && !e.contains("remedy: set folder"),
        "{e}"
    );
    approved(&h);
    assert_eq!(h.apply_n(10), 2);
    // with an own line for it (kind trash, not included) apply runs
    let h2 = k012();
    config(
        &h2,
        &format!("{wild}  - {{ source: \"*/alice/Trash\", mailbox: {A}, kind: trash }}\n  - {{ source: \"*/nobody/Trash\", mailbox: {A} }}\n"),
        "",
    );
    h2.mail(&h2.cur, "alice/INBOX/1", &eml("x1"), None);
    h2.mail(&h2.cur, "alice/Trash/1", &eml("x2"), None);
    approved(&h2);
    assert!(
        !h2.err.text().contains("config.kind_folder_mismatch"),
        "a line that meets no folder is not checked"
    );
    assert_eq!(h2.apply_n(10), 0, "{}", h2.err.text());

    // with --only bob the folders of alice do not count
    let h = k012();
    config(&h, &format!("{wild}  - {{ source: \"*/bob/*\", mailbox: {A} }}\n"), "");
    h.mail(&h.cur, "alice/Trash/1", &eml("x2"), None);
    h.mail(&h.cur, "bob/INBOX/1", &eml("x3"), None);
    h.approve_only("bob");
    assert_eq!(h.simulate_only("bob"), 0, "{}", h.err.text());
    assert!(!h.err.text().contains("config.kind_folder_mismatch"));
    assert_eq!(
        h.apply(ApplyOpts {
            only: Some("bob".into()),
            max_mails: Some(10),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
}

// ================================================================ archive step under kernel 0.12

use i3cm_import::transport::Request;
use i3cm_import::transport::mock::{Fake, error_response};
use std::path::{Path, PathBuf};

/// Bytes of an invented archive PDF.
fn apdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.7 archive copy {tag}\n").into_bytes()
}

/// The configuration with the archive step on and these map lines and extra lines.
fn arc_config(h: &MH, map: &str, extra: &str) {
    let y = h.yaml(map, extra).replace(
        "  received_at_pointers: [/received]",
        "  received_at_pointers: [/received]\n  archive_pdf: archive.pdf",
    );
    h.write(&with_ticket_param(&y, "upload"));
}

/// Puts the archive PDF beside an original.
fn put_pdf(original: &Path, tag: &str) {
    std::fs::write(original.parent().unwrap().join("archive.pdf"), apdf(tag)).unwrap();
}

/// `n` mails in alice's INBOX, imported (frozen, with an open task) before their archive PDFs
/// appear; returns (original bytes, path of the original, mail id).
fn stock(h: &MH, n: usize) -> Vec<(Vec<u8>, PathBuf, String)> {
    arc_config(h, &line("INBOX", ""), "");
    let mut out = Vec::new();
    for i in 0..n {
        let d = eml(&format!("a{i}"));
        let p = h.mail(&h.cur, &format!("alice/INBOX/{i:03}"), &d, None);
        out.push((d, p, String::new()));
    }
    approved(h);
    assert_eq!(h.apply_n(10_000), 0, "{}", h.err.text());
    let ids = h.mock.created_mails();
    for (o, id) in out.iter_mut().zip(ids) {
        o.2 = id;
        put_pdf(&o.1, &o.2);
    }
    h.advance(60);
    out
}

/// `mail apply --archive-only` after a fresh simulate, with a bound.
fn arc_run(h: &MH, max: Option<u64>) -> i32 {
    h.advance(60);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.clear_log();
    h.apply(ApplyOpts {
        archive_only: true,
        max_mails: max,
        ..Default::default()
    })
}

fn stores(h: &MH) -> Vec<Value> {
    h.log()
        .iter()
        .filter(|l| l.is("POST", "/v1/modules/mail/ops/storeArchivePdf"))
        .map(|l| l.json())
        .collect()
}

fn pdf_uploads(h: &MH) -> usize {
    h.log().iter().filter(|l| l.is("POST", "/upload/") && l.body.starts_with(b"%PDF")).count()
}

fn arc_report(h: &MH) -> Value {
    h.latest("mail-apply")["results"]["archive"].clone()
}

fn arc_entry(h: &MH, data: &[u8]) -> Option<i3cm_import::state::Entry> {
    h.state().get(&format!("{}|{MB_A}|archive", sha(data))).unwrap()
}

fn drop_task(h: &MH, mail: &str) {
    let mut f = h.mock.fake.borrow_mut();
    if let Some(t) = f.archive_tasks.remove(mail) {
        f.objects.remove(&t);
    }
    f.ends.remove(&(mail.to_string(), "archiveTask".to_string()));
}

fn add_copy(h: &MH, mail: &str) {
    h.mock
        .fake
        .borrow_mut()
        .ends
        .insert((mail.to_string(), "archiveCopies".to_string()), vec!["pdf-of-the-worker".into()]);
}

fn set_task_status(f: &mut Fake, mail: &str, status: &str) {
    if let Some(t) = f.archive_tasks.get(mail).cloned() {
        f.objects.get_mut(&t).unwrap()["parts"][0]["attributes"]["status"] = json!(status);
    }
}

fn mail_of(req: &Request) -> String {
    serde_json::from_slice::<Value>(&req.body).unwrap()["id"].as_str().unwrap().to_string()
}

/// The archive worker stored a PDF in between: the task is gone, a copy exists.
fn worker_won(f: &mut Fake, req: &Request) -> Option<i3cm_import::transport::Response> {
    let m = mail_of(req);
    if let Some(t) = f.archive_tasks.remove(&m) {
        f.objects.remove(&t);
    }
    f.ends.remove(&(m.clone(), "archiveTask".to_string()));
    f.ends.insert((m, "archiveCopies".to_string()), vec!["pdf-of-the-worker".into()]);
    Some(error_response(409, "mail.not_waiting", json!({})))
}

/// The task failed in between; the module answers `rights.denied` (the task left the work room).
fn task_failed_denied(f: &mut Fake, req: &Request) -> Option<i3cm_import::transport::Response> {
    set_task_status(f, &mail_of(req), "failed");
    Some(error_response(403, "rights.denied", json!({})))
}

fn not_frozen_answer(_f: &mut Fake, _req: &Request) -> Option<i3cm_import::transport::Response> {
    Some(error_response(409, "mail.not_frozen", json!({})))
}

// ---------------------------------------------------------------- 111

#[test]
fn case_111_archive_good_case() {
    let h = k012();
    let s = stock(&h, 1);
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let log = h.log();
    let pos = |m: &str, p: &str| log.iter().position(|l| l.is(m, p)).unwrap_or_else(|| panic!("{m} {p}"));
    let id = &s[0].2;
    assert!(pos("POST", "/v1/objects/batch") < pos("GET", &format!("/v1/objects/{id}/ends/archiveTask")));
    assert!(pos("GET", &format!("/v1/objects/{id}/ends/archiveTask")) < pos("POST", "/upload/"));
    let st = stores(&h);
    assert_eq!(st.len(), 1);
    let mut keys: Vec<&str> = st[0].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["filename", "id", "mediaType", "sha256", "status", "upload"]);
    assert_eq!(st[0]["id"], id.as_str());
    assert_eq!(st[0]["status"], "done");
    assert!(st[0]["upload"].as_str().unwrap().starts_with("tk_"));
    assert_eq!(st[0]["sha256"], sha(&s[0].0));
    let e = arc_entry(&h, &s[0].0).unwrap();
    assert_eq!(e.import_result.as_deref(), Some("stored"));
    assert_eq!(e.object_id, h.mock.fake.borrow().archive_pdfs.get(id).cloned());
    let r = arc_report(&h);
    assert_eq!((r["contract"].clone(), r["stored"].clone()), (json!("mail-0.12"), json!(1)));
    assert!(h.log().iter().all(|l| !l.path.contains("failArchivePdf")));
}

// ---------------------------------------------------------------- 112, 135

#[test]
fn case_112_135_read_ahead() {
    let h = k012();
    let s = stock(&h, 6);
    // 0: archivePdfAt of the holding; 1: not frozen; 2: waits for TNEF; 3: not readable;
    // 4: archivePdfAt and an open task as well (135); 5: good
    for i in [0, 4] {
        h.mock.fake.borrow_mut().objects.get_mut(&s[i].2).unwrap()["parts"][0]["attributes"]["archivePdfAt"] = json!("2026-01-01T00:00:00Z");
    }
    h.mock.set_frozen(&s[1].2, false, None);
    h.mock.set_frozen(&s[2].2, false, Some("tnef"));
    h.mock.fake.borrow_mut().unreadable.insert(s[3].2.clone());
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!(r["existing"], 2);
    assert_eq!(r["stored"], 1);
    assert_eq!(r["skipped"]["not_frozen"], 1);
    assert_eq!(r["skipped"]["waiting_tnef"], 1);
    assert_eq!(r["skipped"]["unreadable"], 1);
    assert_eq!(stores(&h).len(), 1);
    assert_eq!(pdf_uploads(&h), 1);
    for i in [0, 1, 2, 3, 4] {
        assert!(
            !h.log().iter().any(|l| l.path.contains(&format!("{}/ends/archiveTask", s[i].2))),
            "{i}: no task read"
        );
    }
    // one batch read for all six
    assert_eq!(h.mock.count("POST", "/v1/objects/batch"), 1);

    // `frozen` missing: the archive step ends with response.malformed, the run goes on
    let h = k012();
    let s = stock(&h, 2);
    h.mock
        .fake
        .borrow_mut()
        .objects
        .get_mut(&s[0].2)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("frozen");
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["stopped"], "response.malformed");
    assert!(stores(&h).is_empty());

    // a line of kind drafts: passed over without any call
    let h = k012();
    let map = format!("{}{}", line("INBOX", ""), line("Drafts", "kind: drafts"));
    arc_config(&h, &map, "include: { drafts: true }\n");
    let p = h.mail(&h.cur, "alice/Drafts/1", &eml("d1"), None);
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    put_pdf(&p, "d1");
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["skipped"]["folder"], 1);
    assert_eq!(h.mock.count("POST", "/v1/objects/batch"), 0);
    assert!(stores(&h).is_empty() && pdf_uploads(&h) == 0);
}

#[test]
fn case_112_groups_of_200() {
    let h = k012();
    let s = stock(&h, 201);
    for m in &s {
        h.mock.set_frozen(&m.2, false, None);
    }
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let batches: Vec<usize> = h
        .log()
        .iter()
        .filter(|l| l.is("POST", "/v1/objects/batch"))
        .map(|l| l.json()["ids"].as_array().unwrap().len())
        .collect();
    assert_eq!(batches, [200, 1]);
    assert_eq!(arc_report(&h)["skipped"]["not_frozen"], 201);
}

// ---------------------------------------------------------------- 113

#[test]
fn case_113_task_before_the_upload() {
    let h = k012();
    let s = stock(&h, 4);
    drop_task(&h, &s[0].2);
    add_copy(&h, &s[0].2);
    drop_task(&h, &s[1].2);
    set_task_status(&mut h.mock.fake.borrow_mut(), &s[2].2, "failed");
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!(
        (
            r["existing"].clone(),
            r["skipped"]["no_task"].clone(),
            r["skipped"]["task_failed"].clone(),
            r["stored"].clone()
        ),
        (json!(1), json!(1), json!(1), json!(1))
    );
    assert_eq!(pdf_uploads(&h), 1);
    assert_eq!(stores(&h).len(), 1);
    // passed-over mails are looked at again by the next run
    h.mock.add_task(&s[1].2, "open");
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!(r["stored"], 1, "the mail without a task got one meanwhile");
    assert_eq!(r["skipped"]["task_failed"], 1);
}

#[test]
fn case_113_many_without_task() {
    for (without, warned) in [(20usize, true), (5, false)] {
        let h = k012();
        let s = stock(&h, 100);
        for m in s.iter().take(without) {
            drop_task(&h, &m.2);
        }
        assert_eq!(arc_run(&h, Some(1000)), 0, "{}", h.err.text());
        let r = arc_report(&h);
        assert_eq!(r["skipped"]["no_task"], without as u64);
        assert_eq!(r["warnings"] == json!(["many_no_task"]), warned, "{without}");
        if warned {
            assert!(h.latest_md("mail-apply").contains("many_no_task"));
        }
    }
}

// ---------------------------------------------------------------- 114

#[test]
fn case_114_not_waiting_after_the_upload() {
    let h = k012();
    let s = stock(&h, 2);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![Action::Hook(worker_won)]));
    set_task_status(&mut h.mock.fake.borrow_mut(), &s[1].2, "open");
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!(
        (r["existing"].clone(), r["lost_race"].clone(), r["stored"].clone()),
        (json!(1), json!(1), json!(1))
    );
    assert_eq!(stores(&h).len(), 2, "no second call for the first mail");
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].3, apdf(&s[0].2).len() as u64);

    // five lost races in a row end the step; a stored one between resets
    let h = k012();
    let s = stock(&h, 7);
    let won = || Action::Hook(worker_won);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        vec![won(), won(), Action::Forward, won(), won(), won(), won()],
    ));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!(r["lost_race"], 6);
    assert_eq!(r["stored"], 1);
    assert_eq!(r["stopped"], Value::Null, "only four in a row after the stored one");
    let _ = s;

    let h = k012();
    stock(&h, 6);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        (0..6).map(|_| Action::Hook(worker_won)).collect(),
    ));
    assert_eq!(arc_run(&h, Some(10)), 1, "the stop of the step ends the run with 1");
    let r = arc_report(&h);
    assert_eq!((r["lost_race"].clone(), r["stopped"].clone()), (json!(5), json!("archive.worker_race")));
    assert_eq!(stores(&h).len(), 5);

    // a ticket.invalid came first: existing without lost_race
    let h = k012();
    stock(&h, 1);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        vec![Action::Respond(err(409, "ticket.invalid")), Action::Hook(worker_won)],
    ));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!((r["existing"].clone(), r["lost_race"].clone()), (json!(1), json!(0)));

    // mails of this run (import with frozen: true, no read of the task): lost races as well
    let h = k012();
    arc_config(&h, &line("INBOX", ""), "");
    for i in 0..5 {
        let p = h.mail(&h.cur, &format!("alice/INBOX/{i}"), &eml(&format!("w{i}")), None);
        put_pdf(&p, &format!("w{i}"));
    }
    approved(&h);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        (0..5).map(|_| Action::Hook(worker_won)).collect(),
    ));
    assert_eq!(h.apply_n(10), 1);
    // no read of the task before the upload (A5 is left out); only the read after `mail.not_waiting`
    let reads = h.log().iter().filter(|l| l.path.contains("/ends/archiveTask")).count();
    assert_eq!(reads, 5, "one read per mail, after the answer");
    let r = arc_report(&h);
    assert_eq!((r["lost_race"].clone(), r["stopped"].clone()), (json!(5), json!("archive.worker_race")));
}

// ---------------------------------------------------------------- 115

#[test]
fn case_115_sha256_and_variants() {
    let set_existing = |h: &MH, data: &[u8]| {
        let st = h.state();
        let mut e = st.get(&format!("{}|{MB_A}", sha(data))).unwrap().unwrap();
        e.import_result = Some("existing".into());
        st.put(&e).unwrap();
    };
    let h = k012();
    let s = stock(&h, 4);
    // 0: created → sha256 sent; 1: existing with the same content → sent;
    // 2: existing, other bytes → other_variant; 3: existing, no content hash → variant_unknown
    for m in &s[1..] {
        set_existing(&h, &m.0);
    }
    h.mock.fake.borrow_mut().objects.get_mut(&s[2].2).unwrap()["content"]["sha256"] = json!("ab".repeat(32));
    h.mock.fake.borrow_mut().objects.get_mut(&s[3].2).unwrap()["content"] = Value::Null;
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let st = stores(&h);
    assert_eq!(st.len(), 2);
    assert!(st.iter().all(|b| b.get("sha256").is_some()));
    let r = arc_report(&h);
    assert_eq!(
        (r["skipped"]["other_variant"].clone(), r["skipped"]["variant_unknown"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(pdf_uploads(&h), 2);

    // with archive_accept_other_variant: both taken without sha256
    let before = h.latest("mail-simulate")["config_sha256"].clone();
    let y = h.text().replace(
        "  archive_pdf: archive.pdf",
        "  archive_pdf: archive.pdf\n  archive_accept_other_variant: false",
    );
    h.write(&y);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("mail-simulate")["config_sha256"], before, "false leaves config_sha256 alone");
    h.write(&y.replace("archive_accept_other_variant: false", "archive_accept_other_variant: true"));
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_ne!(h.latest("mail-simulate")["config_sha256"], before);
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let st = stores(&h);
    assert_eq!(st.len(), 2);
    assert!(st.iter().all(|b| b.get("sha256").is_none()));
    let r = arc_report(&h);
    assert_eq!((r["sha_omitted"].clone(), r["stored"].clone()), (json!(2), json!(2)));
}

// ---------------------------------------------------------------- 116

#[test]
fn case_116_mails_of_this_run() {
    let h = k012();
    let map = format!("{}{}", line("INBOX", ""), line("Drafts", "kind: drafts"));
    arc_config(&h, &map, "include: { drafts: true }\n");
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("n1"), None);
    put_pdf(&p, "n1");
    let q = h.mail(&h.cur, "alice/Drafts/1", &eml("n2"), None);
    put_pdf(&q, "n2");
    approved(&h);
    h.mock.clear_log();
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(h.mock.count("POST", "/v1/objects/batch"), 0);
    assert!(!h.log().iter().any(|l| l.path.contains("/ends/archiveTask")));
    assert_eq!(stores(&h).len(), 1);
    assert_eq!(pdf_uploads(&h), 1);
    let r = arc_report(&h);
    assert_eq!((r["stored"].clone(), r["skipped"]["folder"].clone()), (json!(1), json!(1)));
}

// ---------------------------------------------------------------- 117

#[test]
fn case_117_rights_in_the_archive_step() {
    // the task failed meanwhile: task_failed, no rejection; ten of them end nothing
    let h = k012();
    stock(&h, 10);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        (0..10).map(|_| Action::Hook(task_failed_denied)).collect(),
    ));
    assert_eq!(arc_run(&h, Some(20)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!((r["skipped"]["task_failed"].clone(), r["stopped"].clone()), (json!(10), Value::Null));
    assert_eq!(r["rejected"], json!({}));

    // rights.denied with the task still open: rejected; three in a row end the step, not the run
    let h = k012();
    let s = stock(&h, 4);
    let denied = || Action::Respond(err(403, "rights.denied"));
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![denied(), denied(), denied()]));
    assert_eq!(arc_run(&h, Some(20)), 1);
    let r = arc_report(&h);
    assert_eq!(r["rejected"]["rights.denied"], 3);
    assert_eq!(r["stopped"], "apply.rejected_in_a_row");
    assert_eq!(stores(&h).len(), 3);
    assert_eq!(h.latest("mail-apply")["results"]["stopped"], Value::Null);
    let _ = s;
}

// ---------------------------------------------------------------- 118

#[test]
fn case_118_first_run_of_archive_only() {
    let h = k012();
    let s = stock(&h, 2);
    assert_eq!(arc_run(&h, None), 2);
    assert!(h.err.text().contains("apply.first_run_unbounded") && h.err.text().contains("at=archive"));
    // a stored archive PDF from the time of kernel 0.11 does not lift it
    {
        let st = h.state();
        st.put(&i3cm_import::state::Entry {
            key: format!("{}|{MB_A}|archive", sha(&s[1].0)),
            path: "x".into(),
            path_hash: "x".into(),
            size: 1,
            sha256: "x".into(),
            stage: "imported".into(),
            import_result: Some("stored".into()),
            updated_at: "2026-01-01T00:00:00Z".into(),
            ..Default::default()
        })
        .unwrap();
    }
    assert_eq!(arc_run(&h, None), 2);
    assert_eq!(arc_run(&h, Some(1)), 0, "{}", h.err.text());
    assert!(h.state().meta_get("archive_012_first_stored_at").unwrap().is_some());
    // after the first stored one under kernel 0.12 the command runs without a bound
    let p = h.mail(&h.cur, "alice/INBOX/900", &eml("late"), None);
    let _ = p;
    assert_eq!(arc_run(&h, None), 0, "{}", h.err.text());
}

// ---------------------------------------------------------------- 124, 125, 126

#[test]
fn case_124_not_frozen_from_store() {
    let h = k012();
    let s = stock(&h, 1);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![Action::Hook(not_frozen_answer)]));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["skipped"]["not_frozen"], 1);
    let e = arc_entry(&h, &s[0].0).unwrap();
    assert_eq!((e.stage.as_str(), e.upload_id.is_none(), e.import_result.is_none()), ("seen", true, true));
    assert_eq!(h.state().orphans().unwrap()[0].3, apdf(&s[0].2).len() as u64);
    // the next run looks at it again
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["stored"], 1);
}

#[test]
fn case_125_timeout_from_store() {
    let timeout = || Action::Respond(err(504, "module.timeout"));
    let h = k012();
    stock(&h, 1);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![timeout(), Action::Forward]));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let calls: Vec<_> = h.log().into_iter().filter(|l| l.is("POST", "/v1/modules/mail/ops/storeArchivePdf")).collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].header("idempotency-key"), calls[1].header("idempotency-key"));
    assert_eq!(calls[0].body, calls[1].body);
    assert_eq!(arc_report(&h)["stored"], 1);

    let h = k012();
    stock(&h, 1);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![timeout(), timeout()]));
    assert_eq!(arc_run(&h, Some(10)), 1);
    assert_eq!(arc_report(&h)["rejected"]["module.timeout"], 1);
    assert_eq!(stores(&h).len(), 2);

    let h = k012();
    stock(&h, 1);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/storeArchivePdf",
        vec![timeout(), Action::Hook(worker_won)],
    ));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!((r["existing"].clone(), r["lost_race"].clone()), (json!(1), json!(0)));
}

#[test]
fn case_126_ticket_invalid_from_store() {
    let invalid = || Action::Respond(err(409, "ticket.invalid"));
    let h = k012();
    stock(&h, 1);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![invalid(), Action::Forward]));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let calls: Vec<_> = h.log().into_iter().filter(|l| l.is("POST", "/v1/modules/mail/ops/storeArchivePdf")).collect();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].header("idempotency-key"), calls[1].header("idempotency-key"));
    assert_ne!(calls[0].json()["upload"], calls[1].json()["upload"]);
    assert_eq!(pdf_uploads(&h), 2);
    assert_eq!(arc_report(&h)["stored"], 1);

    let h = k012();
    stock(&h, 1);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![invalid(), invalid()]));
    assert_eq!(arc_run(&h, Some(10)), 1);
    assert_eq!(arc_report(&h)["rejected"]["ticket.invalid"], 1);
}

// ---------------------------------------------------------------- 130

#[test]
fn case_130_task_not_readable() {
    // 0 rights.denied, 1 object.not_found, 2 stored, 3 other 4xx, 4 task not readable, 5 stored,
    // 6 task without status: five unreadable, never three in a row
    let h = k012();
    let s = stock(&h, 7);
    let end = |i: usize| format!("/v1/objects/{}/ends/archiveTask", s[i].2);
    h.mock.rule(Rule::new("GET", &end(0), vec![Action::Respond(err(404, "rights.denied"))]));
    h.mock.rule(Rule::new("GET", &end(1), vec![Action::Respond(err(404, "object.not_found"))]));
    h.mock.rule(Rule::new("GET", &end(3), vec![Action::Respond(err(400, "request.bad"))]));
    let t4 = h.mock.fake.borrow().archive_tasks[&s[4].2].clone();
    h.mock.fake.borrow_mut().unreadable.insert(t4);
    let t6 = h.mock.fake.borrow().archive_tasks[&s[6].2].clone();
    h.mock.fake.borrow_mut().objects.get_mut(&t6).unwrap()["parts"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("status");
    assert_eq!(arc_run(&h, Some(20)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!(r["skipped"]["task_unreadable"], 5);
    assert_eq!(r["stored"], 2);
    assert_eq!(r["stopped"], Value::Null);
    assert_eq!(pdf_uploads(&h), 2);

    let h = k012();
    let s = stock(&h, 4);
    for m in &s[..3] {
        h.mock.rule(Rule::new(
            "GET",
            &format!("/v1/objects/{}/ends/archiveTask", m.2),
            vec![Action::Respond(err(404, "rights.denied"))],
        ));
    }
    assert_eq!(arc_run(&h, Some(20)), 1);
    assert!(h.err.text().contains("archive.task_unreadable") && h.err.text().contains("archiverRead"));
    let r = arc_report(&h);
    assert_eq!(
        (r["skipped"]["task_unreadable"].clone(), r["stopped"].clone()),
        (json!(3), json!("archive.task_unreadable"))
    );
    assert!(stores(&h).is_empty());

    // ten without a task end nothing
    let h = k012();
    let s = stock(&h, 10);
    for m in &s {
        drop_task(&h, &m.2);
    }
    assert_eq!(arc_run(&h, Some(20)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!((r["skipped"]["no_task"].clone(), r["stopped"].clone()), (json!(10), Value::Null));
}

// ---------------------------------------------------------------- 131

#[test]
fn case_131_excluded_folder() {
    let h = k012();
    let map = format!("{}{}", line("INBOX", ""), line("Drafts", "kind: drafts"));
    arc_config(&h, &map, "include: { drafts: true }\n");
    let p = h.mail(&h.cur, "alice/Drafts/1", &eml("x1"), None);
    put_pdf(&p, "x1");
    let q = h.mail(&h.cur, "alice/INBOX/1", &eml("x2"), None);
    put_pdf(&q, "x2");
    approved(&h);
    assert_eq!(h.latest("mail-simulate")["archive_pdf"]["excluded_folder"], 1);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["skipped"]["folder"], 1);
    assert_eq!(stores(&h).len(), 1);
}
