//! The kernel API over a [`Transport`]: reading, module operations, error classes, retries and
//! idempotency keys. Upload calls are not here but in [`crate::upload`].

use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::hex;
use crate::log::{Clock, Event, Log};
use crate::transport::{Request, Response, Transport};

/// An error answer of the kernel, or no answer (`status` is `None`).
///
/// The kernel's texts (`description`, `hint`) and `params` are kept for the state only; the debug
/// form shows the `error_id` and the status, nothing else.
#[derive(Clone)]
pub struct ApiError {
    pub error_id: Option<String>,
    pub status: Option<u16>,
    params: Value,
    detail: String,
    pub retry_after: Option<u64>,
}

impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ApiError({}, {:?})", self.error_id.as_deref().unwrap_or("-"), self.status)
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl ApiError {
    pub fn network() -> Self {
        ApiError {
            error_id: None,
            status: None,
            params: Value::Null,
            detail: String::new(),
            retry_after: None,
        }
    }

    /// A local failure recorded like a kernel error (e.g. `source.unreadable`).
    pub fn local(code: &str) -> Self {
        ApiError {
            error_id: Some(code.to_string()),
            status: None,
            params: Value::Null,
            detail: String::new(),
            retry_after: None,
        }
    }

    /// A successful answer of an unexpected form (not JSON, missing fields, cut off).
    pub fn malformed() -> Self {
        Self::local("response.malformed")
    }

    pub fn from_response(r: &Response) -> Self {
        let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        let error_id = v.get("error_id").and_then(Value::as_str).map(str::to_string);
        let retry_after = r.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
        ApiError {
            error_id,
            status: Some(r.status),
            params: v.get("params").cloned().unwrap_or(Value::Null),
            detail: String::from_utf8_lossy(&r.body).chars().take(4000).collect(),
            retry_after,
        }
    }

    /// The full answer of the kernel; written to the state only.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// A string parameter of the error (e.g. `existing`, `missing`).
    pub fn param(&self, name: &str) -> Option<String> {
        match self.params.get(name)? {
            Value::String(s) => Some(s.clone()),
            Value::Array(a) => Some(
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string).or_else(|| x.as_u64().map(|n| n.to_string())))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    pub fn class(&self) -> Class {
        classify(self.error_id.as_deref(), self.status)
    }

    pub fn is(&self, id: &str) -> bool {
        self.error_id.as_deref() == Some(id)
    }

    /// Whether the account lacks a right. From kernel 0.13 on a refusal at a room the account cannot
    /// read is `room.unknown`, before `rights.denied`.
    pub fn denied(&self) -> bool {
        self.is("rights.denied") || self.is("room.unknown")
    }

    /// Whether the request may have been carried out although this answer says nothing about it: no
    /// answer, 408, a 5xx or `module.timeout`. The codes for a busy or closed module refuse before anything is done.
    pub fn may_have_run(&self) -> bool {
        match self.error_id.as_deref() {
            Some(
                "order.retry"
                | "tenant.busy"
                | "tenant.syncing"
                | "upload.too_many"
                | "tenant.upgrade_pending"
                | "module.upgrade_pending"
                | "module.inactive"
                | "dms.source_closing"
                | "dms.channel_paused",
            ) => false,
            Some("module.timeout") => true,
            _ => self.status.is_none_or(|s| s == 408 || s >= 500),
        }
    }

    /// Code for log and report: the `error_id`, else `http.<status>`, else `network`.
    pub fn code(&self) -> String {
        match (&self.error_id, self.status) {
            (Some(id), _) => id.clone(),
            (None, Some(s)) => format!("http.{s}"),
            (None, None) => "network".to_string(),
        }
    }
}

/// Error classes (the `error_id` is read first, then the status).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// `dms.duplicate`, `mail.duplicate`, `integrity.not_unique`, `dms.md_present`: book and go on.
    Outcome,
    /// `upload.checksum_mismatch`: the file changed.
    Changed,
    /// `idempotency.in_progress`, `upload.completing`: repeat with the same key.
    InProgress,
    /// `idempotency.conflict`: the entry stays open.
    KeyConflict,
    /// The upload is gone (`upload.expired`, `upload.not_found`, `upload.consumed`, `ticket.invalid`,
    /// `upload.session_not_found`).
    UploadGone,
    /// `upload.incomplete`: send the missing parts.
    UploadIncomplete,
    /// A broken upload: discard, upload once more.
    UploadBad,
    /// `lock.held`, `version.changed`.
    WaitDoc,
    /// Network, 5xx, 408, 429 and the busy codes: repeat with growing pauses.
    Transient,
    /// `upload.too_many_open` (at once), `upload.staging_full`, `ticket.too_many` (after one
    /// repeat): stop with `apply.open_uploads`.
    OpenLimit,
    /// The entry is rejected; go on.
    Rejected,
    /// Everything stops (also `tenant.upgrade_pending`, `module.upgrade_pending`,
    /// `dms.source_closing`, `mail.cannot_freeze`).
    Halt,
}

/// The classification table.
pub fn classify(error_id: Option<&str>, status: Option<u16>) -> Class {
    use Class::*;
    if let Some(id) = error_id {
        match id {
            "dms.duplicate" | "mail.duplicate" | "integrity.not_unique" | "dms.md_present" => return Outcome,
            "upload.checksum_mismatch" => return Changed,
            "idempotency.in_progress" | "upload.completing" => return InProgress,
            "idempotency.conflict" => return KeyConflict,
            "upload.expired" | "upload.not_found" | "upload.consumed" | "ticket.invalid" | "upload.session_not_found" => return UploadGone,
            "upload.incomplete" => return UploadIncomplete,
            "upload.bad_part" | "upload.part_conflict" | "upload.bad_checksum" | "upload.part_too_large" => return UploadBad,
            "lock.held" | "version.changed" => return WaitDoc,
            "order.retry" | "tenant.busy" | "tenant.syncing" | "upload.too_many" => return Transient,
            "upload.too_many_open" | "upload.staging_full" | "ticket.too_many" => return OpenLimit,
            "upload.bad_token"
            | "upload.wrong_tenant"
            | "module.inactive"
            | "module.unknown_operation"
            | "module.upgrade_pending"
            | "tenant.upgrade_pending"
            | "dms.source_closing"
            | "mail.cannot_freeze"
            | "dms.bad_source"
            | "dms.bad_channel"
            | "dms.channel_retired"
            | "dms.channel_paused"
            | "mail.not_a_mailbox"
            | "upload.unsupported_kernel"
            | "upload.param_unknown"
            | "upload.bad_address" => return Halt,
            "rights.denied"
            | "room.unknown"
            | "dms.bad_params"
            | "mail.bad_params"
            | "dms.stage_mismatch"
            | "dms.md_inline_image"
            | "dms.render_ok_without_texts"
            | "dms.no_content"
            | "dms.content_changed"
            | "mail.content_changed"
            | "mail.not_a_pdf"
            | "dms.too_many_duplicates"
            | "mail.too_large"
            | "mail.too_many_parts"
            | "mail.unparsable"
            | "mail.no_date"
            | "upload.too_large"
            | "module.content_too_large"
            | "module.timeout" => return Rejected,
            _ if id.starts_with("auth.") => return Halt,
            _ => {}
        }
    }
    match status {
        None => Transient,
        Some(401 | 403) => Halt,
        Some(408 | 429) => Transient,
        Some(s) if s >= 500 => Transient,
        Some(s) if (400..500).contains(&s) => Rejected,
        Some(_) => Halt,
    }
}

/// Pauses for transient errors (seconds).
pub const TRANSIENT_PAUSES: [u64; 5] = [2, 4, 8, 16, 32];
/// Pause before the one repeat after `upload.staging_full` or `ticket.too_many` (seconds).
pub const STAGING_PAUSE: u64 = 30;
/// Pauses for "still in progress" (seconds).
pub const IN_PROGRESS_PAUSES: [u64; 5] = [5, 15, 30, 60, 120];

/// The HTTP client: base requests with the token, mapping of error answers, retries.
pub struct Client<'a> {
    transport: &'a dyn Transport,
    token: String,
    pub clock: &'a dyn Clock,
    pub log: &'a Log,
    /// Requests that may have been carried out although no final answer came (see [`Client::unanswered`]).
    unanswered: std::cell::Cell<u64>,
}

impl<'a> Client<'a> {
    pub fn new(transport: &'a dyn Transport, token: String, clock: &'a dyn Clock, log: &'a Log) -> Self {
        Client {
            transport,
            token,
            clock,
            log,
            unanswered: std::cell::Cell::new(0),
        }
    }

    /// How many requests so far ended without a final answer ([`ApiError::may_have_run`]). Read before and after a call, it tells
    /// whether one of its attempts was lost, whatever the last one answered.
    pub fn unanswered(&self) -> u64 {
        self.unanswered.get()
    }

    /// One request; a non-2xx answer becomes an [`ApiError`].
    pub fn once(&self, method: &'static str, path: &str, headers: &[(&str, &str)], body: Vec<u8>, auth: bool) -> Result<Response, ApiError> {
        let mut h: Vec<(String, String)> = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        if auth {
            h.push(("Authorization".into(), format!("Bearer {}", self.token)));
        }
        let req = Request {
            method,
            path: path.to_string(),
            headers: h,
            body,
        };
        let answer = match self.transport.send(&req) {
            Err(_) => Err(ApiError::network()),
            Ok(r) if (200..300).contains(&r.status) => Ok(r),
            Ok(r) => Err(ApiError::from_response(&r)),
        };
        if let Err(e) = &answer
            && e.may_have_run()
        {
            self.unanswered.set(self.unanswered.get() + 1);
        }
        answer
    }

    /// Repeats transient errors (2, 4, 8, 16, 32 s; `Retry-After` up to 60 s first) and
    /// "in progress" (5, 15, 30, 60, 120 s), at most five times each, with the same request.
    pub fn retry<T>(&self, f: impl FnMut() -> Result<T, ApiError>) -> Result<T, ApiError> {
        self.retry_except(f, &|_| false)
    }

    /// Like [`Client::retry`], but errors for which `pass` holds come back at once.
    /// `upload.staging_full` and `ticket.too_many` are repeated once after a pause.
    pub fn retry_except<T>(&self, mut f: impl FnMut() -> Result<T, ApiError>, pass: &dyn Fn(&ApiError) -> bool) -> Result<T, ApiError> {
        let (mut transient, mut progress, mut staging) = (0usize, 0usize, 0usize);
        loop {
            match f() {
                Ok(v) => return Ok(v),
                Err(e) if pass(&e) => return Err(e),
                Err(e) => match e.class() {
                    Class::OpenLimit if staging == 0 && (e.is("upload.staging_full") || e.is("ticket.too_many")) => {
                        staging += 1;
                        let pause = e.retry_after.map(|r| r.min(60)).unwrap_or(STAGING_PAUSE);
                        self.log.event(
                            self.clock.now(),
                            "WARN",
                            "retry",
                            Event {
                                code: Some(&e.code()),
                                http: e.status,
                                ..Default::default()
                            },
                        );
                        self.clock.sleep(Duration::from_secs(pause));
                    }
                    Class::Transient if transient < TRANSIENT_PAUSES.len() => {
                        let pause = e.retry_after.map(|r| r.min(60)).unwrap_or(TRANSIENT_PAUSES[transient]);
                        transient += 1;
                        self.log.event(
                            self.clock.now(),
                            "WARN",
                            "retry",
                            Event {
                                code: Some(&e.code()),
                                http: e.status,
                                ..Default::default()
                            },
                        );
                        self.clock.sleep(Duration::from_secs(pause));
                    }
                    Class::InProgress if progress < IN_PROGRESS_PAUSES.len() => {
                        let pause = IN_PROGRESS_PAUSES[progress];
                        progress += 1;
                        self.log.event(
                            self.clock.now(),
                            "WARN",
                            "retry",
                            Event {
                                code: Some(&e.code()),
                                http: e.status,
                                ..Default::default()
                            },
                        );
                        self.clock.sleep(Duration::from_secs(pause));
                    }
                    _ => return Err(e),
                },
            }
        }
    }

    /// GET with retries, answer as JSON; an answer that is not JSON is `response.malformed`.
    pub fn get_json(&self, path: &str, auth: bool) -> Result<Value, ApiError> {
        let r = self.retry(|| self.once("GET", path, &[], Vec::new(), auth))?;
        parse(&r)
    }

    /// POST JSON with retries and an optional idempotency key.
    pub fn post_json(&self, path: &str, body: &Value, key: Option<&str>) -> Result<Response, ApiError> {
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        let mut headers = vec![("Content-Type", "application/json")];
        if let Some(k) = key {
            headers.push(("Idempotency-Key", k));
        }
        self.retry(|| self.once("POST", path, &headers, bytes.clone(), true))
    }
}

/// Version of the kernel.
#[derive(Clone, Debug)]
pub struct KernelVersion {
    pub version: String,
    pub revision: String,
}

impl KernelVersion {
    /// (major, minor, patch) of the leading `x.y.z`.
    pub fn triple(&self) -> Option<(u64, u64, u64)> {
        version_triple(&self.version)
    }
}

/// (major, minor, patch) of the leading `x.y.z` of a version string (`v` prefix allowed).
pub fn version_triple(version: &str) -> Option<(u64, u64, u64)> {
    let v = version.trim_start_matches('v');
    let core: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

#[derive(Clone, Debug)]
pub struct Me {
    pub tenant: String,
}

#[derive(Clone, Debug)]
pub struct ModuleInfo {
    pub name: String,
    pub active: bool,
    pub operations: Vec<String>,
    pub version: Option<String>,
}

/// Answer of a module operation.
#[derive(Clone, Debug)]
pub struct Reply {
    pub body: Value,
    pub replay: bool,
}

/// Reading and module operations.
pub trait Api {
    fn version(&self) -> Result<KernelVersion, ApiError>;
    fn me(&self) -> Result<Me, ApiError>;
    fn modules(&self) -> Result<Vec<ModuleInfo>, ApiError>;
    fn get_object(&self, id: &str) -> Result<Value, ApiError>;
    fn end_ids(&self, id: &str, end: &str) -> Result<Vec<String>, ApiError>;
    /// Every id at a reference end, paged by `limit`/`offset` (at most 10 000).
    fn end_ids_all(&self, id: &str, end: &str) -> Result<Vec<String>, ApiError>;
    fn list_ids(&self, type_name: &str, after: Option<&str>, limit: u32) -> Result<Vec<String>, ApiError>;
    /// At most 200 ids; ids in `missing` of the answer are left out.
    fn batch(&self, ids: &[String]) -> Result<Vec<Value>, ApiError>;
    /// A module operation; `module.timeout` is repeated once with the same key and body.
    fn module_op(&self, module: &str, op: &str, body: &Value, key: &str) -> Result<Reply, ApiError> {
        match self.module_op_once(module, op, body, key) {
            Err(e) if e.is("module.timeout") => self.module_op_once(module, op, body, key),
            r => r,
        }
    }
    /// A module operation without the repeat after `module.timeout` (the caller decides).
    fn module_op_once(&self, module: &str, op: &str, body: &Value, key: &str) -> Result<Reply, ApiError>;
}

/// [`Api`] over a [`Client`].
pub struct KernelApi<'a> {
    pub c: &'a Client<'a>,
}

/// The JSON body of a successful answer.
pub fn parse(r: &Response) -> Result<Value, ApiError> {
    serde_json::from_slice(&r.body).map_err(|_| ApiError::malformed())
}

/// Ids of a list answer `[{"id": …}, …]`; any other form is `response.malformed`.
fn ids_of(v: &Value) -> Result<Vec<String>, ApiError> {
    let a = v.as_array().ok_or_else(ApiError::malformed)?;
    a.iter()
        .map(|x| {
            x.get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(ApiError::malformed)
        })
        .collect()
}

fn str_field(v: &Value, ptr: &str) -> Result<String, ApiError> {
    v.pointer(ptr).and_then(Value::as_str).map(str::to_string).ok_or_else(ApiError::malformed)
}

impl Api for KernelApi<'_> {
    fn version(&self) -> Result<KernelVersion, ApiError> {
        // no answer at all is "unreachable" at once; 5xx is repeated
        let r = self.c.retry(|| match self.c.once("GET", "/v1/version", &[], Vec::new(), false) {
            Err(e) if e.status.is_none() => Err(ApiError { status: Some(0), ..e }),
            x => x,
        })?;
        let v = parse(&r)?;
        Ok(KernelVersion {
            version: str_field(&v, "/version")?,
            revision: str_field(&v, "/revision")?,
        })
    }

    fn me(&self) -> Result<Me, ApiError> {
        let v = self.c.get_json("/v1/me", true)?;
        Ok(Me {
            tenant: str_field(&v, "/_tenant/name")?,
        })
    }

    /// `GET /v1/modules` answers an array of `{name, active, operations: [name, …], …}`
    /// (kernel 0.11.0; later kernels add `version`). A module that failed to load comes without
    /// `operations` (or with `null`): it offers none.
    fn modules(&self) -> Result<Vec<ModuleInfo>, ApiError> {
        let v = self.c.get_json("/v1/modules", true)?;
        let list = v.as_array().ok_or_else(ApiError::malformed)?;
        list.iter()
            .map(|m| {
                let none = Vec::new();
                let ops = match m.get("operations") {
                    None | Some(Value::Null) => &none,
                    Some(v) => v.as_array().ok_or_else(ApiError::malformed)?,
                };
                Ok(ModuleInfo {
                    name: str_field(m, "/name")?,
                    active: m.get("active").and_then(Value::as_bool).ok_or_else(ApiError::malformed)?,
                    operations: ops
                        .iter()
                        .map(|x| x.as_str().map(str::to_string).ok_or_else(ApiError::malformed))
                        .collect::<Result<_, _>>()?,
                    version: m.get("version").and_then(Value::as_str).map(str::to_string),
                })
            })
            .collect()
    }

    fn get_object(&self, id: &str) -> Result<Value, ApiError> {
        let v = self.c.get_json(&format!("/v1/objects/{id}"), true)?;
        if v.is_object() { Ok(v) } else { Err(ApiError::malformed()) }
    }

    fn end_ids(&self, id: &str, end: &str) -> Result<Vec<String>, ApiError> {
        ids_of(&self.c.get_json(&format!("/v1/objects/{id}/ends/{end}"), true)?)
    }

    fn end_ids_all(&self, id: &str, end: &str) -> Result<Vec<String>, ApiError> {
        const PAGE: usize = 200;
        let mut all = Vec::new();
        loop {
            let page = ids_of(
                &self
                    .c
                    .get_json(&format!("/v1/objects/{id}/ends/{end}?limit={PAGE}&offset={}", all.len()), true)?,
            )?;
            let n = page.len();
            if n > PAGE {
                return Err(ApiError::malformed());
            }
            all.extend(page);
            if n < PAGE {
                return Ok(all);
            }
            if all.len() >= 10_000 {
                return Err(ApiError::malformed());
            }
        }
    }

    fn list_ids(&self, type_name: &str, after: Option<&str>, limit: u32) -> Result<Vec<String>, ApiError> {
        let mut path = format!("/v1/types/{type_name}/objects?limit={limit}");
        if let Some(a) = after {
            path.push_str(&format!("&after={a}"));
        }
        ids_of(&self.c.get_json(&path, true)?)
    }

    /// `{"objects": [...], "missing": [...]}`; any other form is `response.malformed`.
    fn batch(&self, ids: &[String]) -> Result<Vec<Value>, ApiError> {
        assert!(ids.len() <= 200, "batch reads take at most 200 ids");
        let r = self.c.post_json("/v1/objects/batch", &json!({ "ids": ids }), None)?;
        let v = parse(&r)?;
        if !v.get("missing").is_some_and(Value::is_array) {
            return Err(ApiError::malformed());
        }
        let objects = v.get("objects").and_then(Value::as_array).ok_or_else(ApiError::malformed)?;
        if objects.iter().any(|o| !o.is_object()) {
            return Err(ApiError::malformed());
        }
        Ok(objects.clone())
    }

    fn module_op_once(&self, module: &str, op: &str, body: &Value, key: &str) -> Result<Reply, ApiError> {
        let path = format!("/v1/modules/{module}/ops/{op}");
        let r = self.c.post_json(&path, body, Some(key))?;
        let replay = r.header("idempotent-replay").is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let v = parse(&r)?;
        if !v.is_object() {
            return Err(ApiError::malformed());
        }
        Ok(Reply { body: v, replay })
    }
}

/// Idempotency key of a module operation:
/// `i3cm-import/op/` + hex(sha256(tool \n tenant \n target \n file hash \n stage \n handle \n variant)).
pub fn op_key(tool: &str, tenant: &str, target: &str, file_sha: &str, stage: &str, handle: &str, variant: &str) -> String {
    let s = format!("{tool}\n{tenant}\n{target}\n{file_sha}\n{stage}\n{handle}\n{variant}");
    format!("i3cm-import/op/{}", hex(&Sha256::digest(s.as_bytes())))
}

/// Idempotency key of an upload: `i3cm-import/up/<sha256>/<16 random hex>`.
pub fn upload_key(file_sha: &str) -> String {
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).expect("random bytes");
    format!("i3cm-import/up/{file_sha}/{}", hex(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_triple() {
        let v = |s: &str| {
            KernelVersion {
                version: s.into(),
                revision: String::new(),
            }
            .triple()
        };
        assert_eq!(v("0.11.0"), Some((0, 11, 0)));
        assert_eq!(v("v0.11.3-12-gaafa8c0"), Some((0, 11, 3)));
        assert_eq!(v("0.10.9"), Some((0, 10, 9)));
        assert_eq!(v("x"), None);
    }

    #[test]
    fn keys_fit() {
        let k = op_key("scan", "t", "s", &"a".repeat(64), "import", "upl_1", "");
        assert!(k.len() <= 255);
        assert!(upload_key(&"a".repeat(64)).len() <= 255);
    }
}
