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
