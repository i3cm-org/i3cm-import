//! Acceptance cases for mails against `mail` 0.16, where mails freeze last: the archive PDF goes
//! along with the import, mails already stored get it with `attachArchivePdf`, and the tool freezes
//! nothing. Against the fake kernel; every mail here is invented.

mod common;

use std::path::{Path, PathBuf};

use common::mail::*;
use common::{err, sha};
use i3cm_import::mail::{ApplyOpts, CheckOpts, Command};
use i3cm_import::transport::mock::{Action, Fake, Logged, Rule, error_response};
use i3cm_import::transport::{Request, Response};
use serde_json::{Value, json};

const IMPORT: &str = "/v1/modules/mail/ops/import";
const ATTACH: &str = "/v1/modules/mail/ops/attachArchivePdf";
const STORE: &str = "/v1/modules/mail/ops/storeArchivePdf";

/// Alice's INBOX, and her drafts in a folder of that kind.
const LINES: &str = r#"  - { source: "*/alice/INBOX", mailbox: 00000000-0000-4000-8000-0000000000a1 }
  - { source: "*/alice/DRAFT", mailbox: 00000000-0000-4000-8000-0000000000a1, kind: drafts, folder: Drafts }
"#;

fn k016() -> MH {
    let h = MH::new();
    h.mock.tickets(Some("0.6.0"));
    h.mock.rooms();
    h.mock.releases();
    h.mock.mail_016(100_000);
    h.mock.fake.borrow_mut().ticket_param = "ticket".into();
    let y = h
        .yaml(LINES, "include: { drafts: true }\n")
        .replacen("  token_file:", "  ticket_param: ticket\n  token_file:", 1)
        .replace(
            "  received_at_pointers: [/received]",
            "  received_at_pointers: [/received]\n  archive_pdf: archive.pdf",
        );
    h.write(&y);
    h
}

fn pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.7 archive copy {tag}\n").into_bytes()
}

fn put_pdf(original: &Path, data: &[u8]) {
    std::fs::write(original.parent().unwrap().join("archive.pdf"), data).unwrap();
}

/// A mail in alice's INBOX with its archive PDF.
fn mail_with_pdf(h: &MH, tag: &str) -> (Vec<u8>, PathBuf) {
    let d = eml(tag);
    let p = h.mail(&h.cur, &format!("alice/INBOX/{tag}"), &d, None);
    put_pdf(&p, &pdf(tag));
    (d, p)
}

fn calls(h: &MH, path: &str) -> Vec<Logged> {
    h.log().into_iter().filter(|l| l.is("POST", path)).collect()
}

fn pdf_uploads(h: &MH) -> usize {
    h.log().iter().filter(|l| l.is("POST", "/upload/") && l.body.starts_with(b"%PDF")).count()
}

fn released(h: &MH) -> usize {
    calls(h, "/v1/tickets/release").len()
}

fn results(h: &MH) -> Value {
    h.latest("mail-apply")["results"].clone()
}

fn arc_entry(h: &MH, data: &[u8]) -> Option<i3cm_import::state::Entry> {
    h.state().get(&format!("{}|{MB_A}|archive", sha(data))).unwrap()
}

/// A further run with these options, after a fresh simulate.
fn again(h: &MH, o: ApplyOpts) -> i32 {
    h.advance(60);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.clear_log();
    h.apply(o)
}

fn archive_only() -> ApplyOpts {
    ApplyOpts {
        archive_only: true,
        max_mails: Some(100),
        ..Default::default()
    }
}

#[test]
fn the_archive_pdf_goes_along_with_the_import() {
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "p1");
    // drafts get their archive PDF as well: every folder freezes
    let d = eml("p2");
    let p = h.mail(&h.cur, "alice/DRAFT/1", &d, None);
    put_pdf(&p, &pdf("p2"));
    // and a mail without one
    h.mail(&h.cur, "alice/INBOX/p3", &eml("p3"), None);
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());

    assert_eq!((calls(&h, IMPORT).len(), pdf_uploads(&h)), (3, 2));
    assert!(calls(&h, ATTACH).is_empty() && calls(&h, STORE).is_empty());
    let with: Vec<Value> = h.imports().into_iter().filter(|b| b.get("archivePdf").is_some()).collect();
    assert_eq!(with.len(), 2);
    for tag in ["p1", "p2"] {
        assert!(
            with.iter()
                .any(|b| b["archivePdf"]["sha256"] == sha(&pdf(tag)).as_str() && b["archivePdf"]["ticket"].is_string())
        );
    }
    let r = results(&h);
    assert_eq!(r["created"], 3);
    assert_eq!((r["archive"]["stored"].clone(), r["archive"]["with_import"].clone()), (json!(2), json!(2)));
    assert_eq!(
        (r["archive"]["missing"].clone(), r["archive"]["contract"].clone()),
        (json!(1), json!("mail-0.16"))
    );
    assert_eq!((r["waiting"]["none"].clone(), r["waiting"]["archive"].clone()), (json!(2), json!(1)));
    assert!(r.get("not_frozen").is_none(), "an open mail is the normal case");
    assert_eq!(h.latest("mail-apply")["archive_pdf"]["excluded_folder"], 0);
    let e = arc_entry(&h, &a).unwrap();
    assert_eq!((e.stage.as_str(), e.import_result.as_deref()), ("imported", Some("stored")));
    assert!(e.object_id.is_some());

    // nothing is left for a run that only carries archive PDFs
    assert_eq!(again(&h, archive_only()), 0, "{}", h.err.text());
    assert_eq!((pdf_uploads(&h), calls(&h, ATTACH).len()), (0, 0));
}

#[test]
fn a_refused_archive_pdf_does_not_keep_the_mail_out() {
    let h = k016();
    let (a, p) = mail_with_pdf(&h, "r1");
    put_pdf(&p, b"no pdf at all");
    assert_eq!(approved_run(&h, 10), 1);
    let b = h.imports();
    assert_eq!(b.len(), 2);
    assert!(b[0].get("archivePdf").is_some() && b[1].get("archivePdf").is_none());
    let keys = h.import_keys();
    assert_ne!(keys[0], keys[1], "another body needs another key");
    let r = results(&h);
    assert_eq!((r["created"].clone(), r["archive"]["rejected"]["mail.not_a_pdf"].clone()), (json!(1), json!(1)));
    assert_eq!((released(&h), calls(&h, ATTACH).len()), (1, 0));
    assert_eq!(h.entry(&a, MB_A).stage, "imported");

    // any refusal that names the archive PDF does the same
    let h2 = k016();
    mail_with_pdf(&h2, "r2");
    h2.mock.rule(Rule::new("POST", IMPORT, vec![Action::Respond(err(422, "mail.bad_archive_ref"))]));
    assert_eq!(approved_run(&h2, 10), 1);
    assert_eq!((results(&h2)["created"].clone(), released(&h2)), (json!(1), 1));

    // with a proper file it is carried over later
    put_pdf(&p, &pdf("r1"));
    let o = ApplyOpts {
        retry_rejected: true,
        ..archive_only()
    };
    assert_eq!(again(&h, o), 0, "{}", h.err.text());
    assert_eq!(calls(&h, ATTACH).len(), 1);
    assert_eq!(arc_entry(&h, &a).unwrap().import_result.as_deref(), Some("stored"));
}

#[test]
fn after_a_timeout_the_mail_goes_in_alone_and_keeps_its_ticket() {
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "t1");
    let timeout = || Action::Respond(err(504, "module.timeout"));
    h.mock.rule(Rule::new("POST", IMPORT, vec![timeout(), timeout()]));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let b = h.imports();
    assert_eq!(b.len(), 3);
    assert!(b[2].get("archivePdf").is_none());
    let at = calls(&h, ATTACH);
    assert_eq!((at.len(), pdf_uploads(&h)), (1, 1));
    assert_eq!(at[0].json()["ticket"], b[0]["archivePdf"]["ticket"]);
    let r = results(&h);
    assert_eq!((r["archive"]["stored"].clone(), r["archive"]["with_import"].clone()), (json!(1), json!(0)));
    assert_eq!(arc_entry(&h, &a).unwrap().stage, "imported");
}

#[test]
fn an_import_whose_answer_was_lost_is_repeated_unchanged() {
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "l1");
    h.approve();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.rule(Rule::new("POST", IMPORT, vec![Action::ForwardThenPanic]));
    h.apply_crash(ApplyOpts {
        max_mails: Some(10),
        ..Default::default()
    });
    assert_eq!(h.apply_n(10), 0, "{}", h.err.text());
    let (b, k) = (h.imports(), h.import_keys());
    assert_eq!((b.len(), pdf_uploads(&h)), (2, 1));
    assert_eq!((&b[0], &k[0]), (&b[1], &k[1]));
    assert_eq!(h.mock.created_mails().len(), 1);
    assert_eq!(results(&h)["archive"]["with_import"], 1);
    assert_eq!(arc_entry(&h, &a).unwrap().import_result.as_deref(), Some("stored"));
}

#[test]
fn a_lost_ticket_sends_the_mail_alone_and_attaches_the_pdf() {
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "g1");
    h.mock.rule(Rule::new("POST", IMPORT, vec![Action::Respond(err(409, "ticket.invalid"))]));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let b = h.imports();
    assert_eq!(b.len(), 2);
    assert!(b[1].get("archivePdf").is_none(), "the archive PDF cannot keep the mail out");
    // the ticket of the archive PDF still works; the mail's own was not used either and is released
    assert_eq!((pdf_uploads(&h), calls(&h, ATTACH).len(), released(&h)), (1, 1, 1));
    assert_eq!(arc_entry(&h, &a).unwrap().import_result.as_deref(), Some("stored"));

    // it was the ticket of the archive PDF: found out when it is handed over
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "g2");
    h.mock.rule(Rule::new("POST", IMPORT, vec![Action::Respond(err(409, "ticket.invalid"))]));
    h.mock.rule(Rule::new("POST", ATTACH, vec![Action::Respond(err(409, "ticket.invalid"))]));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    assert_eq!((pdf_uploads(&h), calls(&h, ATTACH).len()), (2, 2));
    assert_eq!(arc_entry(&h, &a).unwrap().import_result.as_deref(), Some("stored"));
}

/// A mail whose upload is gone twice is refused, and the ticket of its archive PDF is released.
#[test]
fn a_mail_lost_twice_keeps_no_ticket_of_its_pdf() {
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "g3");
    let gone = || Action::Respond(err(409, "ticket.invalid"));
    h.mock.rule(Rule::new("POST", IMPORT, vec![gone(), gone()]));
    assert_eq!(approved_run(&h, 10), 1);
    assert_eq!(results(&h)["rejected"]["ticket.invalid"], 1);
    assert!(arc_entry(&h, &a).unwrap().upload_id.is_none());
}

fn stored_then_timeout(f: &mut Fake, req: &Request) -> Option<Response> {
    let _ = f.handle(req);
    Some(err(504, "module.timeout"))
}

/// The import ran through although it answered `module.timeout` twice: the mail is found, and its
/// archive PDF is counted as stored by this run.
#[test]
fn a_timeout_after_the_store_loses_and_doubles_nothing() {
    let h = k016();
    let (a, _) = mail_with_pdf(&h, "t2");
    let timeout = Action::Respond(err(504, "module.timeout"));
    h.mock.rule(Rule::new("POST", IMPORT, vec![Action::Hook(stored_then_timeout), timeout]));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    assert_eq!(h.mock.created_mails().len(), 1);
    assert_eq!((pdf_uploads(&h), calls(&h, ATTACH).len()), (1, 0));
    let r = results(&h);
    assert_eq!((r["archive"]["stored"].clone(), r["archive"]["existing"].clone()), (json!(1), json!(0)));
    assert_eq!(arc_entry(&h, &a).unwrap().import_result.as_deref(), Some("stored"));
}

#[test]
fn a_mail_refused_for_good_releases_the_ticket_of_its_pdf() {
    let h = k016();
    // no Subject: the fake module cannot read it
    let d = b"From: a@mail.example\r\nDate: Sat, 31 Jan 2026 10:00:00 +0000\r\n\r\nBody\r\n".to_vec();
    let p = h.mail(&h.cur, "alice/INBOX/u1", &d, None);
    put_pdf(&p, &pdf("u1"));
    assert_eq!(approved_run(&h, 10), 1);
    assert_eq!(results(&h)["rejected"]["mail.unparsable"], 1);
    assert_eq!(released(&h), 2, "the original and the archive PDF");
    assert!(arc_entry(&h, &d).unwrap().upload_id.is_none());
}

/// Mails imported before their archive PDFs appeared: open, waiting for the archive worker.
fn stock(h: &MH, n: usize) -> Vec<(Vec<u8>, String)> {
    let mut paths = Vec::new();
    for i in 0..n {
        let d = eml(&format!("s{i}"));
        paths.push((h.mail(&h.cur, &format!("alice/INBOX/{i:03}"), &d, None), d));
    }
    assert_eq!(approved_run(h, 100), 0, "{}", h.err.text());
    let ids = h.mock.created_mails();
    paths
        .into_iter()
        .zip(ids)
        .enumerate()
        .map(|(i, ((p, d), id))| {
            put_pdf(&p, &pdf(&format!("s{i}")));
            (d, id)
        })
        .collect()
}

#[test]
fn mails_already_stored_get_their_pdf_attached_open_or_frozen() {
    let h = k016();
    let s = stock(&h, 4);
    {
        let mut f = h.mock.fake.borrow_mut();
        // the second is frozen with an open archive PDF, the third got its PDF from the worker
        f.objects.get_mut(&s[1].1).unwrap()["frozen"] = json!(true);
        for (i, state) in [(1, "open"), (2, "done")] {
            let id = format!("00000000-0000-4000-8000-00000000f00{i}");
            f.objects.insert(
                id.clone(),
                json!({"id": id, "room": ROOM_A, "types": [{"type": "mail:ArchivePdf"}],
                       "parts": [{"type": "mail:ArchivePdf", "attributes": {"state": state}}]}),
            );
            f.ends.insert((s[i].1.clone(), "archiveCopies".to_string()), vec![id]);
        }
    }
    // a plain apply starts nothing for them, and the first run needs a bound
    assert_eq!(again(&h, ApplyOpts::default()), 0, "{}", h.err.text());
    assert_eq!((pdf_uploads(&h), calls(&h, ATTACH).len()), (0, 0));
    let unbounded = ApplyOpts {
        archive_only: true,
        ..Default::default()
    };
    assert_eq!(again(&h, unbounded), 2);
    assert!(h.err.text().contains("apply.first_run_unbounded"));

    assert_eq!(again(&h, archive_only()), 0, "{}", h.err.text());
    let at = calls(&h, ATTACH);
    assert_eq!((at.len(), pdf_uploads(&h)), (3, 3), "nothing goes up for a mail that has its PDF");
    assert!(at.iter().all(|l| l.json()["mail"] != s[2].1.as_str()));
    let r = results(&h)["archive"].clone();
    assert_eq!(
        (r["stored"].clone(), r["existing"].clone(), r["with_import"].clone()),
        (json!(3), json!(1), json!(0))
    );
    assert!(calls(&h, STORE).is_empty());
}

#[test]
fn a_mail_found_in_the_mailbox_gets_the_pdf_that_is_already_up() {
    let h = k016();
    let s = stock(&h, 1);
    std::fs::remove_dir_all(&h.state_dir).unwrap();
    h.mock.clear_log();
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let r = results(&h);
    assert_eq!((r["existing"].clone(), r["archive"]["stored"].clone()), (json!(1), json!(1)));
    let at = calls(&h, ATTACH);
    assert_eq!((at.len(), pdf_uploads(&h)), (1, 1));
    assert_eq!(at[0].json()["mail"], s[0].1.as_str());
}

#[test]
fn another_variant_in_the_target_gets_no_pdf() {
    let h = k016();
    h.mail(&h.old, "alice/INBOX/1", &eml_variant("v1", "x"), None);
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    std::fs::remove_dir_all(&h.state_dir).unwrap();
    std::fs::remove_dir_all(h.old.join("alice")).unwrap();
    let (a, _) = mail_with_pdf(&h, "v1");
    h.mock.clear_log();
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let r = results(&h);
    assert_eq!((r["existing"].clone(), r["archive"]["skipped"]["other_variant"].clone()), (json!(1), json!(1)));
    assert!(calls(&h, ATTACH).is_empty());
    assert!(arc_entry(&h, &a).unwrap().upload_id.is_none(), "the ticket is released");
}

#[test]
fn a_locked_mail_stays_open_and_a_missing_right_ends_the_step() {
    let h = k016();
    let s = stock(&h, 3);
    h.mock.rule(Rule::new("POST", ATTACH, vec![Action::Respond(err(409, "lock.held"))]));
    assert_eq!(again(&h, archive_only()), 1);
    let r = results(&h)["archive"].clone();
    assert_eq!((r["open"]["lock.held"].clone(), r["stored"].clone()), (json!(1), json!(2)));
    // the next run of any kind carries it on with the same ticket
    assert_eq!(again(&h, ApplyOpts::default()), 0, "{}", h.err.text());
    assert_eq!((pdf_uploads(&h), calls(&h, ATTACH).len()), (0, 1));
    assert!(s.iter().all(|(d, _)| arc_entry(&h, d).unwrap().stage == "imported"));

    let h = k016();
    stock(&h, 3);
    h.mock.rule(Rule::new(
        "POST",
        ATTACH,
        vec![Action::Respond(error_response(404, "mail.not_importer", json!({})))],
    ));
    assert_eq!(again(&h, archive_only()), 1);
    assert_eq!((calls(&h, ATTACH).len(), pdf_uploads(&h)), (1, 1));
    assert_eq!(results(&h)["archive"]["stopped"], "mail.not_importer");
}

#[test]
fn an_uncut_mail_takes_its_pdf_too() {
    let h = k016();
    let mut d = eml("c1");
    d.extend(vec![b'x'; 120_000]);
    let p = h.mail(&h.cur, "alice/INBOX/c1", &d, None);
    put_pdf(&p, &pdf("c1"));
    assert_eq!(approved_run(&h, 10), 0, "{}", h.err.text());
    let r = results(&h);
    assert_eq!((r["uncut"].clone(), r["waiting"]["cut"].clone()), (json!(1), json!(1)));
    // the answer does not name the archive PDF; it is found at the mail, and its ticket is used up
    assert_eq!((r["archive"]["stored"].clone(), r["archive"]["with_import"].clone()), (json!(1), json!(1)));
    assert!(calls(&h, ATTACH).is_empty());
}

#[test]
fn freezing_is_left_to_the_module() {
    let h = k016();
    h.mock.freeze_op();
    stock(&h, 1);
    let y = h.text();
    let start = y.find("approval:").unwrap();
    let end = start + y[start..].find(" }").unwrap();
    h.write(&format!("{}, freeze_stock: {{ by: \"owner\", date: \"2026-01-30\" }}{}", &y[..end], &y[end..]));
    let o = ApplyOpts {
        freeze_stock: true,
        max_freeze: Some(10),
        ..archive_only()
    };
    assert_eq!(again(&h, o), 2);
    assert!(
        h.err.text().contains("archive.freeze_unsupported") && h.err.text().contains("mail-0.16"),
        "{}",
        h.err.text()
    );
    assert_eq!(
        h.run(Command::CheckWith(CheckOpts {
            freeze_preview: true,
            max_freeze: Some(10),
        })),
        2
    );
    assert!(calls(&h, "/v1/modules/mail/ops/freezeStock").is_empty());
}

/// A mail without a date is left out under `no_date: skip`: its archive PDF does not go up, and one an
/// earlier run uploaded (under another configuration) gives its ticket back.
#[test]
fn an_undated_mail_leaves_no_ticket_of_its_pdf() {
    let undated = b"From: a@mail.example\r\nSubject: undated\r\nMessage-ID: <u@mail.example>\r\n\r\nBody\r\n".to_vec();
    let h = k016();
    let p = h.mail(&h.cur, "alice/INBOX/u", &undated, None);
    put_pdf(&p, &pdf("u"));
    assert_eq!(approved_run(&h, 10), 1, "{}", h.err.text());
    assert_eq!((results(&h)["no_date"].clone(), h.imports().len(), pdf_uploads(&h)), (json!(1), 0, 0));

    // a run with `mtime` stops after the uploads; then the configuration changes to `skip`
    let h = k016();
    let skip = h.text();
    h.write(&skip.replace("  archive_pdf: archive.pdf", "  archive_pdf: archive.pdf\n  no_date: mtime"));
    let p = h.mail(&h.cur, "alice/INBOX/u", &undated, None);
    put_pdf(&p, &pdf("u"));
    let refused = error_response(409, "dms.channel_paused", json!({}));
    h.mock.rule(Rule::new("POST", IMPORT, vec![Action::Respond(refused)]));
    assert_eq!(approved_run(&h, 10), 3, "{}", h.err.text());
    assert_eq!(arc_entry(&h, &undated).unwrap().stage, "uploaded");
    // the ticket of the mail is gone by now, the one of its archive PDF is not
    let mut e = h.entry(&undated, MB_A);
    assert_eq!(e.stage, "uploaded");
    e.upload_id = Some("tk_gone".into());
    h.state().put(&e).unwrap();
    h.write(&skip);
    h.approve();
    let o = ApplyOpts {
        max_mails: Some(10),
        ..Default::default()
    };
    assert_eq!(again(&h, o), 1, "{}", h.err.text());
    assert_eq!((results(&h)["no_date"].clone(), pdf_uploads(&h)), (json!(1), 0));
    assert_eq!(arc_entry(&h, &undated).unwrap().stage, "seen");
    assert!(released(&h) >= 1, "the ticket of the archive PDF is given back");
    assert!(h.mock.created_docs().is_empty());
}
