//! `mail apply`: preconditions, then upload and `mail:import` per mail.

mod archive012;
mod archive016;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{ApplyOpts, Classified, Item, Local, MailSnap, RFC822, Remote, Status, classify, load_keys, only_key, open_state, pull_mails, report_base};
use crate::api::version_triple;
use crate::api::{Api, ApiError, Class, Client, KernelApi, op_key};
use crate::common::hash_cached;
use crate::common::{Env, kernel_json, min_limit, same_kernel, uploader};
use crate::config::NoDate;
use crate::engine::{Core, Limits, Stop, Uploaded};
use crate::errors::Fail;
use crate::log::rfc3339;
use crate::state::Entry;
use crate::upload::PutError;
use sha2::{Digest, Sha256};

/// The counters of the import step (the upload counters are in [`crate::engine::Tally`]).
#[derive(Default)]
struct Results {
    created: u64,
    existing: u64,
    duplicate_elsewhere: u64,
    no_date: u64,
    no_date_mtime: u64,
    /// Mails the module stored with the time of their import, for want of a date it can read.
    no_date_import_time: u64,
    warnings: u64,
    /// Answers of `mail:import` that named `frozen` (kernel 0.12): frozen, and not frozen per reason.
    frozen: Option<u64>,
    not_frozen: BTreeMap<String, u64>,
    /// What the mails stored in this run wait for (`mail` 0.16, where a mail stays open and freezes
    /// last): `cut`, `tnef`, `recheck`, `archive`, `none` or `other`.
    waiting: BTreeMap<String, u64>,
    /// Large mails sent as original, stripped copy and large parts.
    large: u64,
    /// Mails the module stored uncut (`cut: "pending"`): created, cut later by the module's drone.
    uncut: u64,
    /// Of `existing`: mails the kernel reported as there (`integrity.not_unique`) without naming them.
    existing_unnamed: u64,
}

/// The counters of the archive step (its upload counters are in the archive core's tally).
#[derive(Default)]
struct ArcResults {
    stored: u64,
    /// Of `stored`: archive PDFs that went along with the import of their mail.
    with_import: u64,
    existing: u64,
    too_large: u64,
    missing: u64,
    no_id: u64,
}

struct Run<'a> {
    core: Core<'a>,
    /// The archive step follows the contract of `mail` under kernel 0.12 (the ticket path).
    contract012: bool,
    a12: archive012::Arc012,
    /// The sums of `freezeStock` in this run (with `--freeze-stock`).
    freeze: Option<crate::mail::freeze::Sums>,
    /// The archive step: its own core (own run limits and stop rules), `None` when it is off.
    arc: Option<Core<'a>>,
    /// Why the archive step stopped in this run (the rest of the run goes on).
    arc_stopped: Option<String>,
    ar: ArcResults,
    local: &'a Local,
    remote: &'a Remote,
    api: &'a KernelApi<'a>,
    opts: &'a ApplyOpts,
    /// The mail snapshot drawn again in this run (at most once).
    repulled: Option<MailSnap>,
    r: Results,
}

/// The mails this run works on, in the order mailbox, variant by rank, path.
fn work(c: &Classified, opts: &ApplyOpts) -> Vec<usize> {
    let mut order: Vec<usize> = (0..c.items.len())
        .filter(|&i| {
            let it = &c.items[i];
            let wanted = match it.status {
                Status::New { .. } => true,
                Status::Rejected => opts.retry_rejected,
                Status::DuplicateSource | Status::DuplicateMailbox => opts.upload_all,
                _ => false,
            };
            wanted && opts.only.as_ref().is_none_or(|a| *a == it.account)
        })
        .collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&c.items[a], &c.items[b]);
        (&x.mailbox, x.mirror, &x.dir.rel).cmp(&(&y.mailbox, y.mirror, &y.dir.rel))
    });
    order
}

pub(super) fn apply(env: &Env, client: &Client<'_>, local: &Local, remote: &Remote, opts: &ApplyOpts) -> Result<i32, Fail> {
    // a pending list: only its mails, and rejected ones among them are tried again
    let pending = match &opts.pending {
        Some(p) => Some(super::load_pending(p, super::PENDING_MAIL)?),
        None => None,
    };
    let with_retry;
    let opts = if pending.is_some() {
        with_retry = ApplyOpts {
            retry_rejected: true,
            ..opts.clone()
        };
        &with_retry
    } else {
        opts
    };
    let in_pending = |it: &Item| pending.as_ref().is_none_or(|p| p.contains(&it.path_hash));
    // report preconditions; without a state there was no simulate (nothing is created then)
    if !local.state_dir.join("state.sqlite").exists() {
        return Err(Fail::new("apply.no_report"));
    }
    let state = open_state(env, local)?;
    // the newest simulate report of this configuration with the same --only (or none on both sides)
    let want = only_key(&state.salt, local.only.as_deref());
    let same_config = |r: &Value| r.get("config_sha256").and_then(Value::as_str) == Some(local.config_sha.as_str());
    let rep = match crate::report::latest_where(&local.report_dir, "mail-simulate", |r| {
        same_config(r) && r.get("only").unwrap_or(&Value::Null) == &want
    }) {
        Some(r) => r,
        None if crate::report::latest_where(&local.report_dir, "mail-simulate", same_config).is_some() => {
            return Err(Fail::new("apply.no_report").at("--only"));
        }
        None => return Err(Fail::new("apply.no_report")),
    };
    let rep_at = rep
        .get("at")
        .and_then(Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&chrono::Utc))
        .ok_or_else(|| Fail::new("apply.no_report"))?;
    if env.clock.now() - rep_at > chrono::Duration::hours(local.cfg.limits.report_max_age_h as i64) {
        return Err(Fail::new("apply.report_stale"));
    }
    if rep.get("errors").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
        return Err(Fail::new("apply.report_errors"));
    }
    // a report made against another kernel, upload path or module version does not serve
    if !same_kernel(&rep, &kernel_json(&remote.found, &remote.upload, None), &remote.modules) {
        return Err(Fail::new("apply.no_report").at("kernel"));
    }
    // freezing the holding: only under the contract of kernel 0.12, only with freezeStock
    if opts.freeze_stock {
        if remote.pdf_with_import {
            return Err(Fail::new("archive.freeze_unsupported").at("mail-0.16"));
        }
        if !remote.found.tickets {
            return Err(Fail::new("archive.freeze_unsupported").at("mail-0.11"));
        }
        if !remote.found.has("mail", &["freezeStock"]) {
            return Err(Fail::new("archive.freeze_unsupported").at("freezeStock"));
        }
    }
    let skipped: u64 = rep
        .pointer("/counts/skipped")
        .and_then(Value::as_object)
        .map(|m| m.values().filter_map(Value::as_u64).sum())
        .unwrap_or(0);
    if skipped > 0 && !opts.accept_skips {
        return Err(Fail::new("apply.skips"));
    }

    let keys = load_keys(local)?;
    let api = KernelApi { c: client };
    let c = classify(env, &api, local, remote, &state, keys.as_ref(), opts.upload_all, true)?;
    if c.snapshot.as_ref().is_some_and(|s| !s.errors.is_empty()) || !c.unreadable_dirs.is_empty() {
        return Err(Fail::new("apply.report_errors").at("snapshot"));
    }
    // drift
    // with --upload-all the predicted duplicates are work of the run too: they count on both sides,
    // so that duplicates imported by an earlier chunk of the same report do not look like drift
    let dup_report = |k: &str| rep.pointer(&format!("/counts/{k}")).and_then(Value::as_u64).unwrap_or(0);
    let mut new_report = dup_report("new");
    if opts.upload_all {
        new_report += dup_report("duplicate_source") + dup_report("duplicate_mailbox");
    }
    let new_now = c
        .items
        .iter()
        .filter(|i| match i.status {
            Status::New { .. } => true,
            Status::DuplicateSource | Status::DuplicateMailbox => opts.upload_all,
            _ => false,
        })
        .count() as u64;
    // with --only only the entries of that account count (other accounts may run in between)
    let done = match &local.only {
        Some(a) => {
            let prefixes: Vec<String> = local.roots.iter().map(|r| format!("{}/", r.join(a).to_string_lossy())).collect();
            state.done_since_under(&rfc3339(rep_at), &prefixes)?
        }
        None => state.done_since(&rfc3339(rep_at))?,
    };
    let actual = new_now + done;
    let allowed = if new_report == 0 {
        0
    } else {
        (new_report * local.cfg.limits.drift_percent).div_ceil(100)
    };
    // the drift rule concerns the mails to import; a run that only carries archive PDFs imports none,
    // a run over a pending list works on a chosen part only
    if !opts.archive_only && pending.is_none() && actual.abs_diff(new_report) > allowed {
        return Err(Fail::new("apply.drift"));
    }

    let order: Vec<usize> = if opts.archive_only {
        Vec::new()
    } else {
        work(&c, opts).into_iter().filter(|&i| in_pending(&c.items[i])).collect()
    };
    // the first run into a mailbox needs a limit
    let max_mails = min_limit(local.cfg.limits.max_mails, opts.max_mails);
    if max_mails == 0 {
        let boxes: BTreeSet<&str> = order.iter().map(|&i| c.items[i].mailbox.as_str()).collect();
        for mb in boxes {
            if state.imported_with_suffix(&format!("|{mb}"))? == 0 {
                return Err(Fail::new("apply.first_run_unbounded"));
            }
        }
    }

    // the contract of the archive step: that of kernel 0.12 on the ticket path, else that of 0.11
    let contract012 = remote.found.tickets;
    // a stored archive PDF is frozen and never replaced: under the contract of 0.12 the first run of
    // --archive-only needs a bound until one was stored
    if opts.archive_only && contract012 && max_mails == 0 && state.meta_get(archive012::FIRST_STORED)?.is_none() {
        return Err(Fail::new("apply.first_run_unbounded").at("archive"));
    }

    let up = uploader(env, client, &local.cfg.target.server, &remote.upload, remote.found.delete);
    let limits = Limits {
        max_items: max_mails,
        max_bytes: min_limit(local.cfg.limits.max_bytes, opts.max_bytes),
        items_name: "limits.max_mails",
        bytes_name: "limits.max_bytes",
        max_open_uploads: local.cfg.limits.max_open_uploads,
        max_staged_bytes: remote.found.tickets.then_some(local.cfg.limits.max_staged_bytes),
    };
    // archive PDFs follow their mails without a bound of their own; a run that only carries archive
    // PDFs is bounded by the run limits of the mails
    let arc_limits = Limits {
        max_items: if opts.archive_only { limits.max_items } else { 0 },
        max_bytes: if opts.archive_only { limits.max_bytes } else { 0 },
        ..limits
    };
    let arc_stopped = if local.cfg.source.archive_pdf.is_none() {
        None
    } else if !remote.pdf_with_import && !remote.found.has("mail", &["storeArchivePdf"]) {
        Some("module.unknown_operation".to_string())
    } else if version_triple(&remote.found.kernel.version).is_none_or(|t| t < (0, 11, 1)) {
        Some("mail.kernel_too_old".to_string())
    } else {
        None
    };
    // a stop known before the step starts (the kernel or module cannot carry archive PDFs at all) is
    // reported as a warning and does not change the exit code; stops during the run do
    let arc_preset = arc_stopped.is_some();
    if let Some(code) = &arc_stopped {
        env.log.event(
            env.clock.now(),
            "WARN",
            "archive_stopped",
            crate::log::Event {
                code: Some(code),
                ..Default::default()
            },
        );
    }
    let mut run = Run {
        arc: local.cfg.source.archive_pdf.as_ref().map(|_| Core::new(env, &state, &*up, arc_limits)),
        arc_stopped,
        ar: ArcResults::default(),
        core: Core::new(env, &state, &*up, limits),
        local,
        remote,
        api: &api,
        opts,
        repulled: None,
        r: Results::default(),
        contract012,
        a12: archive012::Arc012::default(),
        freeze: None,
    };
    let mut stopped: Option<Stop> = run.core.check_uploaded().err();
    if stopped.is_none() {
        for &i in &order {
            if let Err(st) = run.item(&c.items[i]).and_then(|_| run.archive(&c.items[i], true)) {
                stopped = Some(st);
                break;
            }
        }
    }
    // archive PDFs of mails imported earlier: all of them with --archive-only, else only those whose
    // archive step an earlier run began
    if stopped.is_none() && run.arc.is_some() {
        let mut known: Vec<usize> = (0..c.items.len())
            .filter(|&i| c.items[i].status == Status::Known && opts.only.as_ref().is_none_or(|a| *a == c.items[i].account) && in_pending(&c.items[i]))
            .collect();
        known.sort_by(|&a, &b| {
            let (x, y) = (&c.items[a], &c.items[b]);
            (&x.mailbox, x.mirror, &x.dir.rel).cmp(&(&y.mailbox, y.mirror, &y.dir.rel))
        });
        let res = match opts.max_freeze {
            Some(n) if opts.freeze_stock => run.freeze_stock(&c, &known, n),
            _ => run.process_items(&c, &known, opts.archive_only),
        };
        if let Err(st) = res {
            stopped = Some(st);
        }
    }
    let r = std::mem::take(&mut run.r);
    let t = std::mem::take(&mut run.core.t);
    let at = run.arc.as_mut().map(|a| std::mem::take(&mut a.t));
    let ar = std::mem::take(&mut run.ar);
    let a12 = std::mem::take(&mut run.a12);
    let freeze_sums = run.freeze.take();
    let freeze_stopped = freeze_sums.as_ref().is_some_and(|f| f.stopped.is_some());
    let arc_stopped = run.arc_stopped.take();
    let arc_stopped_code = arc_stopped.clone();
    drop(run);
    let (stopped_code, exit) = match &stopped {
        None => (Value::Null, None),
        Some(Stop::Limit(what)) => (json!(what), None),
        Some(Stop::Fail(f)) => {
            env.log.fail(env.clock.now(), f);
            (json!(f.code), Some(f.exit))
        }
    };
    let mut open_n: u64 = t.open.values().sum();
    let mut rejected_n: u64 = t.rejected.values().sum();
    if let Some(a) = &at {
        open_n += a.open.values().sum::<u64>();
        rejected_n += a.rejected.values().sum::<u64>();
    }
    let mut report = report_base(env, "mail apply", local, remote, &c, &state.salt, keys.as_ref().map(|k| (k, None)));
    report["results"] = json!({
        "uploaded": t.uploaded, "created": r.created, "existing": r.existing, "duplicate_elsewhere": r.duplicate_elsewhere,
        "rejected": t.rejected, "open": t.open, "skipped_changed": t.skipped_changed,
        "no_date": r.no_date, "no_date_mtime": r.no_date_mtime, "no_date_import_time": r.no_date_import_time, "warnings": r.warnings, "large": r.large, "uncut": r.uncut, "existing_unnamed": r.existing_unnamed,
        "uploads_deleted": t.uploads_deleted, "orphan_uploads": t.orphan_uploads, "bytes_uploaded": t.bytes_uploaded,
        "deviation": {"new_predicted": new_report, "new_actual": new_now},
        "only": opts.only.is_some(),
        "pending": opts.pending.is_some(),
        "upload_all": opts.upload_all,
        "archive_only": opts.archive_only,
        "stopped": stopped_code,
    });
    // only when the kernel named `frozen` (kernel 0.12)
    if let Some(n) = r.frozen {
        let mut reasons = vec!["folder", "tnef", "other"];
        if remote.uncut {
            reasons.push("cut");
        }
        let mut m: BTreeMap<String, u64> = reasons.iter().map(|k| (k.to_string(), 0)).collect();
        m.extend(r.not_frozen.clone());
        report["results"]["frozen"] = json!(n);
        report["results"]["not_frozen"] = json!(m);
    }
    if remote.pdf_with_import {
        let mut m: BTreeMap<String, u64> = ["cut", "tnef", "recheck", "archive", "none", "other"]
            .iter()
            .map(|k| (k.to_string(), 0))
            .collect();
        m.extend(r.waiting.clone());
        report["results"]["waiting"] = json!(m);
    }
    if let Some(a) = &at {
        report["results"]["archive"] = json!({
            "stored": ar.stored, "existing": ar.existing, "rejected": a.rejected, "open": a.open,
            "too_large": ar.too_large, "missing": ar.missing, "no_id": ar.no_id,
            "uploaded": a.uploaded, "bytes_uploaded": a.bytes_uploaded, "skipped_changed": a.skipped_changed,
            "uploads_deleted": a.uploads_deleted, "orphan_uploads": a.orphan_uploads,
            "stopped": arc_stopped.clone(),
            "contract": if remote.pdf_with_import { "mail-0.16" } else if contract012 { "mail-0.12" } else { "mail-0.11" },
        });
        if remote.pdf_with_import {
            report["results"]["archive"]["with_import"] = json!(ar.with_import);
        }
        if contract012 {
            let x = &mut report["results"]["archive"];
            x["skipped"] = a12.skipped_json();
            x["sha_omitted"] = json!(a12.sha_omitted);
            x["lost_race"] = json!(a12.lost_race);
            x["warnings"] = json!(a12.warnings());
            if let Some(f) = &freeze_sums {
                x["freeze_stock"] = f.json();
            }
        }
    }
    // content left out is never silent: a warning per mail or archive PDF, and the exit code 1
    let mut left_out = crate::mail::warn_not_imported(env, "skipped.original_too_large", &report["not_imported"]["mails_too_large"]);
    left_out += crate::mail::warn_not_imported(env, "skipped.archive_pdf_too_large", &report["not_imported"]["archive_pdfs_too_large"]);
    if let Some(entries) = report["entries"].as_array_mut() {
        for (e, it) in entries.iter_mut().zip(&c.items) {
            if let Some(k) = it.state_key()
                && let Some(st) = state.get(&k)?
            {
                let mut m = Map::new();
                m.insert("stage".into(), json!(st.stage));
                m.insert("import".into(), json!(st.import_result));
                m.insert("error_id".into(), json!(st.error_id));
                e["result"] = Value::Object(m);
            }
        }
    }
    let mut md = crate::report::markdown(&report);
    if report
        .pointer("/results/archive/warnings")
        .and_then(Value::as_array)
        .is_some_and(|w| w.iter().any(|x| x == "many_no_task"))
    {
        md.push_str(
            "\n## Hint: many_no_task\n\nMany frozen mails have neither an archive task nor an archive PDF. This tool can carry an \
             archive PDF over only to a frozen mail with an open task; it cannot serve these mails. A possible cause is a freezing of \
             the mails imported before the kernel upgrade that opened no tasks. Clear it up with the operator of the mail module.\n",
        );
    }
    crate::report::write_md(&local.report_dir, "mail-apply", env.clock.now(), &report, &md)?;
    // any stop of the archive step during the run, and any stop of freezeStock, ends the run with
    // 1: the step did not do all it could
    let arc_halted = (arc_stopped_code.is_some() && !arc_preset) || freeze_stopped;
    Ok(exit.unwrap_or(if open_n + rejected_n > 0 || arc_halted || left_out > 0 { 1 } else { 0 }))
}

impl Run<'_> {
    fn item(&mut self, it: &Item) -> Result<(), Stop> {
        let Some(key) = it.state_key() else { return Ok(()) };
        if it.sha.is_none() {
            return Ok(());
        }
        let mut e = match self.core.state.get(&key)? {
            Some(e) => e,
            None => return Ok(()),
        };
        if e.stage == "imported" || e.stage == "text" {
            return Ok(());
        }
        // the path of this walk is the one read (and dropped from the hash cache when it changed)
        let current = it.dir.original.to_string_lossy().into_owned();
        if e.path != current {
            e.path = current;
            e.path_hash = it.path_hash.clone();
            self.core.save(&mut e)?;
        }
        if it.status == Status::Rejected {
            e.import_result = None;
            e.error_id = None;
            e.http_status = None;
            e.detail = None;
            e.done_at = None;
        } else if e.import_result.as_deref() == Some("rejected") && !self.opts.retry_rejected {
            return Ok(());
        }
        // a large mail is cut before anything goes up: one that cannot be sent is booked at once;
        // a module that takes originals of any size cuts them itself, the tool never does
        let cut = if !self.remote.uncut && it.size > self.local.cfg.limits.max_original_bytes {
            match self.cut_check(it, &mut e)? {
                Some(c) => Some(c),
                None => return Ok(()),
            }
        } else {
            None
        };
        // from 0.14 on the module takes a mail without a date with the time of its import: the tool
        // looks itself, before anything goes up, so `source.no_date` still decides
        let undated = self.remote.uncut && it.received_at.is_none() && super::undated(&it.dir.original, self.remote.pdf_with_import);
        let leave_out = undated && self.local.cfg.source.no_date == NoDate::Skip;
        let mut uploaded_now = false;
        let mut reuploads = 0;
        // an archive PDF goes along in the same call (`mail` 0.16)
        // but not with an undated mail an earlier run sent: that request is repeated as it was
        let mut with_pdf = !leave_out;
        let mut pdf: Option<Entry> = None;
        loop {
            // also after a discarded upload; only a request an earlier run sent is repeated as it was
            if leave_out && (e.stage == "seen" || (e.stage == "uploaded" && e.import_sent_at.is_none())) {
                // an archive PDF an earlier run uploaded for it has no use any more
                if let Some(arc) = self.arc.as_mut()
                    && let Some(mut p) = self.core.state.get(&format!("{key}|archive"))?.filter(|p| p.stage == "uploaded")
                {
                    arc.discard(&mut p, "mail_not_imported")?;
                }
                return self.no_date(&mut e, &ApiError::local("mail.no_date"));
            }
            match e.stage.as_str() {
                "seen" => match self.core.upload(&mut e, &it.dir.original, it.size, RFC822, &mut reuploads)? {
                    Uploaded::Now => uploaded_now = true,
                    Uploaded::Again => {}
                    Uploaded::Booked => {
                        if let Some(p) = pdf.as_mut().filter(|p| p.stage == "uploaded") {
                            self.arc.as_mut().expect("archive core").discard(p, "mail_not_imported")?;
                        }
                        return Ok(());
                    }
                },
                "uploaded" => {
                    if !uploaded_now && !self.core.upload_usable(&mut e)? {
                        self.core.discard(&mut e, "stale")?;
                        continue;
                    }
                    if with_pdf {
                        pdf = self.pdf_for_import(it, &key)?;
                    }
                    if e.import_sent_at.is_none() {
                        e.import_sent_at = Some(self.core.now());
                    }
                    // the file name of the first request, so repeats send the same body
                    let filename = e.filename.get_or_insert_with(|| self.local.cfg.source.original.clone()).clone();
                    self.core.save(&mut e)?;
                    // a large mail: the stripped copy and the large parts go up beside the original
                    let large = match &cut {
                        Some(c) => match self.put_large(&mut e, c)? {
                            Some(l) => Some(l),
                            None => return Ok(()),
                        },
                        None => None,
                    };
                    let next = self.import(it, &mut e, &filename, large.as_ref(), pdf.as_mut().filter(|_| with_pdf), undated);
                    if let Some(p) = pdf.as_mut().filter(|p| p.stage == "uploaded") {
                        // one of the two uploads is gone: the mail goes up again and in alone, so
                        // that the archive PDF cannot keep it out; the archive step finds out
                        // whether the PDF was stored or its ticket still works
                        let gone = matches!(next, Ok(Next::Gone));
                        with_pdf &= !gone;
                        // a mail refused for good leaves its archive PDF without a use; an open one
                        // keeps it, and one stored without it gets it in the archive step
                        if !gone && e.stage != "imported" && e.upload_id.is_none() {
                            let dropped = self.arc.as_mut().expect("archive core").discard(p, "mail_not_imported");
                            if next.is_ok() {
                                dropped?;
                            }
                        }
                    }
                    if let Some(l) = &large {
                        // only a mail this import created holds the parts; an existing one does not
                        let created = e.stage == "imported" && matches!(e.import_result.as_deref(), Some("created" | "duplicate_elsewhere"));
                        if created {
                            self.r.large += 1;
                        }
                        // without a final answer (a stop, "in progress") the order may still take
                        // the tickets: they are not released, but left to expire
                        let settled = e.stage == "imported" || e.upload_id.is_none() || matches!(next, Ok(Next::Gone));
                        let dropped = self.drop_large(l, !created, settled);
                        if next.is_ok() {
                            dropped?;
                        }
                    }
                    match next? {
                        Next::Done => return Ok(()),
                        Next::Gone => {
                            if let Some(id) = self.repull(it)? {
                                return self.existing(&mut e, Some(id));
                            }
                            if reuploads == 0 {
                                reuploads += 1;
                                self.core.discard(&mut e, "gone")?;
                                continue;
                            }
                            let err = crate::api::ApiError::local(e.error_id.as_deref().unwrap_or("upload.not_found"));
                            if let Some(p) = pdf.as_mut().filter(|p| p.stage == "uploaded") {
                                self.arc.as_mut().expect("archive core").discard(p, "mail_not_imported")?;
                            }
                            return self.core.reject(&mut e, &err);
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// Books a mail without a date as rejected and counts it, outside the row of rejections (such
    /// mails come in clusters); a bound of its own catches the systematic case.
    fn no_date(&mut self, e: &mut Entry, err: &ApiError) -> Result<(), Stop> {
        self.r.no_date += 1;
        self.core.book_rejected(e, err)?;
        let max = self.local.cfg.limits.max_no_date;
        if max > 0 && self.r.no_date >= max {
            return Err(Stop::Fail(Fail::new("apply.no_date_limit")));
        }
        Ok(())
    }

    /// Reads and cuts a large mail; `None` when the entry was booked instead: unreadable, changed
    /// since the walk, nothing to cut, more parts than the module takes, or a `stripped` copy still
    /// over its bound. These rejections do not count in the row of rejections.
    fn cut_check(&mut self, it: &Item, e: &mut Entry) -> Result<Option<super::big::Cut>, Stop> {
        let Ok(raw) = std::fs::read(&it.dir.original) else {
            self.core.open(e, &ApiError::local("source.unreadable"))?;
            return Ok(None);
        };
        if raw.len() as u64 != it.size {
            self.core.changed(e, None)?;
            return Ok(None);
        }
        let c = super::big::cut(&raw, super::big::PART_LIMIT);
        let refuse = if c.parts.is_empty() || c.stripped.len() as u64 > crate::config::MAIL_ORIGINAL_LIMIT {
            Some("mail.too_large")
        } else if c.parts.len() > super::big::MAX_PARTS {
            Some("mail.too_many_parts")
        } else {
            None
        };
        if let Some(code) = refuse {
            self.core.book_rejected(e, &ApiError::local(code))?;
            return Ok(None);
        }
        Ok(Some(c))
    }

    /// Uploads the `stripped` copy and the large parts of a cut mail; `None` when the entry was
    /// booked instead (an upload refused); what went up is discarded then.
    fn put_large(&mut self, e: &mut Entry, c: &super::big::Cut) -> Result<Option<Large>, Stop> {
        let Some(stripped) = self.put_bytes(e, &c.stripped, RFC822)? else {
            return Ok(None);
        };
        let mut l = Large {
            stripped,
            stripped_size: c.stripped.len() as u64,
            parts: Vec::new(),
        };
        for p in &c.parts {
            let sha = crate::config::hex(&Sha256::digest(&p.decoded));
            let h = match self.put_bytes(e, &p.decoded, "application/octet-stream") {
                Ok(Some(h)) => h,
                Ok(None) => {
                    self.drop_large(&l, true, true)?;
                    return Ok(None);
                }
                Err(s) => {
                    // no order names these uploads yet; the stop itself is what gets reported
                    let _ = self.drop_large(&l, true, true);
                    return Err(s);
                }
            };
            l.parts.push(json!({"part": p.path, "upload": h, "size": p.decoded.len(), "sha256": sha}));
        }
        Ok(Some(l))
    }

    /// The uploads beside the original of a large mail that nothing holds: the `stripped` copy, which
    /// is only read, and with `parts` the parts as well. `settled`: no order can take them any more.
    /// When a release stops the run, that upload and the ones after it are recorded as orphans.
    fn drop_large(&mut self, l: &Large, parts: bool, settled: bool) -> Result<(), Stop> {
        let mut uploads = vec![(l.stripped.as_str(), l.stripped_size)];
        if parts {
            let of = |p: &'_ Value| p["size"].as_u64().unwrap_or(0);
            uploads.extend(l.parts.iter().filter_map(|p| Some((p["upload"].as_str()?, of(p)))));
        }
        let mut stopped = None;
        for (handle, size) in uploads {
            if !settled {
                self.core.orphan(handle, size, "large_mail_open")?;
            } else if stopped.is_some() {
                self.core.orphan(handle, size, "large_mail")?;
            } else if let Err(s) = self.core.discard_upload(handle, size, "large_mail") {
                self.core.orphan(handle, size, "large_mail")?;
                stopped = Some(s);
            }
        }
        stopped.map_or(Ok(()), Err)
    }

    /// Uploads bytes held in memory; `None` when the entry was booked (left open or rejected).
    fn put_bytes(&mut self, e: &mut Entry, data: &[u8], media_type: &str) -> Result<Option<String>, Stop> {
        let sha = crate::config::hex(&Sha256::digest(data));
        let key = crate::api::upload_key(&sha);
        let mut cur = std::io::Cursor::new(data);
        let size = data.len() as u64;
        let mut session = None;
        let put = self.core.up.put(&mut cur, size, &sha, media_type, &key, None, &mut |id| {
            session = Some(id.to_string());
            Ok(())
        });
        // no entry holds these uploads: what the kernel keeps of a failed one is dropped here
        match (&put, session) {
            (Err(PutError::Changed(Some(ticket))), _) => {
                if let Err(s) = self.core.discard_upload(ticket, size, "large_mail") {
                    self.core.orphan(ticket, size, "large_mail")?;
                    return Err(s);
                }
            }
            (Err(_), Some(id)) => self.core.orphan(&id, size, "large_mail")?,
            _ => {}
        }
        match put {
            Ok(h) => {
                self.core.t.bytes_uploaded += size;
                Ok(Some(h))
            }
            Err(PutError::Record(f)) => Err(Stop::Fail(f)),
            Err(PutError::Api(err)) => {
                if let Some(s) = Core::fatal(&err) {
                    return Err(s);
                }
                self.core.open(e, &err)?;
                Ok(None)
            }
            Err(PutError::Io) => {
                self.core.open(e, &ApiError::local("source.unreadable"))?;
                Ok(None)
            }
            Err(_) => {
                self.core.open(e, &ApiError::local("upload.incomplete"))?;
                Ok(None)
            }
        }
    }

    /// `mail:import` with the handle of the entry; with `no_date: mtime` and a mail without a date
    /// (`undated`, or the module says so) with the modification time of the original.
    fn import(&mut self, it: &Item, e: &mut Entry, filename: &str, large: Option<&Large>, mut pdf: Option<&mut Entry>, undated: bool) -> Result<Next, Stop> {
        let sha = it.sha.as_deref().unwrap_or_default();
        let cfg = &self.local.cfg;
        let mut send_pdf = pdf.as_deref().and_then(|p| Some((p.upload_id.clone()?, p.sha256.clone())));
        if let Some(p) = pdf.as_deref().filter(|_| send_pdf.is_some()) {
            self.a12.sent.insert(p.key.clone());
        }
        let handle = e.upload_id.clone().unwrap_or_default();
        let mut variant = if undated && cfg.source.no_date == NoDate::Mtime { "mtime" } else { "" };
        loop {
            let mut body = Map::new();
            body.insert("mailbox".into(), json!(it.mailbox));
            body.insert(self.core.up.param().to_string(), json!(handle));
            if let Some(l) = large {
                body.insert("stripped".into(), json!(l.stripped));
                body.insert("parts".into(), json!(l.parts));
            }
            body.insert("filename".into(), json!(filename));
            body.insert("folder".into(), json!(it.target_folder));
            if !it.flags.is_empty() {
                body.insert("flags".into(), json!(it.flags));
            }
            let received = if variant == "mtime" {
                chrono::DateTime::from_timestamp(it.dir.mtime, 0).map(rfc3339)
            } else {
                it.received_at.clone()
            };
            if let Some(t) = received {
                body.insert("receivedAt".into(), json!(t));
            }
            if let Some((ticket, sha256)) = &send_pdf {
                body.insert("archivePdf".into(), json!({"ticket": ticket, "sha256": sha256}));
            }
            let body = Value::Object(body);
            // a large mail carries new handles in every attempt: they are part of the key
            let cut = large.map(|l| format!("|cut:{}", l.stripped)).unwrap_or_default();
            let arc = send_pdf.as_ref().map(|(t, _)| format!("|pdf:{t}")).unwrap_or_default();
            let key = op_key("mail", &cfg.target.tenant, &it.mailbox, sha, "import", &handle, &format!("{variant}{cut}{arc}"));
            match self.api.module_op("mail", "import", &body, &key) {
                Ok(reply) => {
                    if variant == "mtime" {
                        self.r.no_date_mtime += 1;
                    }
                    // kernel 0.12: the mail is frozen on import, except in trash, junk and drafts
                    // folders and while an attachment waits for TNEF
                    e.frozen = reply.body.get("frozen").and_then(Value::as_bool);
                    e.waiting = reply.body.get("waiting").and_then(Value::as_str).map(str::to_string);
                    if self.remote.pdf_with_import {
                        // the mail stays open and freezes last: only what it waits for counts
                        let why = match e.waiting.as_deref() {
                            None => "none",
                            Some(w @ ("cut" | "tnef" | "recheck" | "archive")) => w,
                            Some(_) => "other",
                        };
                        crate::engine::bump(&mut self.r.waiting, why);
                    } else if let Some(f) = e.frozen {
                        let n = self.r.frozen.get_or_insert(0);
                        if f {
                            *n += 1;
                        } else {
                            let why = e.waiting.as_deref().filter(|w| matches!(*w, "folder" | "tnef" | "cut")).unwrap_or("other");
                            *self.r.not_frozen.entry(why.to_string()).or_insert(0) += 1;
                        }
                    }
                    let id = reply.body.get("mail").and_then(Value::as_str).map(str::to_string);
                    let elsewhere = reply.body.get("duplicateOf").is_some_and(|v| !v.is_null());
                    let warnings = reply.body.get("warnings").and_then(Value::as_array).cloned().unwrap_or_default();
                    e.object_id = id;
                    e.import_result = Some(if elsewhere { "duplicate_elsewhere" } else { "created" }.into());
                    e.stage = "imported".into();
                    e.error_id = None;
                    // the warnings' texts are kept in the state only
                    e.detail = if warnings.is_empty() {
                        None
                    } else {
                        Some(Value::Array(warnings.clone()).to_string())
                    };
                    e.done_at = Some(self.core.now());
                    self.core.save(e)?;
                    if elsewhere {
                        self.r.duplicate_elsewhere += 1;
                    } else {
                        self.r.created += 1;
                    }
                    // stored uncut: the module's drone cuts it later; it waits (`waiting: "cut"`,
                    // not frozen) and has no archive task until then
                    if reply.body.get("cut").and_then(Value::as_str) == Some("pending") {
                        self.r.uncut += 1;
                    }
                    self.r.warnings += warnings.len() as u64;
                    // the module found no date where the tool did: stored with the time of the import
                    if warnings.iter().any(|w| w["error_id"] == "mail.no_date") {
                        self.r.no_date_import_time += 1;
                        self.core.log("WARN", "no_date_import_time", e, None);
                    }
                    self.core.rejected_row = 0;
                    self.core.denied_row = 0;
                    self.core.log("INFO", "imported", e, None);
                    // an answer that names no archive PDF leaves the ticket to the archive step
                    if send_pdf.is_some()
                        && let Some(p) = pdf.as_deref_mut()
                        && let Some(id) = reply.body.get("archivePdf").and_then(Value::as_str)
                    {
                        self.pdf_stored(p, Some(id))?;
                        self.ar.with_import += 1;
                    }
                    return Ok(Next::Done);
                }
                // the mail goes in without its archive PDF. After a timeout both may be stored: then
                // the ticket of the mail is used up, and the mail is found in the target
                Err(err) if send_pdf.is_some() && archive016::may_refuse_pdf(&err) => {
                    send_pdf = None;
                    // after a timeout the ticket is kept for the archive step
                    if !err.is("module.timeout")
                        && let Some(p) = pdf.as_deref_mut()
                    {
                        self.pdf_refused(p, &err)?;
                    }
                    continue;
                }
                Err(err) if err.is("mail.duplicate") => {
                    self.existing(e, err.param("existing"))?;
                    return Ok(Next::Done);
                }
                // two imports of the same mail at once: the other one won. Booked as existing only
                // when the mail is found in the mailbox's room by its key; else the entry stays open
                // and the next run uploads and imports it again (then `mail.duplicate` names it)
                // an uncut mail has no key until it is cut: an `existing` the answer names counts
                Err(err) if err.is("integrity.not_unique") => {
                    if let Some(id) = err.param("existing").filter(|_| self.remote.uncut) {
                        self.existing(e, Some(id))?;
                    } else if let Some(id) = self.repull(it)? {
                        self.existing(e, Some(id))?;
                    } else if self.remote.uncut {
                        // the kernel names the mail only to a caller who may read it: the same
                        // original is there, booked as existing without its id, and counted
                        self.r.existing_unnamed += 1;
                        self.existing(e, None)?;
                    } else {
                        self.core.discard(e, "not_unique")?;
                        self.core.open(e, &err)?;
                    }
                    return Ok(Next::Done);
                }
                Err(err) if err.is("mail.no_date") => {
                    if cfg.source.no_date == NoDate::Mtime && variant.is_empty() {
                        variant = "mtime";
                        continue;
                    }
                    self.no_date(e, &err)?;
                    return Ok(Next::Done);
                }
                // nothing was created; the ticket is still valid and not needed: released, else an orphan
                Err(err) if err.is("mail.cannot_freeze") => {
                    self.core.discard(e, "cannot_freeze")?;
                    return Err(Stop::Fail(crate::common::stop(&err)));
                }
                Err(err) if err.class() == Class::UploadGone => {
                    if err.is("ticket.invalid") && send_pdf.is_none() {
                        // used or expired: nothing is left to expire, so it is no orphan. With an
                        // archive PDF in the call it may be the other ticket: this one is released
                        e.upload_id = None;
                    }
                    e.error_id = Some(err.code());
                    return Ok(Next::Gone);
                }
                Err(err) => {
                    if let Some(s) = Core::fatal(&err) {
                        return Err(s);
                    }
                    match err.class() {
                        Class::InProgress | Class::KeyConflict => self.core.open(e, &err)?,
                        _ => self.core.reject(e, &err)?,
                    }
                    return Ok(Next::Done);
                }
            }
        }
    }

    /// The id of the mail with the key of this item in the room of its mailbox, from the mail
    /// snapshot drawn again once per run; `None` without a key.
    fn repull(&mut self, it: &Item) -> Result<Option<String>, Stop> {
        let Some(k) = &it.key else { return Ok(None) };
        if self.repulled.is_none() {
            let snap = pull_mails(self.core.env, self.api)?;
            if let Some(err) = snap.errors.first() {
                let code = err.get("code").and_then(Value::as_str).unwrap_or("snapshot.malformed").to_string();
                return Err(Stop::Fail(Fail::halt(&code, None)));
            }
            self.repulled = Some(snap);
        }
        let room = self.remote.rooms.get(&it.mailbox).map(String::as_str).unwrap_or("");
        Ok(self.repulled.as_ref().and_then(|s| s.in_room(k, room)).map(str::to_string))
    }

    /// The archive step of a mail: upload of the archive PDF unchanged and `mail:storeArchivePdf`.
    /// `begin`: start the step for this mail (else only continue one an earlier run began).
    fn archive(&mut self, it: &Item, begin: bool) -> Result<(), Stop> {
        if self.arc.is_none() || self.arc_stopped.is_some() {
            return Ok(());
        }
        if self.remote.pdf_with_import {
            return self.arc_guard(|run| run.archive_016(it, begin));
        }
        if self.contract012 {
            return self.arc_guard(|run| run.archive_012(it, begin));
        }
        let (Some(mail_key), Some(mail_sha)) = (it.state_key(), it.sha.clone()) else {
            return Ok(());
        };
        let Some(mail) = self.core.state.get(&mail_key)? else { return Ok(()) };
        if mail.stage != "imported" && mail.stage != "text" {
            return Ok(());
        }
        let key = format!("{mail_key}|archive");
        let existing = self.core.state.get(&key)?;
        if existing.is_none() && !begin {
            return Ok(());
        }
        if let Some(e) = &existing
            && (e.stage == "imported" || (e.import_result.as_deref() == Some("rejected") && !self.opts.retry_rejected))
        {
            return Ok(());
        }
        let Some(mail_id) = mail.object_id.clone() else {
            self.ar.no_id += 1;
            return Ok(());
        };
        let Some((path, size)) = it.archive.clone() else {
            self.ar.missing += 1;
            return Ok(());
        };
        if self.remote.archive_pdf_too_large(size) {
            self.ar.too_large += 1;
            return Ok(());
        }
        let mut tally = crate::common::HashTally::default();
        let Some((size, sha)) = hash_cached(self.core.env, self.core.state, &path, &mut tally)? else {
            self.ar.missing += 1;
            return Ok(());
        };
        if self.remote.archive_pdf_too_large(size) {
            self.ar.too_large += 1;
            return Ok(());
        }
        let mut e = match existing {
            Some(mut e) => {
                if e.import_result.as_deref() == Some("rejected") {
                    e.import_result = None;
                    e.error_id = None;
                    e.http_status = None;
                    e.detail = None;
                    e.done_at = None;
                }
                // the path of this walk is the one read
                let current = path.to_string_lossy().into_owned();
                if e.path != current {
                    e.path_hash = crate::paths::path_hash(&self.core.state.salt, &path);
                    e.path = current;
                }
                // a file changed before its upload began is taken as it is now
                if e.stage == "seen" && e.upload_id.is_none() && e.sha256 != sha {
                    e.sha256 = sha.clone();
                    e.size = size;
                    e.upload_key = None;
                }
                e
            }
            None => Entry {
                key,
                path: path.to_string_lossy().into_owned(),
                path_hash: crate::paths::path_hash(&self.core.state.salt, &path),
                size,
                sha256: sha.clone(),
                stage: "seen".into(),
                updated_at: self.core.now(),
                ..Default::default()
            },
        };
        e.object_id = None;
        // a mail this run did not create may have an archive PDF already: it is never replaced
        let created_now = matches!(mail.import_result.as_deref(), Some("created" | "duplicate_elsewhere")) && it.status != Status::Known;
        if !created_now && e.stage == "seen" && e.upload_id.is_none() {
            match self.api.get_object(&mail_id) {
                Ok(o) => {
                    if has_archive_pdf(&o) {
                        return self.arc_existing(&mut e);
                    }
                }
                Err(err) => {
                    if let Some(s) = Core::fatal(&err) {
                        return Err(s);
                    }
                    let arc = self.arc.as_mut().expect("archive core");
                    arc.save(&mut e)?;
                    return self.arc_guard(|run| run.arc.as_mut().expect("archive core").reject(&mut e, &err));
                }
            }
        }
        self.arc.as_mut().expect("archive core").save(&mut e)?;
        let res = self.archive_entry(it, &mut e, &mail_id, &mail_sha);
        self.arc_guard(|_| res)
    }

    /// The stop rules of the archive core end the archive step, not the run.
    fn arc_guard(&mut self, f: impl FnOnce(&mut Self) -> Result<(), Stop>) -> Result<(), Stop> {
        match f(self) {
            Err(Stop::Fail(x)) if x.code == "apply.rejected_in_a_row" => {
                self.arc_stopped = Some(x.code.to_string());
                Ok(())
            }
            r => r,
        }
    }

    fn archive_entry(&mut self, it: &Item, e: &mut Entry, mail_id: &str, mail_sha: &str) -> Result<(), Stop> {
        let Some(a) = self.local.cfg.source.archive_pdf.clone() else { return Ok(()) };
        let path = std::path::PathBuf::from(&e.path);
        let mut uploaded_now = false;
        let mut reuploads = 0;
        loop {
            let arc = self.arc.as_mut().expect("archive core");
            match e.stage.as_str() {
                "seen" => match arc.upload(e, &path, e.size, "application/pdf", &mut reuploads)? {
                    Uploaded::Now => uploaded_now = true,
                    Uploaded::Again => {}
                    Uploaded::Booked => return Ok(()),
                },
                "uploaded" => {
                    if !uploaded_now && !arc.upload_usable(e)? {
                        arc.discard(e, "stale")?;
                        continue;
                    }
                    let handle = e.upload_id.clone().unwrap_or_default();
                    let mut body = Map::new();
                    body.insert("id".into(), json!(mail_id));
                    body.insert("status".into(), json!("done"));
                    body.insert(arc.up.param().to_string(), json!(handle));
                    body.insert("mediaType".into(), json!("application/pdf"));
                    body.insert("filename".into(), json!("archive.pdf"));
                    body.insert("sha256".into(), json!(mail_sha));
                    for (k, v) in [("tool", &a.tool), ("toolVersion", &a.tool_version), ("pdfA", &a.pdf_a)] {
                        if let Some(v) = v {
                            body.insert(k.into(), json!(v));
                        }
                    }
                    let key = op_key("mail", &self.local.cfg.target.tenant, &it.mailbox, &e.sha256, "archive", &handle, "");
                    match self.api.module_op("mail", "storeArchivePdf", &Value::Object(body), &key) {
                        Ok(reply) => {
                            e.object_id = reply.body.get("archivePdf").and_then(Value::as_str).map(str::to_string);
                            e.import_result = Some("stored".into());
                            e.stage = "imported".into();
                            e.error_id = None;
                            e.done_at = Some(arc.now());
                            arc.save(e)?;
                            arc.rejected_row = 0;
                            arc.denied_row = 0;
                            arc.log("INFO", "archived", e, None);
                            self.ar.stored += 1;
                            return Ok(());
                        }
                        // archived already, or its tries are over: only an archive PDF in the target
                        // counts as existing; otherwise the archive PDF is rejected (and tried again
                        // with --retry-rejected)
                        Err(err) if err.is("mail.not_waiting") => {
                            let archived = match self.api.get_object(mail_id) {
                                Ok(o) => has_archive_pdf(&o),
                                Err(x) => {
                                    if let Some(s) = Core::fatal(&x) {
                                        return Err(s);
                                    }
                                    false
                                }
                            };
                            if archived {
                                return self.arc_existing(e);
                            }
                            return self.arc.as_mut().expect("archive core").reject(e, &err);
                        }
                        // the step cannot work in this run at all; the mails go on
                        Err(err) if err.is("mail.kernel_too_old") || err.is("mail.not_archiver") => {
                            arc.log("WARN", "archive_stopped", e, Some(&err));
                            arc.discard(e, "archive_stopped")?;
                            self.arc_stopped = Some(err.code());
                            return Ok(());
                        }
                        Err(err) if err.class() == Class::UploadGone => {
                            if err.is("ticket.invalid") {
                                e.upload_id = None;
                            }
                            if reuploads == 0 {
                                reuploads += 1;
                                arc.discard(e, "gone")?;
                                continue;
                            }
                            return arc.reject(e, &err);
                        }
                        Err(err) => {
                            if let Some(s) = Core::fatal(&err) {
                                return Err(s);
                            }
                            return match err.class() {
                                Class::InProgress | Class::KeyConflict => arc.open(e, &err),
                                _ => arc.reject(e, &err),
                            };
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn arc_existing(&mut self, e: &mut Entry) -> Result<(), Stop> {
        let arc = self.arc.as_mut().expect("archive core");
        arc.discard(e, "duplicate")?;
        e.import_result = Some("existing".into());
        e.stage = "imported".into();
        e.error_id = None;
        e.done_at = Some(arc.now());
        arc.save(e)?;
        arc.rejected_row = 0;
        self.ar.existing += 1;
        Ok(())
    }

    /// The mail existed already (`mail.duplicate`, `integrity.not_unique`, or found after a lost
    /// upload): the upload is discarded.
    fn existing(&mut self, e: &mut Entry, id: Option<String>) -> Result<(), Stop> {
        self.core.discard(e, "duplicate")?;
        e.import_result = Some("existing".into());
        e.object_id = id;
        e.stage = "imported".into();
        e.error_id = None;
        e.done_at = Some(self.core.now());
        self.core.save(e)?;
        self.r.existing += 1;
        self.core.rejected_row = 0;
        self.core.log("INFO", "existing", e, None);
        Ok(())
    }
}

/// The uploads of a large mail beside its original.
struct Large {
    stripped: String,
    stripped_size: u64,
    parts: Vec<Value>,
}

/// What follows an import request.
enum Next {
    /// The entry is booked.
    Done,
    /// The upload is gone: look in the target, else upload once more.
    Gone,
}

/// Whether a mail object has an archive PDF (`archivePdfAt` set on one of its parts).
fn has_archive_pdf(o: &Value) -> bool {
    o.get("parts")
        .and_then(Value::as_array)
        .is_some_and(|ps| ps.iter().any(|p| p.pointer("/attributes/archivePdfAt").is_some_and(|v| !v.is_null())))
}
