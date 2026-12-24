//! Freezing the mails of the tenant with `mail:freezeStock`: the dry run of
//! `mail check --freeze-preview` here, the real run inside `mail apply --archive-only
//! --freeze-stock` in the archive step. Both page through the tenant by `after`/`next`, within the
//! budget `--max-freeze` of mails checked per run.

use serde_json::{Map, Value, json};

use super::{Local, Remote};
use crate::api::{ApiError, Client, op_key};
use crate::common::{Env, stop};
use crate::errors::Fail;
use crate::log::rfc3339;

/// What `freezeStock` does beyond freezing the tool's own mails (help text, documentation and the
/// explanation of `archive.freeze_not_approved` say it in these words).
pub const EFFECTS: &str = crate::freeze_effects!();

/// The largest page (mails checked per call).
pub(crate) const PAGE: u64 = 100;
/// `meta`: where the next run with `--freeze-stock` goes on.
pub(crate) const META_AFTER: &str = "freeze_stock_after";
/// `meta`: when a run with `--freeze-stock` reached the end of the tenant.
pub(crate) const META_DONE: &str = "freeze_stock_done_at";

/// The body of one call; `dry`: a dry run that changes nothing.
pub(crate) fn body(after: Option<&str>, limit: u64, dry: bool) -> Value {
    let mut m = Map::new();
    if dry {
        m.insert("dryRun".into(), json!(true));
    }
    m.insert("limit".into(), json!(limit));
    if let Some(a) = after {
        m.insert("after".into(), json!(a));
    }
    Value::Object(m)
}

/// The idempotency key of one call: `after`, `limit` and the start of the run; a dry run has a key
/// of its own, so that it never shares a stored answer with a real call.
pub(crate) fn key(tenant: &str, after: Option<&str>, limit: u64, start: &str, dry: bool) -> String {
    let variant = format!("{}{}|{limit}|{start}", if dry { "dry|" } else { "" }, after.unwrap_or(""));
    op_key("mail", tenant, "freezeStock", "", "freeze", "", &variant)
}

/// A count of the answer: a number, or a list (its length); absent is 0.
fn count(v: &Value, k: &str) -> Result<u64, ApiError> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(n)) => n.as_u64().ok_or_else(ApiError::malformed),
        Some(Value::Array(a)) => Ok(a.len() as u64),
        Some(_) => Err(ApiError::malformed()),
    }
}

/// One answered page.
#[derive(Clone, Debug, Default)]
pub(crate) struct Page {
    pub frozen: u64,
    pub waiting: u64,
    pub skipped: u64,
    /// `next`: the value for the next `after`; `None` at the end of the tenant.
    pub next: Option<String>,
}

/// Reads an answer: the three counts and `next` (a string, or null at the end).
pub(crate) fn page_of(v: &Value) -> Result<Page, ApiError> {
    let next = match v.get("next") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Err(ApiError::malformed()),
    };
    Ok(Page {
        frozen: count(v, "frozen")?,
        waiting: count(v, "waiting")?,
        skipped: count(v, "skipped")?,
        next,
    })
}

/// The sums of the pages of a run.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sums {
    pub pages: u64,
    /// The `limit` of the answered pages.
    pub checked: u64,
    pub frozen: u64,
    pub waiting: u64,
    pub skipped: u64,
    pub timeouts: u64,
    /// `next: null` was reached.
    pub done: bool,
    /// Why no further page was called (a code), if not for the budget or the end.
    pub stopped: Option<String>,
}

impl Sums {
    pub(crate) fn add(&mut self, p: &Page, limit: u64) {
        self.pages += 1;
        self.checked += limit;
        self.frozen += p.frozen;
        self.waiting += p.waiting;
        self.skipped += p.skipped;
    }

    /// `results.archive.freeze_stock`.
    pub(crate) fn json(&self) -> Value {
        json!({"pages": self.pages, "frozen": self.frozen, "waiting": self.waiting, "skipped": self.skipped,
               "timeouts": self.timeouts, "done": self.done, "stopped": self.stopped})
    }
}

/// `mail check --freeze-preview --max-freeze <N>`: the dry run of `freezeStock`. It starts with a
/// probe of one mail; every answer must repeat `dryRun: true`, else it counts as a real run and
/// nothing more is sent. Reads no mail and no deposit, opens no state, writes nothing.
pub(super) fn preview(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote, max_freeze: u64) -> Result<i32, Fail> {
    if remote.pdf_with_import {
        return Err(Fail::new("archive.freeze_unsupported").at("mail-0.16"));
    }
    if !remote.found.has("mail", &["freezeStock"]) {
        return Err(Fail::new("archive.freeze_unsupported").at("freezeStock"));
    }
    let start = run_start(env);
    let tenant = &local.cfg.target.tenant;
    let mut sums = Sums::default();
    let mut deposits = (0u64, 0u64);
    let mut budget = max_freeze;
    let mut after: Option<String> = None;
    let mut probe = true;
    let result = (|| -> Result<(), Fail> {
        while budget > 0 {
            let limit = if probe { 1 } else { PAGE.min(budget) };
            // one request per page, never repeated (no repeat after a network error, 5xx, 408, 429,
            // a busy code, `idempotency.in_progress` or `module.timeout`): every call is accounted for
            let k = key(tenant, after.as_deref(), limit, &start, true);
            let bytes = serde_json::to_vec(&body(after.as_deref(), limit, true)).unwrap_or_default();
            let answer = client
                .once(
                    "POST",
                    "/v1/modules/mail/ops/freezeStock",
                    &[("Content-Type", "application/json"), ("Idempotency-Key", &k)],
                    bytes,
                    true,
                )
                .and_then(|r| {
                    let replay = r.header("idempotent-replay").is_some_and(|v| v.eq_ignore_ascii_case("true"));
                    let v = crate::api::parse(&r)?;
                    if v.is_object() {
                        Ok(crate::api::Reply { body: v, replay })
                    } else {
                        Err(ApiError::malformed())
                    }
                });
            let reply = match answer {
                Ok(r) => r,
                // whether the call ran is unknown: stop, naming what it may have touched at most
                Err(e)
                    if !e.is("response.malformed") && e.status.is_none_or(|s| s >= 500 || s == 408 || s == 429)
                        || matches!(e.class(), crate::api::Class::Transient | crate::api::Class::InProgress)
                        || e.is("module.timeout") =>
                {
                    return Err(Fail::halt(&e.code(), e.status).at(at_most(limit)));
                }
                // a successful answer that is no JSON object: what the call did is unknown as well
                Err(e) if e.is("response.malformed") => return Err(Fail::halt(&e.code(), e.status).at(at_most(limit))),
                // the module does not know the dry run or the operation: nothing was frozen
                Err(e) if probe && (e.is("mail.bad_params") || e.is("mail.unknown_operation") || e.is("module.unknown_operation")) => {
                    return Err(Fail::new("archive.freeze_unsupported").at("dryRun"));
                }
                Err(e) if e.is("rights.denied") => return Err(Fail::new("archive.freeze_denied")),
                Err(e) => return Err(stop(&e)),
            };
            let v = &reply.body;
            // an answer that does not confirm the dry run counts as a real run: stop at once. Only
            // counts of the answer are named, never its text
            if v.get("dryRun") != Some(&Value::Bool(true)) {
                let n = |k: &str| match v.get(k) {
                    Some(_) => count(v, k).map(|x| x.to_string()).unwrap_or_else(|_| "-".into()),
                    None => "-".into(),
                };
                return Err(Fail::new("archive.dry_run_unconfirmed").at(format!(
                    "{}; frozen {}, waiting {}, skipped {}",
                    at_most(limit),
                    n("frozen"),
                    n("waiting"),
                    n("skipped")
                )));
            }
            let bad = |_| Fail::halt("response.malformed", None);
            let d = v
                .get("deposits")
                .filter(|d| d.is_object())
                .ok_or_else(|| Fail::halt("response.malformed", None))?;
            let d = (count(d, "deleted").map_err(bad)?, count(d, "failed").map_err(bad)?);
            let p = page_of(v).map_err(bad)?;
            deposits.0 += d.0;
            deposits.1 += d.1;
            sums.add(&p, limit);
            budget = budget.saturating_sub(limit);
            probe = false;
            match p.next {
                None => {
                    sums.done = true;
                    return Ok(());
                }
                Some(n) => after = Some(n),
            }
        }
        Ok(())
    })();
    // the sums of the pages confirmed so far, also when a later page stopped the preview
    if result.is_ok() || sums.pages > 0 {
        let log = &env.log;
        if result.is_err() {
            log.out("partial: the preview stopped; the numbers cover only the pages before the stop");
        }
        log.out(&format!("pages: {}", sums.pages));
        log.out(&format!("checked: {}", sums.checked));
        log.out(&format!("frozen: {}", sums.frozen));
        log.out(&format!("waiting: {}", sums.waiting));
        log.out(&format!("skipped: {}", sums.skipped));
        log.out(&format!("deposits.deleted: {}", deposits.0));
        log.out(&format!("deposits.failed: {}", deposits.1));
        log.out(&format!("complete: {}", sums.done));
    }
    result.map(|_| 0)
}

/// "at most N mails may have been frozen by this call", in the singular for one.
fn at_most(limit: u64) -> String {
    let noun = if limit == 1 { "mail" } else { "mails" };
    format!("at most {limit} {noun} may have been frozen by this call")
}

/// The start of a run as it enters the idempotency keys of `freezeStock`: the time with a random
/// suffix, so that two runs started in the same second never share a key.
pub(crate) fn run_start(env: &Env) -> String {
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).expect("random bytes");
    format!("{}#{}", rfc3339(env.clock.now()), crate::config::hex(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_and_keys() {
        assert_eq!(body(None, 1, true), json!({"dryRun": true, "limit": 1}));
        assert_eq!(body(Some("a"), 50, false), json!({"limit": 50, "after": "a"}));
        assert_ne!(key("t", None, 100, "s", true), key("t", None, 100, "s", false));
        assert_ne!(key("t", None, 100, "s", false), key("t", None, 50, "s", false));
    }

    #[test]
    fn answers() {
        let p = page_of(&json!({"frozen": 3, "waiting": [1, 2], "skipped": 0, "next": "x"})).unwrap();
        assert_eq!((p.frozen, p.waiting, p.skipped, p.next.as_deref()), (3, 2, 0, Some("x")));
        assert!(page_of(&json!({"frozen": 3, "next": null})).unwrap().next.is_none());
        assert!(page_of(&json!({"frozen": 3})).is_err());
        assert!(page_of(&json!({"frozen": "3", "next": null})).is_err());
    }
}
