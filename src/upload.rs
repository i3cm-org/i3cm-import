//! Uploads. All upload calls live here, behind [`Uploader`].
//!
//! [`UploaderV011`] is the upload path of kernel 0.11: single requests up to `single_limit`
//! with the SHA-256 in the address, larger files in parts of `part_size`.
//!
//! [`UploaderV012`] is the upload path of later kernels: an upload token from
//! `POST /v1/upload-tokens`, the file sent to the upload address with `Authorization: Upload
//! <token>` (single request or a session in parts), answered with a pickup ticket `tk_…`.

use std::cell::{Cell, RefCell};
use std::io::{Read, Seek, SeekFrom};

use serde_json::{Value, json};

use crate::api::{ApiError, Class, Client};
use crate::errors::Fail;
use crate::transport::encode;

/// Largest single upload (request body limit of the kernel).
pub const SINGLE_LIMIT: u64 = 64 * 1024 * 1024;
/// Part size of multipart uploads.
pub const PART_SIZE: u64 = 8 * 1024 * 1024;

pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

/// State of an upload handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadState {
    Complete,
    /// Open, with the part numbers received.
    Open(Vec<u32>),
    Consumed,
    Expired,
    NotFound,
    /// The kernel cannot tell (pickup tickets cannot be queried).
    Unknown,
}

/// Result of discarding an upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Discard {
    Deleted,
    /// Already consumed, expired or unknown.
    Gone,
    /// The kernel cannot delete uploads (or deleting failed): the upload expires by itself.
    Unsupported,
}

/// Failure of `put`.
#[derive(Debug)]
pub enum PutError {
    Api(ApiError),
    /// The source file could not be read.
    Io,
    /// The upload to resume is neither open nor complete: discard it and start with a new key.
    ResumeLost,
    /// The handle of a new multipart upload could not be recorded in the state.
    Record(Fail),
    /// The kernel stored other bytes than the walk hashed: the file changed. Carries the handle the
    /// kernel answered with, if any (it stays unassigned until it expires).
    Changed(Option<String>),
}

impl From<ApiError> for PutError {
    fn from(e: ApiError) -> Self {
        PutError::Api(e)
    }
}

fn read_range(file: &mut dyn ReadSeek, offset: u64, len: u64) -> Result<Vec<u8>, PutError> {
    file.seek(SeekFrom::Start(offset)).map_err(|_| PutError::Io)?;
    let mut buf = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut buf).map_err(|_| PutError::Io)?;
    if buf.len() as u64 != len {
        return Err(PutError::Io);
    }
    Ok(buf)
}

pub trait Uploader {
    /// Name of the parameter the module operation expects for the handle.
    fn param(&self) -> &str;
    /// Uploads a file; returns the handle. `resume` is a handle of an interrupted multipart upload
    /// of the same entry; `on_open` gets the handle of a new multipart upload as soon as it exists.
    #[allow(clippy::too_many_arguments)]
    fn put(
        &self,
        file: &mut dyn ReadSeek,
        size: u64,
        sha256: &str,
        media_type: &str,
        key: &str,
        resume: Option<&str>,
        on_open: &mut dyn FnMut(&str) -> Result<(), Fail>,
    ) -> Result<String, PutError>;
    fn state(&self, handle: &str) -> Result<UploadState, ApiError>;
    fn discard(&self, handle: &str) -> Result<Discard, ApiError>;
}

/// The upload path of kernel 0.11.
pub struct UploaderV011<'a> {
    c: &'a Client<'a>,
    single_limit: u64,
    part_size: u64,
    delete: bool,
}

impl<'a> UploaderV011<'a> {
    pub fn new(c: &'a Client<'a>, single_limit: u64, part_size: u64, delete: bool) -> Self {
        UploaderV011 {
            c,
            single_limit,
            part_size: part_size.max(1),
            delete,
        }
    }

    fn send_part(&self, id: &str, n: u32, file: &mut dyn ReadSeek, size: u64) -> Result<(), PutError> {
        let offset = (n as u64 - 1) * self.part_size;
        let len = self.part_size.min(size - offset);
        let bytes = read_range(file, offset, len)?;
        let path = format!("/v1/uploads/{id}/parts/{n}");
        self.c
            .retry(|| self.c.once("PUT", &path, &[("Content-Type", "application/octet-stream")], bytes.clone(), true))?;
        Ok(())
    }

    fn complete(&self, id: &str, parts: u32, key: &str, file: &mut dyn ReadSeek, size: u64) -> Result<(), PutError> {
        let path = format!("/v1/uploads/{id}/complete");
        let ckey = format!("{key}/c");
        let body = json!({ "parts": parts });
        match self.c.post_json(&path, &body, Some(&ckey)) {
            Ok(_) => Ok(()),
            Err(e) if e.class() == Class::UploadIncomplete => {
                // send the missing parts once, then complete again
                let missing: Vec<u32> = e
                    .param("missing")
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(|s| s.trim().parse().ok())
                    .collect();
                for n in missing.into_iter().filter(|n| *n >= 1 && *n <= parts) {
                    self.send_part(id, n, file, size)?;
                }
                // a second `upload.incomplete` comes back as it is; the caller discards the upload
                self.c.post_json(&path, &body, Some(&ckey)).map(|_| ()).map_err(PutError::from)
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl Uploader for UploaderV011<'_> {
    fn param(&self) -> &str {
        "upload"
    }

    fn put(
        &self,
        file: &mut dyn ReadSeek,
        size: u64,
        sha256: &str,
        media_type: &str,
        key: &str,
        resume: Option<&str>,
        on_open: &mut dyn FnMut(&str) -> Result<(), Fail>,
    ) -> Result<String, PutError> {
        if size <= self.single_limit {
            let bytes = read_range(file, 0, size)?;
            let path = format!("/v1/uploads?single=1&mediaType={}&sha256={sha256}", encode(media_type));
            let headers = [("Content-Type", "application/octet-stream"), ("Idempotency-Key", key)];
            let r = self.c.retry(|| self.c.once("POST", &path, &headers, bytes.clone(), true))?;
            let v: Value = crate::api::parse(&r)?;
            return v
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or(PutError::Api(ApiError::malformed()));
        }
        let parts = size.div_ceil(self.part_size) as u32;
        let (id, have) = match resume {
            Some(id) => match self.state(id)? {
                UploadState::Open(have) => (id.to_string(), have),
                UploadState::Complete => return Ok(id.to_string()),
                _ => return Err(PutError::ResumeLost),
            },
            None => {
                let r = self
                    .c
                    .post_json("/v1/uploads", &json!({ "sha256": sha256, "mediaType": media_type }), Some(key))?;
                let v: Value = crate::api::parse(&r)?;
                let id = v
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or(PutError::Api(ApiError::malformed()))?;
                on_open(&id).map_err(PutError::Record)?;
                (id, Vec::new())
            }
        };
        for n in 1..=parts {
            if !have.contains(&n) {
                self.send_part(&id, n, file, size)?;
            }
        }
        self.complete(&id, parts, key, file, size)?;
        Ok(id)
    }

    /// `GET /v1/uploads/{id}`: `{id, state, sha256, size, expiresAt, parts: [{part, size, sha256}]}`.
    fn state(&self, handle: &str) -> Result<UploadState, ApiError> {
        match self.c.get_json(&format!("/v1/uploads/{handle}"), true) {
            Ok(v) => Ok(match v.get("state").and_then(Value::as_str) {
                Some("open" | "completing") => {
                    let parts = v.get("parts").and_then(Value::as_array).ok_or_else(ApiError::malformed)?;
                    UploadState::Open(
                        parts
                            .iter()
                            .map(|p| p.get("part").and_then(Value::as_u64).map(|n| n as u32).ok_or_else(ApiError::malformed))
                            .collect::<Result<_, _>>()?,
                    )
                }
                Some("complete") => UploadState::Complete,
                Some("consumed") => UploadState::Consumed,
                Some("expired") => UploadState::Expired,
                _ => return Err(ApiError::malformed()),
            }),
            Err(e) if e.is("upload.not_found") => Ok(UploadState::NotFound),
            Err(e) => Err(e),
        }
    }

    fn discard(&self, handle: &str) -> Result<Discard, ApiError> {
        if !self.delete {
            // only an upload that can still be assigned is an orphan
            return match self.state(handle) {
                Ok(UploadState::Consumed | UploadState::Expired | UploadState::NotFound) => Ok(Discard::Gone),
                Err(e) if e.class() == Class::Halt => Err(e),
                _ => Ok(Discard::Unsupported),
            };
        }
        match self.c.retry(|| self.c.once("DELETE", &format!("/v1/uploads/{handle}"), &[], Vec::new(), true)) {
            Ok(_) => Ok(Discard::Deleted),
            Err(e) if e.is("upload.consumed") || e.is("upload.expired") || e.is("upload.not_found") => Ok(Discard::Gone),
            Err(e) if matches!(e.class(), Class::Halt) => Err(e),
            Err(_) => Ok(Discard::Unsupported),
        }
    }
}

/// An upload token with the path of its upload address. No `Debug`: the token must not leak.
struct UpToken {
    token: String,
    path: String,
    expires: chrono::DateTime<chrono::Utc>,
    fetched: chrono::DateTime<chrono::Utc>,
    /// `maxSize` of the answer: the largest file the kernel accepts.
    max_size: Option<u64>,
}

/// The host of an `http://` or `https://` address (lower case, without port), and the rest after
/// the authority. `None` for other schemes, user info or an empty host.
fn split_url(url: &str) -> Option<(String, &str)> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return None;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, tail) = rest.split_at(end);
    if auth.is_empty() || auth.contains('@') {
        return None;
    }
    let host = match auth.strip_prefix('[') {
        Some(r) => r.split(']').next()?,
        None => auth.rsplit_once(':').map(|(h, _)| h).unwrap_or(auth),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), tail))
}

/// Checks the upload address the kernel named against `target.server`: `http` or `https`, the same
/// host name, path `/upload/<tenant>`. Returns the path, which is sent to `target.server` (as the
/// kernel's own client does); anything else is `upload.bad_address` ("everything stops"), so the
/// token never goes to another host.
pub fn upload_path(server: &str, url: &str) -> Result<String, ApiError> {
    let bad = || ApiError::local("upload.bad_address");
    let (want, _) = split_url(server).ok_or_else(bad)?;
    let (host, tail) = split_url(url).ok_or_else(bad)?;
    if host != want {
        return Err(bad());
    }
    let tenant = tail.strip_prefix("/upload/").ok_or_else(bad)?.trim_end_matches('/');
    if tenant.is_empty() || !tenant.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(bad());
    }
    Ok(format!("/upload/{tenant}"))
}

/// Renew a token that expires in less than this.
const TOKEN_MARGIN_SECS: i64 = 300;

/// The upload path with upload tokens and pickup tickets.
pub struct UploaderV012<'a> {
    c: &'a Client<'a>,
    server: String,
    param: String,
    single_limit: u64,
    part_size: u64,
    token: RefCell<Option<UpToken>>,
    /// No more releases in this run: the kernel has no route for them (before 0.12.7), or one failed
    /// through all repeats.
    no_release: Cell<bool>,
}

impl<'a> UploaderV012<'a> {
    /// `server` is `target.server`; `param` the name under which the module operation takes the ticket.
    pub fn new(c: &'a Client<'a>, server: &str, param: &str, single_limit: u64, part_size: u64) -> Self {
        UploaderV012 {
            c,
            server: server.to_string(),
            param: param.to_string(),
            single_limit,
            part_size: part_size.max(1),
            token: RefCell::new(None),
            no_release: Cell::new(false),
        }
    }

    /// `POST /v1/upload-tokens`: `{token, url, expires, maxPartSize, maxSize}`.
    fn fetch_token(&self) -> Result<UpToken, ApiError> {
        let r = self.c.post_json("/v1/upload-tokens", &json!({}), None)?;
        let v: Value = crate::api::parse(&r)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).ok_or_else(ApiError::malformed);
        let token = s("token")?.to_string();
        let path = upload_path(&self.server, s("url")?)?;
        let expires = chrono::DateTime::parse_from_rfc3339(s("expires")?)
            .map_err(|_| ApiError::malformed())?
            .with_timezone(&chrono::Utc);
        let max_size = v.get("maxSize").and_then(Value::as_u64);
        Ok(UpToken {
            token,
            path,
            expires,
            fetched: self.c.clock.now(),
            max_size,
        })
    }

    /// The current token; a new one when there is none, when it expires within five minutes, or
    /// when `renew` is set. A token fetched within the last minute is kept while it is valid, so a
    /// short token lifetime or a skewed clock does not cost a token per request.
    fn current(&self, renew: bool) -> Result<std::cell::Ref<'_, UpToken>, ApiError> {
        {
            let mut slot = self.token.borrow_mut();
            let now = self.c.clock.now();
            let fresh = slot.as_ref().is_some_and(|t| {
                t.expires - now >= chrono::Duration::seconds(TOKEN_MARGIN_SECS) || (now - t.fetched < chrono::Duration::seconds(60) && t.expires > now)
            });
            if renew || !fresh {
                *slot = Some(self.fetch_token()?);
            }
        }
        std::cell::Ref::filter_map(self.token.borrow(), Option::as_ref).map_err(|_| ApiError::malformed())
    }

    /// One upload request with the token, repeating transient errors. After
    /// `upload.token_expired`, and after `upload.too_many` (the token's upload slots are taken,
    /// e.g. by abandoned sessions), once more with a new token.
    fn call(&self, method: &'static str, sub: &str, content_type: Option<&str>, body: &[u8]) -> Result<Value, ApiError> {
        let attempt = |renew: bool, pass_busy: bool| -> Result<Value, ApiError> {
            let (token, path) = {
                let t = self.current(renew)?;
                (t.token.clone(), t.path.clone())
            };
            let auth = format!("Upload {token}");
            let mut headers: Vec<(&str, &str)> = vec![("Authorization", auth.as_str())];
            if let Some(ct) = content_type {
                headers.push(("Content-Type", ct));
            }
            let full = format!("{path}{sub}");
            let r = self.c.retry_except(|| self.c.once(method, &full, &headers, body.to_vec(), false), &|e| {
                pass_busy && e.is("upload.too_many")
            })?;
            crate::api::parse(&r)
        };
        match attempt(false, true) {
            Err(e) if e.is("upload.token_expired") || e.is("upload.too_many") => attempt(true, false),
            r => r,
        }
    }

    /// The ticket of a finished upload; another hash than the walk's is [`PutError::Changed`].
    fn ticket(v: &Value, sha256: &str) -> Result<String, PutError> {
        let ticket = v
            .get("ticket")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .ok_or(PutError::Api(ApiError::malformed()))?;
        match v.get("sha256").and_then(Value::as_str) {
            Some(h) if h.eq_ignore_ascii_case(sha256) => Ok(ticket),
            Some(_) => Err(PutError::Changed(Some(ticket))),
            None => Err(PutError::Api(ApiError::malformed())),
        }
    }

    fn open_session(&self, on_open: &mut dyn FnMut(&str) -> Result<(), Fail>) -> Result<String, PutError> {
        let v = self.call("POST", "/sessions", None, &[])?;
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            .map(str::to_string)
            .ok_or(PutError::Api(ApiError::malformed()))?;
        on_open(&id).map_err(PutError::Record)?;
        Ok(id)
    }

    fn send_part(&self, sid: &str, n: u32, file: &mut dyn ReadSeek, size: u64) -> Result<(), PutError> {
        let offset = (n as u64 - 1) * self.part_size;
        let len = self.part_size.min(size - offset);
        let bytes = read_range(file, offset, len)?;
        self.call("PUT", &format!("/sessions/{sid}/parts/{n}"), Some("application/octet-stream"), &bytes)?;
        Ok(())
    }

    fn part_len(&self, n: u32, size: u64) -> u64 {
        self.part_size.min(size - (n as u64 - 1) * self.part_size)
    }

    /// Sends the parts the session lacks (`have`: part number and size received), then `complete`.
    fn finish_session(&self, sid: &str, have: &[(u64, u64)], file: &mut dyn ReadSeek, size: u64, sha256: &str, media_type: &str) -> Result<Value, PutError> {
        let parts = size.div_ceil(self.part_size) as u32;
        for n in 1..=parts {
            // a part received with another size (cut off) is sent again; it replaces the old one
            if !have.contains(&(n as u64, self.part_len(n, size))) {
                self.send_part(sid, n, file, size)?;
            }
        }
        let sub = format!("/sessions/{sid}/complete");
        let body = serde_json::to_vec(&json!({ "parts": parts, "sha256": sha256, "mediaType": media_type })).unwrap_or_default();
        let res = match self.call("POST", &sub, Some("application/json"), &body) {
            Err(e) if e.class() == Class::UploadIncomplete => {
                let missing: Vec<u32> = e
                    .param("missing")
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(|s| s.trim().parse().ok())
                    .collect();
                for n in missing.into_iter().filter(|n| *n >= 1 && *n <= parts) {
                    self.send_part(sid, n, file, size)?;
                }
                self.call("POST", &sub, Some("application/json"), &body)
            }
            r => r,
        };
        if let Err(e) = &res
            && e.is("upload.session_not_found")
        {
            // typically a `complete` whose answer was lost: the kernel finished the session and
            // holds a ticket this run never saw (it expires by itself); the file is sent again
            self.c.log.event(
                self.c.clock.now(),
                "WARN",
                "complete_lost",
                crate::log::Event {
                    code: Some("upload.session_not_found"),
                    http: e.status,
                    ..Default::default()
                },
            );
        }
        Ok(res?)
    }
}

impl Uploader for UploaderV012<'_> {
    fn param(&self) -> &str {
        &self.param
    }

    /// No idempotency key on this path (`key` is unused): after a crash the file is sent again.
    fn put(
        &self,
        file: &mut dyn ReadSeek,
        size: u64,
        sha256: &str,
        media_type: &str,
        _key: &str,
        resume: Option<&str>,
        on_open: &mut dyn FnMut(&str) -> Result<(), Fail>,
    ) -> Result<String, PutError> {
        // a file over the kernel's limit is rejected before any byte is sent
        let max_size = self.current(false)?.max_size;
        if max_size.is_some_and(|m| size > m) {
            return Err(PutError::Api(ApiError::local("upload.too_large")));
        }
        if size <= self.single_limit {
            let bytes = read_range(file, 0, size)?;
            let sub = format!("?single=1&mediaType={}&sha256={sha256}", encode(media_type));
            let v = self.call("POST", &sub, Some("application/octet-stream"), &bytes)?;
            return Self::ticket(&v, sha256);
        }
        // `GET …/sessions/{s}`: `{id, bytes, expiresAt, parts: [{part, size}]}`
        let (sid, have, resumed) = match resume {
            Some(s) => match self.call("GET", &format!("/sessions/{s}"), None, &[]) {
                Ok(v) => {
                    let list = v.get("parts").and_then(Value::as_array).ok_or(PutError::Api(ApiError::malformed()))?;
                    let mut have = Vec::new();
                    for p in list {
                        let n = p.get("part").and_then(Value::as_u64).ok_or(PutError::Api(ApiError::malformed()))?;
                        let z = p.get("size").and_then(Value::as_u64).ok_or(PutError::Api(ApiError::malformed()))?;
                        have.push((n, z));
                    }
                    (s.to_string(), have, true)
                }
                Err(e) if e.is("upload.session_not_found") => (self.open_session(on_open)?, Vec::new(), false),
                Err(e) => return Err(e.into()),
            },
            None => (self.open_session(on_open)?, Vec::new(), false),
        };
        let v = match self.finish_session(&sid, &have, file, size, sha256, media_type) {
            // parts of an earlier run may come from an older state of the file, or one was
            // damaged: once more in a fresh session with every part
            Err(PutError::Api(e)) if resumed && e.is("upload.checksum_mismatch") => {
                let sid = self.open_session(on_open)?;
                self.finish_session(&sid, &[], file, size, sha256, media_type)?
            }
            r => r?,
        };
        Self::ticket(&v, sha256)
    }

    /// Tickets cannot be queried.
    fn state(&self, _handle: &str) -> Result<UploadState, ApiError> {
        Ok(UploadState::Unknown)
    }

    /// Releases an unused ticket (`POST /v1/tickets/release`, kernel 0.12.7 and later), so its bytes
    /// stop counting at once. An older kernel, or a refusal, leaves it to expire by itself; so does an
    /// upload session.
    fn discard(&self, handle: &str) -> Result<Discard, ApiError> {
        if !handle.starts_with("tk_") || self.no_release.get() {
            return Ok(Discard::Unsupported);
        }
        let released = self
            .c
            .post_json("/v1/tickets/release", &json!({"ticket": handle}), None)
            .and_then(|r| crate::api::parse(&r))
            .map(|v| v.get("released").and_then(Value::as_bool));
        match released {
            Ok(Some(true)) => Ok(Discard::Deleted),
            // used by an import, released before or expired: it binds nothing
            Ok(Some(false)) => Ok(Discard::Gone),
            Ok(None) => Ok(Discard::Unsupported),
            Err(e) if e.class() == Class::Halt => Err(e),
            Err(e) => {
                // kernels before 0.12.5 answer a path they do not route with a bare 404
                let no_route = e.is("request.unknown_path") || e.status == Some(405) || (e.status == Some(404) && e.error_id.is_none());
                // a kernel that stays away through all repeats is not asked for every further ticket
                if no_route || e.class() == Class::Transient {
                    self.no_release.set(true);
                }
                Ok(Discard::Unsupported)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_address() {
        let s = "http://core.example:8090";
        assert_eq!(upload_path(s, "http://core.example:8090/upload/t-1").unwrap(), "/upload/t-1");
        assert_eq!(upload_path(s, "https://CORE.example/upload/t-1/").unwrap(), "/upload/t-1");
        for bad in [
            "http://other.example/upload/t",
            "http://core.example.evil/upload/t",
            "http://user@core.example/upload/t",
            "ftp://core.example/upload/t",
            "http://core.example/v1/upload/t",
            "http://core.example/upload/",
            "http://core.example/upload/t/x",
            "http://core.example/upload/t?x=1",
            "core.example/upload/t",
        ] {
            assert!(upload_path(s, bad).is_err(), "{bad}");
        }
    }
}
