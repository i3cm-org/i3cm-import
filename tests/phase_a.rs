//! Acceptance cases of phase A (scan), against the fake kernel. No network, no root, no real data.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::*;
use i3cm_import::api::{ApiError, Class, classify, op_key};
use i3cm_import::config::{is_uuid, parse_scan};
use i3cm_import::errors::CODES;
use i3cm_import::scan::ApplyOpts;
use i3cm_import::transport::mock::{Action, Fake, Rule, json_response};
use i3cm_import::transport::{Request, Response};
use serde_json::{Value, json};

fn ok_flow(h: &H) {
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
}

// ---------------------------------------------------------------- 1

#[test]
fn case_01_config_scan() {
    let home = Path::new("/home/someone");
    let example = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/scan.yaml")).unwrap();
    let cfg = parse_scan(&example, home).expect("example parses");
    assert_eq!(cfg.limits.max_open_uploads, 80);
    assert_eq!(cfg.texts.sources[0].fields.sha256, "/source_sha256");
    assert_eq!(cfg.target.token_file, home.join(".config/i3cm-import/scan.token"));
    assert!(is_uuid(&cfg.target.source));

    let bad = |from: &str, to: &str, key: &str| {
        let y = example.replacen(from, to, 1);
        assert_ne!(y, example, "replacement for {key} did not apply");
        let f = parse_scan(&y, home).expect_err(key);
        assert_eq!(f.code, "config.invalid", "{key}");
        assert_eq!(f.context.as_deref(), Some(key));
    };
    bad("  tenant: example-tenant\n", "  tenant: example-tenant\n  colour: blue\n", "target.colour");
    bad("  tenant: example-tenant\n", "", "target.tenant");
    bad("version: 1", "version: 2", "version");
    bad("source: 00000000-0000-4000-8000-000000000001", "source: scanner-1", "target.source");
    bad("  max_bytes: 4194304", "  max_bytes: 16777217", "texts.max_bytes");
    bad("max_open_uploads: 80", "max_open_uploads: 96", "limits.max_open_uploads");

    let base = cfg.sha256();
    let other = parse_scan(
        &example.replace("max_files: 0", "max_files: 20").replace("  max_bytes: 0", "  max_bytes: 1000"),
        home,
    )
    .unwrap();
    assert_eq!(other.sha256(), base, "run limits do not change config_sha256");
    let changed = parse_scan(&example.replace("drift_percent: 5", "drift_percent: 6"), home).unwrap();
    assert_ne!(changed.sha256(), base);
}

// ---------------------------------------------------------------- 2

#[test]
fn case_02_token_file() {
    let h = H::new();
    h.file_with_text("a.pdf", &pdf("a"), "# A\n\nText.\n");
    std::fs::set_permissions(&h.token, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("config.token_mode"));
    assert!(h.log().is_empty());

    std::fs::set_permissions(&h.token, std::fs::Permissions::from_mode(0o600)).unwrap();
    ok_flow(&h);
    let leaks = |s: &str| s.contains(TOKEN);
    assert!(!leaks(&h.out.text()) && !leaks(&h.err.text()));
    for dir in [&h.report_dir, &h.state_dir] {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let bytes = std::fs::read(e.path()).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains(TOKEN), "token in {:?}", e.file_name());
        }
    }
    for l in h.log() {
        assert!(!String::from_utf8_lossy(&l.body).contains(TOKEN));
        assert!(!l.path.contains(TOKEN));
        for (k, v) in &l.headers {
            if !k.eq_ignore_ascii_case("authorization") {
                assert!(!v.contains(TOKEN));
            }
        }
    }
}

// ---------------------------------------------------------------- 3

#[test]
fn case_03_overlap() {
    let check = |h: &H, yaml: String| {
        h.write_config(&yaml);
        assert_eq!(h.check(), 2, "{yaml}");
        assert!(h.err.text().contains("config.overlap"));
        assert!(h.log().is_empty(), "no request before the overlap check");
    };
    // state_dir in a source dir
    let h = H::new();
    let y = h.config("").replace(
        &format!("state_dir: {}", h.state_dir.display()),
        &format!("state_dir: {}/state", h.src.display()),
    );
    check(&h, y);
    assert!(!h.src.join("state").exists());
    // report_dir in a text dir
    let h = H::new();
    let y = h.config("").replace(
        &format!("report_dir: {}", h.report_dir.display()),
        &format!("report_dir: {}/r", h.texts.display()),
    );
    check(&h, y);
    // a source dir inside state_dir
    let h = H::new();
    std::fs::create_dir_all(h.state_dir.join("inner")).unwrap();
    let y = h
        .config("")
        .replace(&format!("dirs: [{}]", h.src.display()), &format!("dirs: [{}/inner]", h.state_dir.display()));
    check(&h, y);
    // the same through a symbolic link
    let h = H::new();
    std::os::unix::fs::symlink(&h.src, h.root.join("link")).unwrap();
    let y = h.config("").replace(
        &format!("state_dir: {}", h.state_dir.display()),
        &format!("state_dir: {}/link/state", h.root.display()),
    );
    check(&h, y);
    let h = H::new();
    std::fs::create_dir_all(&h.state_dir).unwrap();
    std::os::unix::fs::symlink(&h.state_dir, h.root.join("slink")).unwrap();
    let y = h
        .config("")
        .replace(&format!("dirs: [{}]", h.src.display()), &format!("dirs: [{}/slink]", h.root.display()));
    check(&h, y);
    // device and inode of state_dir met during the walk
    let h = H::new();
    std::fs::create_dir_all(h.src.join("sub")).unwrap();
    let guard = vec![i3cm_import::paths::dev_ino(&h.src.join("sub")).unwrap()];
    let ext = [("pdf".to_string(), "application/pdf".to_string())].into_iter().collect();
    let roots = vec![h.src.clone()];
    let spec = i3cm_import::source::WalkSpec {
        roots: &roots,
        extensions: &ext,
        exclude_dirs: &[],
        guard: &guard,
    };
    let f = i3cm_import::source::walk(&spec, |_| {}).unwrap_err();
    assert_eq!(f.code, "config.overlap");
}

// ---------------------------------------------------------------- 4

#[test]
fn case_04_source_unchanged() {
    use std::os::unix::fs::MetadataExt;
    let h = H::new();
    assert_ne!(std::fs::metadata(&h.root).unwrap().uid(), 0, "acceptance case 4 must not run as root");
    h.file_with_text("a.pdf", &pdf("a"), "# A\n\nText a.\n");
    h.file("sub/b.pdf", &pdf("b"));
    h.file("sub/b.json", b"{}");
    let before = (tree_sum(&h.src), tree_sum(&h.texts));
    ok_flow(&h);
    assert_eq!(before, (tree_sum(&h.src), tree_sum(&h.texts)));

    // read-only tree, fresh state
    let h2 = H::new();
    h2.file_with_text("a.pdf", &pdf("a2"), "# A\n\nText a2.\n");
    h2.file("sub/b.pdf", &pdf("b2"));
    let set = |root: &Path, d: u32, f: u32| {
        for (rel, ..) in tree_sum(root) {
            let p = root.join(rel);
            let m = if p.is_dir() { d } else { f };
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(m)).unwrap();
        }
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(d)).unwrap();
    };
    set(&h2.src, 0o555, 0o444);
    set(&h2.texts, 0o555, 0o444);
    let before = (tree_sum(&h2.src), tree_sum(&h2.texts));
    ok_flow(&h2);
    assert_eq!(before, (tree_sum(&h2.src), tree_sum(&h2.texts)));
    assert_eq!(h2.mock.created_docs().len(), 2);
    set(&h2.src, 0o755, 0o644);
    set(&h2.texts, 0o755, 0o644);
}

// ---------------------------------------------------------------- 5

#[test]
fn case_05_walk() {
    let h = H::new();
    h.write_config(
        &h.config("")
            .replace(r#"exclude_dirs: ["_overviews"]"#, r#"exclude_dirs: ["_overviews", "skip/this"]"#),
    );
    h.file("a.PDF", &pdf("a"));
    h.file("b.pdf", &pdf("b"));
    h.file("dup/b-copy.pdf", &pdf("b"));
    h.file("_overviews/c.pdf", &pdf("c"));
    h.file("sub/_overviews/d.pdf", &pdf("d"));
    h.file("skip/this/e.pdf", &pdf("e"));
    h.file("skip/that/f.pdf", &pdf("f"));
    h.file("x.json", b"{}");
    h.file("x.md", b"# x");
    std::os::unix::fs::symlink(h.src.join("b.pdf"), h.src.join("l.pdf")).unwrap();
    std::os::unix::fs::symlink(h.src.join("sub"), h.src.join("ldir")).unwrap();
    assert_eq!(h.simulate(), 0);
    let r = h.latest("scan-simulate");
    let c = &r["counts"];
    assert_eq!(c["seen"], 4, "{c}");
    assert_eq!(c["new"], 3);
    assert_eq!(c["duplicate_source"], 1);
    assert_eq!(c["excluded_dirs"], 3);
    assert_eq!(c["symlink"], 2);
    assert_eq!(c["other_files"], json!({"json": 1, "md": 1}));
    assert_eq!(h.apply(), 0);
    assert_eq!(h.imports().len(), 3);
    for l in h.imports() {
        let f = l.json()["filename"].as_str().unwrap().to_string();
        assert!(f.to_lowercase().ends_with(".pdf"), "{f}");
    }
}

// ---------------------------------------------------------------- 7

fn two_sources(h: &H) {
    let y = h.config("").replace(
        "state_dir:",
        &format!(
            "    - dir: {}\n      form: sidecar_json\n      stage: docling\n      tool: docling-b\n      fields: {{ sha256: /source_sha256, bytes: /source_bytes, tool_version: /service_version, text_loss: /suspected_text_loss }}\nstate_dir:",
            h.texts2.display()
        ),
    );
    h.write_config(&y);
}

#[test]
fn case_07_text_rank() {
    let h = H::new();
    two_sources(&h);
    let a = pdf("a");
    let b = pdf("b");
    h.file("a.pdf", &a);
    h.file("b.pdf", &b);
    // both usable for a: the first source wins
    H::text_in(&h.texts, "a", b"# from first\n", &H::sidecar(&a));
    H::text_in(&h.texts2, "a", b"# from second\n", &H::sidecar(&a));
    // first unusable for b: the second wins
    let mut lost = H::sidecar(&b);
    lost["suspected_text_loss"] = json!(true);
    H::text_in(&h.texts, "b", b"# lost\n", &lost);
    H::text_in(&h.texts2, "b", b"# second b\n", &H::sidecar(&b));
    ok_flow(&h);
    let r = h.latest("scan-simulate");
    let text_of = |d: &[u8]| r["entries"].as_array().unwrap().iter().find(|e| e["sha256"] == sha(d)).unwrap()["text"].clone();
    assert_eq!(text_of(&a), "usable:0");
    assert_eq!(text_of(&b), "usable:1");
    let renders = h.renders();
    assert_eq!(renders.len(), 2);
    assert!(renders.iter().any(|x| x["md"] == "# from first\n" && x["tool"] == "docling-serve"));
    assert!(renders.iter().any(|x| x["md"] == "# second b\n" && x["tool"] == "docling-b"));
}

// ---------------------------------------------------------------- 8

#[test]
fn case_08_text_reasons() {
    let h = H::new();
    type Change = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Vec<u8>, Change)> = vec![
        ("schema", b"# t\n".to_vec(), Box::new(|j| j["schema_version"] = json!(2))),
        (
            "no_origin",
            b"# t\n".to_vec(),
            Box::new(|j| j.as_object_mut().unwrap().retain(|k, _| k != "service_version")),
        ),
        ("size_mismatch", b"# t\n".to_vec(), Box::new(|j| j["source_bytes"] = json!(1))),
        ("text_loss", b"# t\n".to_vec(), Box::new(|j| j["suspected_text_loss"] = json!(true))),
        ("data_image", b"# t\n".to_vec(), Box::new(|j| j["contains_data_image"] = json!(true))),
        ("data_image", b"# t\n\n![x](data:image/png;base64,AAAA)\n".to_vec(), Box::new(|_| {})),
        ("too_large", vec![b'a'; 5000], Box::new(|_| {})),
        ("not_utf8", vec![b'#', b' ', 0xff, 0xfe, b'\n'], Box::new(|_| {})),
        ("empty", b"   \n\t\n".to_vec(), Box::new(|_| {})),
        ("empty", b"<!-- nothing but a comment -->\n".to_vec(), Box::new(|_| {})),
        ("image_ref", b"# t\n\n![scan](page-1.png)\n".to_vec(), Box::new(|_| {})),
    ];
    let mut expect = Vec::new();
    for (i, (reason, md, f)) in cases.iter().enumerate() {
        let data = pdf(&format!("r{i}"));
        h.file(&format!("f{i:02}.pdf"), &data);
        let mut j = H::sidecar(&data);
        f(&mut j);
        h.text(&format!("t{i:02}"), md, &j);
        expect.push((data, format!("none:{reason}")));
    }
    ok_flow(&h);
    for (data, want) in &expect {
        assert_eq!(h.entry(data).text_result.as_deref(), Some(want.as_str()));
    }
    assert!(h.renders().is_empty(), "no dms:render for unusable texts");
    let r = h.latest("scan-apply");
    assert_eq!(r["texts"]["unusable"]["empty"], 2);
    assert_eq!(r["texts"]["unusable"]["data_image"], 2);
}

// ---------------------------------------------------------------- 9

#[test]
fn case_09_text_missing() {
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    ok_flow(&h);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("none:missing"));
    assert!(h.renders().is_empty());
}

// ---------------------------------------------------------------- 10

#[test]
fn case_10_no_known_upload_path() {
    let h = H::new();
    h.file("a.pdf", &pdf("a"));
    h.mock.fake.borrow_mut().v011 = false;
    // existing output directories with content, compared before and after
    std::fs::create_dir_all(&h.state_dir).unwrap();
    std::fs::create_dir_all(&h.report_dir).unwrap();
    std::fs::write(h.state_dir.join("keep"), b"x").unwrap();
    let before = (tree_sum(&h.state_dir), tree_sum(&h.report_dir));
    for code in [h.check(), h.simulate(), h.apply()] {
        assert_eq!(code, 3);
    }
    assert!(h.err.text().contains("upload.unsupported_kernel"));
    assert_eq!(before, (tree_sum(&h.state_dir), tree_sum(&h.report_dir)));
    for l in h.log() {
        assert!(
            l.method == "GET" || (l.method == "POST" && l.path == "/v1/upload-tokens"),
            "unexpected {} {}",
            l.method,
            l.path
        );
    }
    // also with no output directories at all: none is created
    let h = H::new();
    h.mock.fake.borrow_mut().v011 = false;
    assert_eq!(h.simulate(), 3);
    assert!(!h.state_dir.exists() && !h.report_dir.exists());
}

// ---------------------------------------------------------------- 11

#[test]
fn case_11_single_and_multipart() {
    let mut h = H::new();
    h.single_limit = 1000;
    h.part_size = 256;
    let at = vec![b'x'; 1000];
    let over: Vec<u8> = (0..1001u32).map(|i| (i % 251) as u8).collect();
    h.file("secretname-at.pdf", &at);
    h.file("secretname-over.pdf", &over);
    ok_flow(&h);
    let log = h.log();
    let single: Vec<_> = log
        .iter()
        .filter(|l| l.method == "POST" && l.path.starts_with("/v1/uploads?single=1"))
        .collect();
    assert_eq!(single.len(), 1);
    assert!(single[0].path.contains(&format!("sha256={}", sha(&at))));
    assert!(single[0].path.contains("mediaType=application%2Fpdf"));
    assert_eq!(log.iter().filter(|l| l.method == "POST" && l.path == "/v1/uploads").count(), 1);
    assert_eq!(log.iter().filter(|l| l.method == "PUT").count(), 4);
    let open = log.iter().find(|l| l.method == "POST" && l.path == "/v1/uploads").unwrap();
    assert_eq!(open.json()["sha256"], sha(&over));
    for l in &log {
        assert!(!l.path.contains("secretname"), "file name in an address");
    }
    let fake = h.mock.fake.borrow();
    assert!(fake.uploads.values().any(|u| u.data.as_deref() == Some(&over[..])));
    drop(fake);

    // resume after the second of four parts
    let mut h = H::new();
    h.single_limit = 1000;
    h.part_size = 256;
    let four: Vec<u8> = (0..1024u32).map(|i| (i % 253) as u8).collect();
    h.file("big.pdf", &four);
    assert_eq!(h.simulate(), 0);
    h.mock
        .rule(Rule::new("PUT", "/v1/uploads/", vec![Action::Forward, Action::Forward, Action::Panic]));
    h.apply_crash();
    let id = h.entry(&four).upload_id.expect("handle noted at open");
    assert_eq!(h.entry(&four).stage, "seen");
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let log = h.log();
    assert!(log.iter().any(|l| l.method == "GET" && l.path == format!("/v1/uploads/{id}")));
    let puts: Vec<_> = log.iter().filter(|l| l.method == "PUT").map(|l| l.path.clone()).collect();
    assert_eq!(puts, vec![format!("/v1/uploads/{id}/parts/3"), format!("/v1/uploads/{id}/parts/4")]);
    assert!(log.iter().any(|l| l.path == format!("/v1/uploads/{id}/complete")));
    assert_eq!(h.uploads_started().len(), 0);
    assert_eq!(h.entry(&four).stage, "text");
}

// ---------------------------------------------------------------- 12

#[test]
fn case_12_happy_path() {
    let h = H::new();
    let a = pdf("a");
    let md = "# Invoice\n\nSome **text** with a [link](https://example.org).\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    h.file_with_text("2026/a.pdf", &a, md);
    ok_flow(&h);
    let imports = h.imports();
    assert_eq!(imports.len(), 1);
    let body = imports[0].json();
    let handle = body["upload"].as_str().unwrap().to_string();
    assert_eq!(
        body,
        json!({"upload": handle, "mediaType": "application/pdf", "filename": "a.pdf", "source": SOURCE})
    );
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("created"));
    let doc = e.object_id.clone().unwrap();
    let renders = h.renders();
    assert_eq!(renders.len(), 1);
    let r = &renders[0];
    let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
    assert_eq!(keys, vec!["chars", "id", "md", "mdplain", "note", "outcome", "stage", "tool", "toolVersion"]);
    assert_eq!(r["id"], doc.as_str());
    assert_eq!(r["stage"], "docling");
    assert_eq!(r["outcome"], "ok");
    assert_eq!(r["tool"], "docling-serve");
    assert_eq!(r["toolVersion"], "1.2.3");
    assert_eq!(r["note"], "imported; pdf_backend=dlparse_v4");
    assert_eq!(r["md"].as_str().unwrap().as_bytes(), md.as_bytes());
    assert_eq!(r["mdplain"], i3cm_text::to_mdplain(md));
    assert_eq!(r["chars"], md.chars().count());
    assert_eq!(e.stage, "text");
    assert_eq!(e.text_result.as_deref(), Some("ok"));
    // idempotency key
    let k1 = op_key("scan", TENANT, SOURCE, &sha(&a), "import", &handle, "");
    assert_eq!(imports[0].header("idempotency-key"), Some(k1.as_str()));
    assert_eq!(k1, op_key("scan", TENANT, SOURCE, &sha(&a), "import", &handle, ""));
    assert_ne!(k1, op_key("scan", TENANT, SOURCE, &sha(&a), "import", "upl_other", ""));
    assert!(k1.len() <= 255);
    h.assert_render_ok_only();
}

// ---------------------------------------------------------------- 13

#[test]
fn case_13_crash_between_upload_and_import() {
    // the kernel reports the upload complete: no new upload, import with the same handle
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Panic]));
    h.apply_crash();
    let e = h.entry(&a);
    assert_eq!(e.stage, "uploaded");
    let handle = e.upload_id.clone().unwrap();
    h.mock.clear_log();
    assert_eq!(h.apply(), 0);
    assert!(h.uploads_started().is_empty());
    assert_eq!(h.imports()[0].json()["upload"], handle.as_str());

    // expired, not found, open, older than 24 hours: discard, clear key and handle, upload anew
    type Variant = fn(&H, &str);
    let variants: Vec<(&str, Variant)> = vec![
        ("expired", |h, id| {
            h.mock.fake.borrow_mut().uploads.get_mut(id).unwrap().state = "expired".into()
        }),
        ("not_found", |h, id| {
            h.mock.fake.borrow_mut().uploads.remove(id);
        }),
        ("open", |h, id| h.mock.fake.borrow_mut().uploads.get_mut(id).unwrap().state = "open".into()),
        ("old", |h, _| h.advance(25 * 3600)),
    ];
    for (name, change) in variants {
        let h = H::new();
        let a = pdf(name);
        h.file("a.pdf", &a);
        assert_eq!(h.simulate(), 0);
        h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Panic]));
        h.apply_crash();
        let first = h.entry(&a);
        let id = first.upload_id.clone().unwrap();
        change(&h, &id);
        if name == "old" {
            assert_eq!(h.simulate(), 0);
        }
        h.mock.clear_log();
        assert_eq!(h.apply(), 0, "{name}: {}", h.err.text());
        let ups = h.uploads_started();
        assert_eq!(ups.len(), 1, "{name}: one new upload");
        assert_ne!(ups[0].header("idempotency-key"), first.upload_key.as_deref(), "{name}: new key");
        let e = h.entry(&a);
        assert_ne!(e.upload_id.as_deref(), Some(id.as_str()));
        assert_eq!(e.stage, "text");
        // the kernel cannot delete: an upload that can still be assigned is recorded as orphan,
        // an expired or unknown one is not
        let orphans = h.state().orphans().unwrap();
        let recorded = orphans.iter().any(|(u, ..)| *u == id);
        assert_eq!(recorded, matches!(name, "open" | "old"), "{name}: orphan recorded");
    }
}

// ---------------------------------------------------------------- 14

#[test]
fn case_14_crash_during_upload() {
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/uploads?single=1", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    let key = h.entry(&a).upload_key.clone().unwrap();
    assert_eq!(h.apply(), 0);
    let ups = h.uploads_started();
    assert_eq!(ups.len(), 2);
    assert!(ups.iter().all(|u| u.header("idempotency-key") == Some(key.as_str())));
    assert_eq!(h.mock.fake.borrow().uploads.len(), 1, "the repeat got the same handle");
    assert_eq!(h.mock.created_docs().len(), 1);
}

// ---------------------------------------------------------------- 15

#[test]
fn case_15_crash_after_import_answer_stored() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let imports = h.imports();
    assert_eq!(imports.len(), 2);
    assert_eq!(imports[0].body, imports[1].body);
    assert_eq!(imports[0].header("idempotency-key"), imports[1].header("idempotency-key"));
    assert_eq!(h.uploads_started().len(), 1, "no second upload");
    let docs = h.mock.created_docs();
    assert_eq!(docs.len(), 1);
    let e = h.entry(&a);
    assert_eq!(e.object_id.as_deref(), Some(docs[0].as_str()));
    assert_eq!(e.import_result.as_deref(), Some("created"));
    assert_eq!(e.text_result.as_deref(), Some("ok"));
}

// ---------------------------------------------------------------- 16

#[test]
fn case_16_duplicate_with_existing() {
    // (a) first import attempt: not ours, no render
    let h = H::new();
    h.mock.fake.borrow_mut().delete = true;
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    let dup = i3cm_import::transport::mock::error_response(409, "dms.duplicate", json!({"existing": "00000000-0000-4000-9000-00000000abcd"}));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Respond(dup.clone())]));
    assert_eq!(h.apply(), 0);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert_eq!(e.object_id.as_deref(), Some("00000000-0000-4000-9000-00000000abcd"));
    assert_eq!(e.text_result.as_deref(), Some("skipped:not_ours"));
    assert!(e.upload_id.is_none() && e.upload_key.is_none());
    assert!(h.renders().is_empty());
    assert_eq!(h.mock.count("DELETE", "/v1/uploads/upl_0"), 1, "upload discarded");

    // (b) import_sent_at from an earlier run: the text step runs
    let h = H::new();
    let b = pdf("b");
    h.file_with_text("b.pdf", &b, "# B\n");
    h.mock
        .add_doc("00000000-0000-4000-9000-00000000beef", Some(OTHER_ROOM), &sha(b"other"), false, false);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Panic]));
    h.apply_crash();
    assert!(h.entry(&b).import_sent_at.is_some());
    let dup = i3cm_import::transport::mock::error_response(409, "dms.duplicate", json!({"existing": "00000000-0000-4000-9000-00000000beef"}));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Respond(dup)]));
    assert_eq!(h.apply(), 0);
    let e = h.entry(&b);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert_eq!(e.text_result.as_deref(), Some("ok"));
    assert_eq!(h.renders().len(), 1);
}

// ---------------------------------------------------------------- 17

fn hidden_duplicate(f: &mut Fake, req: &Request) -> Option<Response> {
    let body: Value = serde_json::from_slice(&req.body).unwrap();
    let upl = body["upload"].as_str().unwrap();
    let hash = f.uploads[upl].sha256.clone().unwrap();
    let id = "00000000-0000-4000-9000-0000000d0d0d".to_string();
    let room = f.objects[&f.source_id]["room"].clone();
    f.objects.insert(
        id.clone(),
        json!({"id": id, "room": room, "types": [{"type": "dms:Document"}],
               "parts": [{"type": "dms:Document", "attributes": {"contentHash": format!("sha256:{hash}")}}], "texts": [], "_version": 1}),
    );
    Some(i3cm_import::transport::mock::error_response(409, "dms.duplicate", json!({})))
}

#[test]
fn case_17_duplicate_without_existing() {
    // found in the snapshot drawn again
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Hook(hidden_duplicate)]));
    assert_eq!(h.apply(), 0);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert_eq!(e.object_id.as_deref(), Some("00000000-0000-4000-9000-0000000d0d0d"));
    assert!(e.upload_id.is_none());
    assert_eq!(h.state().orphans().unwrap().len(), 1, "upload discarded");

    // not found: imported without id
    let h = H::new();
    let b = pdf("b");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(409, "dms.duplicate"))],
    ));
    assert_eq!(h.apply(), 0);
    let e = h.entry(&b);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert!(e.object_id.is_none());
    assert_eq!(e.text_result.as_deref(), Some("skipped:no_id"));
    assert_eq!(h.state().orphans().unwrap().len(), 1);
}

// ---------------------------------------------------------------- 18

#[test]
fn case_18_crash_between_import_and_text() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![Action::Panic]));
    h.apply_crash();
    assert_eq!(h.entry(&a).stage, "imported");
    h.mock.clear_log();
    assert_eq!(h.apply(), 0);
    let writes: Vec<_> = h
        .log()
        .into_iter()
        .filter(|l| l.method != "GET" && l.path != "/v1/objects/batch" && !l.path.contains("upl_probe"))
        .collect();
    assert_eq!(writes.len(), 1);
    assert!(writes[0].is("POST", "/v1/modules/dms/ops/render"));
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("ok"));
}

// ---------------------------------------------------------------- 19

#[test]
fn case_19_md_present() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![Action::Respond(err(409, "dms.md_present"))],
    ));
    assert_eq!(h.apply(), 0);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("present"));
    assert_eq!(h.renders().len(), 1);
    for l in h.log() {
        assert!(!l.path.contains("/texts/"), "no direct text writes");
        assert!(!l.path.starts_with("/v1/orders"));
        if l.path.starts_with("/v1/modules/") {
            assert!(l.path.ends_with("/ops/import") || l.path.ends_with("/ops/render"));
        }
    }
    assert_eq!(h.latest("scan-apply")["results"]["text"]["present"], 1);
}

// ---------------------------------------------------------------- 20

#[test]
fn case_20_lock_held() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    let lock = Action::Respond(err(409, "lock.held"));
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![lock.clone(), lock.clone(), lock]));
    assert_eq!(h.apply(), 0);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("skipped:locked"));
    assert_eq!(h.renders().len(), 3);
    assert_eq!(*h.clock.sleeps.borrow(), vec![20, 20]);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![Action::Respond(err(409, "dms.md_present"))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 4);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("present"));
}

// ---------------------------------------------------------------- 21

#[test]
fn case_21_version_changed() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    let vc = Action::Respond(err(409, "version.changed"));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![vc.clone(), vc]));
    assert_eq!(h.apply(), 0);
    assert_eq!(h.renders().len(), 2);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("skipped:conflict"));
    assert!(h.clock.sleeps.borrow().is_empty());
}

// ---------------------------------------------------------------- 22

#[test]
fn case_22_duplicate_of() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    h.mock.add_doc("00000000-0000-4000-9000-00000000e15e", Some(OTHER_ROOM), &sha(&a), false, false);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("scan-simulate")["counts"]["duplicate_elsewhere"], 1);
    assert_eq!(h.apply(), 0);
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("duplicate_elsewhere"));
    assert_eq!(e.text_result.as_deref(), Some("ok"));
    assert_eq!(h.renders().len(), 1);
}

// ---------------------------------------------------------------- 24

#[test]
fn case_24_idempotency_errors() {
    let busy = || Action::Respond(err(409, "idempotency.in_progress"));
    // in progress, then success
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![busy(), busy(), busy(), Action::Forward]));
    assert_eq!(h.apply(), 0);
    let keys: Vec<_> = h.imports().iter().map(|l| l.header("idempotency-key").unwrap().to_string()).collect();
    assert_eq!(keys.len(), 4);
    assert!(keys.iter().all(|k| *k == keys[0]), "same key");
    assert_eq!(*h.clock.sleeps.borrow(), vec![5, 15, 30]);
    assert_eq!(h.uploads_started().len(), 1);
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));

    // stays in progress: open
    let h = H::new();
    let b = pdf("b");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", (0..6).map(|_| busy()).collect()));
    assert_eq!(h.apply(), 1);
    assert_eq!(h.imports().len(), 6);
    let e = h.entry(&b);
    assert_eq!(e.error_id.as_deref(), Some("idempotency.in_progress"));
    assert_eq!(e.stage, "uploaded");
    assert!(e.upload_id.is_some(), "no new start");
    assert_eq!(h.uploads_started().len(), 1);

    // conflict: open at once
    let h = H::new();
    let c = pdf("c");
    h.file("c.pdf", &c);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(409, "idempotency.conflict"))],
    ));
    assert_eq!(h.apply(), 1);
    assert_eq!(h.imports().len(), 1);
    assert_eq!(h.entry(&c).error_id.as_deref(), Some("idempotency.conflict"));
    assert_eq!(h.uploads_started().len(), 1);
}

// ---------------------------------------------------------------- 25

#[test]
fn case_25_rejected_entry() {
    let h = H::new();
    h.mock.fake.borrow_mut().delete = true;
    let files: Vec<Vec<u8>> = (0..11).map(|i| pdf(&format!("f{i}"))).collect();
    for (i, f) in files.iter().enumerate() {
        h.file(&format!("f{i:02}.pdf"), f);
    }
    assert_eq!(h.simulate(), 0);
    // the first one is rejected, the run goes on
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(400, "dms.bad_params"))],
    ));
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/import", (0..10).map(|_| Action::Forward).collect()));
    assert_eq!(h.apply(), 1);
    let e = h.entry(&files[0]);
    assert_eq!(e.import_result.as_deref(), Some("rejected"));
    assert_eq!(e.error_id.as_deref(), Some("dms.bad_params"));
    assert!(e.upload_id.is_none() && e.upload_key.is_none());
    assert_eq!(h.entry(&files[1]).import_result.as_deref(), Some("created"));

    // ten in a row stop the run
    let h = H::new();
    let files: Vec<Vec<u8>> = (0..12).map(|i| pdf(&format!("g{i}"))).collect();
    for (i, f) in files.iter().enumerate() {
        h.file(&format!("g{i:02}.pdf"), f);
    }
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        (0..10).map(|_| Action::Respond(err(400, "dms.bad_params"))).collect(),
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
    assert_eq!(h.imports().len(), 10);
    // a later run does not try them again; ten old rejections do not stop it
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.imports().len(), 2);
    // with --retry-rejected they are tried again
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
    assert_eq!(h.imports().len(), 10);
}

// ---------------------------------------------------------------- 26

#[test]
fn case_26_error_classes() {
    use Class::*;
    let table: &[(&str, Class)] = &[
        ("dms.duplicate", Outcome),
        ("mail.duplicate", Outcome),
        ("integrity.not_unique", Outcome),
        ("dms.md_present", Outcome),
        ("upload.checksum_mismatch", Changed),
        ("idempotency.in_progress", InProgress),
        ("upload.completing", InProgress),
        ("idempotency.conflict", KeyConflict),
        ("upload.expired", UploadGone),
        ("upload.not_found", UploadGone),
        ("upload.consumed", UploadGone),
        ("ticket.invalid", UploadGone),
        ("upload.incomplete", UploadIncomplete),
        ("upload.bad_part", UploadBad),
        ("upload.part_conflict", UploadBad),
        ("upload.bad_checksum", UploadBad),
        ("upload.part_too_large", UploadBad),
        ("lock.held", WaitDoc),
        ("version.changed", WaitDoc),
        ("order.retry", Transient),
        ("tenant.busy", Transient),
        ("tenant.syncing", Transient),
        ("upload.too_many", Transient),
        ("upload.staging_full", OpenLimit),
        ("ticket.too_many", OpenLimit),
        ("upload.too_many_open", OpenLimit),
        ("dms.bad_params", Rejected),
        ("mail.bad_params", Rejected),
        ("dms.stage_mismatch", Rejected),
        ("dms.md_inline_image", Rejected),
        ("dms.render_ok_without_texts", Rejected),
        ("dms.no_content", Rejected),
        ("dms.too_many_duplicates", Rejected),
        ("mail.too_large", Rejected),
        ("mail.too_many_parts", Rejected),
        ("mail.unparsable", Rejected),
        ("mail.no_date", Rejected),
        ("upload.too_large", Rejected),
        ("module.content_too_large", Rejected),
        ("module.timeout", Rejected),
        ("upload.bad_token", Halt),
        ("upload.wrong_tenant", Halt),
        ("module.inactive", Halt),
        ("module.unknown_operation", Halt),
        ("module.upgrade_pending", Halt),
        ("dms.bad_source", Halt),
        ("mail.not_a_mailbox", Halt),
        ("upload.unsupported_kernel", Halt),
        ("upload.param_unknown", Halt),
        ("auth.expired", Halt),
    ];
    for (id, want) in table {
        assert_eq!(classify(Some(id), Some(409)), *want, "{id}");
    }
    assert_eq!(classify(Some("rights.denied"), Some(404)), Rejected, "rights.denied is not a missing object");
    for s in [403, 404] {
        assert_eq!(classify(Some("room.unknown"), Some(s)), Rejected, "a room the account cannot read, {s}");
    }
    assert_eq!(classify(None, None), Transient);
    for s in [500, 502, 503, 504, 408, 429] {
        assert_eq!(classify(None, Some(s)), Transient, "{s}");
    }
    assert_eq!(classify(None, Some(401)), Halt);
    assert_eq!(classify(None, Some(403)), Halt);
    assert_eq!(classify(Some("something.else"), Some(422)), Rejected, "any other 4xx");

    // transient five times with growing pauses, then exit 3
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/modules",
        (0..6)
            .map(|_| {
                Action::Respond(Response {
                    status: 503,
                    headers: vec![],
                    body: vec![],
                })
            })
            .collect(),
    ));
    assert_eq!(h.check(), 3);
    assert_eq!(*h.clock.sleeps.borrow(), vec![2, 4, 8, 16, 32]);
    // Retry-After up to 60 s comes first
    let h = H::new();
    let ra = Response {
        status: 429,
        headers: vec![("Retry-After".into(), "7".into())],
        body: vec![],
    };
    let ra_long = Response {
        status: 429,
        headers: vec![("Retry-After".into(), "600".into())],
        body: vec![],
    };
    h.mock
        .rule(Rule::new("GET", "/v1/modules", vec![Action::Respond(ra), Action::Respond(ra_long)]));
    assert_eq!(h.check(), 0);
    assert_eq!(*h.clock.sleeps.borrow(), vec![7, 60]);
    // 401 ends at once, no further request
    let h = H::new();
    h.mock.rule(Rule::new("GET", "/v1/me", vec![Action::Respond(err(401, "auth.invalid_token"))]));
    assert_eq!(h.check(), 3);
    let log = h.log();
    assert!(log.last().unwrap().is("GET", "/v1/me"));
    // upload.completing is repeated; upload.incomplete leads to sending the missing parts
    let mut h = H::new();
    h.single_limit = 10;
    h.part_size = 16;
    let data: Vec<u8> = (0..40u8).collect();
    h.file("a.pdf", &data);
    assert_eq!(h.simulate(), 0);
    let dropped = json_response(200, json!({"part": 2}));
    h.mock.rule(Rule::new("PUT", "/v1/uploads/upl_0001/parts/2", vec![Action::Respond(dropped)]));
    h.mock.rule(Rule::new(
        "POST",
        "/v1/uploads/upl_0001/complete",
        vec![Action::Respond(err(409, "upload.completing")), Action::Forward],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.mock.count("PUT", "/v1/uploads/upl_0001/parts/2"), 2, "missing part sent again");
    assert_eq!(h.mock.count("POST", "/v1/uploads/upl_0001/complete"), 3);
    assert_eq!(h.entry(&data).import_result.as_deref(), Some("created"));
    // the debug form of an error carries no kernel text
    let e = ApiError::from_response(&err(400, "dms.bad_params"));
    assert!(!format!("{e:?}").contains("MARKER"));
}

// ---------------------------------------------------------------- 27

#[test]
fn case_27_apply_preconditions() {
    let fresh = || {
        let h = H::new();
        h.file("a.pdf", &pdf("a"));
        h
    };
    // no report
    let h = fresh();
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.no_report"));
    assert!(h.no_writes());
    // other config_sha256
    let h = fresh();
    assert_eq!(h.simulate(), 0);
    h.write_config(&h.config("").replace("drift_percent: 5", "drift_percent: 6"));
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.no_report"));
    assert!(h.no_writes());
    // too old
    let h = fresh();
    assert_eq!(h.simulate(), 0);
    h.advance(13 * 3600);
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.report_stale"));
    assert!(h.no_writes());
    // with errors
    let h = fresh();
    h.mock.add_doc("00000000-0000-4000-9000-0000000000f0", None, &sha(b"x"), false, false);
    assert_eq!(h.simulate(), 1);
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.report_errors"));
    assert!(h.no_writes());
    // skipped without --accept-skips
    let h = fresh();
    h.file("empty.pdf", b"");
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.skips"));
    assert!(h.no_writes());
    assert_eq!(
        h.apply_with(ApplyOpts {
            accept_skips: true,
            ..Default::default()
        }),
        0
    );

    // drift: more new files than allowed
    let h = H::new();
    for i in 0..10 {
        h.file(&format!("f{i}.pdf"), &pdf(&format!("f{i}")));
    }
    assert_eq!(h.simulate(), 0);
    h.file("n1.pdf", &pdf("n1"));
    h.file("n2.pdf", &pdf("n2"));
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.drift"));
    assert!(h.no_writes());
    // within the limit (ceil(10 * 5 %) = 1)
    std::fs::remove_file(h.src.join("n2.pdf")).unwrap();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    // new = 0 in the report: one new file is enough
    let h = H::new();
    assert_eq!(h.simulate(), 0);
    h.file("n.pdf", &pdf("n"));
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.drift"));
}

// ---------------------------------------------------------------- 28

#[test]
fn case_28_predicted_duplicates() {
    let h = H::new();
    let a = pdf("a");
    let b = pdf("b");
    h.file("a.pdf", &a);
    h.file("b.pdf", &b);
    h.mock.add_doc("00000000-0000-4000-9000-0000000000a1", Some(ROOM), &sha(&a), false, false);
    h.mock.add_doc("00000000-0000-4000-9000-0000000000b1", Some(OTHER_ROOM), &sha(&b), false, false);
    ok_flow(&h);
    let ups = h.uploads_started();
    assert_eq!(ups.len(), 1);
    assert!(ups[0].path.contains(&sha(&b)));
    assert_eq!(h.entry(&b).import_result.as_deref(), Some("duplicate_elsewhere"));
    assert_eq!(h.latest("scan-apply")["counts"]["duplicate_target"], 1);
}

// ---------------------------------------------------------------- 29

#[test]
fn case_29_limits_and_second_run() {
    let h = H::new();
    for i in 0..3 {
        h.file(&format!("f{i}.pdf"), &pdf(&format!("f{i}")));
    }
    assert_eq!(h.simulate(), 0);
    let one = ApplyOpts {
        max_files: Some(1),
        ..Default::default()
    };
    assert_eq!(h.apply_with(one.clone()), 0);
    assert_eq!(h.latest("scan-apply")["results"]["stopped"], "limits.max_files");
    assert_eq!(h.mock.created_docs().len(), 1);
    h.advance(60);
    assert_eq!(h.apply_with(one), 0, "{}", h.err.text());
    assert_eq!(h.mock.created_docs().len(), 2);
    h.advance(60);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.mock.created_docs().len(), 3);
    assert_eq!(h.uploads_started().len(), 3, "nothing uploaded twice");
    assert!(h.latest("scan-apply")["results"]["stopped"].is_null());
}

// ---------------------------------------------------------------- 31

#[test]
fn case_31_lock_and_owner() {
    let h = H::new();
    h.file("a.pdf", &pdf("a"));
    let held = h.state();
    assert_eq!(h.simulate(), 2);
    assert!(h.err.text().contains("state.locked"));
    drop(held);
    assert_eq!(h.simulate(), 0);

    let h = H::new();
    let other = i3cm_import::state::Owner {
        kind: "scan",
        tenant: TENANT,
        target: "http://other.example#x",
        tool_version: "0.1.0",
    };
    drop(i3cm_import::state::State::open(&h.state_dir, &other, None).unwrap());
    assert_eq!(h.simulate(), 2);
    assert!(h.err.text().contains("state.mismatch"));
}

// ---------------------------------------------------------------- 32

fn normalise(mut r: Value, h: &H) -> Value {
    r.as_object_mut().unwrap().remove("at");
    let mut s = serde_json::to_string_pretty(&r).unwrap();
    s = s.replace(&r["config_sha256"].as_str().unwrap().to_string(), "<config_sha256>");
    for name in ["a.pdf", "b.pdf", "sub/c.pdf", "sub/dup.pdf", "empty.pdf"] {
        s = s.replace(&i3cm_import::paths::path_hash(SALT, &h.src.join(name)), &format!("<ph:{name}>"));
    }
    serde_json::from_str(&s).unwrap()
}

#[test]
fn case_32_report_without_personal_data() {
    let h = H::new();
    h.file_with_text("a.pdf", &pdf("golden-a"), "# A\n\nText.\n");
    h.file("b.pdf", &pdf("golden-b"));
    h.file("sub/c.pdf", &pdf("golden-c"));
    h.file("sub/dup.pdf", &pdf("golden-b"));
    h.file("empty.pdf", b"");
    h.file("sub/c.json", b"{}");
    h.mock
        .add_doc("00000000-0000-4000-9000-0000000000c1", Some(ROOM), &sha(&pdf("golden-c")), true, false);
    assert_eq!(h.simulate(), 0);
    let got = normalise(h.latest("scan-simulate"), &h);
    let golden = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/report-simulate.json");
    if std::env::var_os("I3CM_UPDATE_GOLDEN").is_some() {
        std::fs::write(golden, serde_json::to_string_pretty(&got).unwrap() + "\n").unwrap();
    }
    let want: Value = serde_json::from_str(&std::fs::read_to_string(golden).unwrap()).unwrap();
    assert_eq!(got, want);

    // an apply with a rejection: no paths, names or kernel texts in report or log
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(400, "dms.bad_params"))],
    ));
    assert_eq!(
        h.apply_with(ApplyOpts {
            accept_skips: true,
            ..Default::default()
        }),
        1
    );
    let root = h.root.to_string_lossy().into_owned();
    let mut texts = vec![h.err.text(), h.out.text()];
    for e in std::fs::read_dir(&h.report_dir).unwrap().flatten() {
        texts.push(std::fs::read_to_string(e.path()).unwrap());
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(e.path()).unwrap().mode() & 0o777, 0o600);
    }
    for t in &texts {
        for marker in ["MARKER", "a.pdf", "b.pdf", "dup.pdf", "sub/", root.as_str()] {
            assert!(!t.contains(marker), "{marker} leaked");
        }
    }
    use std::os::unix::fs::MetadataExt;
    for d in [&h.state_dir, &h.report_dir] {
        assert_eq!(std::fs::metadata(d).unwrap().mode() & 0o777, 0o700);
    }
    assert_eq!(std::fs::metadata(h.state_dir.join("state.sqlite")).unwrap().mode() & 0o777, 0o600);
    // the full kernel answer is kept in the state only
    let rejected = h
        .state()
        .all()
        .unwrap()
        .into_iter()
        .find(|e| e.import_result.as_deref() == Some("rejected"))
        .unwrap();
    assert!(rejected.detail.unwrap().contains("MARKER-DESC"));
}

// ---------------------------------------------------------------- 33

#[test]
fn case_33_scan_check() {
    let h = H::new();
    assert_eq!(h.check(), 0, "{}", h.err.text());
    let out = h.out.text();
    for line in [
        "kernel: 0.11.0 (revision rev0)",
        "upload_path: v0.11",
        "delete: no",
        "module dms: unknown",
        "module mail: unknown",
        &format!("source_room: {ROOM}"),
    ] {
        assert!(out.contains(line), "{line} in {out}");
    }
    assert!(!h.state_dir.exists() && !h.report_dir.exists(), "check creates nothing");
    assert!(h.no_writes());

    let h = H::new();
    h.mock.fake.borrow_mut().modules[1]["version"] = json!("0.4.3");
    h.mock.fake.borrow_mut().delete = true;
    assert_eq!(h.check(), 0);
    assert!(h.out.text().contains("module dms: 0.4.3"));
    assert!(h.out.text().contains("delete: yes"));

    type Setup = fn(&H);
    let fails: Vec<(&str, Setup, i32)> = vec![
        (
            "target.source_not_readable",
            |h| {
                h.mock.fake.borrow_mut().unreadable.insert(SOURCE.into());
            },
            2,
        ),
        ("target.wrong_tenant", |h| h.mock.fake.borrow_mut().tenant = "another-tenant".into(), 2),
        ("target.module_missing", |h| h.mock.fake.borrow_mut().modules[1]["active"] = json!(false), 2),
        ("target.kernel_too_old", |h| h.mock.fake.borrow_mut().version = "0.10.9".into(), 2),
        (
            "auth.invalid_token",
            |h| {
                h.mock
                    .rule(Rule::new("GET", "/v1/uploads/upl_probe", vec![Action::Respond(err(401, "auth.invalid_token"))]))
            },
            3,
        ),
    ];
    for (code, change, exit) in fails {
        let h = H::new();
        change(&h);
        assert_eq!(h.check(), exit, "{code}");
        assert!(h.err.text().contains(code), "{code}: {}", h.err.text());
        assert!(!h.state_dir.exists());
    }
    // a source that is not a scan source
    let h = H::new();
    h.mock.add_doc(SOURCE, Some(ROOM), &sha(b"s"), false, false);
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.source_not_readable"));
}

// ---------------------------------------------------------------- 34

#[test]
fn case_34_only_ok() {
    let h = H::new();
    for i in 0..4 {
        h.file_with_text(&format!("f{i}.pdf"), &pdf(&format!("f{i}")), &format!("# T{i}\n"));
    }
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![
            Action::Respond(err(409, "dms.md_present")),
            Action::Respond(err(409, "lock.held")),
            Action::Respond(err(422, "dms.stage_mismatch")),
        ],
    ));
    // the rejected text counts for the exit code
    assert_eq!(h.apply(), 1);
    assert!(h.renders().len() >= 4);
    h.assert_render_ok_only();
}

// ---------------------------------------------------------------- 35

#[test]
fn case_35_probes() {
    let h = H::new();
    assert_eq!(h.check(), 0);
    let log = h.log();
    let me = log.iter().position(|l| l.is("GET", "/v1/me")).unwrap();
    let probe = log.iter().position(|l| l.path.contains("upl_probe")).unwrap();
    assert!(probe > me, "probes after GET /v1/me");
    // 401 on a probe: everything stops, not unsupported_kernel
    let h = H::new();
    h.mock.rule(Rule::new(
        "DELETE",
        "/v1/uploads/upl_probe",
        vec![Action::Respond(err(401, "auth.invalid_token"))],
    ));
    assert_eq!(h.check(), 3);
    assert!(!h.err.text().contains("upload.unsupported_kernel"));
    // 503 is repeated
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/uploads/upl_probe",
        vec![Action::Respond(Response {
            status: 503,
            headers: vec![],
            body: vec![],
        })],
    ));
    assert_eq!(h.check(), 0);
    assert_eq!(h.mock.count("GET", "/v1/uploads/upl_probe"), 2);
    // only 404 request.unknown_path, a bare 404 without an error body (kernel 0.12) and 405 mean
    // "absent"
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/uploads/upl_probe",
        vec![Action::Respond(Response {
            status: 404,
            headers: vec![],
            body: vec![],
        })],
    ));
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("upload.unsupported_kernel"));
    let h = H::new();
    h.mock
        .rule(Rule::new("GET", "/v1/uploads/upl_probe", vec![Action::Respond(err(404, "object.not_found"))]));
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("upload.unsupported_kernel"));
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/uploads/upl_probe",
        vec![Action::Respond(Response {
            status: 405,
            headers: vec![],
            body: vec![],
        })],
    ));
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("upload.unsupported_kernel"));
}

// ---------------------------------------------------------------- 36

#[test]
fn case_36_kernel_without_delete() {
    let mut h = H::new();
    h.single_limit = 10;
    h.part_size = 16;
    let a = pdf("a");
    let b: Vec<u8> = (0..40u8).collect();
    h.file("a.pdf", &a);
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(400, "dms.bad_params"))],
    ));
    h.mock
        .rule(Rule::new("POST", "/v1/uploads/", vec![Action::Respond(err(422, "upload.checksum_mismatch"))]).with_body("parts"));
    assert_eq!(h.apply(), 1);
    let deletes: Vec<_> = h.log().into_iter().filter(|l| l.method == "DELETE").collect();
    assert!(deletes.iter().all(|l| l.path == "/v1/uploads/upl_probe"), "only the probes");
    let orphans = h.state().orphans().unwrap();
    assert_eq!(orphans.len(), 2, "rejected single upload and multipart upload after checksum mismatch");
    for d in [&a, &b] {
        let e = h.entry(d);
        assert!(e.upload_id.is_none() && e.upload_key.is_none());
    }
    assert_eq!(h.latest("scan-apply")["results"]["orphan_uploads"], 2);

    // upload.too_many_open from the kernel: stop at once, no repeat
    let h = H::new();
    h.file("a.pdf", &pdf("a"));
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/uploads?single=1",
        vec![Action::Respond(err(429, "upload.too_many_open"))],
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.open_uploads"));
    assert_eq!(h.uploads_started().len(), 1);
    assert!(h.clock.sleeps.borrow().is_empty());

    // own limit
    let h = H::new();
    h.write_config(&h.config("  max_open_uploads: 2\n"));
    for i in 0..4 {
        h.file(&format!("f{i}.pdf"), &pdf(&format!("f{i}")));
    }
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        (0..4).map(|_| Action::Respond(err(400, "dms.bad_params"))).collect(),
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.open_uploads"));
    assert_eq!(h.uploads_started().len(), 2, "stopped before the next upload");
}

// ---------------------------------------------------------------- 37

#[test]
fn case_37_upload_vanishes() {
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(410, "upload.expired"))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let ups = h.uploads_started();
    assert_eq!(ups.len(), 2, "exactly one new upload");
    assert_ne!(ups[0].header("idempotency-key"), ups[1].header("idempotency-key"));
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));
    assert!(h.mock.count("GET", "/v1/types/dms:Document/objects") >= 2, "snapshot drawn again");
    let imports = h.imports();
    assert_ne!(imports[0].json()["upload"], imports[1].json()["upload"], "no discarded handle comes back");

    let h = H::new();
    let b = pdf("b");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(410, "upload.expired")), Action::Respond(err(404, "upload.not_found"))],
    ));
    assert_eq!(h.apply(), 1);
    assert_eq!(h.uploads_started().len(), 2);
    assert_eq!(h.entry(&b).import_result.as_deref(), Some("rejected"));
}

// ---------------------------------------------------------------- 38

#[test]
fn case_38_snapshot() {
    let h = H::new();
    for i in 0..1001u32 {
        h.mock.add_doc(
            &format!("00000000-0000-4000-a000-{i:012}"),
            Some(OTHER_ROOM),
            &sha(format!("other-{i}").as_bytes()),
            false,
            false,
        );
    }
    let a = pdf("a");
    let b = pdf("b");
    h.file("a.pdf", &a);
    h.file("b.pdf", &b);
    h.mock.add_doc("00000000-0000-4000-b000-000000000001", Some(ROOM), &sha(&a), false, false);
    h.mock.add_doc("00000000-0000-4000-b000-000000000002", Some(ROOM), &sha(&b), false, true);
    h.mock.fake.borrow_mut().ghosts.push("00000000-0000-4000-c000-000000000001".into());
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let lists: Vec<_> = h.log().into_iter().filter(|l| l.is("GET", "/v1/types/dms:Document/objects")).collect();
    assert_eq!(lists.len(), 3);
    assert!(!lists[0].path.contains("after="));
    assert!(lists[1].path.contains("after=") && lists[2].path.contains("after="));
    for l in h.log().iter().filter(|l| l.path == "/v1/objects/batch") {
        let body = l.json();
        assert!(body["ids"].as_array().unwrap().len() <= 200);
        assert!(body.get("references").is_none());
    }
    let r = h.latest("scan-simulate");
    let status = |d: &[u8]| r["entries"].as_array().unwrap().iter().find(|e| e["sha256"] == sha(d)).unwrap()["status"].clone();
    assert_eq!(status(&a), "duplicate_target");
    assert_eq!(status(&b), "new:duplicate_elsewhere", "archive parts are not in_source");
    assert!(r["errors"].as_array().unwrap().is_empty());

    // a document without room is an error of the run
    h.mock.add_doc("00000000-0000-4000-b000-000000000003", None, &sha(b"x"), false, false);
    h.advance(5);
    assert_eq!(h.simulate(), 1);
    let r = h.latest("scan-simulate");
    assert_eq!(r["errors"][0]["code"], "snapshot.no_room");
}

// ---------------------------------------------------------------- 39

#[test]
fn case_39_source_room() {
    let h = H::new();
    assert_eq!(h.check(), 0);
    assert!(h.out.text().contains(&format!("source_room: {ROOM}")));
    // target.source_room comes first
    let h = H::new();
    h.write_config(
        &h.config("")
            .replace(&format!("  source: {SOURCE}\n"), &format!("  source: {SOURCE}\n  source_room: {OTHER_ROOM}\n")),
    );
    assert_eq!(h.check(), 0, "{}", h.err.text());
    assert!(h.out.text().contains(&format!("source_room: {OTHER_ROOM}")));
    assert_eq!(h.mock.count("GET", &format!("/v1/objects/{SOURCE}/ends/room")), 0);
    // the end names another room
    let h = H::new();
    h.mock
        .fake
        .borrow_mut()
        .ends_room
        .insert(SOURCE.into(), json_response(200, json!([{"id": OTHER_ROOM}])));
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.source_room_unknown"));
    // no room at the source
    let h = H::new();
    h.mock
        .fake
        .borrow_mut()
        .objects
        .get_mut(SOURCE)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("room");
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.source_room_unknown"));
    // end not readable: the room counts
    let h = H::new();
    h.mock.fake.borrow_mut().ends_room.insert(SOURCE.into(), err(404, "rights.denied"));
    assert_eq!(h.check(), 0);
    assert!(h.out.text().contains(&format!("source_room: {ROOM}")));
}

// ---------------------------------------------------------------- 70

#[test]
fn case_70_checksum_mismatch() {
    let mut h = H::new();
    h.single_limit = 10;
    h.part_size = 16;
    let a = pdf("a");
    let b: Vec<u8> = (0..5u8).collect();
    h.file("a.pdf", &a);
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/uploads?single=1",
        vec![Action::Respond(err(422, "upload.checksum_mismatch"))],
    ));
    h.mock
        .rule(Rule::new("POST", "/v1/uploads/", vec![Action::Respond(err(422, "upload.checksum_mismatch"))]).with_body("parts"));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    for d in [&a, &b] {
        let e = h.entry(d);
        assert_eq!(e.import_result.as_deref(), Some("skipped:changed"));
        assert!(e.upload_id.is_none());
    }
    let r = h.latest("scan-apply");
    assert_eq!(r["results"]["skipped_changed"], 2);
    assert_eq!(r["results"]["rejected"], json!({}));
    assert!(h.imports().is_empty());
}

// ---------------------------------------------------------------- 71

#[test]
fn case_71_text_race() {
    let present = || Action::Respond(err(409, "dms.md_present"));
    let h = H::new();
    for i in 0..7 {
        h.file_with_text(&format!("f{i}.pdf"), &pdf(&format!("f{i}")), &format!("# T{i}\n"));
    }
    assert_eq!(h.simulate(), 0);
    h.mock
        .rule(Rule::new("POST", "/v1/modules/dms/ops/render", (0..5).map(|_| present()).collect()));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.text_race"));
    assert_eq!(h.renders().len(), 5);

    let h = H::new();
    for i in 0..9 {
        h.file_with_text(&format!("f{i}.pdf"), &pdf(&format!("g{i}")), &format!("# T{i}\n"));
    }
    assert_eq!(h.simulate(), 0);
    let mut seq: Vec<Action> = (0..4).map(|_| present()).collect();
    seq.push(Action::Forward);
    seq.extend((0..4).map(|_| present()));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", seq));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 9);
}

// ---------------------------------------------------------------- 72

#[test]
fn case_72_text_candidates() {
    let h = H::new();
    let a = pdf("a");
    let b = pdf("b");
    h.file_with_text("a.pdf", &a, "# A\n");
    h.file_with_text("b.pdf", &b, "# B\n");
    h.mock.add_doc("00000000-0000-4000-9000-0000000000a1", Some(ROOM), &sha(&a), true, false);
    h.mock.add_doc("00000000-0000-4000-9000-0000000000b1", Some(ROOM), &sha(&b), false, false);
    ok_flow(&h);
    let r = h.latest("scan-simulate");
    assert_eq!(r["text_candidates"], json!({"replace": 1, "missing": 1}));
    assert!(h.imports().is_empty() && h.renders().is_empty() && h.uploads_started().is_empty());
}

// ---------------------------------------------------------------- 73

#[test]
fn case_73_non_utf8_name() {
    use std::os::unix::ffi::OsStrExt;
    let h = H::new();
    let a = pdf("a");
    std::fs::write(h.src.join(std::ffi::OsStr::from_bytes(b"scan-\xff.pdf")), &a).unwrap();
    ok_flow(&h);
    assert_eq!(h.imports()[0].json()["filename"], "scan-\u{fffd}.pdf");
    assert_eq!(h.latest("scan-apply")["counts"]["name_lossy"], 1);
    assert_eq!(h.entry(&a).import_result.as_deref(), Some("created"));
}

// ---------------------------------------------------------------- 74

#[test]
fn case_74_error_codes() {
    let spec = [
        "config.invalid",
        "config.overlap",
        "config.token_mode",
        "config.token_missing",
        "config.map_ambiguous",
        "config.map_unused",
        "source.unreadable",
        "target.unreachable",
        "target.kernel_too_old",
        "target.wrong_tenant",
        "target.module_missing",
        "target.source_not_readable",
        "target.source_room_unknown",
        "target.mailbox_not_readable",
        "upload.unsupported_kernel",
        "upload.param_unknown",
        "state.locked",
        "state.mismatch",
        "apply.no_report",
        "apply.report_stale",
        "apply.report_errors",
        "apply.skips",
        "apply.drift",
        "apply.open_uploads",
        "apply.text_race",
        "apply.rejected_in_a_row",
        "apply.first_run_unbounded",
        "keys.invalid",
        "mail.mapping_not_approved",
        "mail.mapping_changed",
    ];
    for id in spec {
        assert!(CODES.iter().any(|c| c.id == id), "{id} missing in the table");
    }
    let guide = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/agent-guide.md")).unwrap();
    for c in CODES {
        assert!(guide.contains(&format!("`{}`", c.id)), "{} missing in docs/agent-guide.md", c.id);
        assert!(guide.contains(c.explanation), "explanation of {} differs in the guide", c.id);
        for t in [c.explanation, c.remedy] {
            assert!(!t.contains('{') && !t.contains('<') && !t.contains('%'), "placeholder in {}", c.id);
        }
    }
}

// ---------------------------------------------------------------- 75

#[test]
fn case_75_redirect_not_followed() {
    let h = H::new();
    let moved = Response {
        status: 302,
        headers: vec![("Location".into(), "http://elsewhere.example/v1/me".into())],
        body: vec![],
    };
    h.mock.rule(Rule::new("GET", "/v1/me", vec![Action::Respond(moved)]));
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("http.302"));
    assert_eq!(h.mock.count("GET", "/v1/me"), 1, "not followed, not repeated");
    assert!(!h.log().iter().any(|l| l.path.contains("elsewhere")));
    assert_eq!(classify(None, Some(302)), Class::Halt);
}

// ---------------------------------------------------------------- review follow-ups

fn busy() -> Action {
    Action::Respond(err(503, "tenant.busy"))
}

fn files_with_text(h: &H, n: usize, tag: &str) {
    for i in 0..n {
        h.file_with_text(&format!("{tag}{i}.pdf"), &pdf(&format!("{tag}{i}")), &format!("# T{i}\n"));
    }
}

#[test]
fn case_14_crash_during_multipart_upload() {
    // crash after the second of three parts: the next run resumes the same upload with part 3
    let mut h = H::new();
    h.single_limit = 10;
    h.part_size = 16;
    let a: Vec<u8> = (0..40u8).collect();
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("PUT", "/v1/uploads/", vec![Action::Forward, Action::ForwardThenPanic]));
    h.apply_crash();
    let e = h.entry(&a);
    assert_eq!(e.stage, "seen");
    let id = e.upload_id.clone().expect("handle recorded as soon as the upload was opened");
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(h.uploads_started().is_empty(), "no new upload");
    let puts: Vec<String> = h.log().iter().filter(|l| l.method == "PUT").map(|l| l.path.clone()).collect();
    assert_eq!(puts, vec![format!("/v1/uploads/{id}/parts/3")]);
    assert_eq!(h.entry(&a).stage, "text");
    assert_eq!(h.mock.created_docs().len(), 1);

    // crash after the kernel opened the upload but before the handle came back: the same key
    // gets the same handle
    let mut h = H::new();
    h.single_limit = 10;
    h.part_size = 16;
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/uploads", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    let key = h.entry(&a).upload_key.clone().unwrap();
    assert!(h.entry(&a).upload_id.is_none());
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let ups = h.uploads_started();
    assert_eq!(ups.len(), 2);
    assert!(ups.iter().all(|u| u.header("idempotency-key") == Some(key.as_str())));
    assert_eq!(h.mock.fake.borrow().uploads.len(), 1);
}

#[test]
fn case_26_retry_with_the_same_key() {
    let mut h = H::new();
    h.single_limit = 64;
    h.part_size = 64;
    let a = pdf("a");
    let b: Vec<u8> = (0..100u8).collect();
    h.file_with_text("a.pdf", &a, "# A\n");
    h.file("b.pdf", &b);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/uploads?single=1", vec![busy()]));
    h.mock.rule(Rule::new("PUT", "/v1/uploads/", vec![busy()]));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![busy()]));
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/render", vec![busy()]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let log = h.log();
    let keys = |pred: &dyn Fn(&&i3cm_import::transport::mock::Logged) -> bool| -> Vec<String> {
        log.iter().filter(pred).map(|l| l.header("idempotency-key").unwrap_or("").to_string()).collect()
    };
    for (what, k) in [
        ("single upload", keys(&|l| l.is("POST", "/v1/uploads?single=1"))),
        ("import", keys(&|l| l.is("POST", "/v1/modules/dms/ops/import")).into_iter().take(2).collect()),
        ("render", keys(&|l| l.is("POST", "/v1/modules/dms/ops/render"))),
    ] {
        assert_eq!(k.len(), 2, "{what}: repeated once");
        assert!(!k[0].is_empty() && k[0] == k[1], "{what}: same key");
    }
    let part1: Vec<&str> = log.iter().filter(|l| l.method == "PUT").map(|l| l.path.as_str()).take(2).collect();
    assert_eq!(part1.len(), 2);
    assert_eq!(part1[0], part1[1], "the same part again");
    assert_eq!(h.mock.created_docs().len(), 2);
}

#[test]
fn case_35_405_writes_nothing() {
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/uploads/upl_probe",
        vec![Action::Respond(Response {
            status: 405,
            headers: vec![],
            body: vec![],
        })],
    ));
    assert_eq!(h.check(), 3);
    for l in h.log() {
        assert!(
            l.method == "GET" || l.path.contains("upl_probe") || l.path == "/v1/upload-tokens",
            "only probes may write: {} {}",
            l.method,
            l.path
        );
    }
}

#[test]
fn case_70_many_changed_files_are_no_rejections() {
    let h = H::new();
    for i in 0..12 {
        h.file(&format!("f{i}.pdf"), &pdf(&format!("f{i}")));
    }
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/uploads?single=1",
        (0..12).map(|_| Action::Respond(err(422, "upload.checksum_mismatch"))).collect(),
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert!(!h.err.text().contains("apply.rejected_in_a_row"));
    let r = h.latest("scan-apply");
    assert_eq!(r["results"]["skipped_changed"], 12);
    // the second run with the same report: the changed entries are not counted twice for drift
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.mock.created_docs().len(), 12);
}

/// A minimal HTTP server on the loopback interface: answers each connection with `answer` and
/// records the request lines.
fn loopback(answers: Vec<Vec<u8>>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for a in answers {
            let Ok((mut c, _)) = l.accept() else { return };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            s2.lock().unwrap().push(line.trim().to_string());
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                    break;
                }
            }
            c.write_all(&a).unwrap();
        }
    });
    (base, seen)
}

#[test]
fn case_75_http_does_not_follow_redirects() {
    use i3cm_import::transport::Transport;
    use i3cm_import::transport::http::Http;
    let (base, seen) = loopback(vec![
        b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec(),
    ]);
    let http = Http::new(&base, None).unwrap();
    let req = Request {
        method: "GET",
        path: "/v1/me".into(),
        headers: vec![("Authorization".into(), "Bearer x".into())],
        body: vec![],
    };
    let r = http.send(&req).expect("an answer");
    assert_eq!(r.status, 302);
    assert_eq!(r.header("location"), Some("/elsewhere"));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(*seen.lock().unwrap(), vec!["GET /v1/me HTTP/1.1".to_string()], "not followed");
}

#[test]
fn case_75_http_cut_off_answer_is_no_answer() {
    use i3cm_import::transport::Transport;
    use i3cm_import::transport::http::Http;
    let (base, _) = loopback(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"id\":".to_vec()]);
    let req = Request {
        method: "GET",
        path: "/v1/version".into(),
        headers: vec![],
        body: vec![],
    };
    assert!(Http::new(&base, None).unwrap().send(&req).is_err());
}

#[test]
fn text_rejections_in_a_row_stop_the_run() {
    let h = H::new();
    files_with_text(&h, 12, "r");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        (0..12).map(|_| Action::Respond(err(422, "dms.stage_mismatch"))).collect(),
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("apply.rejected_in_a_row"));
    assert_eq!(h.renders().len(), 10);

    let h = H::new();
    files_with_text(&h, 5, "d");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        (0..5).map(|_| Action::Respond(err(403, "rights.denied"))).collect(),
    ));
    // 403 rights.denied on a single object is a rejection, three in a row stop
    let code = h.apply();
    assert_eq!(code, 3, "{}", h.err.text());
    assert!(h.renders().len() <= 3);
}

#[test]
fn rejected_text_is_retried_only_on_request() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        vec![Action::Respond(err(422, "dms.stage_mismatch"))],
    ));
    assert_eq!(h.apply(), 1);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("skipped:dms.stage_mismatch"));
    assert_eq!(h.latest("scan-apply")["results"]["text"]["rejected"], 1);
    h.mock.clear_log();
    assert_eq!(h.apply(), 0);
    assert!(h.renders().is_empty());
    assert_eq!(
        h.apply_with(ApplyOpts {
            retry_rejected: true,
            ..Default::default()
        }),
        0
    );
    assert_eq!(h.renders().len(), 1);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("ok"));
}

fn replayed_import(f: &mut Fake, req: &Request) -> Option<Response> {
    let mut r = f.handle(req);
    r.headers.push(("Idempotent-Replay".into(), "true".into()));
    Some(r)
}

#[test]
fn text_race_counts_only_fresh_documents() {
    let h = H::new();
    files_with_text(&h, 6, "p");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        (0..6).map(|_| Action::Hook(replayed_import)).collect(),
    ));
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/render",
        (0..6).map(|_| Action::Respond(err(409, "dms.md_present"))).collect(),
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.latest("scan-apply")["results"]["text"]["present"], 6);
}

#[test]
fn malformed_answers_are_errors() {
    // a list answer of another form: report error, apply refuses
    let h = H::new();
    h.file("a.pdf", &pdf("a"));
    h.mock.rule(Rule::new(
        "GET",
        "/v1/types/dms:Document/objects",
        vec![Action::Respond(json_response(200, json!({"items": []})))],
    ));
    assert_eq!(h.simulate(), 1);
    let r = h.latest("scan-simulate");
    assert_eq!(r["errors"][0]["code"], "snapshot.malformed");
    assert_eq!(h.apply(), 2);
    assert!(h.err.text().contains("apply.report_errors"));

    // ids out of order: paging cannot be trusted
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/types/dms:Document/objects",
        vec![Action::Respond(json_response(200, json!([{"id": "b"}, {"id": "a"}])))],
    ));
    assert_eq!(h.simulate(), 1);
    assert_eq!(h.latest("scan-simulate")["errors"][0]["context"], "paging");

    // a batch answer without `missing`
    let h = H::new();
    h.mock.add_doc("00000000-0000-4000-9000-00000000d001", Some(ROOM), &sha(b"x"), false, false);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/objects/batch",
        vec![Action::Respond(json_response(200, json!({"objects": []})))],
    ));
    assert_eq!(h.simulate(), 1);
    assert_eq!(h.latest("scan-simulate")["errors"][0]["code"], "snapshot.malformed");

    // a version answer that is not JSON; a module listing with operations of another form
    let h = H::new();
    h.mock.rule(Rule::new(
        "GET",
        "/v1/version",
        vec![Action::Respond(Response {
            status: 200,
            headers: vec![],
            body: b"<html>".to_vec(),
        })],
    ));
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("response.malformed"));
    let h = H::new();
    h.mock.fake.borrow_mut().modules = json!([{"name": "dms", "active": true, "operations": "import"}]);
    assert_eq!(h.check(), 3);
    assert!(h.err.text().contains("response.malformed"));
    // without operations (a module that failed to load) it offers none
    let h = H::new();
    h.mock.fake.borrow_mut().modules = json!([{"name": "dms", "active": true}]);
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("target.module_missing"));

    // an upload answer without id: the run stops, nothing is imported
    let h = H::new();
    h.file("a.pdf", &pdf("a"));
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/uploads?single=1",
        vec![Action::Respond(json_response(200, json!({"state": "complete"})))],
    ));
    assert_eq!(h.apply(), 3);
    assert!(h.err.text().contains("response.malformed"));
    assert!(h.imports().is_empty());
}

#[test]
fn documents_without_hash() {
    use i3cm_import::transport::mock::object_view;
    let h = H::new();
    let doc = |id: &str, room: &str| object_view(id, room, "dms:Document", "doc", json!({"title": "x"}), Value::Null, json!([]));
    let other_room = "00000000-0000-4000-9000-0000000000ee";
    h.mock.fake.borrow_mut().objects.insert(
        "00000000-0000-4000-9000-00000000e001".into(),
        doc("00000000-0000-4000-9000-00000000e001", other_room),
    );
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("scan-simulate")["counts"]["target_unhashed"], 1);
    h.mock
        .fake
        .borrow_mut()
        .objects
        .insert("00000000-0000-4000-9000-00000000e002".into(), doc("00000000-0000-4000-9000-00000000e002", ROOM));
    assert_eq!(h.simulate(), 1);
    assert_eq!(h.latest("scan-simulate")["errors"][0]["code"], "snapshot.no_hash");
}

#[test]
fn duplicate_without_existing_draws_the_snapshot_once() {
    let h = H::new();
    h.file("a.pdf", &pdf("a"));
    h.file("b.pdf", &pdf("b"));
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(409, "dms.duplicate")), Action::Respond(err(409, "dms.duplicate"))],
    ));
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.mock.count("GET", "/v1/types/dms:Document/objects"), 2, "the scan and one more");
}

#[test]
fn integrity_not_unique_is_an_outcome() {
    let h = H::new();
    let a = pdf("a");
    h.file_with_text("a.pdf", &a, "# A\n");
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new(
        "POST",
        "/v1/modules/dms/ops/import",
        vec![Action::Respond(err(409, "integrity.not_unique"))],
    ));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert_eq!(e.stage, "text");
    assert!(e.object_id.is_none() && e.upload_id.is_none());
    assert_eq!(e.text_result.as_deref(), Some("skipped:no_id"));
    assert_eq!(h.latest("scan-apply")["results"]["rejected"], json!({}));
}

#[test]
fn fake_reports_duplicates_of_documents_placed_in_the_room() {
    // a document placed in the room of the source after the snapshot (not imported by the tool)
    fn place(f: &mut Fake, req: &Request) -> Option<Response> {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let hash = f.uploads[body["upload"].as_str().unwrap()].sha256.clone().unwrap();
        let room = f.objects[&f.source_id]["room"].as_str().unwrap().to_string();
        let id = "00000000-0000-4000-9000-00000000f001";
        let v = i3cm_import::transport::mock::object_view(
            id,
            &room,
            "dms:Document",
            "doc",
            json!({"contentHash": format!("sha256:{hash}")}),
            Value::Null,
            json!([]),
        );
        f.objects.insert(id.into(), v);
        None
    }
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Hook(place)]));
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&a);
    assert_eq!(e.import_result.as_deref(), Some("existing"));
    assert_eq!(e.object_id.as_deref(), Some("00000000-0000-4000-9000-00000000f001"));
    assert!(h.mock.created_docs().is_empty());
}

#[test]
fn import_repeats_send_the_first_file_name() {
    let h = H::new();
    let a = pdf("a");
    let p = h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("POST", "/v1/modules/dms/ops/import", vec![Action::Panic]));
    h.apply_crash();
    std::fs::rename(&p, h.src.join("renamed.pdf")).unwrap();
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.imports()[0].json()["filename"], "a.pdf");
    assert_eq!(h.entry(&a).filename.as_deref(), Some("a.pdf"));
}

#[test]
fn stale_open_upload_is_discarded_at_the_start() {
    let mut h = H::new();
    h.single_limit = 10;
    h.part_size = 16;
    let a: Vec<u8> = (0..40u8).collect();
    h.file("a.pdf", &a);
    assert_eq!(h.simulate(), 0);
    h.mock.rule(Rule::new("PUT", "/v1/uploads/", vec![Action::ForwardThenPanic]));
    h.apply_crash();
    let id = h.entry(&a).upload_id.clone().unwrap();
    h.mock.fake.borrow_mut().uploads.get_mut(&id).unwrap().state = "expired".into();
    h.mock.clear_log();
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let log = h.log();
    let checked = log.iter().position(|l| l.is("GET", &format!("/v1/uploads/{id}"))).unwrap();
    let opened = log.iter().position(|l| l.method == "POST" && l.path == "/v1/uploads").unwrap();
    assert!(checked < opened, "checked before the entries are worked on");
    assert_ne!(h.entry(&a).upload_id.as_deref(), Some(id.as_str()));
    assert!(h.state().orphans().unwrap().is_empty(), "an expired upload is no orphan");
}

#[test]
fn exclude_dirs_with_slashes_at_the_ends_are_invalid() {
    let h = H::new();
    h.write_config(&h.config("").replace(r#"exclude_dirs: ["_overviews"]"#, r#"exclude_dirs: ["_overviews/"]"#));
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("config.invalid"));
    h.write_config(&h.config("").replace(r#"exclude_dirs: ["_overviews"]"#, r#"exclude_dirs: ["a/b"]"#));
    assert_eq!(h.check(), 0, "{}", h.err.text());
}

#[test]
fn output_directories_are_closed_to_others() {
    let h = H::new();
    for d in [&h.state_dir, &h.report_dir] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(h.simulate(), 0);
    for d in [&h.state_dir, &h.report_dir] {
        assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700);
    }
}

#[test]
fn text_index_reports_unindexed_and_unreadable() {
    let h = H::new();
    let a = pdf("a");
    h.file("a.pdf", &a);
    // a pair whose JSON is not readable
    std::fs::write(h.texts.join("bad.md"), "# x\n").unwrap();
    std::fs::write(h.texts.join("bad.json"), "{").unwrap();
    // a sidecar whose .md cannot be read
    h.text("t-a", b"# A\n", &H::sidecar(&a));
    std::fs::set_permissions(h.texts.join("t-a.md"), std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(h.simulate(), 0);
    let r = h.latest("scan-simulate");
    assert_eq!(r["texts"]["unindexed"], 1);
    assert_eq!(r["texts"]["unusable"]["too_large"], 0);
    // (an account that reads everything cannot test this)
    if unsafe { libc::geteuid() } != 0 {
        assert_eq!(r["texts"]["unusable"]["unreadable"], 1);
    }
}

// ---------------------------------------------------------------- hash cache

#[test]
fn hash_cache_scan() {
    let h = H::new();
    let a = h.file("a.pdf", &pdf("a"));
    h.file("b.pdf", &pdf("b"));
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    assert_eq!(h.latest("scan-simulate")["hashing"], json!({"read": 2, "cached": 0}));
    // the apply after the simulate reads no file again for hashing
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.latest("scan-apply")["hashing"], json!({"read": 0, "cached": 2}));
    // a file changed in place is read again
    h.advance(60);
    std::fs::write(&a, pdf("a-changed")).unwrap();
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("scan-simulate")["hashing"], json!({"read": 1, "cached": 1}));
    assert_eq!(h.latest("scan-simulate")["counts"]["new"], 1);
}

// ---------------------------------------------------------------- sidecar suffix, late texts

#[test]
fn docling_sidecars_pair_with_markdown() {
    let h = H::new();
    let a = pdf("a");
    h.file("Scan 001.pdf", &a);
    std::fs::write(h.texts.join("Scan 001.md"), b"# Scan\n\nText.\n").unwrap();
    std::fs::write(h.texts.join("Scan 001.docling.json"), serde_json::to_vec(&H::sidecar(&a)).unwrap()).unwrap();
    // with the default suffix the pair is not found, but counted
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let t = &h.latest("scan-simulate")["texts"];
    assert_eq!(t["no_markdown"], 1, "{t}");
    assert_eq!(t["unusable"]["no_markdown"], 1);
    // with the suffix the text is usable
    h.write_config(
        &h.config("")
            .replace("      schema_version: 3\n", "      schema_version: 3\n      sidecar_suffix: .docling.json\n"),
    );
    h.advance(1);
    assert_eq!(h.simulate(), 0, "{}", h.err.text());
    let t = &h.latest("scan-simulate")["texts"];
    assert_eq!(t["no_markdown"], 0, "{t}");
    assert_eq!(t["usable"][0]["count"], 1);
    // an invalid suffix
    h.write_config(
        &h.config("")
            .replace("      schema_version: 3\n", "      schema_version: 3\n      sidecar_suffix: docling\n"),
    );
    assert_eq!(h.check(), 2);
    assert!(h.err.text().contains("texts.sources[0].sidecar_suffix"));
}

#[test]
fn late_texts_for_documents_imported_without_one() {
    let h = H::new();
    let a = pdf("a");
    h.file("Scan 001.pdf", &a);
    std::fs::write(h.texts.join("Scan 001.md"), b"# Scan\n\nText.\n").unwrap();
    std::fs::write(h.texts.join("Scan 001.docling.json"), serde_json::to_vec(&H::sidecar(&a)).unwrap()).unwrap();
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    let e = h.entry(&a);
    assert_eq!(e.text_result.as_deref(), Some("none:no_markdown"));
    assert!(h.renders().is_empty());
    // the text source is fixed: the next run attaches the text to the document imported earlier
    h.write_config(
        &h.config("")
            .replace("      schema_version: 3\n", "      schema_version: 3\n      sidecar_suffix: .docling.json\n"),
    );
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    let r = h.latest("scan-simulate");
    assert_eq!(r["texts"]["late"], 1);
    assert_eq!(r["counts"]["known"], 1);
    assert_eq!(h.apply(), 0, "{}", h.err.text());
    assert_eq!(h.renders().len(), 1);
    assert_eq!(h.latest("scan-apply")["results"]["text"]["late"], 1);
    assert_eq!(h.entry(&a).text_result.as_deref(), Some("ok"));
    // and never again
    h.advance(60);
    assert_eq!(h.simulate(), 0);
    assert_eq!(h.latest("scan-simulate")["texts"]["late"], 0);
    assert_eq!(h.apply(), 0);
    assert_eq!(h.renders().len(), 1);
}
