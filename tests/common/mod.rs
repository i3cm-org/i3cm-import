//! Test harness: a synthetic source tree in a temporary directory, the fake kernel, a mock clock.
#![allow(dead_code)]

pub mod mail;

use std::cell::RefCell;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use chrono::TimeZone;
use i3cm_import::log::{Log, MockClock};
use i3cm_import::scan::{ApplyOpts, Command, Env, run};
use i3cm_import::state::{Entry, Owner, State};
use i3cm_import::transport::Transport;
use i3cm_import::transport::mock::{Logged, Mock, error_response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const TENANT: &str = "example-tenant";
pub const SOURCE: &str = "00000000-0000-4000-8000-000000000001";
pub const ROOM: &str = "00000000-0000-4000-8000-000000000002";
pub const OTHER_ROOM: &str = "00000000-0000-4000-8000-000000000003";
pub const SERVER: &str = "http://core.example:8090";
pub const SALT: &[u8] = b"fixed-test-salt!";
pub const TOKEN: &str = "secret-token-value-7f3a";

#[derive(Clone, Default)]
pub struct Buf(pub Rc<RefCell<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buf {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

pub fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Bytes of a synthetic "PDF".
pub fn pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.4 synthetic test file {tag}\n").into_bytes()
}

pub struct H {
    pub tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub src: PathBuf,
    pub texts: PathBuf,
    pub texts2: PathBuf,
    pub state_dir: PathBuf,
    pub report_dir: PathBuf,
    pub cfg: PathBuf,
    pub token: PathBuf,
    pub mock: Rc<Mock>,
    pub clock: Rc<MockClock>,
    pub out: Buf,
    pub err: Buf,
    pub single_limit: u64,
    pub part_size: u64,
}

impl Default for H {
    fn default() -> Self {
        Self::new()
    }
}

impl H {
    pub fn new() -> H {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let src = root.join("src");
        let texts = root.join("texts");
        let texts2 = root.join("texts2");
        for d in [&src, &texts, &texts2] {
            std::fs::create_dir_all(d).unwrap();
        }
        let token = root.join("token");
        std::fs::write(&token, format!("{TOKEN}\n")).unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        let h = H {
            state_dir: root.join("out/state"),
            report_dir: root.join("out/reports"),
            cfg: root.join("import.yaml"),
            tmp,
            root,
            src,
            texts,
            texts2,
            token,
            mock: Rc::new(Mock::new(TENANT, SOURCE, ROOM)),
            clock: Rc::new(MockClock::new(chrono::Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap())),
            out: Buf::default(),
            err: Buf::default(),
            single_limit: 64 * 1024 * 1024,
            part_size: 8 * 1024 * 1024,
        };
        h.write_config(&h.config(""));
        h
    }

    /// The default configuration; `extra` is appended under `limits:` (indented lines) or replaces
    /// nothing when empty.
    pub fn config(&self, limits_extra: &str) -> String {
        format!(
            r#"version: 1
kind: scan
target:
  server: {SERVER}
  tenant: {TENANT}
  token_file: {token}
  source: {SOURCE}
source:
  dirs: [{src}]
  extensions: {{ pdf: application/pdf }}
  exclude_dirs: ["_overviews"]
texts:
  max_bytes: 4096
  sources:
    - dir: {texts}
      form: sidecar_json
      stage: docling
      tool: docling-serve
      schema_version: 3
      fields:
        schema: /schema_version
        sha256: /source_sha256
        bytes: /source_bytes
        tool_version: /service_version
        backend: /options/pdf_backend
        data_image: /contains_data_image
        text_loss: /suspected_text_loss
state_dir: {state}
report_dir: {reports}
limits:
  report_max_age_h: 12
  drift_percent: 5
{limits_extra}"#,
            token = self.token.display(),
            src = self.src.display(),
            texts = self.texts.display(),
            state = self.state_dir.display(),
            reports = self.report_dir.display(),
        )
    }

    pub fn write_config(&self, yaml: &str) {
        std::fs::write(&self.cfg, yaml).unwrap();
    }

    pub fn file(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.src.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    /// The sidecar JSON of a text for a file.
    pub fn sidecar(data: &[u8]) -> Value {
        json!({
            "schema_version": 3, "source_sha256": sha(data), "source_bytes": data.len(),
            "service_version": "docling-serve 1.2.3", "options": {"pdf_backend": "dlparse_v4"},
            "contains_data_image": false, "suspected_text_loss": false,
        })
    }

    pub fn text_in(dir: &Path, stem: &str, md: &[u8], json: &Value) {
        std::fs::write(dir.join(format!("{stem}.md")), md).unwrap();
        std::fs::write(dir.join(format!("{stem}.json")), serde_json::to_vec(json).unwrap()).unwrap();
    }

    pub fn text(&self, stem: &str, md: &[u8], json: &Value) {
        Self::text_in(&self.texts, stem, md, json);
    }

    /// A file with a usable text.
    pub fn file_with_text(&self, rel: &str, data: &[u8], md: &str) {
        self.file(rel, data);
        self.text(&format!("t-{}", sha(data)), md.as_bytes(), &Self::sidecar(data));
    }

    pub fn env(&self) -> Env {
        let m = self.mock.clone();
        Env {
            clock: self.clock.clone(),
            log: Log::new(Box::new(self.out.clone()), Box::new(self.err.clone())),
            connect: Box::new(move |_, _| Ok(m.clone() as Rc<dyn Transport>)),
            home: self.root.clone(),
            salt: Some(SALT.to_vec()),
            single_limit: self.single_limit,
            part_size: self.part_size,
            rehash: false,
        }
    }

    pub fn run(&self, cmd: Command) -> i32 {
        run(&self.env(), &cmd, &self.cfg)
    }
    pub fn check(&self) -> i32 {
        self.run(Command::Check)
    }
    pub fn simulate(&self) -> i32 {
        self.run(Command::Simulate)
    }
    pub fn apply(&self) -> i32 {
        self.run(Command::Apply(ApplyOpts::default()))
    }
    pub fn apply_with(&self, o: ApplyOpts) -> i32 {
        self.run(Command::Apply(o))
    }
    /// Runs and expects the simulated crash (a panic from the mock).
    pub fn apply_crash(&self) {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.apply()));
        assert!(r.is_err(), "expected the simulated crash");
    }

    pub fn advance(&self, secs: u64) {
        self.clock.advance(std::time::Duration::from_secs(secs));
    }

    pub fn state(&self) -> State {
        let target = format!("{SERVER}#{SOURCE}");
        State::open(
            &self.state_dir,
            &Owner {
                kind: "scan",
                tenant: TENANT,
                target: &target,
                tool_version: "0.1.0",
            },
            None,
        )
        .unwrap()
    }

    pub fn entry(&self, data: &[u8]) -> Entry {
        self.state().get(&sha(data)).unwrap().expect("entry")
    }

    pub fn latest(&self, prefix: &str) -> Value {
        i3cm_import::report::latest(&self.report_dir, prefix).expect("report")
    }

    pub fn log(&self) -> Vec<Logged> {
        self.mock.requests()
    }

    pub fn renders(&self) -> Vec<Value> {
        self.log()
            .iter()
            .filter(|l| l.is("POST", "/v1/modules/dms/ops/render"))
            .map(|l| l.json())
            .collect()
    }

    pub fn imports(&self) -> Vec<Logged> {
        self.log().into_iter().filter(|l| l.is("POST", "/v1/modules/dms/ops/import")).collect()
    }

    pub fn uploads_started(&self) -> Vec<Logged> {
        self.log()
            .into_iter()
            .filter(|l| l.method == "POST" && (l.path == "/v1/uploads" || l.path.starts_with("/v1/uploads?")))
            .collect()
    }

    /// No request writes anything: only GET, the probes and batch reads.
    pub fn no_writes(&self) -> bool {
        self.log().iter().all(|l| {
            l.method == "GET" || l.path == "/v1/objects/batch" || l.path == "/v1/upload-tokens" || (l.method == "DELETE" && l.path == "/v1/uploads/upl_probe")
        })
    }

    pub fn assert_render_ok_only(&self) {
        for r in self.renders() {
            assert_eq!(r["outcome"], "ok", "dms:render with another outcome");
        }
    }
}

/// An error answer of the fake kernel.
pub fn err(status: u16, id: &str) -> i3cm_import::transport::Response {
    error_response(status, id, json!({}))
}

/// A list of (relative name, size, mtime, content hash) of a tree, for before/after comparisons.
pub fn tree_sum(root: &Path) -> Vec<(String, u64, i64, String, u32)> {
    use std::os::unix::fs::MetadataExt;
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let m = std::fs::symlink_metadata(&p).unwrap();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            let h = if m.is_file() {
                sha(&std::fs::read(&p).unwrap_or_default())
            } else {
                String::new()
            };
            out.push((rel, m.len(), m.mtime(), h, m.mode()));
            if m.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}
