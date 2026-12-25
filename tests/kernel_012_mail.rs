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
    let log = h.log();
    let [.., import, release] = log.as_slice() else { panic!("requests") };
    assert!(import.is("POST", "/v1/modules/mail/ops/import"));
    // nothing after the stop but the attempt to release the ticket (this kernel cannot)
    assert!(release.is("POST", "/v1/tickets/release"));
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
    assert_eq!(arc_run(&h, Some(10)), 1, "a stopped archive step ends the run with 1");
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

// ================================================================ freezing the holding (A9)

use i3cm_import::transport::mock::Logged;

/// Mails imported before the upgrade: not frozen, no task; their archive PDFs appear afterwards.
fn stock_unfrozen(h: &MH, n: usize) -> Vec<(Vec<u8>, PathBuf, String)> {
    h.mock.fake.borrow_mut().mail_v012 = false;
    let s = stock(h, n);
    h.mock.fake.borrow_mut().mail_v012 = true;
    for m in &s {
        h.mock.set_frozen(&m.2, false, None);
    }
    s
}

/// Further mails of the tenant (not in the mirror), with ids after those of the imported ones.
fn tenant_mails(h: &MH, n: usize) {
    for i in 0..n {
        let id = format!("00000000-0000-4000-a000-{i:012}");
        h.mock.add_mail(&id, ROOM_A, Some(&format!("mailv2:{i:064}")));
        h.mock.set_frozen(&id, false, None);
    }
}

/// Sets `approval.freeze_stock` (after `approve`).
fn consent(h: &MH) {
    let t = h.text();
    let start = t.find("approval:").unwrap();
    let end = start + t[start..].find('\n').unwrap();
    let line = t[start..end].trim_end().trim_end_matches('}').trim_end().to_string();
    h.write(&format!(
        "{}{line}, freeze_stock: {{ by: \"owner\", date: \"2026-01-30\" }} }}{}",
        &t[..start],
        &t[end..]
    ));
}

fn freeze_opts(max_freeze: Option<u64>, max_mails: Option<u64>) -> ApplyOpts {
    ApplyOpts {
        archive_only: true,
        freeze_stock: true,
        max_freeze,
        max_mails,
        ..Default::default()
    }
}

fn freeze_run(h: &MH, max_freeze: Option<u64>, max_mails: Option<u64>) -> i32 {
    h.advance(60);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.clear_log();
    h.apply(freeze_opts(max_freeze, max_mails))
}

fn freezes(h: &MH) -> Vec<Logged> {
    h.log().into_iter().filter(|l| l.is("POST", "/v1/modules/mail/ops/freezeStock")).collect()
}

fn limits(h: &MH) -> Vec<u64> {
    freezes(h).iter().map(|l| l.json()["limit"].as_u64().unwrap()).collect()
}

fn freeze_report(h: &MH) -> Value {
    arc_report(h)["freeze_stock"].clone()
}

/// A harness with stock mails, freezeStock offered, the mapping and the freezing approved.
fn freeze_scene(n: usize) -> (MH, Vec<(Vec<u8>, PathBuf, String)>) {
    let h = k012();
    h.mock.freeze_op();
    let s = stock_unfrozen(&h, n);
    consent(&h);
    (h, s)
}

// ---------------------------------------------------------------- 119

#[test]
fn case_119_freeze_preconditions() {
    let (h, _) = freeze_scene(1);
    let run = |o: ApplyOpts| {
        h.mock.clear_log();
        let code = h.apply(o);
        (code, h.log())
    };
    // (a) without --archive-only: no request to the kernel
    let (code, log) = run(ApplyOpts {
        freeze_stock: true,
        max_freeze: Some(10),
        ..Default::default()
    });
    assert_eq!(code, 2);
    assert!(h.err.text().contains("archive.freeze_unsupported") && log.is_empty());
    // (b) without --max-freeze, or 0, also with --max-mails and an earlier stored PDF
    h.state().meta_set("archive_012_first_stored_at", "2026-01-30T00:00:00Z").unwrap();
    for mf in [None, Some(0)] {
        let (code, log) = run(freeze_opts(mf, Some(5)));
        assert_eq!(code, 2);
        assert!(h.err.text().contains("archive.freeze_unbounded") && log.is_empty());
    }
    // --max-freeze without --freeze-stock
    let (code, _) = run(ApplyOpts {
        archive_only: true,
        max_freeze: Some(100),
        max_mails: Some(5),
        ..Default::default()
    });
    assert_eq!(code, 2);
    assert!(h.err.text().contains("config.invalid") && h.err.text().contains("--max-freeze"));

    // (c) consent missing: by empty, date empty, no block; the approval of the mapping is set
    let good = h.text();
    for bad in [
        good.replace("freeze_stock: { by: \"owner\"", "freeze_stock: { by: \"\""),
        good.replace("date: \"2026-01-30\" } }", "date: \"\" } }"),
        good.replace(", freeze_stock: { by: \"owner\", date: \"2026-01-30\" }", ""),
    ] {
        assert_ne!(bad, good);
        h.write(&bad);
        let (code, log) = run(freeze_opts(Some(10), Some(5)));
        assert_eq!(code, 2);
        assert!(h.err.text().contains("archive.freeze_not_approved") && log.is_empty());
        // (b) and (c) at once: unbounded comes first
        let (code, _) = run(freeze_opts(None, Some(5)));
        assert_eq!(code, 2);
        assert!(h.err.text().trim_end().lines().last().unwrap().contains("archive.freeze_unbounded"));
    }
    assert!(h.err.text().contains("IMAP drone"), "the message names the effects");
    h.write(&good);

    // (e) freezeStock not offered (and (c) at once: not_approved comes first)
    let h2 = k012();
    stock_unfrozen(&h2, 1);
    consent(&h2);
    assert_eq!(freeze_run(&h2, Some(10), Some(5)), 2);
    assert!(h2.err.text().contains("archive.freeze_unsupported"));
    assert!(freezes(&h2).is_empty() && h2.no_writes());
    let t = h2.text().replace(", freeze_stock: { by: \"owner\", date: \"2026-01-30\" }", "");
    h2.write(&t);
    h2.mock.clear_log();
    assert_eq!(h2.apply(freeze_opts(Some(10), Some(5))), 2);
    assert!(h2.err.text().trim_end().lines().last().unwrap().contains("archive.freeze_not_approved"));

    // (d) the upload path of kernel 0.11
    let h3 = MH::new();
    h3.mock.freeze_op();
    arc_config(&h3, &line("INBOX", ""), "");
    let y = h3.text().replace("  ticket_param: upload\n", "");
    h3.write(&y);
    h3.mail(&h3.cur, "alice/INBOX/1", &eml("o1"), None);
    approved(&h3);
    consent(&h3);
    assert_eq!(freeze_run(&h3, Some(10), Some(5)), 2);
    assert!(h3.err.text().contains("archive.freeze_unsupported"));
    assert!(freezes(&h3).is_empty() && h3.no_writes());

    // without the switch no freezeStock in the whole log
    assert_eq!(arc_run(&h, Some(5)), 0, "{}", h.err.text());
    assert!(freezes(&h).is_empty());
}

// ---------------------------------------------------------------- 120

#[test]
fn case_120_freeze_pages_and_budget() {
    // --max-freeze 250: limits 100, 100, 50, no fourth page although next is not null
    let (h, _) = freeze_scene(3);
    tenant_mails(&h, 400);
    assert_eq!(freeze_run(&h, Some(250), Some(1000)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [100, 100, 50]);
    let f = freezes(&h);
    assert!(f[0].json().get("after").is_none());
    let after = |k: usize| f[k].json()["after"].as_str().unwrap().to_string();
    assert!(after(1) < after(2), "each page goes on after the next of the one before");
    let r = freeze_report(&h);
    assert_eq!((r["pages"].clone(), r["done"].clone()), (json!(3), json!(false)));
    // the next run goes on at the cursor
    let cursor = h.state().meta_get("freeze_stock_after").unwrap().unwrap();
    assert_eq!(freeze_run(&h, Some(20), Some(1000)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [20]);
    assert_eq!(freezes(&h)[0].json()["after"], cursor.as_str());
    // until next is null; then the cursor is gone and a further run starts at the beginning
    assert_eq!(freeze_run(&h, Some(1000), Some(1000)), 0, "{}", h.err.text());
    assert_eq!(freeze_report(&h)["done"], true);
    assert!(h.state().meta_get("freeze_stock_after").unwrap().is_none());
    assert!(h.state().meta_get("freeze_stock_done_at").unwrap().is_some());
    assert_eq!(freeze_run(&h, Some(10), Some(1000)), 0, "{}", h.err.text());
    assert!(freezes(&h)[0].json().get("after").is_none());

    // next in another form: all pages first (same budget), then the work list
    let (h, _) = freeze_scene(3);
    let page = |n: Value| Action::Respond(json_response(200, json!({"frozen": 0, "waiting": 0, "skipped": 0, "next": n})));
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![page(json!("p1")), page(json!("p2")), page(json!("p3"))],
    ));
    assert_eq!(freeze_run(&h, Some(250), Some(1000)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [100, 100, 50]);
    let log = h.log();
    let last_freeze = log.iter().rposition(|l| l.is("POST", "/v1/modules/mail/ops/freezeStock")).unwrap();
    let first_batch = log.iter().position(|l| l.is("POST", "/v1/objects/batch")).unwrap();
    assert!(last_freeze < first_batch, "pages first, then the work list");
    // nothing frozen by these pages: the mails are passed over and come in a later run
    assert_eq!(arc_report(&h)["skipped"]["not_frozen"], 3);
    assert_eq!(h.state().meta_get("freeze_stock_after").unwrap().as_deref(), Some("p3"));

    // UUID: after each page exactly the mails up to next; --max-freeze 20: one page of 20
    let (h, s) = freeze_scene(3);
    tenant_mails(&h, 50);
    assert_eq!(freeze_run(&h, Some(20), Some(1000)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [20]);
    assert_eq!(arc_report(&h)["stored"], 3, "the three mails lie before next and are frozen now");
    let _ = s;

    // budget used up before next: null: the rest of the work list is still worked on
    let (h, s) = freeze_scene(4);
    // two of them are frozen with an open task already; the page of 1 checks only the first mail
    for m in &s[2..] {
        h.mock.set_frozen(&m.2, true, None);
        h.mock.add_task(&m.2, "open");
    }
    assert_eq!(freeze_run(&h, Some(1), Some(1000)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [1]);
    let r = arc_report(&h);
    assert_eq!((r["stored"].clone(), r["skipped"]["not_frozen"].clone()), (json!(3), json!(1)));
    assert_eq!(h.state().meta_get("freeze_stock_after").unwrap().as_deref(), Some(s[0].2.as_str()));
}

#[test]
fn case_120_budget_and_max_mails_are_independent() {
    // --max-freeze 1000 --max-mails 5: the step ends after the fifth PDF, no further page
    let (h, _) = freeze_scene(8);
    tenant_mails(&h, 150);
    assert_eq!(freeze_run(&h, Some(1000), Some(5)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [100]);
    assert_eq!(arc_report(&h)["stored"], 5);
    assert_eq!(h.latest("mail-apply")["results"]["stopped"], "limits.max_mails");
    // --max-freeze 100 without --max-mails (after the first stored one): one page, then everything
    let (h, _) = freeze_scene(8);
    tenant_mails(&h, 150);
    h.state().meta_set("archive_012_first_stored_at", "2026-01-30T00:00:00Z").unwrap();
    assert_eq!(freeze_run(&h, Some(100), None), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [100]);
    assert_eq!(arc_report(&h)["stored"], 8);
}

// ---------------------------------------------------------------- 121

#[test]
fn case_121_freeze_errors() {
    // rights.denied: no further call; the frozen mails are still worked on
    let (h, s) = freeze_scene(2);
    h.mock.set_frozen(&s[1].2, true, None);
    h.mock.add_task(&s[1].2, "open");
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(err(403, "rights.denied"))],
    ));
    assert_eq!(freeze_run(&h, Some(500), Some(10)), 1, "a stopped freeze ends the run with 1");
    assert_eq!(freezes(&h).len(), 1);
    assert_eq!(freeze_report(&h)["stopped"], "rights.denied");
    assert_eq!(arc_report(&h)["stored"], 1);

    // module.timeout at limit 100: one repeat with the same after, limit 50, another key
    let (h, _) = freeze_scene(1);
    tenant_mails(&h, 300);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(err(504, "module.timeout"))],
    ));
    assert_eq!(freeze_run(&h, Some(150), Some(10)), 0, "{}", h.err.text());
    let f = freezes(&h);
    assert_eq!(limits(&h), [100, 50, 50, 50]);
    assert_eq!(f[0].json().get("after"), f[1].json().get("after"));
    assert_ne!(f[0].header("idempotency-key"), f[1].header("idempotency-key"));
    let r = freeze_report(&h);
    assert_eq!((r["timeouts"].clone(), r["pages"].clone()), (json!(1), json!(3)), "budget 150 - 50 - 50 - 50");

    // a second timeout: stopped, the cursor is the one from before the first try
    let (h, _) = freeze_scene(1);
    tenant_mails(&h, 300);
    h.state().meta_set("freeze_stock_after", "00000000-0000-4000-a000-000000000010").unwrap();
    let t = || Action::Respond(err(504, "module.timeout"));
    h.mock.rule(Rule::new("POST", "/v1/modules/mail/ops/freezeStock", vec![t(), t()]));
    assert_eq!(freeze_run(&h, Some(500), Some(10)), 1);
    assert_eq!(limits(&h), [100, 50]);
    let r = freeze_report(&h);
    assert_eq!((r["timeouts"].clone(), r["stopped"].clone()), (json!(2), json!("module.timeout")));
    assert_eq!(
        h.state().meta_get("freeze_stock_after").unwrap().as_deref(),
        Some("00000000-0000-4000-a000-000000000010")
    );

    // idempotency.conflict: stopped, cursor unchanged, no further call
    let (h, _) = freeze_scene(1);
    tenant_mails(&h, 300);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(err(409, "idempotency.conflict"))],
    ));
    assert_eq!(freeze_run(&h, Some(500), Some(10)), 1);
    assert_eq!(freezes(&h).len(), 1);
    assert_eq!(freeze_report(&h)["stopped"], "idempotency.conflict");
    assert!(h.state().meta_get("freeze_stock_after").unwrap().is_none());
}

// ---------------------------------------------------------------- 134

fn preview_scene(n: usize) -> MH {
    let h = k012();
    h.mock.freeze_op();
    config(&h, &line("INBOX", ""), "");
    h.mail(&h.cur, "alice/INBOX/1", &eml("v1"), None);
    tenant_mails(&h, n);
    h.mock.fake.borrow_mut().deposits_per_mail = (2, 1);
    h
}

fn preview(h: &MH, max_freeze: Option<u64>) -> i32 {
    h.mock.clear_log();
    h.run(i3cm_import::mail::Command::CheckWith(i3cm_import::mail::CheckOpts {
        freeze_preview: true,
        max_freeze,
    }))
}

fn dry_answer(dry: Value, next: Value) -> Action {
    let mut v = json!({"frozen": 1, "waiting": 0, "skipped": 0, "next": next, "deposits": {"deleted": 0, "failed": 0}});
    if !dry.is_null() {
        v["dryRun"] = dry;
    }
    Action::Respond(json_response(200, v))
}

#[test]
fn case_134_freeze_preview() {
    // (a), (b), (c): the probe, then pages within the budget; numbers only
    let h = preview_scene(400);
    assert_eq!(preview(&h, Some(250)), 0, "{}", h.err.text());
    let f = freezes(&h);
    assert_eq!(f[0].json(), json!({"dryRun": true, "limit": 1}));
    assert!(f.iter().all(|l| l.json()["dryRun"] == true));
    assert_eq!(limits(&h), [1, 100, 100, 49]);
    assert_eq!(f[1].json()["after"], "00000000-0000-4000-a000-000000000000", "after the probe's next");
    let out = h.out.text();
    for line in [
        "pages: 4",
        "checked: 250",
        "frozen: 250",
        "waiting: 0",
        "skipped: 0",
        "deposits.deleted: 500",
        "deposits.failed: 250",
        "complete: false",
    ] {
        assert!(out.contains(line), "{line} in {out}");
    }
    // (h) nothing is created or changed; no list of mails, no batch read; nothing frozen
    assert!(!h.state_dir.exists() && !h.report_dir.exists());
    assert!(h.log().iter().all(|l| !l.path.starts_with("/v1/types/") && l.path != "/v1/objects/batch"));
    assert!(h.mock.fake.borrow().objects.values().filter(|o| o.get("frozen") == Some(&json!(true))).count() == 0);
    // the key of a dry run differs from that of a real call with the same after and limit
    assert_ne!(i3cm_import::mail::freeze::EFFECTS.len(), 0);
    let (h2, _) = freeze_scene(1);
    tenant_mails(&h2, 5);
    assert_eq!(freeze_run(&h2, Some(1), Some(5)), 0, "{}", h2.err.text());
    let real = freezes(&h2)[0].header("idempotency-key").unwrap().to_string();
    let h3 = preview_scene(5);
    h3.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![dry_answer(json!(true), Value::Null)],
    ));
    assert_eq!(preview(&h3, Some(1)), 0);
    assert_ne!(freezes(&h3)[0].header("idempotency-key").unwrap(), real);

    // next: null on the probe: no further call, complete
    let h = preview_scene(0);
    assert_eq!(preview(&h, Some(250)), 0, "{}", h.err.text());
    assert_eq!(limits(&h), [1]);
    assert!(h.out.text().contains("complete: true"));

    // (d) the probe without confirmation: exactly one call, at most 1
    for dry in [Value::Null, json!(false), json!("true")] {
        let h = preview_scene(10);
        h.mock
            .rule(Rule::new("POST", "/v1/modules/mail/ops/freezeStock", vec![dry_answer(dry.clone(), json!("x"))]));
        assert_eq!(preview(&h, Some(250)), 3, "{dry}");
        assert_eq!(freezes(&h).len(), 1);
        let e = h.err.text();
        assert!(e.contains("archive.dry_run_unconfirmed") && e.contains("at most 1 mail may"), "{e}");
    }
    // (e) the third page without confirmation: no fourth call, its limit is named
    let h = preview_scene(400);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Forward, Action::Forward, dry_answer(Value::Null, json!("y"))],
    ));
    assert_eq!(preview(&h, Some(250)), 3);
    assert_eq!(freezes(&h).len(), 3);
    assert!(h.err.text().contains("at most 100 mails"));

    // (f) the module does not know the dry run or the operation
    for code in ["mail.bad_params", "mail.unknown_operation"] {
        let h = preview_scene(10);
        h.mock
            .rule(Rule::new("POST", "/v1/modules/mail/ops/freezeStock", vec![Action::Respond(err(400, code))]));
        assert_eq!(preview(&h, Some(250)), 2);
        assert!(h.err.text().contains("archive.freeze_unsupported"));
        assert_eq!(freezes(&h).len(), 1);
    }
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    h.mail(&h.cur, "alice/INBOX/1", &eml("v1"), None);
    assert_eq!(preview(&h, Some(250)), 2);
    assert!(h.err.text().contains("archive.freeze_unsupported"));
    assert!(freezes(&h).is_empty());

    // (g) without --max-freeze; rights.denied; a confirmed answer without deposits
    let h = preview_scene(10);
    assert_eq!(preview(&h, None), 2);
    assert!(h.err.text().contains("archive.freeze_unbounded") && h.log().is_empty());
    let h = preview_scene(10);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(err(403, "rights.denied"))],
    ));
    assert_eq!(preview(&h, Some(250)), 2);
    assert!(h.err.text().contains("archive.freeze_denied") && h.err.text().contains("mail:mailboxAdmin"));
    let h = preview_scene(10);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(json_response(200, json!({"dryRun": true, "frozen": 1, "next": "z"})))],
    ));
    assert_eq!(preview(&h, Some(250)), 3);
    assert!(h.err.text().contains("response.malformed"));
    assert_eq!(freezes(&h).len(), 1);
    // --max-freeze without --freeze-preview
    let h = preview_scene(1);
    assert_eq!(
        h.run(i3cm_import::mail::Command::CheckWith(i3cm_import::mail::CheckOpts {
            freeze_preview: false,
            max_freeze: Some(10),
        })),
        2
    );
    assert!(h.err.text().contains("config.invalid"));
}

// ================================================================ further cases

#[test]
fn archive_only_before_freezing_leaves_nothing_for_a_plain_apply() {
    // --archive-only on a holding that is not frozen yet: every mail passed over, no entry kept
    let h = k012();
    let s = stock_unfrozen(&h, 3);
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["skipped"]["not_frozen"], 3);
    for m in &s {
        assert!(arc_entry(&h, &m.0).is_none(), "a passed-over mail leaves no entry");
    }
    // the holding is frozen meanwhile, with tasks
    for m in &s {
        h.mock.set_frozen(&m.2, true, None);
        h.mock.add_task(&m.2, "open");
    }
    // a plain mail apply (no new mails, no bound) carries nothing over
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    assert_eq!(h.apply(ApplyOpts::default()), 0, "{}", h.err.text());
    assert!(stores(&h).is_empty() && pdf_uploads(&h) == 0);
    // --archive-only with its first-run bound does
    assert_eq!(arc_run(&h, None), 2);
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["stored"], 3);
}

#[test]
fn a_mail_without_task_counts_as_no_task_before_its_variant() {
    let h = k012();
    let s = stock(&h, 1);
    let st = h.state();
    let mut e = st.get(&format!("{}|{MB_A}", sha(&s[0].0))).unwrap().unwrap();
    e.import_result = Some("existing".into());
    st.put(&e).unwrap();
    drop(st);
    h.mock.fake.borrow_mut().objects.get_mut(&s[0].2).unwrap()["content"]["sha256"] = json!("ab".repeat(32));
    drop_task(&h, &s[0].2);
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let r = arc_report(&h);
    assert_eq!((r["skipped"]["no_task"].clone(), r["skipped"]["other_variant"].clone()), (json!(1), json!(0)));
}

#[test]
fn freeze_stock_refuses_only() {
    let (h, _) = freeze_scene(1);
    h.mock.clear_log();
    let code = h.apply(ApplyOpts {
        only: Some("alice".into()),
        ..freeze_opts(Some(10), Some(5))
    });
    assert_eq!(code, 2);
    assert!(h.err.text().contains("config.invalid") && h.err.text().contains("--only"));
    assert!(h.log().is_empty(), "no request");
}

#[test]
fn a_stopped_freeze_keeps_the_cursor_and_ends_with_1() {
    let (h, _) = freeze_scene(1);
    tenant_mails(&h, 10);
    h.state().meta_set("freeze_stock_after", "00000000-0000-4000-a000-000000000003").unwrap();
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(err(403, "rights.denied"))],
    ));
    assert_eq!(freeze_run(&h, Some(500), Some(10)), 1);
    assert_eq!(freeze_report(&h)["stopped"], "rights.denied");
    assert_eq!(
        h.state().meta_get("freeze_stock_after").unwrap().as_deref(),
        Some("00000000-0000-4000-a000-000000000003")
    );

    // idempotency.in_progress: repeated with the same key, then no further call
    let (h, _) = freeze_scene(1);
    tenant_mails(&h, 10);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        (0..6).map(|_| Action::Respond(err(409, "idempotency.in_progress"))).collect(),
    ));
    assert_eq!(freeze_run(&h, Some(500), Some(10)), 1);
    let f = freezes(&h);
    assert_eq!(f.len(), 6, "the first call and five repeats");
    assert!(f.iter().all(|l| l.header("idempotency-key") == f[0].header("idempotency-key")));
    assert_eq!(freeze_report(&h)["stopped"], "idempotency.in_progress");
    assert!(h.state().meta_get("freeze_stock_after").unwrap().is_none());
}

#[test]
fn preview_names_counts_only_and_partial_sums() {
    // an unconfirmed answer with text where counts belong: only counts or `-` in the message
    let h = preview_scene(10);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(json_response(200, json!({"frozen": "SECRET-TEXT", "waiting": 2, "next": "x"})))],
    ));
    assert_eq!(preview(&h, Some(50)), 3);
    let e = h.err.text();
    assert!(e.contains("frozen -, waiting 2, skipped -") && !e.contains("SECRET-TEXT"), "{e}");

    // rights.denied on a later page: the sums of the confirmed pages, marked partial
    let h = preview_scene(400);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Forward, Action::Forward, Action::Respond(err(403, "rights.denied"))],
    ));
    assert_eq!(preview(&h, Some(250)), 2);
    let out = h.out.text();
    assert!(out.contains("partial") && out.contains("pages: 2") && out.contains("checked: 101"), "{out}");

    // module.timeout is not repeated in the preview
    let h = preview_scene(10);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/freezeStock",
        vec![Action::Respond(err(504, "module.timeout"))],
    ));
    assert_eq!(preview(&h, Some(50)), 3);
    assert_eq!(freezes(&h).len(), 1);
}

#[test]
fn no_date_with_mtime_when_the_repeat_fails() {
    // the repeat fails with another error: an ordinary rejection in the row
    let h = k012();
    let y = h
        .yaml(&line("INBOX", ""), "")
        .replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received]\n  no_date: mtime");
    h.write(&with_ticket_param(&y, "upload"));
    for i in 0..10 {
        // neither a date nor a subject: no_date first, then unparsable on the repeat
        let m = format!("From: a@mail.example\r\nMessage-ID: <x{i}@mail.example>\r\n\r\nBody\r\n").into_bytes();
        h.mail(&h.cur, &format!("alice/INBOX/{i:02}"), &m, None);
    }
    approved(&h);
    assert_eq!(h.apply_n(100), 3);
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
    let r = h.latest("mail-apply");
    assert_eq!((r["results"]["no_date"].clone(), r["results"]["no_date_mtime"].clone()), (json!(0), json!(0)));
    assert_eq!(r["results"]["rejected"]["mail.unparsable"], 10);

    // the repeat gives mail.no_date again: counted as under skip, outside the row
    let h = k012();
    let y = h
        .yaml(&line("INBOX", ""), "")
        .replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received]\n  no_date: mtime");
    h.write(&with_ticket_param(&y, "upload"));
    h.mail(&h.cur, "alice/INBOX/01", &eml_nodate("a"), None);
    approved(&h);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(422, "mail.no_date")), Action::Respond(err(422, "mail.no_date"))],
    ));
    assert_eq!(h.apply_n(100), 1);
    let r = h.latest("mail-apply");
    assert_eq!((r["results"]["no_date"].clone(), r["results"]["no_date_mtime"].clone()), (json!(1), json!(0)));
    assert_eq!(h.imports().len(), 2);
}

#[test]
fn upgrade_pending_stops_the_mail_import() {
    for code in ["tenant.upgrade_pending", "module.upgrade_pending"] {
        let h = k012();
        config(&h, &line("INBOX", ""), "");
        h.mail(&h.cur, "alice/INBOX/1", &eml("u1"), None);
        h.mail(&h.cur, "alice/INBOX/2", &eml("u2"), None);
        approved(&h);
        h.mock
            .rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Respond(err(503, code))]));
        assert_eq!(h.apply_n(10), 3, "{code}");
        assert!(h.err.text().contains(code));
        assert!(h.log().last().unwrap().is("POST", "/v1/modules/mail/ops/import"), "no request after the stop");
        assert_eq!(h.imports().len(), 1);
    }
}

// ================================================================ more cases

#[test]
fn a_plain_apply_does_not_start_archive_uploads_for_existing_mails() {
    // the mails exist in the mailbox already (frozen, with a task): the import answers mail.duplicate
    let h = k012();
    arc_config(&h, &line("INBOX", ""), "");
    for i in 0..3 {
        let d = eml(&format!("dup{i}"));
        let p = h.mail(&h.cur, &format!("alice/INBOX/{i}"), &d, None);
        put_pdf(&p, &format!("dup{i}"));
        let id = format!("00000000-0000-4000-9000-0000000ee00{i}");
        h.mock.add_mail(&id, ROOM_A, Some(&i3cm_import::transport::mock::fake_mail_key(&d)));
        h.mock.set_frozen(&id, true, None);
        h.mock.add_task(&id, "open");
        // the same bytes as the original in the mirror, so the variant check lets them through
        h.mock.fake.borrow_mut().objects.get_mut(&id).unwrap()["content"] = json!({"sha256": sha(&d)});
    }
    approved(&h);
    h.mock.clear_log();
    assert_eq!(
        h.apply(ApplyOpts {
            upload_all: true,
            max_mails: Some(10),
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    assert_eq!(h.latest("mail-apply")["results"]["existing"], 3);
    assert!(stores(&h).is_empty() && pdf_uploads(&h) == 0, "earlier mails wait for --archive-only");
    // --archive-only carries them over
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["stored"], 3);
}

#[test]
fn only_a_store_of_archive_only_lifts_the_first_run_bound() {
    // a plain apply stores the PDF of a mail it created: the mark stays unset
    let h = k012();
    arc_config(&h, &line("INBOX", ""), "");
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("f1"), None);
    put_pdf(&p, "f1");
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["stored"], 1);
    assert!(h.state().meta_get("archive_012_first_stored_at").unwrap().is_none());
    // --archive-only without --max-mails is still refused
    let q = h.mail(&h.cur, "alice/INBOX/2", &eml("f2"), None);
    let _ = q;
    assert_eq!(arc_run(&h, None), 2);
    assert!(h.err.text().contains("apply.first_run_unbounded"));
    // a stock mail, frozen with a task, gets its PDF in a bounded --archive-only run: the mark is set
    let s = stock(&h, 1);
    let _ = s;
    assert_eq!(arc_run(&h, Some(5)), 0, "{}", h.err.text());
    assert!(arc_report(&h)["stored"].as_u64().unwrap() >= 1);
    assert!(h.state().meta_get("archive_012_first_stored_at").unwrap().is_some());
    // now --archive-only runs without a bound
    assert_eq!(arc_run(&h, None), 0, "{}", h.err.text());
}

#[test]
fn the_preview_never_repeats_a_call() {
    for answer in [
        Action::Respond(err(503, "tenant.busy")),
        Action::Respond(err(502, "http.502")),
        Action::Network,
        Action::Respond(err(409, "idempotency.in_progress")),
        Action::Respond(err(504, "module.timeout")),
    ] {
        let h = preview_scene(10);
        h.mock.rule(Rule::new(
            "POST",
            "/v1/modules/mail/ops/freezeStock",
            vec![answer.clone(), answer.clone(), answer],
        ));
        assert_eq!(preview(&h, Some(50)), 3);
        assert_eq!(freezes(&h).len(), 1, "exactly one request");
        assert!(h.err.text().contains("at most 1 mail may"), "{}", h.err.text());
    }
}

#[test]
fn preset_stops_keep_the_exit_code() {
    // kernel 0.11.0 with a mail module without storeArchivePdf: known before the step starts
    let h = MH::new();
    if let Some(list) = h.mock.fake.borrow_mut().modules.as_array_mut() {
        for m in list {
            if m["name"] == "mail" {
                m["operations"] = json!(["import"]);
            }
        }
    }
    let y = h.yaml(&line("INBOX", ""), "").replace(
        "  received_at_pointers: [/received]",
        "  received_at_pointers: [/received]\n  archive_pdf: archive.pdf",
    );
    h.write(&y);
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("p1"), None);
    put_pdf(&p, "p1");
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert!(h.err.text().contains("WARN archive_stopped code=module.unknown_operation"));
    assert_eq!(arc_report(&h)["stopped"], "module.unknown_operation");
}

#[test]
fn entries_holding_a_ticket_are_carried_on_outside_archive_only() {
    let h = k012();
    let s = stock(&h, 2);
    // entry 0: a ticket uploaded by an interrupted run; entry 1: an upload of the old path
    let pdf0 = apdf(&s[0].2);
    {
        let mut f = h.mock.fake.borrow_mut();
        f.tickets.insert("tk_kept".into(), (sha(&pdf0), pdf0.len(), false));
        f.ticket_data.insert("tk_kept".into(), pdf0.clone());
    }
    let st = h.state();
    for (i, (stage, id)) in [("uploaded", "tk_kept"), ("seen", "upl_0042")].iter().enumerate() {
        let path = s[i].1.parent().unwrap().join("archive.pdf");
        let data = std::fs::read(&path).unwrap();
        st.put(&i3cm_import::state::Entry {
            key: format!("{}|{MB_A}|archive", sha(&s[i].0)),
            path: path.to_string_lossy().into_owned(),
            path_hash: "x".into(),
            size: data.len() as u64,
            sha256: sha(&data),
            stage: stage.to_string(),
            upload_id: Some(id.to_string()),
            upload_key: Some("k".into()),
            uploaded_at: Some("2026-01-31T09:59:00Z".into()),
            updated_at: "2026-01-31T09:59:00Z".into(),
            ..Default::default()
        })
        .unwrap();
    }
    drop(st);
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    assert_eq!(h.apply(ApplyOpts::default()), 0, "{}", h.err.text());
    let st = stores(&h);
    assert_eq!(st.len(), 1, "only the entry holding a ticket is carried on");
    assert_eq!(st[0]["upload"], "tk_kept");
    assert_eq!(pdf_uploads(&h), 0);
    // the old upload was dropped without a request, and the mail waits for --archive-only
    assert!(h.log().iter().all(|l| !l.path.contains("upl_0042")));
    let e1 = arc_entry(&h, &s[1].0).unwrap();
    assert!(e1.upload_id.is_none() && e1.stage == "seen");
}

#[test]
fn the_random_part_of_the_freeze_key_differs_between_runs() {
    let (h, _) = freeze_scene(1);
    tenant_mails(&h, 5);
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    let mut keys = Vec::new();
    for _ in 0..2 {
        h.mock.clear_log();
        assert_eq!(h.apply(freeze_opts(Some(100), Some(10))), 0, "{}", h.err.text());
        let f = freezes(&h);
        assert!(f[0].json().get("after").is_none(), "each run starts at the beginning");
        keys.push(f[0].header("idempotency-key").unwrap().to_string());
    }
    assert_ne!(keys[0], keys[1], "same clock, same after and limit, other key");
}

#[test]
fn rooms_null_in_mail_objects_is_malformed() {
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    let d = eml("n1");
    let p = h.mail(&h.cur, "alice/INBOX/1", &d, None);
    h.mock.add_mail(
        "00000000-0000-4000-9000-00000000e0f1",
        ROOM_A,
        Some(&i3cm_import::transport::mock::fake_mail_key(&d)),
    );
    h.mock.fake.borrow_mut().objects.get_mut("00000000-0000-4000-9000-00000000e0f1").unwrap()["rooms"] = Value::Null;
    let keys = h.keys(&[&p]);
    h.approve();
    assert_eq!(h.simulate_keys(&keys, None), 1);
    let errs = h.latest("mail-simulate")["errors"].clone();
    assert!(errs.as_array().unwrap().iter().any(|e| e["code"] == "snapshot.malformed"), "{errs}");

    // the room of a mailbox: rooms null stops the check
    let h = k012();
    config(&h, &line("INBOX", ""), "");
    h.mail(&h.cur, "alice/INBOX/1", &eml("n2"), None);
    set_rooms(&h, MB_A, Value::Null);
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("response.malformed"));
}

#[test]
fn a_preview_answer_that_is_no_json_object_names_the_at_most_count() {
    for body in [b"not json".to_vec(), b"[1, 2]".to_vec()] {
        let h = preview_scene(10);
        h.mock.rule(Rule::new(
            "POST",
            "/v1/modules/mail/ops/freezeStock",
            vec![Action::Respond(i3cm_import::transport::Response {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body,
            })],
        ));
        assert_eq!(preview(&h, Some(50)), 3);
        let e = h.err.text();
        assert!(e.contains("response.malformed") && e.contains("at most 1 mail may have been frozen"), "{e}");
        assert_eq!(freezes(&h).len(), 1);
    }
}

// ---------------------------------------------------------------- large mails with mail 0.14

/// A harness as [`k012`] with `mail` 0.14: originals over 1 MiB are stored uncut.
fn k014() -> MH {
    let h = k012();
    h.mock.mail_014(1 << 20);
    h
}

/// A mail with an attachment of `n` bytes, base64 in lines of 76.
fn big_eml(n: usize) -> Vec<u8> {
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
    body
}

/// `mail` 0.14 takes a mail without a date with the time of its import: the tool still decides by
/// `source.no_date`, before anything goes up.
#[test]
fn mail_014_undated_mails_follow_the_configuration() {
    // skip: left out and counted, no upload, no import; the bound of its own holds
    let h = k014();
    config(&h, &line("INBOX", ""), "");
    for i in 0..3 {
        h.mail(&h.cur, &format!("alice/INBOX/{i}"), &eml_nodate(&i.to_string()), None);
    }
    h.mail(&h.cur, "alice/INBOX/9", &eml("dated"), None);
    approved(&h);
    assert_eq!(h.apply_n(100), 1, "{}", h.err.text());
    let r = h.latest("mail-apply");
    assert_eq!((r["results"]["no_date"].clone(), r["results"]["created"].clone()), (json!(3), json!(1)));
    assert_eq!(r["results"]["rejected"], json!({"mail.no_date": 3}));
    assert_eq!(h.imports().len(), 1);
    assert_eq!(h.mock.fake.borrow().tickets.len(), 1, "nothing undated goes up");
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    let retry = i3cm_import::mail::ApplyOpts {
        retry_rejected: true,
        max_mails: Some(100),
        ..Default::default()
    };
    assert_eq!(h.apply(retry), 1, "a retry leaves them out as well: {}", h.err.text());
    assert_eq!(h.imports().len(), 1);

    let h = k014();
    config(&h, &line("INBOX", ""), "  max_no_date: 2\n");
    for i in 0..3 {
        h.mail(&h.cur, &format!("alice/INBOX/{i}"), &eml_nodate(&i.to_string()), None);
    }
    approved(&h);
    assert_eq!(h.apply_n(100), 3);
    assert!(h.err.text().contains("apply.no_date_limit"));

    // mtime: sent once, with the file time
    let h = k014();
    let y = h
        .yaml(&line("INBOX", ""), "")
        .replace("  received_at_pointers: [/received]", "  received_at_pointers: [/received]\n  no_date: mtime");
    h.write(&with_ticket_param(&y, "upload"));
    h.mail(&h.cur, "alice/INBOX/1", &eml_nodate("m"), None);
    approved(&h);
    assert_eq!(h.apply_n(100), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 1);
    assert!(imports[0]["receivedAt"].is_string());
    let r = h.latest("mail-apply");
    assert_eq!(
        (r["results"]["no_date_mtime"].clone(), r["results"]["no_date_import_time"].clone()),
        (json!(1), json!(0))
    );

    // a date line without a valid time counts as none, also in a mail the module stores uncut
    let h = k014();
    config(&h, &line("INBOX", ""), "");
    let odd = |tag: &str, more: &str, n: usize| {
        format!(
            "From: a@mail.example\r\nSubject: {tag}\r\n{more}\r\nMessage-ID: <{tag}@mail.example>\r\n\r\n{}\r\n",
            "x".repeat(n)
        )
        .into_bytes()
    };
    h.mail(&h.cur, "alice/INBOX/1", &odd("small", "Date: unreadable", 10), None);
    h.mail(&h.cur, "alice/INBOX/2", &odd("large", "Date: unreadable", 2 << 20), None);
    approved(&h);
    assert_eq!(h.apply_n(100), 1, "{}", h.err.text());
    assert_eq!(h.latest("mail-apply")["results"]["no_date"], 2);
    assert!(h.imports().is_empty());

    // the module finds no date where the tool does: stored with the time of the import, reported loudly
    let h = k014();
    config(&h, &line("INBOX", ""), "");
    let raw = odd("other", "Date: Sat, 31 Jan 2026 10:00:00 +0000\r\nX-Undated: yes", 10);
    h.mail(&h.cur, "alice/INBOX/1", &raw, None);
    approved(&h);
    assert_eq!(h.apply_n(100), 0, "{}", h.err.text());
    let r = h.latest("mail-apply");
    assert_eq!(
        (r["results"]["no_date_import_time"].clone(), r["results"]["created"].clone()),
        (json!(1), json!(1))
    );
    assert!(h.err.text().contains("WARN no_date_import_time"), "{}", h.err.text());

    // an earlier version sent an undated mail and got no answer, and its ticket is gone by now: the
    // mail is not uploaded again
    let h = k014();
    config(&h, &line("INBOX", ""), "");
    let sent = eml_nodate("sent");
    h.mail(&h.cur, "alice/INBOX/1", &sent, None);
    approved(&h);
    let mut e = h.entry(&sent, MB_A);
    e.stage = "uploaded".into();
    e.upload_id = Some("tk_gone".into());
    e.uploaded_at = Some("2026-01-31T09:59:00Z".into());
    e.import_sent_at = Some("2026-01-31T09:59:00Z".into());
    h.state().put(&e).unwrap();
    assert_eq!(h.apply_n(100), 1, "{}", h.err.text());
    assert_eq!(h.latest("mail-apply")["results"]["no_date"], 1);
    assert!(h.mock.created_docs().is_empty());
    assert!(h.mock.fake.borrow().tickets.is_empty(), "nothing goes up again");
}

#[test]
fn mail_014_takes_a_large_mail_as_one_upload() {
    let h = k014();
    let big = big_eml(5 << 20);
    let small = eml("small");
    let pb = h.mail(&h.cur, "alice/INBOX/1", &big, None);
    h.mail(&h.cur, "alice/INBOX/2", &small, None);
    put_pdf(&pb, "big");
    // a bound below the mail, no switch for large mails: below mail 0.14 it would be left out
    arc_config(&h, &line("INBOX", ""), "  max_original_bytes: 4194304\n");
    approved(&h);
    let s = h.latest("mail-simulate");
    assert_eq!(s["counts"]["new"], 2, "{}", s["counts"]);
    assert_eq!(s["not_imported"]["mails_too_large"]["count"], 0);
    assert_eq!(s["not_imported"]["archive_pdfs_too_large"]["count"], 0);
    assert!(s["pending"].get("mail_too_large").is_none(), "{}", s["pending"]);

    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    for b in &imports {
        assert!(b.get("stripped").is_none() && b.get("parts").is_none(), "{b}");
    }
    let mut keys: Vec<&str> = imports[0].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["filename", "folder", "mailbox", "upload"]);
    assert_eq!(h.mock.fake.borrow().tickets.len(), 2, "one upload per mail");
    let e = h.entry(&big, MB_A);
    assert_eq!((e.frozen, e.waiting.as_deref()), (Some(false), Some("cut")));
    assert_eq!(e.import_result.as_deref(), Some("created"));
    let r = h.latest("mail-apply");
    let res = &r["results"];
    assert_eq!(
        (res["created"].clone(), res["uncut"].clone(), res["large"].clone()),
        (json!(2), json!(1), json!(0)),
        "{res}"
    );
    assert_eq!(res["not_frozen"], json!({"folder": 0, "tnef": 0, "cut": 1, "other": 0}));
    // no archive task until it is cut: passed over as waiting, no upload, no error
    assert_eq!(res["archive"]["skipped"]["waiting_cut"], 1, "{}", res["archive"]);
    assert_eq!(pdf_uploads(&h), 0);
    assert!(stores(&h).is_empty());

    // a later run of the archive step reads the mail: still waiting for its cut
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    assert_eq!(arc_report(&h)["skipped"]["waiting_cut"], 1);
    assert_eq!(pdf_uploads(&h), 0);
}

#[test]
fn mail_013_still_cuts_a_large_mail() {
    let h = k012();
    {
        let mut f = h.mock.fake.borrow_mut();
        for m in f.modules.as_array_mut().unwrap() {
            if m["name"] == "mail" {
                m["version"] = json!("0.13.2");
            }
        }
    }
    let big = big_eml(5 << 20);
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "  max_original_bytes: 4194304\n");
    h.approve();
    assert_eq!(h.simulate(), 1, "left out without the switch");
    assert_eq!(h.latest("mail-simulate")["not_imported"]["mails_too_large"]["count"], 1);
    config(&h, &line("INBOX", ""), "  max_original_bytes: 4194304\n  max_large_original_bytes: 104857600\n");
    approved(&h);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 1);
    assert!(imports[0].get("stripped").is_some() && imports[0]["parts"].as_array().is_some_and(|p| p.len() == 1));
    let r = h.latest("mail-apply");
    assert_eq!((r["results"]["large"].clone(), r["results"]["uncut"].clone()), (json!(1), json!(0)));
    assert!(r["results"]["not_frozen"].get("cut").is_none());
}

/// A large mail (cut by the tool) on a kernel that releases tickets.
fn large_013() -> (MH, Vec<u8>) {
    let h = k012();
    h.mock.releases();
    {
        let mut f = h.mock.fake.borrow_mut();
        for m in f.modules.as_array_mut().unwrap() {
            if m["name"] == "mail" {
                m["version"] = json!("0.13.2");
            }
        }
    }
    let big = big_eml(5 << 20);
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "  max_original_bytes: 4194304\n  max_large_original_bytes: 104857600\n");
    approved(&h);
    (h, big)
}

fn released(h: &MH) -> Vec<String> {
    h.log()
        .iter()
        .filter(|l| l.is("POST", "/v1/tickets/release"))
        .map(|l| l.json()["ticket"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn uploads_of_a_large_mail_are_released_after_a_final_answer_only() {
    let handles = |b: &Value| {
        (
            b["stripped"].as_str().unwrap().to_string(),
            b["parts"][0]["upload"].as_str().unwrap().to_string(),
        )
    };
    // created: the parts belong to the mail, the stripped copy was only read
    let (h, _) = large_013();
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let (stripped, _) = handles(&h.imports()[0]);
    assert_eq!(released(&h), [stripped]);
    let r = h.latest("mail-apply");
    assert_eq!(
        (r["results"]["uploads_deleted"].clone(), r["results"]["orphan_uploads"].clone()),
        (json!(1), json!(0))
    );

    // a duplicate: original, stripped copy and part are not needed
    let (h, _) = large_013();
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(409, "mail.duplicate"))],
    ));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let (stripped, part) = handles(&h.imports()[0]);
    let sent = released(&h);
    assert_eq!(sent.len(), 3);
    assert!(sent.contains(&stripped) && sent.contains(&part));
    assert!(h.state().orphans().unwrap().is_empty());

    // no final answer: the order may still take the tickets, so none is released
    for (answer, code) in [(err(409, "idempotency.in_progress"), 1), (err(503, "tenant.busy"), 3)] {
        let (h, big) = large_013();
        h.mock.rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Respond(answer); 12]));
        assert_eq!(h.apply_n(10), code, "{}", h.err.text());
        assert!(released(&h).is_empty());
        assert_eq!(h.state().orphans().unwrap().len(), 2, "stripped copy and part expire by themselves");
        assert_eq!(h.entry(&big, MB_A).stage, "uploaded");
    }
}

#[test]
fn a_stop_leaves_no_unrecorded_uploads_of_a_large_mail() {
    let busy = || vec![Action::Respond(err(503, "tenant.busy")); 60];
    // a release takes "busy" as a refusal; this code stops the run
    let halt = || vec![Action::Respond(err(503, "tenant.upgrade_pending")); 60];
    // the original and the stripped copy go up, the part meets a stop: no order names the copy yet
    let part_stops = |h: &MH| {
        let mut a = vec![Action::Forward, Action::Forward];
        a.extend(busy());
        h.mock.rule(Rule::new("POST", "/upload/", a));
    };
    let (h, big) = large_013();
    part_stops(&h);
    assert_eq!(h.apply_n(10), 3, "{}", h.err.text());
    assert!(h.imports().is_empty());
    assert_eq!(released(&h).len(), 1, "the stripped copy");
    assert!(h.state().orphans().unwrap().is_empty());
    let e = h.entry(&big, MB_A);
    assert_eq!(e.stage, "uploaded", "the original keeps its ticket");
    assert_ne!(e.upload_id.as_deref(), Some(released(&h)[0].as_str()));

    // the release stops as well: the copy is recorded
    let (h, big) = large_013();
    part_stops(&h);
    h.mock.rule(Rule::new("POST", "/v1/tickets/release", halt()));
    assert_eq!(h.apply_n(10), 3, "{}", h.err.text());
    assert_eq!(h.latest("mail-apply")["results"]["stopped"], "tenant.busy", "the first stop is reported");
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].2, "large_mail");
    assert_ne!(h.entry(&big, MB_A).upload_id.as_deref(), Some(orphans[0].0.as_str()));

    // a duplicate whose releases stop: copy and part are both recorded, with their sizes
    let (h, big) = large_013();
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(409, "mail.duplicate"))],
    ));
    h.mock.rule(Rule::new("POST", "/v1/tickets/release", halt()));
    assert_eq!(h.apply_n(10), 3, "{}", h.err.text());
    let b = &h.imports()[0];
    let orphans = h.state().orphans().unwrap();
    for handle in [&b["stripped"], &b["parts"][0]["upload"]] {
        let o = orphans.iter().find(|o| Some(o.0.as_str()) == handle.as_str());
        assert!(o.is_some_and(|o| o.3 > 0), "{handle} in {orphans:?}");
    }
    let e = h.entry(&big, MB_A);
    assert_eq!((e.stage.as_str(), e.upload_id.as_deref()), ("uploaded", b["upload"].as_str()));

    // a kernel that stays busy is asked for one release only, with its repeats
    let (h, _) = large_013();
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(err(409, "mail.duplicate"))],
    ));
    h.mock.rule(Rule::new("POST", "/v1/tickets/release", busy()));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let mut asked = released(&h);
    asked.dedup();
    assert_eq!(asked.len(), 1);
    assert_eq!(h.state().orphans().unwrap().len(), 3);
}

#[test]
fn a_part_whose_upload_fails_is_released_or_recorded() {
    // the kernel stored other bytes for the part: its ticket and the stripped copy are released
    let (h, _) = large_013();
    let other = json_response(200, json!({"ticket": "tk_other", "sha256": "00"}));
    h.mock
        .rule(Rule::new("POST", "/upload/", vec![Action::Forward, Action::Forward, Action::Respond(other)]));
    h.apply_n(10);
    assert!(h.imports().is_empty());
    let sent = released(&h);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.contains(&"tk_other".to_string()));

    // a stop in the middle of an upload session of the part: the session is recorded
    let (h, big) = large_013();
    h.single_limit.set(1 << 20);
    let mut a = vec![Action::Forward, Action::Forward, Action::Forward];
    a.extend(vec![Action::Respond(err(503, "tenant.busy")); 60]);
    // original: open and complete; part: open, then the stop at complete
    h.mock.rule(Rule::new("POST", "/upload/t-1/sessions", a));
    assert_eq!(h.apply_n(10), 3, "{}", h.err.text());
    assert!(h.imports().is_empty());
    assert_eq!(released(&h).len(), 1, "the stripped copy");
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 1, "{orphans:?}");
    assert!(!orphans[0].0.starts_with("tk_") && orphans[0].3 > 1 << 20, "{orphans:?}");
    assert_eq!(h.entry(&big, MB_A).stage, "uploaded");
}

#[test]
fn an_archive_pdf_not_needed_any_more_is_released() {
    let h = k012();
    h.mock.releases();
    stock(&h, 1);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/storeArchivePdf", vec![Action::Hook(worker_won)]));
    assert_eq!(arc_run(&h, Some(10)), 0, "{}", h.err.text());
    let sent = stores(&h);
    assert_eq!(sent.len(), 1);
    assert_eq!(released(&h), [sent[0]["upload"].as_str().unwrap()]);
    assert!(h.state().orphans().unwrap().is_empty());
    assert_eq!(arc_report(&h)["lost_race"], 1);
}

#[test]
fn mail_014_keeps_the_archive_pdf_bound() {
    // `storeArchivePdf` takes at most 16 MiB also from mail 0.14 on: the PDF is still left out
    let h = k014();
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("a"), None);
    let f = std::fs::File::create(p.parent().unwrap().join("archive.pdf")).unwrap();
    f.set_len(i3cm_import::config::ARCHIVE_PDF_LIMIT + 1).unwrap();
    arc_config(&h, &line("INBOX", ""), "");
    h.approve();
    assert_eq!(h.simulate(), 1, "{}", h.err.text());
    assert_eq!(h.latest("mail-simulate")["not_imported"]["archive_pdfs_too_large"]["count"], 1);
}

/// Writes an archive PDF of `len` bytes beside an original: `%PDF-` and a sparse rest.
fn put_large_pdf(original: &Path, len: u64) {
    let p = original.parent().unwrap().join("archive.pdf");
    std::fs::write(&p, b"%PDF-1.7 large\n").unwrap();
    std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(len).unwrap();
}

#[test]
fn mail_015_carries_archive_pdfs_of_any_size() {
    let h = k012();
    h.mock.mail_015(1 << 20);
    let len = i3cm_import::config::ARCHIVE_PDF_LIMIT + 1;
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("a"), None);
    put_large_pdf(&p, len);
    arc_config(&h, &line("INBOX", ""), "");
    approved(&h);
    let s = h.latest("mail-simulate");
    let n = &s["not_imported"]["archive_pdfs_too_large"];
    assert_eq!((n["count"].clone(), n["limit"].clone()), (json!(0), Value::Null), "{n}");
    assert_eq!(s["archive_pdf"]["too_large"], 0);
    assert!(s["pending"].get("archive_pdf_too_large").is_none(), "{}", s["pending"]);
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(pdf_uploads(&h), 1);
    assert_eq!(stores(&h).len(), 1);
    let r = arc_report(&h);
    assert_eq!((r["stored"].clone(), r["too_large"].clone()), (json!(1), json!(0)), "{r}");
    let id = h.mock.created_mails()[0].clone();
    assert!(h.mock.fake.borrow().archive_pdfs.contains_key(&id));

    // the kernel's maxSize still applies: rejected, listed, exit 1
    let h = k012();
    h.mock.mail_015(1 << 20);
    h.mock.fake.borrow_mut().max_size = len - 1;
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("a"), None);
    put_large_pdf(&p, len);
    arc_config(&h, &line("INBOX", ""), "");
    approved(&h);
    assert_eq!(h.apply_n(10), 1, "{}", h.err.text());
    assert!(stores(&h).is_empty());
    assert_eq!(arc_report(&h)["rejected"]["upload.too_large"], 1, "{}", arc_report(&h));

    // a pre-release of 0.15.0 counts as below: left out as before
    let h = k012();
    h.mock.mail_015(1 << 20);
    for m in h.mock.fake.borrow_mut().modules.as_array_mut().unwrap() {
        if m["name"] == "mail" {
            m["version"] = json!("0.15.0-rc1");
        }
    }
    let p = h.mail(&h.cur, "alice/INBOX/1", &eml("a"), None);
    put_large_pdf(&p, len);
    arc_config(&h, &line("INBOX", ""), "");
    h.approve();
    assert_eq!(h.simulate(), 1, "{}", h.err.text());
    assert_eq!(h.latest("mail-simulate")["not_imported"]["archive_pdfs_too_large"]["count"], 1);
}

/// The module stores the mail, then the kernel forgets the key and the answer is lost (503).
fn store_then_forget(f: &mut Fake, req: &Request) -> Option<i3cm_import::transport::Response> {
    let _ = f.handle(req);
    f.idem.clear();
    Some(error_response(503, "server.unavailable", json!({})))
}

#[test]
fn mail_014_repeat_of_an_uncut_import_finds_the_same_mail() {
    // the kernel holds the answer for the key: the repeat gets `cut: "pending"` again, counted once
    let h = k014();
    let big = big_eml(2 << 20);
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "");
    approved(&h);
    h.mock.rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::ForwardThenNetwork]));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    assert_eq!(h.mock.created_mails().len(), 1);
    let r = h.latest("mail-apply");
    assert_eq!((r["results"]["created"].clone(), r["results"]["uncut"].clone()), (json!(1), json!(1)));

    // the kernel forgot the key: the module finds the same original (`mail.duplicate`)
    let h = k014();
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "");
    approved(&h);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/mail/ops/import", vec![Action::Hook(store_then_forget)]));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let created = h.mock.created_mails();
    assert_eq!(created.len(), 1, "no second mail");
    let e = h.entry(&big, MB_A);
    assert_eq!(
        (e.stage.as_str(), e.import_result.as_deref(), e.object_id.as_deref()),
        ("imported", Some("existing"), Some(created[0].as_str()))
    );
    let r = h.latest("mail-apply");
    assert_eq!(
        (r["results"]["created"].clone(), r["results"]["existing"].clone(), r["results"]["uncut"].clone()),
        (json!(0), json!(1), json!(0))
    );

    // `integrity.not_unique` that names the mail counts as existing too
    let h = k014();
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "");
    approved(&h);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(i3cm_import::transport::mock::error_response(
            409,
            "integrity.not_unique",
            json!({"existing": "doc-other"}),
        ))],
    ));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let e = h.entry(&big, MB_A);
    assert_eq!((e.import_result.as_deref(), e.object_id.as_deref()), (Some("existing"), Some("doc-other")));
    assert_eq!(h.latest("mail-apply")["results"]["existing_unnamed"], 0);

    // without `params.existing` (the caller may not read that mail): existing without an id, counted
    let h = k014();
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "");
    approved(&h);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(i3cm_import::transport::mock::error_response(
            409,
            "integrity.not_unique",
            json!({"type": "mail:Mail", "attribute": "contentHash", "id": "doc-rejected"}),
        ))],
    ));
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let e = h.entry(&big, MB_A);
    assert_eq!(
        (e.stage.as_str(), e.import_result.as_deref(), e.object_id.as_deref()),
        ("imported", Some("existing"), None)
    );
    let r = h.latest("mail-apply");
    let res = &r["results"];
    assert_eq!(
        (
            res["existing"].clone(),
            res["existing_unnamed"].clone(),
            res["created"].clone(),
            res["uncut"].clone()
        ),
        (json!(1), json!(1), json!(0), json!(0))
    );
    assert_eq!(h.imports().len(), 1, "not sent again");

    // below mail 0.14 the same answer leaves the mail open, as before
    let h = k012();
    h.mail(&h.cur, "alice/INBOX/1", &big, None);
    config(&h, &line("INBOX", ""), "");
    approved(&h);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/mail/ops/import",
        vec![Action::Respond(i3cm_import::transport::mock::error_response(
            409,
            "integrity.not_unique",
            json!({}),
        ))],
    ));
    assert_eq!(h.apply_n(10), 1, "{}", h.err.text());
    assert_ne!(h.entry(&big, MB_A).stage, "imported");
}
