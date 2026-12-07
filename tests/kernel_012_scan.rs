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
