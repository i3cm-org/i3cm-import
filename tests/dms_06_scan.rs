//! Acceptance cases for scans against `dms` 0.6 (inbound channels, the kernel's content hash) and a
//! kernel that releases unused tickets, against the fake kernel. No network, no real data.

mod common;

use common::*;
use i3cm_import::scan::ApplyOpts;
use i3cm_import::transport::mock::{Action, Fake, Rule, error_response, json_response, object_view};
use i3cm_import::transport::{Request, Response};
use serde_json::{Value, json};

/// A harness against `dms` 0.6 on a kernel with upload tickets and objects with `rooms`.
fn channel_kernel() -> H {
    let h = H::new();
    h.mock.tickets(Some("0.6.0"));
    h.mock.rooms();
    h
}

fn import_answer(h: &H, status: u16, id: &str) {
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(error_response(status, id, json!({})))],
    ));
}

#[test]
fn imports_into_a_channel() {
    let h = channel_kernel();
    // the end `room` says nothing about a channel's documents
    h.mock
        .fake
        .borrow_mut()
        .ends_room
        .insert(SOURCE.into(), json_response(200, json!([{"id": OTHER_ROOM}])));
    let (a, b) = (pdf("a"), pdf("b"));
    h.file_with_text("a.pdf", &a, "# A\n\nText.\n");
    h.file("b.pdf", &b);
    h.mock.add_doc("00000000-0000-4000-9000-00000000000b", Some(ROOM), &sha(&b), false, false);
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains("source_type: dms:Channel"));
    assert!(h.out.text().contains(&format!("source_room: {ROOM}")));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let r = h.latest("scan-simulate");
    assert_eq!(r["target"]["source_room"], ROOM);
    assert_eq!(r["kernel"]["render_form"], "dms-0.5");
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    // the document without the attribute contentHash is known by content.sha256
    let sent = h.imports();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].json()["channel"], SOURCE);
    assert!(sent[0].json().get("source").is_none());
    let t = &h.renders()[0];
    assert_eq!(t["contentHash"], format!("sha256:{}", sha(&a)));
    assert!(t.get("mdplain").is_none());
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("ok"));
    // a second run finds everything
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.imports().len(), 1);
}

#[test]
fn the_kernels_hash_goes_before_the_attribute() {
    let h = channel_kernel();
    let a = pdf("a");
    h.file("a.pdf", &a);
    let id = "00000000-0000-4000-9000-00000000000a";
    h.mock.add_doc(id, Some(ROOM), &sha(&a), false, false);
    // an attribute left from before the upgrade
    h.mock.fake.borrow_mut().objects.get_mut(id).unwrap()["parts"][0]["attributes"]["contentHash"] = json!(format!("sha256:{}", "0".repeat(64)));
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(h.imports().is_empty());
    // a hash that is none is an error of the snapshot, never "no duplicate"
    h.mock.fake.borrow_mut().objects.get_mut(id).unwrap()["content"]["sha256"] = json!("abc");
    assert_eq!(h.simulate(), 1);
    assert!(h.latest("scan-simulate").to_string().contains("snapshot.malformed"));
}

#[test]
fn a_closed_or_foreign_channel_stops_before_anything_is_written() {
    for (name, v, code) in [
        ("state", json!("paused"), "target.channel_closed"),
        ("state", json!("retired"), "target.channel_closed"),
        ("ingestTypes", json!(["mail:Mail"]), "target.source_not_readable"),
    ] {
        let h = channel_kernel();
        h.mock.source_attr(name, v);
        h.file("a.pdf", &pdf("a"));
        for c in [h.check(), h.simulate(), h.apply()] {
            assert_eq!(c, 2);
        }
        assert!(h.err.text().contains(code), "{}", h.err.text());
        assert!(h.no_writes());
    }
    // a failing channel takes documents as usual; an empty list of types is none
    for (name, v) in [
        ("state", json!("failing")),
        ("ingestTypes", json!([])),
        ("ingestTypes", json!(["x:Note", "dms:Document"])),
    ] {
        let h = channel_kernel();
        h.mock.source_attr(name, v);
        h.file("a.pdf", &pdf("a"));
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0);
        assert_eq!(h.imports().len(), 1);
    }
}

#[test]
fn a_scan_source_that_became_no_channel_or_has_no_room() {
    // left out by the upgrade: still a scan source only
    let h = channel_kernel();
    h.mock.fake.borrow_mut().objects.get_mut(SOURCE).unwrap()["types"] = json!([{"type": "dms:ScanSource"}]);
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.source_not_readable"));
    // a channel without a room: the room the channel lies in is no substitute
    let h = channel_kernel();
    h.mock.fake.borrow_mut().ends.clear();
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.source_room_unknown"));
}

#[test]
fn a_channel_paused_during_the_run_keeps_the_entry_and_its_key() {
    for (status, id) in [(409, "dms.channel_paused"), (409, "dms.channel_retired"), (404, "dms.bad_channel")] {
        let h = channel_kernel();
        let a = pdf("a");
        h.file("a.pdf", &a);
        h.file("b.pdf", &pdf("b"));
        assert_eq!(h.simulate(), 0);
        import_answer(&h, status, id);
        assert_eq!(h.apply(), 3, "{id}");
        assert!(h.err.text().contains(id));
        assert_eq!(h.imports().len(), 1, "{id}: the run stops at the first answer");
        assert!(h.state().orphans().unwrap().is_empty());
        // active again: the same ticket under the same key
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        let keys: Vec<String> = h.imports().iter().map(|l| l.header("idempotency-key").unwrap().to_string()).collect();
        assert_eq!(keys.len(), 3);
        assert!(keys[1..].contains(&keys[0]));
    }
}

/// An import whose answer was lost before `dms` 0.6: the body changes with the upgrade, so the key
/// does too; the used ticket leads to the document.
#[test]
fn a_lost_answer_from_before_the_upgrade() {
    let h = H::new();
    h.mock.tickets(Some("0.5.0"));
    h.mock.rooms();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    assert_eq!(h.mock.created_docs().len(), 1);
    assert!(h.entry(&a).import_sent_at.is_some());

    h.mock.tickets(Some("0.6.0"));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.mock.created_docs().len(), 1);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert!(e.object_id.is_some());
}

/// A harness against this version of `dms`, without texts.
fn without_texts(version: &str) -> H {
    let h = channel_kernel();
    h.mock.tickets(Some(version));
    let y = h.config("");
    let (from, to) = (y.find("texts:\n").unwrap(), y.find("state_dir:").unwrap());
    h.write_config(&format!("{}{}", &y[..from], &y[to..]));
    h
}

/// The import is carried out, but the module answers `module.timeout`.
fn stored_then_timeout(f: &mut Fake, req: &Request) -> Option<Response> {
    let _ = f.handle(req);
    Some(error_response(504, "module.timeout", json!({})))
}

/// From `dms` 0.7 on the same content is stored as often as it is sent: the tool must find what an
/// earlier request left in the target by itself.
#[test]
fn no_second_document_after_a_lost_answer() {
    for version in ["0.6.0", "0.7.0"] {
        // the answer is lost and the ticket expires before the next run
        let h = without_texts(version);
        let a = pdf("a");
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
        h.apply_crash();
        assert_eq!(h.mock.created_docs().len(), 1);
        h.advance(25 * 3600);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock.clear_log();
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.mock.created_docs().len(), 1, "{version}");
        assert!(h.imports().is_empty() && h.mock.count("POST", "/upload/") == 0, "{version}: nothing is sent");
        let e = h.entry(&a);
        assert_eq!(e.import_result.as_deref(), Some("existing"));
        assert_eq!(e.object_id, Some(h.mock.created_docs()[0].clone()));
        assert_eq!(e.text_result.as_deref(), Some("none:missing"), "the document may be ours: the text step ran");
    }
}

/// The first import answers through this hook, its repeat with `module.timeout`.
fn timeout_after(h: &H, hook: fn(&mut Fake, &Request) -> Option<Response>) {
    let timeout = Action::Respond(error_response(504, "module.timeout", json!({})));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Hook(hook), timeout]));
}

fn stored_and_key_forgotten(f: &mut Fake, req: &Request) -> Option<Response> {
    let r = stored_then_timeout(f, req);
    f.idem.clear();
    r
}

#[test]
fn a_timeout_of_the_import_keeps_ticket_and_key() {
    for (hook, result) in [
        (stored_then_timeout as fn(&mut Fake, &Request) -> Option<Response>, "created"),
        (stored_and_key_forgotten, "existing"),
    ] {
        let h = without_texts("0.7.0");
        let a = pdf("a");
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        timeout_after(&h, hook);
        assert_eq!(h.apply(), 1, "{}", h.err.text());
        let e = h.entry(&a);
        assert_eq!((e.stage.as_str(), e.error_id.as_deref()), ("uploaded", Some("module.timeout")));
        assert_eq!(h.latest("scan-apply")["results"]["open"]["module.timeout"], 1);
        // the next run asks again by itself, under the same key
        h.advance(60);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.mock.created_docs().len(), 1);
        let sent = h.imports();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].header("idempotency-key"), sent[0].header("idempotency-key"));
        let e = h.entry(&a);
        assert_eq!((e.import_result.as_deref(), e.error_id), (Some(result), None));
    }
    // ten in a row stop the run
    let h = without_texts("0.7.0");
    for i in 0..12 {
        h.file(&format!("{i:02}.pdf"), &pdf(&format!("n{i}")));
    }
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let timeout = Action::Respond(error_response(504, "module.timeout", json!({})));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![timeout; 40]));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
    assert_eq!(h.imports().len(), 20);
}

/// `a.pdf` was imported, the answer lost, and its ticket has expired.
fn lost_and_expired(h: &H, a: &[u8]) -> String {
    h.file("a.pdf", a);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    h.advance(25 * 3600);
    h.mock.created_docs()[0].clone()
}

#[test]
fn a_document_moved_after_a_lost_answer_is_left_to_the_operator() {
    let a = pdf("a");
    let moved = |h: &H, id: &str| {
        let mut f = h.mock.fake.borrow_mut();
        let o = f.objects.get_mut(id).unwrap();
        o["room"] = json!(OTHER_ROOM);
        if o.get("rooms").is_some() {
            o["rooms"] = json!([OTHER_ROOM]);
        }
    };
    let h = without_texts("0.7.0");
    let id = lost_and_expired(&h, &a);
    moved(&h, &id);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.clear_log();
    assert_eq!(h.apply(), 1, "{}", h.err.text());
    assert!(h.imports().is_empty() && h.mock.count("POST", "/upload/") == 0);
    assert_eq!(h.latest("scan-apply")["results"]["rejected"]["import.maybe_stored"], 1);
    assert!(h.err.text().contains("import.maybe_stored"));
    // not tried again by itself, but on request
    h.advance(60);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(h.imports().is_empty());
    let retry = ApplyOpts {
        retry_rejected: true,
        ..Default::default()
    };
    // the decision holds although that run stops before the import
    h.mock.rule(Rule::new(
        "POST",
        "/upload/",
        vec![Action::Respond(error_response(401, "auth.expired", json!({})))],
    ));
    assert_eq!(h.apply_with(retry), 3, "{}", h.err.text());
    h.advance(60);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("duplicate_elsewhere"));
    assert_eq!(h.mock.created_docs().len(), 2);

    // up to 0.6 the module knows its channel's document wherever it lies
    let h = without_texts("0.6.0");
    let id = lost_and_expired(&h, &a);
    moved(&h, &id);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("existing"));
    assert_eq!(h.mock.created_docs().len(), 1);
}

#[test]
fn the_text_goes_to_our_own_document_only() {
    // ours: the answer was lost, the ticket expired, and a run in between ended early
    let h = channel_kernel();
    let b = pdf("b");
    h.file_with_text("b.pdf", &b, "# B\n\nText.\n");
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    h.advance(25 * 3600);
    h.file("a.pdf", &pdf("a"));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.rule(Rule::new("POST", "/upload/", vec![Action::Panic]));
    h.apply_crash();
    assert!(h.entry(&b).import_sent_at.is_none() && h.entry(&b).first_sent_at.is_some());
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&b);
    assert_eq!((e.import_result.as_deref(), e.text_result.as_deref()), (Some("existing"), Some("ok")));

    // not ours: filed by another client during the run, seen in the snapshot drawn again for a.pdf
    let h = channel_kernel();
    h.file("a.pdf", &pdf("a"));
    h.file_with_text("b.pdf", &b, "# B\n\nText.\n");
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Hook(b_filed_meanwhile)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&b);
    assert_eq!(
        (e.import_result.as_deref(), e.text_result.as_deref()),
        (Some("existing"), Some("skipped:not_ours"))
    );
    assert_eq!(e.object_id.as_deref(), Some(MEANWHILE));
    assert!(h.renders().is_empty());
}

/// The operator moved the document back and sends the entry again: it is ours and gets its text.
#[test]
fn a_document_moved_back_gets_its_text() {
    let h = channel_kernel();
    let b = pdf("b");
    h.file_with_text("b.pdf", &b, "# B\n\nText.\n");
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let mut e = h.entry(&b);
    e.import_result = Some("rejected".into());
    e.error_id = Some("import.maybe_stored".into());
    e.first_sent_at = Some("2026-01-30T10:00:00Z".into());
    h.state().put(&e).unwrap();
    file_meanwhile(&mut h.mock.fake.borrow_mut(), &b);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let retry = ApplyOpts {
        retry_rejected: true,
        ..Default::default()
    };
    assert_eq!(h.apply_with(retry), 0, "{}", h.err.text());
    let e = h.entry(&b);
    assert_eq!((e.import_result.as_deref(), e.text_result.as_deref()), (Some("existing"), Some("ok")));
    assert!(h.imports().is_empty());
}

/// Another client files the content of `b.pdf`; this import is answered as a duplicate without an id.
fn b_filed_meanwhile(f: &mut Fake, _req: &Request) -> Option<Response> {
    file_meanwhile(f, &pdf("b"));
    Some(error_response(409, "dms.duplicate", json!({})))
}

#[test]
fn a_refused_import_is_not_remembered_as_sent() {
    for (status, id, n) in [(422, "dms.bad_params", 1), (409, "lock.held", 1), (409, "ticket.invalid", 2)] {
        let h = without_texts("0.7.0");
        let a = pdf("a");
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        let no = Action::Respond(error_response(status, id, json!({})));
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![no; n]));
        assert_eq!(h.apply(), 1, "{}", h.err.text());
        assert_eq!(h.imports().len(), n);
        let e = h.entry(&a);
        assert_eq!((e.import_result.as_deref(), e.first_sent_at), (Some("rejected"), None), "{id}");
    }
}

/// Runs `apply` against an import that is refused and then files the same content for another client:
/// its document gets no text of ours.
#[test]
fn a_refusal_before_a_stop_makes_no_document_ours() {
    // the second upload does not fit the bound of the run; a paused channel stops it at once
    for (status, id, max_files, code) in [(409, "ticket.invalid", Some(1), 0), (409, "dms.channel_paused", None, 3)] {
        let h = channel_kernel();
        let b = pdf("b");
        h.file_with_text("b.pdf", &b, "# B\n\nText.\n");
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        import_answer(&h, status, id);
        let opts = ApplyOpts {
            max_files,
            ..Default::default()
        };
        assert_eq!(h.apply_with(opts), code, "{id}: {}", h.err.text());
        assert_eq!(h.imports().len(), 1);
        assert_eq!(h.entry(&b).first_sent_at, None, "{id}");
        file_meanwhile(&mut h.mock.fake.borrow_mut(), &b);
        h.advance(25 * 3600);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert!(h.renders().is_empty(), "{id}");
        assert_eq!(h.mock.created_docs().len(), 0);
    }
}

/// A repeat that is refused says nothing about the first request of an earlier run.
#[test]
fn a_refused_repeat_keeps_what_was_sent_before() {
    for (status, id, n) in [(404, "rights.denied", 1), (409, "ticket.invalid", 2)] {
        let h = without_texts("0.7.0");
        let a = pdf("a");
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        // sent, no answer, nothing stored
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Panic]));
        h.apply_crash();
        let first = h.entry(&a).first_sent_at;
        assert!(first.is_some());
        let no = Action::Respond(error_response(status, id, json!({})));
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![no; n]));
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 1, "{}", h.err.text());
        let e = h.entry(&a);
        assert_eq!((e.import_result.as_deref(), e.first_sent_at), (Some("rejected"), first), "{id}");
    }
}

/// Rejected with `module.timeout` by an earlier version: the error id is the only sign that it was
/// sent, and it must outlast a retry that stops.
#[test]
fn an_old_timeout_is_remembered_over_a_stopped_retry() {
    let h = without_texts("0.7.0");
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let mut e = h.entry(&a);
    e.import_result = Some("rejected".into());
    e.error_id = Some("module.timeout".into());
    h.state().put(&e).unwrap();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.rule(Rule::new(
        "POST",
        "/upload/",
        vec![Action::Respond(error_response(401, "auth.expired", json!({})))],
    ));
    let retry = ApplyOpts {
        retry_rejected: true,
        ..Default::default()
    };
    assert_eq!(h.apply_with(retry), 3, "{}", h.err.text());
    let e = h.entry(&a);
    assert!(e.error_id.is_none() && e.first_sent_at.is_some());
}

#[test]
fn a_state_of_an_earlier_version_keeps_what_was_sent() {
    let h = without_texts("0.7.0");
    let a = pdf("a");
    lost_and_expired(&h, &a);
    let db = rusqlite::Connection::open(h.state_dir.join("state.sqlite")).unwrap();
    db.execute_batch("ALTER TABLE entry DROP COLUMN first_sent_at").unwrap();
    drop(db);
    assert_eq!(h.entry(&a).first_sent_at, h.entry(&a).import_sent_at);
    assert!(h.entry(&a).first_sent_at.is_some());
}

const MEANWHILE: &str = "00000000-0000-4000-9000-00000000000c";

/// Another client files this content into the same room.
fn file_meanwhile(f: &mut Fake, data: &[u8]) {
    let content = json!({"sha256": sha(data), "size": data.len(), "mediaType": "application/pdf", "filename": "x.pdf"});
    let mut o = object_view(MEANWHILE, ROOM, "dms:Document", "x", json!({"title": "x"}), content, json!([]));
    o["rooms"] = json!([ROOM]);
    f.objects.insert(MEANWHILE.into(), o);
}

fn filed_meanwhile(f: &mut Fake, req: &Request) -> Option<Response> {
    file_meanwhile(f, &req.body);
    None
}

/// `dms` 0.7 stores a content the channel holds already and names the other document.
#[test]
fn the_same_content_stored_again_is_booked_as_created() {
    let h = without_texts("0.7.0");
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    // somebody else files it after the snapshot of the run
    h.mock.rule(Rule::new("POST", "/upload/", vec![Action::Hook(filed_meanwhile)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("duplicate_elsewhere"));
    assert_ne!(e.object_id.as_deref(), Some(MEANWHILE));
}

fn releases(h: &H) -> Vec<Value> {
    h.log().iter().filter(|l| l.is("POST", "/v1/tickets/release")).map(|l| l.json()).collect()
}

#[test]
fn unused_tickets_are_released() {
    let h = channel_kernel();
    h.mock.releases();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    import_answer(&h, 409, "dms.duplicate");
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let sent = releases(&h);
    assert_eq!(sent.len(), 1);
    assert!(sent[0]["ticket"].as_str().unwrap().starts_with("tk_"));
    assert!(h.mock.fake.borrow().tickets.is_empty());
    assert!(h.state().orphans().unwrap().is_empty());
    let r = h.latest("scan-apply");
    assert_eq!(r["results"]["orphan_uploads"], 0);
    assert_eq!(r["results"]["uploads_deleted"], 1);
}

#[test]
fn a_kernel_without_release_is_asked_once() {
    let h = channel_kernel();
    for n in ["a", "b", "c"] {
        h.file(&format!("{n}.pdf"), &pdf(n));
    }
    assert_eq!(h.simulate(), 0);
    let dup = || Action::Respond(error_response(409, "dms.duplicate", json!({})));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![dup(), dup(), dup()]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(releases(&h).len(), 1);
    assert_eq!(h.state().orphans().unwrap().len(), 3);
}

#[test]
fn a_refused_release_leaves_an_orphan_and_a_used_ticket_none() {
    for (answer, orphans) in [
        (error_response(404, "rights.denied", json!({})), 1),
        (json_response(200, json!({"released": false})), 0),
    ] {
        let h = channel_kernel();
        h.mock.releases();
        h.file("a.pdf", &pdf("a"));
        assert_eq!(h.simulate(), 0);
        import_answer(&h, 409, "dms.duplicate");
        h.mock.rule(Rule::new("POST", "/v1/tickets/release", vec![Action::Respond(answer)]));
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.state().orphans().unwrap().len(), orphans);
        assert_eq!(h.latest("scan-apply")["results"]["uploads_deleted"], 0);
    }
}

/// The target of an older kernel names the hash only in the attribute.
#[test]
fn the_attribute_is_the_fallback() {
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    let id = "00000000-0000-4000-9000-00000000000a";
    h.mock.add_doc(id, Some(ROOM), &sha(&a), false, false);
    h.mock.fake.borrow_mut().objects.get_mut(id).unwrap()["content"] = Value::Null;
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.latest("scan-simulate")["counts"]["duplicate_target"], 1);
    // neither of them: an error of the report
    h.mock.fake.borrow_mut().objects.get_mut(id).unwrap()["parts"][0]["attributes"] = json!({});
    assert_eq!(h.simulate(), 1);
    assert!(h.latest("scan-simulate").to_string().contains("snapshot.no_hash"));
}

#[test]
fn tickets_of_rejected_and_changed_files_are_released() {
    let h = channel_kernel();
    h.mock.releases();
    let (a, b) = (pdf("a"), pdf("b"));
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    import_answer(&h, 422, "dms.no_content");
    assert_eq!(h.apply(), 1);
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("rejected"));
    assert_eq!(releases(&h).len(), 1);
    assert!(h.mock.fake.borrow().tickets.is_empty());

    h.file("b.pdf", &b);
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/upload/t-1?single=1",
        vec![Action::Respond(json_response(
            200,
            json!({"sha256": "0".repeat(64), "size": b.len(), "ticket": "tk_other"}),
        ))],
    ));
    h.apply();
    assert_eq!(h.entry(&b).import_result.as_deref(), Some("skipped:changed"));
    assert_eq!(releases(&h).last().unwrap()["ticket"], "tk_other");
}

/// A crash after the release and before the state is saved: the entry still names the ticket.
#[test]
fn a_crash_after_the_release() {
    let h = channel_kernel();
    h.mock.releases();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    import_answer(&h, 422, "dms.no_content");
    h.mock.rule(Rule::new("POST", "/v1/tickets/release", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    assert_eq!(h.entry(&a).stage, "uploaded");
    // the released ticket is refused, nothing is found in the target: uploaded once more
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));
    assert_eq!(h.mock.created_docs().len(), 1);
    assert!(h.state().orphans().unwrap().is_empty());
}

/// An attempt of the call was carried out without an answer, and its repeat in the same call is
/// refused: the document in the target is ours, there is no second one, and it gets its text.
#[test]
fn a_lost_answer_counts_although_the_repeat_is_refused() {
    let b = pdf("b");
    for (repulled, dms07) in [(false, true), (true, true), (false, false), (true, false)] {
        let h = if dms07 { without_texts("0.7.0") } else { channel_kernel() };
        if repulled {
            // the import before it has drawn the snapshot again in this run
            h.file("a.pdf", &pdf("a"));
            let duplicate = Action::Respond(error_response(409, "dms.duplicate", json!({})));
            h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![duplicate]).with_body("a.pdf"));
        }
        if dms07 {
            h.file("b.pdf", &b);
        } else {
            h.file_with_text("b.pdf", &b, "# B\n\nText.\n");
        }
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock
            .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Hook(stored_and_key_forgotten)]).with_body("b.pdf"));
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.mock.created_docs().len(), 1, "repulled {repulled}, 0.7 {dms07}");
        let e = h.entry(&b);
        assert_eq!(e.import_result.as_deref(), Some("existing"));
        assert_eq!(e.object_id.as_ref(), h.mock.created_docs().first());
        if !dms07 {
            assert_eq!(e.text_result.as_deref(), Some("ok"));
        }
    }

    // refused for good after a broken connection: the entry remembers that it was sent
    let h = without_texts("0.7.0");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let paused = Action::Respond(error_response(409, "dms.channel_paused", json!({})));
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenNetwork, paused]));
    assert_eq!(h.apply(), 3, "{}", h.err.text());
    assert!(h.entry(&b).first_sent_at.is_some());
}

/// The operator sends an entry again that may be stored, and that request is refused: nothing was
/// stored by it, so the entry is an ordinary rejection.
#[test]
fn a_refused_resend_is_not_remembered_as_sent() {
    resend(vec![], false);
    // unless an attempt of the resend itself got no answer
    resend(vec![Action::ForwardThenNetwork], true);
}

fn resend(mut actions: Vec<Action>, remembered: bool) {
    let h = without_texts("0.7.0");
    let b = pdf("b");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let mut e = h.entry(&b);
    e.import_result = Some("rejected".into());
    e.error_id = Some("import.maybe_stored".into());
    e.first_sent_at = Some("2026-01-30T10:00:00Z".into());
    h.state().put(&e).unwrap();
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    actions.push(Action::Respond(error_response(422, "dms.bad_params", json!({}))));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", actions));
    let retry = ApplyOpts {
        retry_rejected: true,
        ..Default::default()
    };
    assert_eq!(h.apply_with(retry), 1, "{}", h.err.text());
    let e = h.entry(&b);
    assert_eq!((e.error_id.as_deref(), e.first_sent_at.is_some()), (Some("dms.bad_params"), remembered));
}

/// The module still stores the document when the repeat finds the ticket used and the snapshot shows
/// nothing yet: nothing is uploaded again in that run, and the next one finds the document.
#[test]
fn an_import_still_running_is_not_sent_again_in_the_same_run() {
    for (id, stored) in [("module.timeout", true), ("http", true), ("module.timeout", false)] {
        let h = without_texts("0.7.0");
        let b = pdf("b");
        h.file("b.pdf", &b);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        let lost = if id == "http" {
            Action::Network
        } else {
            Action::Respond(error_response(504, id, json!({})))
        };
        let used = Action::Respond(error_response(409, "ticket.invalid", json!({})));
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![lost, used]));
        assert_eq!(h.apply(), 1, "{}", h.err.text());
        assert_eq!((h.imports().len(), h.mock.count("POST", "/upload/")), (2, 1));
        let e = h.entry(&b);
        assert_eq!((e.stage.as_str(), e.import_result.clone(), e.first_sent_at.is_some()), ("seen", None, true));
        if stored {
            file_meanwhile(&mut h.mock.fake.borrow_mut(), &b);
        }
        h.advance(60);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock.clear_log();
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.imports().len(), usize::from(!stored));
        let result = if stored { "existing" } else { "created" };
        assert_eq!(h.entry(&b).import_result.as_deref(), Some(result));
    }
}

/// A busy kernel refuses before anything is done: the document found afterwards is not ours, and an
/// entry whose run ends that way was not sent.
#[test]
fn a_busy_answer_is_no_lost_one() {
    let b = pdf("b");
    let h = channel_kernel();
    h.file_with_text("b.pdf", &b, "# B\n\nText.\n");
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let busy = || Action::Respond(error_response(503, "tenant.busy", json!({})));
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![busy(), Action::Hook(b_filed_meanwhile)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.entry(&b).text_result.as_deref(), Some("skipped:not_ours"));

    let h = without_texts("0.7.0");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", (0..6).map(|_| busy()).collect()));
    assert_eq!(h.apply(), 3, "{}", h.err.text());
    assert!(h.entry(&b).first_sent_at.is_none());
}

/// `dms` 0.7 kept the `dms:render` contract of 0.5; its alpha versions take texts too.
#[test]
fn texts_are_taken_over_with_dms_07_and_its_alpha_versions() {
    for version in ["0.7.0", "0.7.0-alpha.13"] {
        let h = channel_kernel();
        h.mock.tickets(Some(version));
        let d = pdf("t7");
        h.file_with_text("t.pdf", &d, "# T\n\nText.\n");
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        let r = h.renders();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0]["contentHash"], format!("sha256:{}", sha(&d)));
        assert!(r[0].get("mdplain").is_none());
    }
}

/// Documents of another origin with the same content, listed before and after the tool's own.
const TWINS: [&str; 2] = ["00000000-0000-4000-0000-000000000001", "ffffffff-0000-4000-9000-000000000001"];

#[test]
fn a_late_text_finds_its_document_among_several_with_the_same_content() {
    for twin in TWINS {
        let h = channel_kernel();
        h.mock.tickets(Some("0.7.0"));
        let d = pdf("late");
        h.file("t.pdf", &d);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        let own = h.entry(&d).object_id.unwrap();
        h.mock.add_doc(twin, Some(ROOM), &sha(&d), true, false);
        h.file_with_text("t.pdf", &d, "# T\n\nText.\n");
        h.advance(60);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        let r = h.renders();
        assert_eq!(r.len(), 1, "{twin}");
        assert_eq!(r[0]["id"], own);
        assert_eq!(h.latest("scan-apply")["results"]["text"]["late"], 1);
    }
}

#[test]
fn a_lost_answer_among_several_documents_is_not_guessed() {
    for twin in TWINS {
        let h = channel_kernel();
        h.mock.tickets(Some("0.7.0"));
        let d = pdf("lost");
        h.file_with_text("t.pdf", &d, "# T\n\nText.\n");
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
        h.apply_crash();
        let own = h.mock.created_docs()[0].clone();
        h.mock.add_doc(twin, Some(ROOM), &sha(&d), false, false);
        h.advance(25 * 3600);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 1, "{}", h.err.text());
        assert!(h.renders().is_empty());
        assert_eq!(h.entry(&d).text_result.as_deref(), Some("skipped:texts.ambiguous_document"));
        assert_eq!(h.latest("scan-apply")["results"]["text"]["rejected"], 1);
        // one is left: sent on request
        h.mock.fake.borrow_mut().objects.remove(twin);
        h.advance(60);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        let retry = ApplyOpts {
            retry_rejected: true,
            ..Default::default()
        };
        assert_eq!(h.apply_with(retry), 0, "{}", h.err.text());
        assert_eq!(h.renders().len(), 1);
        assert_eq!(h.renders()[0]["id"], own);
        assert_eq!(h.entry(&d).text_result.as_deref(), Some("ok"));
    }
}

/// The import answer was lost, and a text turns up only later.
#[test]
fn a_late_text_after_a_lost_answer_is_not_left_out_silently() {
    for twin in [None, Some(TWINS[0]), Some(TWINS[1])] {
        let h = channel_kernel();
        h.mock.tickets(Some("0.7.0"));
        let d = pdf("lost-late");
        h.file("t.pdf", &d);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
        h.apply_crash();
        if let Some(t) = twin {
            h.mock.add_doc(t, Some(ROOM), &sha(&d), false, false);
        }
        h.advance(25 * 3600);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.entry(&d).text_result.as_deref(), Some("none:missing"));
        h.file_with_text("t.pdf", &d, "# T\n\nText.\n");
        h.advance(60);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        let (code, result, sent) = match twin {
            None => (0, "ok", 1),
            Some(_) => (1, "skipped:texts.ambiguous_document", 0),
        };
        assert_eq!(h.apply(), code, "{}", h.err.text());
        assert_eq!(h.entry(&d).text_result.as_deref(), Some(result));
        assert_eq!(h.renders().len(), sent);
    }
}
