//! Acceptance cases for mails against a kernel 0.12 (rooms, frozen imports, the archive step under
//! frozen mails), against the fake kernel. No network, no real data: every mail here is invented.

mod common;

use common::err;
use common::mail::*;
use i3cm_import::mail::{ApplyOpts, SimulateOpts};
use i3cm_import::transport::mock::{Action, Rule, json_response};
use serde_json::{Value, json};

/// A mail harness against a kernel with upload tickets and objects with `rooms`;
/// `target.ticket_param` is set to `upload`.
fn k012() -> MH {
    let h = MH::new();
    h.mock.tickets(Some("0.5.0"));
    h.mock.rooms();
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
