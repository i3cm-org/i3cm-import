//! Acceptance cases for scans against a kernel 0.12 (rooms, error classes, reports across a kernel
//! upgrade, `dms` 0.5), against the fake kernel. No network, no real data.

mod common;

use common::*;
use i3cm_import::scan::ApplyOpts;
use i3cm_import::state::Entry;
use i3cm_import::transport::mock::{Action, Rule, json_response};
use serde_json::{Value, json};

/// A harness against a kernel with upload tickets, `dms` in `dms_version`, objects with `rooms`.
fn k012(dms_version: Option<&str>) -> H {
    let h = H::new();
    h.mock.tickets(dms_version);
    h.mock.rooms();
    h
}

/// The configuration without text sources.
fn without_texts(h: &H) {
    let c = h.config("");
    let a = c.find("texts:\n").unwrap();
    let b = c.find("state_dir:").unwrap();
    h.write_config(&format!("{}{}", &c[..a], &c[b..]));
}

/// The configuration with `target.ticket_param`.
fn with_param(h: &H, param: &str) {
    let cfg = h
        .config("")
        .replace(&format!("  source: {SOURCE}\n"), &format!("  source: {SOURCE}\n  ticket_param: {param}\n"));
    h.write_config(&cfg);
}

fn render_rule(h: &H, answers: Vec<i3cm_import::transport::Response>) {
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        answers.into_iter().map(Action::Respond).collect(),
    ));
}

fn done(mark: &str) -> i3cm_import::transport::Response {
    json_response(200, json!({"id": "x", "done": mark}))
}

fn text_of(h: &H, data: &[u8]) -> Option<String> {
    h.entry(data).text_result
}

/// Replaces the room of an object by `rooms` with the given value.
fn set_rooms(h: &H, id: &str, rooms: Value) {
    let mut f = h.mock.fake.borrow_mut();
    let o = f.objects.get_mut(id).expect("object");
    o.as_object_mut().unwrap().remove("room");
    o["rooms"] = rooms;
}

/// Removes both `room` and `rooms` from an object.
fn no_rooms(h: &H, id: &str) {
    let mut f = h.mock.fake.borrow_mut();
    let o = f.objects.get_mut(id).expect("object").as_object_mut().unwrap();
    o.remove("room");
    o.remove("rooms");
}

fn status_of(r: &Value, data: &[u8]) -> String {
    let s = sha(data);
    r["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sha256"] == s.as_str())
        .map(|e| e["status"].as_str().unwrap().to_string())
        .expect("entry")
}

fn last_request_is(h: &H, method: &str, prefix: &str) {
    let log = h.log();
    let last = log.last().expect("a request");
    assert!(
        last.is(method, prefix),
        "the stop came right after {method} {prefix}, then nothing: {:?}",
        last.path
    );
}

// ---------------------------------------------------------------- 100

#[test]
fn case_100_rooms() {
    let h = H::new();
    let (a, b, c, d, e) = (pdf("r-a"), pdf("r-b"), pdf("r-c"), pdf("r-d"), pdf("r-e"));
    for (n, x) in [("a.pdf", &a), ("b.pdf", &b), ("c.pdf", &c), ("d.pdf", &d), ("e.pdf", &e)] {
        h.file(n, x);
    }
    let ids = [
        "00000000-0000-4000-9000-0000000000d1",
        "00000000-0000-4000-9000-0000000000d2",
        "00000000-0000-4000-9000-0000000000d3",
        "00000000-0000-4000-9000-0000000000d4",
    ];
    for (id, x) in ids.iter().zip([&a, &b, &c, &d]) {
        h.mock.add_doc(id, Some(ROOM), &sha(x), false, false);
    }
    // a list of ids, with a work room besides the room of the source
    set_rooms(&h, ids[0], json!([OTHER_ROOM, ROOM]));
    // a list of objects with `id`
    set_rooms(&h, ids[1], json!([{"id": ROOM, "displayName": "room"}]));
    // only `room` (as kernel 0.11): ids[2] stays as it is
    // an empty list: lies only in rooms this account cannot read
    set_rooms(&h, ids[3], json!([]));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let r = h.latest("scan-simulate");
    assert_eq!(status_of(&r, &a), "duplicate_target", "a second room does not hide the room of the source");
    assert_eq!(status_of(&r, &b), "duplicate_target");
    assert_eq!(status_of(&r, &c), "duplicate_target");
    assert_eq!(status_of(&r, &d), "new:duplicate_elsewhere", "an empty list counts as elsewhere");
    assert_eq!(status_of(&r, &e), "new");
    assert_eq!(r["counts"]["target_roomless"], 1);
    assert_eq!(r["errors"], json!([]));

    // neither `rooms` nor `room`: snapshot.no_room; `rooms` as a string: snapshot.malformed
    let h = H::new();
    h.file("a.pdf", &a);
    h.mock.add_doc(ids[0], Some(ROOM), &sha(&b), false, false);
    h.mock.add_doc(ids[1], Some(ROOM), &sha(&c), false, false);
    no_rooms(&h, ids[0]);
    set_rooms(&h, ids[1], json!(ROOM));
    assert_eq!(h.simulate(), 1);
    let codes: Vec<String> = h.latest("scan-simulate")["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect();
    assert!(
        codes.contains(&"snapshot.no_room".to_string()) && codes.contains(&"snapshot.malformed".to_string()),
        "{codes:?}"
    );

    // the fake kernel in the form of 0.12 throughout (rooms with work rooms)
    let h = k012(Some("0.5.0"));
    h.file("a.pdf", &a);
    h.mock.add_doc(ids[0], Some(ROOM), &sha(&a), false, false);
    h.mock.fake.borrow_mut().extra_rooms.insert(ids[0].to_string(), vec![OTHER_ROOM.to_string()]);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(status_of(&h.latest("scan-simulate"), &a), "duplicate_target");
}

// ---------------------------------------------------------------- 101

#[test]
fn case_101_room_of_the_scan_source() {
    let end = |h: &H, v: Value| {
        h.mock.fake.borrow_mut().ends_room.insert(SOURCE.to_string(), json_response(200, v));
    };
    let room_end = |id: &str| json!([{"id": id, "displayName": "room", "types": ["base:Room"]}]);

    // from the end `room`, which the source's rooms contain
    let h = k012(Some("0.5.0"));
    set_rooms(&h, SOURCE, json!([OTHER_ROOM, ROOM]));
    end(&h, room_end(ROOM));
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains(&format!("source_room: {ROOM}")));

    // target.source_room wins
    let h = k012(Some("0.5.0"));
    set_rooms(&h, SOURCE, json!([ROOM]));
    let cfg = h
        .config("")
        .replace(&format!("  source: {SOURCE}\n"), &format!("  source: {SOURCE}\n  source_room: {OTHER_ROOM}\n"));
    h.write_config(&cfg);
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains(&format!("source_room: {OTHER_ROOM}")));

    // the end names a room outside the source's rooms
    let h = k012(Some("0.5.0"));
    set_rooms(&h, SOURCE, json!([ROOM]));
    end(&h, room_end(OTHER_ROOM));
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.source_room_unknown"));

    // the end cannot be read: the one room of the source
    let h = k012(Some("0.5.0"));
    set_rooms(&h, SOURCE, json!([{"id": ROOM}]));
    h.mock.fake.borrow_mut().ends_room.insert(SOURCE.to_string(), err(404, "rights.denied"));
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains(&format!("source_room: {ROOM}")));

    // ... with two rooms the tool does not guess; an empty end counts as not readable
    for ends in [err(404, "rights.denied"), json_response(200, json!([]))] {
        let h = k012(Some("0.5.0"));
        set_rooms(&h, SOURCE, json!([ROOM, OTHER_ROOM]));
        h.mock.fake.borrow_mut().ends_room.insert(SOURCE.to_string(), ends);
        assert_eq!(h.check(), 2);
        assert!(h.err.text().contains("target.source_room_unknown"));
        assert!(h.no_writes());
    }
}

// ---------------------------------------------------------------- 103

#[test]
fn case_103_report_against_another_kernel() {
    // simulate under kernel 0.11, apply under 0.12
    let h = H::new();
    h.file("a.pdf", &pdf("k-a"));
    assert_eq!(h.simulate(), 0);
    h.mock.tickets(Some("0.5.0"));
    h.mock.clear_log();
    assert_eq!(h.apply(), 2);
    assert!(
        h.err.text().contains("apply.no_report") && h.err.text().contains("at=kernel"),
        "{}",
        h.err.text()
    );
    assert!(h.no_writes());

    // only another dms version
    let h = k012(Some("0.5.0"));
    h.file("a.pdf", &pdf("k-a"));
    assert_eq!(h.simulate(), 0);
    if let Some(list) = h.mock.fake.borrow_mut().modules.as_array_mut() {
        for m in list {
            if m["name"] == "dms" {
                m["version"] = json!("0.5.1");
            }
        }
    }
    h.mock.clear_log();
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("at=kernel"));
    assert!(h.no_writes());

    // only another upload path (same kernel version)
    let h = k012(Some("0.5.0"));
    h.file("a.pdf", &pdf("k-a"));
    assert_eq!(h.simulate(), 0);
    {
        let mut f = h.mock.fake.borrow_mut();
        f.v011 = true;
        f.v012 = false;
    }
    h.mock.clear_log();
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("at=kernel"));
    assert!(h.no_writes());

    // an upload of the old path in the state is dropped on the ticket path without a request
    let h = k012(Some("0.5.0"));
    let a = pdf("k-a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    {
        let st = h.state();
        let mut e: Entry = st.get(&sha(&a)).unwrap().expect("entry");
        e.stage = "uploaded".into();
        e.upload_id = Some("upl_0007".into());
        e.upload_key = Some("i3cm-import/up/x/y".into());
        e.uploaded_at = Some("2026-01-31T09:00:00Z".into());
        st.put(&e).unwrap();
    }
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(
        h.log()
            .iter()
            .all(|l| !l.path.contains("upl_0007") && !String::from_utf8_lossy(&l.body).contains("upl_0007"))
    );
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("created"));
    assert!(h.imports()[0].json()["ticket"].as_str().unwrap().starts_with("tk_"));
    assert!(h.state().orphans().unwrap().is_empty(), "an upload of the old path binds nothing");
}

// ---------------------------------------------------------------- 107

#[test]
fn case_107_error_classes() {
    // everything stops: exit 3, no request after the one answered so
    for (code, status) in [("tenant.upgrade_pending", 503), ("dms.source_closing", 409), ("module.upgrade_pending", 503)] {
        let h = k012(Some("0.5.0"));
        h.file("a.pdf", &pdf("e-a"));
        h.file("b.pdf", &pdf("e-b"));
        assert_eq!(h.simulate(), 0);
        h.mock
            .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Respond(err(status, code))]));
        assert_eq!(h.apply(), 3, "{code}");
        assert!(h.err.text().contains(code));
        last_request_is(&h, "POST", "/v1/modules/dms/ops/import");
        assert_eq!(h.imports().len(), 1, "{code}");
    }
    // the tenant is still closed after the upgrade: stops already in the checks
    let h = k012(Some("0.5.0"));
    h.mock
        .rule(Rule::new("GET", "/v1/me", vec![Action::Respond(err(503, "tenant.upgrade_pending"))]));
    assert_eq!(h.check(), 3);
    last_request_is(&h, "GET", "/v1/me");

    // staging full and too many tickets: one repeat after a pause, then apply.open_uploads
    for code in ["upload.staging_full", "ticket.too_many"] {
        let h = k012(Some("0.5.0"));
        h.file("a.pdf", &pdf("e-a"));
        assert_eq!(h.simulate(), 0);
        h.mock.rule(Rule::new(
            "POST",
            "/upload/t-1",
            vec![Action::Respond(err(409, code)), Action::Respond(err(409, code))],
        ));
        assert_eq!(h.apply(), 3);
        assert!(h.err.text().contains("apply.open_uploads"), "{}", h.err.text());
        let ups = h.log().iter().filter(|l| l.is("POST", "/upload/t-1")).count();
        assert_eq!(ups, 2, "{code}: one repeat");
    }
}

#[test]
fn reports_name_the_render_form() {
    let h = k012(Some("0.5.0"));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let r = h.latest("scan-simulate");
    assert_eq!(r["kernel"]["render_form"], "dms-0.5");
    assert_eq!(r["modules"]["dms"], "0.5.0");
    let _ = ApplyOpts::default();
}

// ---------------------------------------------------------------- 104

#[test]
fn case_104_scan_apply_against_dms_05() {
    let h = k012(Some("0.5.0"));
    let a = pdf("s-a");
    h.file_with_text("a.pdf", &a, "# A\n\nText.\n");
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let imp = h.imports()[0].json();
    assert!(imp["ticket"].as_str().unwrap().starts_with("tk_") && imp.get("upload").is_none(), "{imp}");
    let r = &h.renders()[0];
    assert_eq!(r["contentHash"], format!("sha256:{}", sha(&a)));
    assert!(r.get("mdplain").is_none());
    assert_eq!(text_of(&h, &a).as_deref(), Some("ok"));

    // dms 0.4.x (kernel 0.11): mdplain, no contentHash
    let h = H::new();
    h.file_with_text("a.pdf", &a, "# A\n\nText.\n");
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let r = &h.renders()[0];
    assert!(r.get("mdplain").is_some() && r.get("contentHash").is_none());
}

// ---------------------------------------------------------------- 105

#[test]
fn case_105_no_render_form() {
    for v in [Some("0.8.0"), Some("0.8.0-alpha.1"), Some("0.6.0-alpha.5"), Some("0.5.0-rc1"), None] {
        let h = k012(v);
        with_param(&h, "ticket");
        h.file_with_text("a.pdf", &pdf("n-a"), "# A\n");
        for code in [h.check(), h.simulate(), h.apply()] {
            assert_eq!(code, 2, "{v:?}");
        }
        assert!(h.err.text().contains("texts.render_contract_unknown"), "{}", h.err.text());
        assert!(h.no_writes());
        assert!(!h.state_dir.exists() && !h.report_dir.exists());

        // without text sources the import runs, no dms:render
        let h = k012(v);
        with_param(&h, "ticket");
        let c = std::fs::read_to_string(&h.cfg).unwrap();
        let (a, b) = (c.find("texts:\n").unwrap(), c.find("state_dir:").unwrap());
        h.write_config(&format!("{}{}", &c[..a], &c[b..]));
        h.file("a.pdf", &pdf("n-a"));
        assert_eq!(h.simulate(), 0, "{}", h.err.text());
        assert_eq!(h.latest("scan-simulate")["kernel"]["render_form"], Value::Null);
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        assert_eq!(h.imports().len(), 1);
        assert!(h.renders().is_empty());
    }
}

// ---------------------------------------------------------------- 106

#[test]
fn case_106_answers_of_dms_render() {
    let h = k012(Some("0.5.0"));
    let files: Vec<Vec<u8>> = (0..4).map(|i| pdf(&format!("d-{i}"))).collect();
    for (i, f) in files.iter().enumerate() {
        h.file_with_text(&format!("{i}.pdf"), f, "# T\n\nText.\n");
    }
    assert_eq!(h.simulate(), 0);
    render_rule(
        &h,
        vec![
            done("md_present"),
            done("document_gone"),
            err(409, "dms.content_changed"),
            err(409, "dms.not_renderable"),
        ],
    );
    assert_eq!(h.apply(), 1, "{}", h.err.text());
    let results: Vec<String> = files.iter().map(|f| text_of(&h, f).unwrap()).collect();
    assert_eq!(
        results,
        ["present", "skipped:texts.document_gone", "skipped:dms.content_changed", "none:not_renderable"]
    );
    let r = h.latest("scan-apply");
    assert_eq!(r["results"]["text"]["present"], 1);
    assert_eq!(r["results"]["text"]["rejected"], 2);
    assert_eq!(r["results"]["text"]["none"]["not_renderable"], 1);
    // present and not_renderable are never sent again, not even with --retry-rejected; the text of
    // the document that was gone goes under a new key
    let key = |h: &H, i: usize| {
        h.mock
            .requests()
            .iter()
            .filter(|r| r.path.ends_with("/ops/render"))
            .nth(i)
            .unwrap()
            .header("idempotency-key")
            .unwrap()
            .to_string()
    };
    let first = key(&h, 1);
    h.mock.clear_log();
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(
        h.apply_with(ApplyOpts {
            retry_rejected: true,
            ..Default::default()
        }),
        0,
        "{}",
        h.err.text()
    );
    let sent: Vec<String> = h.renders().iter().map(|r| r["contentHash"].as_str().unwrap().to_string()).collect();
    assert_eq!(sent, [1, 2].map(|i| format!("sha256:{}", sha(&files[i]))), "only the rejected texts");
    assert_ne!(key(&h, 0), first);
    assert_eq!(text_of(&h, &files[1]).as_deref(), Some("ok"));

    // done: "md_present" on fresh documents counts for apply.text_race
    let h = k012(Some("0.5.0"));
    for i in 0..6 {
        h.file_with_text(&format!("{i}.pdf"), &pdf(&format!("p-{i}")), "# T\n");
    }
    assert_eq!(h.simulate(), 0);
    render_rule(&h, (0..6).map(|_| done("md_present")).collect());
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.text_race"));

    // ten not_renderable in a row do not stop the run
    let h = k012(Some("0.5.0"));
    for i in 0..10 {
        h.file_with_text(&format!("{i}.pdf"), &pdf(&format!("r-{i}")), "# T\n");
    }
    assert_eq!(h.simulate(), 0);
    render_rule(&h, (0..10).map(|_| err(409, "dms.not_renderable")).collect());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.latest("scan-apply")["results"]["text"]["none"]["not_renderable"], 10);
}

// ---------------------------------------------------------------- 107 (texts)

#[test]
fn case_107_object_frozen_on_texts() {
    let h = k012(Some("0.5.0"));
    let files: Vec<Vec<u8>> = (0..5).map(|i| pdf(&format!("f-{i}"))).collect();
    for (i, f) in files.iter().enumerate() {
        h.file_with_text(&format!("{i}.pdf"), f, "# T\n");
    }
    assert_eq!(h.simulate(), 0);
    // frozen, frozen, ok (resets), frozen, frozen: the run goes on
    let frozen = || err(409, "object.frozen");
    render_rule(&h, vec![frozen(), frozen(), json_response(200, json!({"id": "x"})), frozen(), frozen()]);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let results: Vec<String> = files.iter().map(|f| text_of(&h, f).unwrap()).collect();
    assert_eq!(results.iter().filter(|r| *r == "skipped:object.frozen").count(), 4, "{results:?}");
    assert_eq!(h.latest("scan-apply")["results"]["text"]["rejected"], 0, "no rejected text");
    // the next run tries the open texts again by itself, without --retry-rejected
    h.mock.clear_log();
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 4);
    assert!(files.iter().all(|f| text_of(&h, f).as_deref() == Some("ok")));

    // three in a row end the run
    let h = k012(Some("0.5.0"));
    for i in 0..4 {
        h.file_with_text(&format!("{i}.pdf"), &pdf(&format!("g-{i}")), "# T\n");
    }
    assert_eq!(h.simulate(), 0);
    render_rule(&h, vec![frozen(), frozen(), frozen(), frozen()]);
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("texts.frozen_not_derivable"));
    assert_eq!(h.renders().len(), 3);
}

// ---------------------------------------------------------------- 128

#[test]
fn case_128_rights_denied_from_dms_import() {
    let h = k012(Some("0.5.0"));
    without_texts(&h);
    for i in 0..5 {
        h.file(&format!("{i}.pdf"), &pdf(&format!("x-{i}")));
    }
    assert_eq!(h.simulate(), 0);
    // denied, denied, success (resets), denied, denied: no stop (a 404 rights.denied rejects the
    // entry; a 403 would stop everything by its status)
    let denied = || Action::Respond(err(404, "rights.denied"));
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![denied(), denied(), Action::Forward, denied(), denied()],
    ));
    assert_eq!(h.apply(), 1, "{}", h.err.text());
    assert_eq!(h.latest("scan-apply")["results"]["rejected"]["rights.denied"], 4);

    let h = k012(Some("0.5.0"));
    without_texts(&h);
    for i in 0..5 {
        h.file(&format!("{i}.pdf"), &pdf(&format!("y-{i}")));
    }
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![denied(), denied(), denied()]));
    assert_eq!(h.apply(), 3);
    assert!(
        h.err.text().contains("apply.rejected_in_a_row") && h.err.text().contains("at=rights.denied"),
        "{}",
        h.err.text()
    );
    assert_eq!(h.imports().len(), 3);
}

/// Kernels from 0.13 on answer `room.unknown` for a room the account cannot read: a missing right as
/// well, so three in a row (of either kind) stop the run, whatever the status.
#[test]
fn a_room_the_account_cannot_read_counts_as_a_missing_right() {
    let h = k012(Some("0.5.0"));
    without_texts(&h);
    for i in 0..5 {
        h.file(&format!("{i}.pdf"), &pdf(&format!("z-{i}")));
    }
    assert_eq!(h.simulate(), 0);
    let answers = [(404, "room.unknown"), (403, "room.unknown"), (404, "rights.denied")];
    let answers = answers.map(|(s, id)| Action::Respond(err(s, id))).into();
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", answers));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("at=rights.denied"), "{}", h.err.text());
    assert_eq!(h.imports().len(), 3);
}

// ---------------------------------------------------------------- 129

#[test]
fn case_129_late_texts_against_dms_05() {
    let h = k012(Some("0.5.0"));
    let (a, b) = (pdf("l-a"), pdf("l-b"));
    h.file("a.pdf", &a);
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(text_of(&h, &a).as_deref(), Some("none:missing"));
    // the texts arrive later
    h.text(&format!("t-{}", sha(&a)), b"# A\n\nLate.\n", &H::sidecar(&a));
    h.text(&format!("t-{}", sha(&b)), b"# B\n\nLate.\n", &H::sidecar(&b));
    h.mock.clear_log();
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    // one stored, one answered `done: "md_present"` (not fresh: never a text race)
    render_rule(&h, vec![json_response(200, json!({"id": "x"})), done("md_present")]);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let rs = h.renders();
    assert_eq!(rs.len(), 2);
    for r in &rs {
        assert!(r["contentHash"].as_str().unwrap().starts_with("sha256:") && r.get("mdplain").is_none());
    }
    let r = h.latest("scan-apply");
    assert_eq!(r["results"]["text"]["late"], 1);
    assert_eq!(r["results"]["text"]["present"], 1);
}

#[test]
fn rooms_null_is_malformed() {
    let h = H::new();
    let a = pdf("n-a");
    h.file("a.pdf", &a);
    h.mock.add_doc("00000000-0000-4000-9000-0000000000d9", Some(ROOM), &sha(&a), false, false);
    // `room` is still there, but `rooms: null` is not read as "no rooms"
    h.mock.fake.borrow_mut().objects.get_mut("00000000-0000-4000-9000-0000000000d9").unwrap()["rooms"] = Value::Null;
    assert_eq!(h.simulate(), 1);
    let errs = h.latest("scan-simulate")["errors"].clone();
    assert!(
        errs.as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "snapshot.malformed" && e["context"] == "rooms"),
        "{errs}"
    );
}

#[test]
fn case_120_bare_404_on_the_old_upload_path_means_tickets() {
    // kernel 0.12 answers the removed /v1/uploads paths with a bare 404 (no error body)
    let h = k012(Some("0.5.0-rc.1"));
    h.mock.rule(Rule::new(
        "GET",
        "/v1/uploads/upl_probe",
        vec![Action::Respond(i3cm_import::transport::Response {
            status: 404,
            headers: vec![],
            body: vec![],
        })],
    ));
    h.file("a.pdf", &pdf("bare-404"));
    assert_eq!(h.check(), 0);
    assert!(!h.err.text().contains("upload.unsupported_kernel"));
}

#[test]
fn case_121_modules_that_failed_to_load_name_no_operations() {
    // kernel 0.12 lists a module that failed to load with name, active and loadError only
    let h = k012(Some("0.5.2"));
    if let Some(list) = h.mock.fake.borrow_mut().modules.as_array_mut() {
        list.push(json!({"name": "accounting", "active": false, "loaded": false, "loadError": {"error_id": "module.conditions_unsupported"}}));
        list.push(json!({"name": "members", "active": false, "operations": null}));
    }
    h.file("a.pdf", &pdf("failed-module"));
    assert_eq!(h.check(), 0);
    assert!(!h.err.text().contains("response.malformed"));
    // any other form of operations is still malformed
    if let Some(list) = h.mock.fake.borrow_mut().modules.as_array_mut() {
        list.push(json!({"name": "tasks", "active": false, "operations": "none"}));
    }
    assert_ne!(h.check(), 0);
    assert!(h.err.text().contains("response.malformed"));
}
