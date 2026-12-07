# 0032 — Mails without a date are rejected outside the row of rejections, with a bound of their own

- Status: accepted (built)
- Date: 2026-12-07

## Context

The `mail` module rejects a mail without a `Date` and without a `Received` header with
`mail.no_date`. Such mails come in clusters (drafts, single folders); ten in a row stopped runs with
`apply.rejected_in_a_row`, although nothing was wrong with the account or the module. The modification
time of the copy is no substitute (it is the time of the mirroring), so `source.no_date: skip` stays
the recommended setting ([0017](0017-mail-metadata-flags-and-dates.md)).

## Decision

1. With `source.no_date: skip` the mail is rejected and counted (`results.no_date`) as before, but
   the row of rejections is neither counted up nor reset by it.
2. A bound of its own per run, `limits.max_no_date` (default 100, `0` none, not part of
   `config_sha256`): when reached, the run stops with `apply.no_date_limit` (exit 3). It catches the
   systematic case (a module version that drops every date) and, on the ticket path, bounds the
   tickets these rejections bind for 24 hours.
3. With `source.no_date: mtime`, a repeat with `receivedAt` that succeeds counts only as
   `no_date_mtime`. A repeat that fails with another error is an ordinary rejection in the row; one
   that fails with `mail.no_date` again counts as under `skip`.

## Alternatives considered

- **Keep `mail.no_date` in the row:** stops healthy runs on every cluster of drafts.
- **No bound at all:** a module that rejects every date would go through the whole holding, binding
  a ticket per mail.

## Consequences

Runs over folders with many undated mails go on; the count shows them, and the bound stops runs
where the cause is systematic.
