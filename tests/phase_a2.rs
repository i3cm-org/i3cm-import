//! Acceptance cases of the upload path with upload tokens and pickup tickets, against the fake
//! kernel. No network, no root, no real data.

mod common;

use common::*;
use i3cm_import::api::op_key;
use i3cm_import::transport::Request;
use i3cm_import::transport::mock::{Action, Fake, Rule, error_response, json_response};
use serde_json::json;

/// A harness against a kernel with upload tickets; `dms_version` as the kernel names it.
fn ticket_kernel(dms_version: Option<&str>) -> H {
    let h = H::new();
    h.mock.tickets(dms_version);
    h
}

/// The default configuration with `target.ticket_param`.
fn with_param(h: &H, param: &str) {
    let cfg = h
        .config("")
        .replace(&format!("  source: {SOURCE}\n"), &format!("  source: {SOURCE}\n  ticket_param: {param}\n"));
    h.write_config(&cfg);
}

fn single_uploads(h: &H) -> usize {
    h.log()
        .iter()
        .filter(|l| l.method == "POST" && l.path.starts_with("/upload/t-1?single=1"))
        .count()
}

fn session_opens(h: &H) -> usize {
    h.log().iter().filter(|l| l.method == "POST" && l.path == "/upload/t-1/sessions").count()
}

fn token_requests(h: &H) -> usize {
    h.mock.count("POST", "/v1/upload-tokens")
}

/// Every file below a directory, as bytes.
fn all_bytes(dir: &std::path::Path) -> Vec<u8> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.extend(std::fs::read(&p).unwrap_or_default());
            }
        }
    }
    out
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

// ---------------------------------------------------------------- 80

#[test]
fn case_80_detection() {
    // dms names no version, no target.ticket_param: stop, nothing written
    for version in [None, Some("0.4.2")] {
        let h = ticket_kernel(version);
        h.file("a.pdf", &pdf("a"));
        for code in [h.check(), h.simulate(), h.apply()] {
            assert_eq!(code, 3);
        }
        assert!(h.err.text().contains("upload.param_unknown"), "{}", h.err.text());
        assert!(h.no_writes(), "only the probes");
        assert!(!h.state_dir.exists() && !h.report_dir.exists());
        assert_eq!(h.mock.count("GET", "/v1/uploads/upl_probe"), 3);
        assert_eq!(h.mock.count("DELETE", "/v1/uploads/"), 0, "no delete probe without the 0.11 path");
    }

    // dms 0.5.0: default parameter `ticket`
    let h = ticket_kernel(Some("0.5.0"));
    assert_eq!(h.check(), 0, "{}", h.err.text());
    let out = h.out.text();
    assert!(
        out.contains("upload_path: v0.12") && out.contains("ticket_param: ticket") && out.contains("delete: no"),
        "{out}"
    );
    assert!(h.no_writes());

    // a configured name wins, whatever dms says (a dms version with a known render form: text sources are configured)
    let h = ticket_kernel(Some("0.4.2"));
    with_param(&h, "pickup");
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains("ticket_param: pickup"));

    // a name that clashes with a field of the import request is a configuration error
    let h = ticket_kernel(Some("0.5.0"));
    with_param(&h, "source");
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("config.invalid"));

    // the 0.11 path wins when present: no token probe
    let h = H::new();
    assert_eq!(h.check(), 0);
    assert_eq!(token_requests(&h), 0);
    assert!(h.out.text().contains("upload_path: v0.11"));
}

// ---------------------------------------------------------------- 81

#[test]
fn case_81_single() {
    let h = ticket_kernel(Some("0.5.0"));
    let a = pdf("a");
    h.file_with_text("secretname-a.pdf", &a, "# A\n\nText.\n");
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let log = h.log();
    let up: Vec<_> = log.iter().filter(|l| l.method == "POST" && l.path.starts_with("/upload/")).collect();
    assert_eq!(up.len(), 1);
    let u = up[0];
    assert!(u.path.starts_with("/upload/t-1?single=1&mediaType=application%2Fpdf"), "{}", u.path);
    assert!(u.header("Authorization").is_some_and(|v| v.starts_with("Upload utok-")));
    assert!(!u.headers.iter().any(|(_, v)| v.starts_with("Bearer ")), "no bearer token on the upload");
    assert!(u.header("X-Filename").is_none());
    assert_eq!(u.body, a);
    for l in &log {
        assert!(!l.path.contains("secretname"), "file name in an address");
    }
    let e = h.entry(&a);
    let ticket = e.upload_id.clone().expect("ticket noted");
    assert!(ticket.starts_with("tk_"));
    assert_eq!(e.stage, "text");
    assert_eq!(e.text_result.as_deref(), Some("ok"));
    assert!(h.mock.fake.borrow().tickets[&ticket].2, "ticket taken by dms:import");
    assert_eq!(h.mock.created_docs().len(), 1);

    // the answer names another SHA-256: the file changed
    let h = ticket_kernel(Some("0.5.0"));
    let b = pdf("b");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/upload/t-1?single=1",
        vec![Action::Respond(json_response(
            200,
            json!({"sha256": "0".repeat(64), "size": b.len(), "ticket": "tk_other"}),
        ))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&b);
    assert_eq!(e.import_result.as_deref(), Some("skipped:changed"));
    assert!(e.upload_id.is_none());
    assert!(h.imports().is_empty());
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 1, "the unassigned ticket expires by itself");
    let r = h.latest("scan-apply");
    assert_eq!(r["results"]["skipped_changed"], 1);
    assert_eq!(r["results"]["orphan_uploads"], 1);
    assert_eq!(r["kernel"]["upload_path"], "v0.12");
}

// ---------------------------------------------------------------- 82

#[test]
fn case_82_session() {
    let mut h = ticket_kernel(Some("0.5.0"));
    h.single_limit = 1000;
    h.part_size = 256;
    let at = vec![b'x'; 1000];
    let four: Vec<u8> = (0..1024u32).map(|i| (i % 253) as u8).collect();
    h.file("at.pdf", &at);
    h.file("big.pdf", &four);
    assert_eq!(h.simulate(), 0);
    h.mock
        .rule(Rule::new("PUT", "/upload/t-1/sessions/", vec![Action::Forward, Action::Forward, Action::Panic]));
    h.apply_crash();
    let e = h.entry(&four);
    let sid = e.upload_id.clone().expect("session noted at open");
    assert_eq!(e.stage, "seen");
    assert_eq!(session_opens(&h), 1);
    assert_eq!(single_uploads(&h), 1, "the file at the limit goes in one request");

    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let log = h.log();
    assert!(log.iter().any(|l| l.method == "GET" && l.path == format!("/upload/t-1/sessions/{sid}")));
    let puts: Vec<_> = log.iter().filter(|l| l.method == "PUT").map(|l| l.path.clone()).collect();
    assert_eq!(
        puts,
        vec![format!("/upload/t-1/sessions/{sid}/parts/3"), format!("/upload/t-1/sessions/{sid}/parts/4")]
    );
    let complete = log.iter().find(|l| l.path == format!("/upload/t-1/sessions/{sid}/complete")).expect("complete");
    assert_eq!(complete.json()["parts"], 4);
    assert_eq!(complete.json()["sha256"], sha(&four));
    assert_eq!(session_opens(&h), 0, "no new session");
    for l in log.iter().filter(|l| l.path.starts_with("/upload/")) {
        assert!(l.header("Authorization").is_some_and(|v| v.starts_with("Upload ")));
    }
    let e = h.entry(&four);
    assert_eq!(e.stage, "text");
    assert!(e.upload_id.as_deref().is_some_and(|t| t.starts_with("tk_")));
    assert_eq!(h.mock.created_docs().len(), 2);

    // a session that is gone: a new one
    let mut h = ticket_kernel(Some("0.5.0"));
    h.single_limit = 1000;
    h.part_size = 256;
    h.file("big.pdf", &four);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("PUT", "/upload/t-1/sessions/", vec![Action::Forward, Action::Panic]));
    h.apply_crash();
    h.mock.fake.borrow_mut().sessions.clear();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(session_opens(&h), 2);
    assert_eq!(h.entry(&four).stage, "text");
}

// ---------------------------------------------------------------- 83

#[test]
fn case_83_parameter() {
    for (param, configured) in [("ticket", false), ("pickup", true)] {
        let h = ticket_kernel(Some("0.5.0"));
        if configured {
            with_param(&h, param);
            h.mock.fake.borrow_mut().ticket_param = param.into();
        }
        let a = pdf("a");
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0);
        assert_eq!(h.apply(), 0, "{}", h.err.text());
        let imports = h.imports();
        assert_eq!(imports.len(), 1);
        let body = imports[0].json();
        let ticket = h.entry(&a).upload_id.unwrap();
        assert_eq!(body[param], ticket.as_str());
        assert!(body.get("upload").is_none());
        let keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
        let mut want = vec![param, "mediaType", "filename", "source"];
        want.sort();
        let mut got = keys.clone();
        got.sort();
        assert_eq!(got, want);
        let key = op_key("scan", TENANT, SOURCE, &sha(&a), "import", &ticket, "");
        assert_eq!(imports[0].header("Idempotency-Key"), Some(key.as_str()));
    }
}

// ---------------------------------------------------------------- 84

fn expire_tokens(f: &mut Fake, _r: &Request) -> Option<i3cm_import::transport::Response> {
    f.tokens_expired_below = f.tokens.len();
    None
}

#[test]
fn case_84_token() {
    // `upload.token_expired`: one new token, then the same request again
    let h = ticket_kernel(Some("0.5.0"));
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    h.mock.rule(Rule::new("POST", "/upload/t-1?single=1", vec![Action::Hook(expire_tokens)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(token_requests(&h), 3, "probe, first token, renewal");
    assert_eq!(single_uploads(&h), 2);
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));
    // the token appears nowhere but in the Authorization header
    let tokens = h.mock.fake.borrow().tokens.clone();
    let state = all_bytes(&h.state_dir);
    let reports = all_bytes(&h.report_dir);
    for t in &tokens {
        assert!(!h.err.text().contains(t.as_str()) && !h.out.text().contains(t.as_str()));
        assert!(!contains(&state, t) && !contains(&reports, t), "token in state or report");
    }
    for l in h.log() {
        assert!(!l.path.contains("utok-") && !contains(&l.body, "utok-"));
        for (k, v) in &l.headers {
            assert!(k.eq_ignore_ascii_case("authorization") || !v.contains("utok-"));
        }
    }

    // expired twice in a row: everything stops
    let h = ticket_kernel(Some("0.5.0"));
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/upload/t-1?single=1",
        vec![Action::Hook(expire_tokens), Action::Hook(expire_tokens)],
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("upload.token_expired"));

    // a token expiring within five minutes is renewed before use, unless it was fetched within
    // the last minute
    let h = ticket_kernel(Some("0.5.0"));
    h.mock.fake.borrow_mut().token_expires = "2026-01-31T10:04:00Z".into();
    h.file("a.pdf", &a);
    h.file("b.pdf", &pdf("b"));
    h.file("c.pdf", &pdf("c"));
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    let mut busy = err(503, "tenant.busy");
    busy.headers.push(("retry-after".into(), "60".into()));
    h.mock
        .rule(Rule::new("POST", "/upload/t-1?single=1", vec![Action::Forward, Action::Respond(busy)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    // probe, a (b keeps a's token, fetched just now), c after the pause of a minute in b
    assert_eq!(token_requests(&h), 3);
    assert_eq!(*h.clock.sleeps.borrow(), vec![60]);

    // an upload address on another host: everything stops, the token goes nowhere
    let h = ticket_kernel(Some("0.5.0"));
    h.mock.fake.borrow_mut().upload_url = "http://other.example:8090/upload/t-1".into();
    h.file("a.pdf", &a);
    for code in [h.check(), h.simulate(), h.apply()] {
        assert_eq!(code, 3);
    }
    assert!(h.err.text().contains("upload.bad_address"));
    assert!(h.no_writes());
    assert!(!h.state_dir.exists());
    // the same answered later, at the first upload
    let h = ticket_kernel(Some("0.5.0"));
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/upload-tokens",
        vec![
            Action::Forward,
            Action::Respond(json_response(
                200,
                json!({"url": "https://core.example.evil/upload/t-1", "token": "utok-evil", "expires": "2026-01-31T11:00:00Z"}),
            )),
        ],
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("upload.bad_address"));
    assert_eq!(single_uploads(&h), 0);
}

// ---------------------------------------------------------------- 85

#[test]
fn case_85_ticket_invalid() {
    let h = ticket_kernel(Some("0.5.0"));
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(409, "ticket.invalid"))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(single_uploads(&h), 2, "one new upload");
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    assert_ne!(imports[0].json()["ticket"], imports[1].json()["ticket"]);
    assert_ne!(imports[0].header("Idempotency-Key"), imports[1].header("Idempotency-Key"));
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("created"));
    assert!(h.state().orphans().unwrap().is_empty(), "a used ticket is no orphan");

    // found in the target after all: booked as existing, no new upload
    let h = ticket_kernel(Some("0.5.0"));
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    fn place(f: &mut Fake, _r: &Request) -> Option<i3cm_import::transport::Response> {
        let h = sha(&pdf("a"));
        let attrs = json!({"contentHash": format!("sha256:{h}"), "title": "doc"});
        let room = f.objects[&f.source_id]["room"].as_str().unwrap().to_string();
        let id = "00000000-0000-4000-9000-0000000000d1".to_string();
        f.objects.insert(
            id.clone(),
            i3cm_import::transport::mock::object_view(&id, &room, "dms:Document", "doc", attrs, json!(null), json!([])),
        );
        Some(error_response(409, "ticket.invalid", json!({})))
    }
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Hook(place)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(single_uploads(&h), 1);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert_eq!(e.object_id.as_deref(), Some("00000000-0000-4000-9000-0000000000d1"));

    // twice: rejected
    let h = ticket_kernel(Some("0.5.0"));
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(409, "ticket.invalid")), Action::Respond(err(409, "ticket.invalid"))],
    ));
    assert_eq!(h.apply(), 1);
    assert_eq!(single_uploads(&h), 2);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("rejected"));
    assert_eq!(e.error_id.as_deref(), Some("ticket.invalid"));
}

// ---------------------------------------------------------------- 86

#[test]
fn case_86_no_delete() {
    let h = ticket_kernel(Some("0.5.0"));
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(error_response(
            409,
            "dms.duplicate",
            json!({"existing": "00000000-0000-4000-9000-0000000000e1"}),
        ))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.mock.count("DELETE", "/"), 0);
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 1);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert!(e.upload_id.is_none());
    assert_eq!(h.latest("scan-apply")["results"]["orphan_uploads"], 1);

    // upload.too_many: a new token at once, then repeated like a busy code
    let h = ticket_kernel(Some("0.5.0"));
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    h.mock.rule(Rule::new(
        "POST",
        "/upload/t-1?single=1",
        vec![Action::Respond(err(409, "upload.too_many")), Action::Respond(err(409, "upload.too_many"))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(single_uploads(&h), 3);
    assert_eq!(token_requests(&h), 3, "probe, first token, new token after upload.too_many");
    assert_eq!(*h.clock.sleeps.borrow(), vec![2]);
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));

    // staging limits: one repeat after a pause, then a stop with apply.open_uploads
    for code in ["upload.staging_full", "ticket.too_many"] {
        let h = ticket_kernel(Some("0.5.0"));
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0);
        h.mock.rule(Rule::new("POST", "/upload/t-1?single=1", vec![Action::Respond(err(409, code))]));
        assert_eq!(h.apply(), 0, "{code}: {}", h.err.text());
        assert_eq!(single_uploads(&h), 2, "{code}");
        assert_eq!(h.clock.sleeps.borrow().len(), 1, "{code}");

        let h = ticket_kernel(Some("0.5.0"));
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0);
        h.mock.rule(Rule::new(
            "POST",
            "/upload/t-1?single=1",
            vec![Action::Respond(err(409, code)), Action::Respond(err(409, code))],
        ));
        assert_eq!(h.apply(), 3, "{code}");
        assert!(h.err.text().contains("apply.open_uploads"), "{code}");
        assert_eq!(single_uploads(&h), 2, "{code}");
    }
}

// ---------------------------------------------------------------- review findings

/// A session older than a day has expired in the kernel: dropped without an orphan, a new upload
/// follows; it no longer counts against the open uploads.
#[test]
fn stale_session_dropped() {
    let mut h = ticket_kernel(Some("0.5.0"));
    h.single_limit = 1000;
    h.part_size = 256;
    let four: Vec<u8> = (0..1024u32).map(|i| (i % 253) as u8).collect();
    h.file("big.pdf", &four);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("PUT", "/upload/t-1/sessions/", vec![Action::Forward, Action::Panic]));
    h.apply_crash();
    let old = h.entry(&four).upload_id.expect("session noted");
    h.advance(25 * 3600);
    assert_eq!(h.simulate(), 0);
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(!h.log().iter().any(|l| l.path.contains(&old)), "the stale session is not asked");
    assert_eq!(session_opens(&h), 1);
    assert!(h.state().orphans().unwrap().is_empty());
    assert_eq!(h.entry(&four).stage, "text");

    // the same for a ticket of stage `uploaded`
    let h = ticket_kernel(Some("0.5.0"));
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Panic]));
    h.apply_crash();
    assert_eq!(h.entry(&a).stage, "uploaded");
    h.advance(25 * 3600);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(h.state().orphans().unwrap().is_empty());
    assert_eq!(single_uploads(&h), 2);
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));
}

/// A session that could not be resumed is replaced by a new one; the new handle is the one kept
/// (here: recorded as the orphan after a rejection), not the old one.
#[test]
fn new_session_handle_adopted_on_resume() {
    let mut h = ticket_kernel(Some("0.5.0"));
    h.single_limit = 1000;
    h.part_size = 256;
    let four: Vec<u8> = (0..1024u32).map(|i| (i % 253) as u8).collect();
    h.file("big.pdf", &four);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("PUT", "/upload/t-1/sessions/", vec![Action::Forward, Action::Panic]));
    h.apply_crash();
    let old = h.entry(&four).upload_id.expect("session noted");
    h.mock.fake.borrow_mut().sessions.clear();
    h.mock
        .rule(Rule::new("PUT", "/upload/t-1/sessions/", vec![Action::Respond(err(400, "upload.bad_request"))]));
    assert_eq!(h.apply(), 1, "{}", h.err.text());
    let orphans: Vec<String> = h.state().orphans().unwrap().into_iter().map(|o| o.0).collect();
    assert_eq!(orphans.len(), 1);
    assert_ne!(orphans[0], old, "the new session, not the lost one");
    assert!(h.mock.fake.borrow().sessions.contains_key(&orphans[0]));
    assert_eq!(h.entry(&four).import_result.as_deref(), Some("rejected"));
}

/// A resumed session whose parts give another hash: once more in a fresh session with every part.
#[test]
fn resume_checksum_mismatch_resends() {
    let mut h = ticket_kernel(Some("0.5.0"));
    h.single_limit = 1000;
    h.part_size = 256;
    let four: Vec<u8> = (0..1024u32).map(|i| (i % 253) as u8).collect();
    h.file("big.pdf", &four);
    assert_eq!(h.simulate(), 0);
    h.mock
        .rule(Rule::new("PUT", "/upload/t-1/sessions/", vec![Action::Forward, Action::Forward, Action::Panic]));
    h.apply_crash();
    let sid = h.entry(&four).upload_id.unwrap();
    // a damaged first part of the earlier run
    h.mock.fake.borrow_mut().sessions.get_mut(&sid).unwrap().insert(1, vec![0u8; 256]);
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(session_opens(&h), 1);
    assert_eq!(h.log().iter().filter(|l| l.method == "PUT").count(), 2 + 4);
    let e = h.entry(&four);
    assert_eq!(e.import_result.as_deref(), Some("created"));
}

/// A file over the kernel's `maxSize` is rejected before any byte is sent, without stopping.
#[test]
fn over_max_size_rejected() {
    let h = ticket_kernel(Some("0.5.0"));
    let big = vec![b'y'; 40];
    h.file("a.pdf", &big);
    h.file("b.pdf", &pdf("b"));
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/upload-tokens",
        vec![
            Action::Forward,
            Action::Respond(json_response(
                200,
                json!({"url": "http://core.example:8090/upload/t-1", "token": "utok-small", "expires": "2026-01-31T11:00:00Z", "maxSize": 20}),
            )),
        ],
    ));
    assert_eq!(h.apply(), 1, "{}", h.err.text());
    assert_eq!(h.entry(&big).error_id.as_deref(), Some("upload.too_large"));
    assert_eq!(single_uploads(&h), 0, "b is larger than 20 bytes as well");
    assert_eq!(h.entry(&pdf("b")).error_id.as_deref(), Some("upload.too_large"));
}

/// Only a successful token probe shows the ticket path; an `upload.*` error does not.
#[test]
fn token_probe_error_is_not_presence() {
    let h = ticket_kernel(Some("0.5.0"));
    h.mock
        .rule(Rule::new("POST", "/v1/upload-tokens", vec![Action::Respond(err(400, "upload.no_store"))]));
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("upload.unsupported_kernel"), "{}", h.err.text());
}

/// A configured parameter with a dms version before 0.5.0 is used, with a warning.
#[test]
fn ticket_param_with_old_dms_warns() {
    let h = ticket_kernel(Some("0.4.2"));
    with_param(&h, "ticket");
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.err.text().contains("config.ticket_param_old_module"));
}

// ---------------------------------------------------------------- 87

#[test]
fn case_87_wrong_token() {
    for code in ["upload.bad_token", "upload.wrong_tenant"] {
        let h = ticket_kernel(Some("0.5.0"));
        h.file("a.pdf", &pdf("a"));
        h.file("b.pdf", &pdf("b"));
        assert_eq!(h.simulate(), 0);
        h.mock.rule(Rule::new("POST", "/upload/t-1?single=1", vec![Action::Respond(err(401, code))]));
        assert_eq!(h.apply(), 3, "{code}");
        assert!(h.err.text().contains(code));
        let log = h.log();
        let last = log.last().unwrap();
        assert!(last.path.starts_with("/upload/t-1?single=1"), "nothing after the refusal: {}", last.path);
        assert_eq!(single_uploads(&h), 1);
        assert!(h.imports().is_empty());
    }
}

#[test]
fn case_a2_ca_file_is_read_with_the_tilde_expanded_and_checked_for_form() {
    let h = H::new();
    let home = std::path::Path::new("/h");
    let with = |v: &str| {
        h.config("")
            .replace(&format!("  source: {SOURCE}\n"), &format!("  source: {SOURCE}\n  ca_file: {v}\n"))
    };
    let cfg = i3cm_import::config::parse_scan(&with("~/ca/root.pem"), home).unwrap();
    assert_eq!(cfg.target.ca_file.as_deref(), Some(std::path::Path::new("/h/ca/root.pem")));
    let cfg = i3cm_import::config::parse_scan(&h.config(""), home).unwrap();
    assert_eq!(cfg.target.ca_file, None);
    let e = i3cm_import::config::parse_scan(&with("[a, b]"), home).err().unwrap();
    assert_eq!((e.code.as_str(), e.context.as_deref()), ("config.invalid", Some("target.ca_file")));
}
