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

/// A harness against this version of `dms`, without texts (the contract of `dms:render` from 0.7 on is
/// not known to the tool, which stops when texts are configured).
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

        // a timeout after the document was stored, then --retry-rejected
        let h = without_texts(version);
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        let timeout = Action::Respond(error_response(504, "module.timeout", json!({})));
        h.mock.rule(Rule::new(
            "POST",
            "/v1/modules/dms/ops/import",
            vec![Action::Hook(stored_then_timeout), timeout],
        ));
        assert_eq!(h.apply(), 1, "{}", h.err.text());
        assert_eq!(h.entry(&a).error_id.as_deref(), Some("module.timeout"));
        h.advance(60);
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        h.mock.clear_log();
        assert_eq!(
            h.apply_with(ApplyOpts {
                retry_rejected: true,
                ..Default::default()
            }),
            0,
            "{}",
            h.err.text()
        );
        assert_eq!(h.mock.created_docs().len(), 1, "{version}");
        assert!(h.imports().is_empty());
        let e = h.entry(&a);
        assert_eq!((e.import_result.as_deref(), e.text_result.as_deref()), (Some("existing"), Some("none:missing")));
    }
}

const MEANWHILE: &str = "00000000-0000-4000-9000-00000000000c";

/// Another client files the content of this upload into the same room.
fn filed_meanwhile(f: &mut Fake, req: &Request) -> Option<Response> {
    let content = json!({"sha256": sha(&req.body), "size": req.body.len(), "mediaType": "application/pdf", "filename": "x.pdf"});
    let o = object_view(MEANWHILE, ROOM, "dms:Document", "x", json!({"title": "x"}), content, json!([]));
    f.objects.insert(MEANWHILE.into(), o);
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
