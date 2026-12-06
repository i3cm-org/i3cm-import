# 0022 — Report freshness and the drift rule between simulate and apply

- Status: accepted (built)
- Date: 2026-12-06

## Context

`apply` is gated by a simulate report ([0001](0001-check-simulate-apply.md)). The source and the
target change between the two commands: scans arrive, documents are imported by others. A report
that is too old, or a source that changed a lot since the report, means the operator approved
something other than what `apply` would do. At the same time one report should serve several
bounded `apply` runs, and a steadily growing source should not block every run.

## Decision

1. `apply` takes the latest simulate report in `report_dir` (by file name, which carries the time).
   It needs the same `config_sha256` as the current configuration (else `apply.no_report`); a
   readable time `at` (else `apply.no_report`); an age of at most `limits.report_max_age_h` hours
   (default 12; else `apply.report_stale`); an empty `errors` list (else `apply.report_errors`); and
   no skipped files unless `--accept-skips` is given (else `apply.skips`). These checks run before
   the state is opened.
2. `apply` then walks, hashes and draws the target snapshot again. Errors of this fresh snapshot or
   unreadable directories stop it with `apply.report_errors`.
3. Drift: let `R` be `counts.new` of the report, `N` the number of files classified `new` now, and
   `D` the number of entries that reached a final step since the report's time (imported, given a
   text step, or rejected; entries booked as `skipped:changed` do not count). With
   `allowed = ceil(R × limits.drift_percent / 100)` (default 5 %, and `0` when `R = 0`), `apply`
   refuses with `apply.drift` when `|N + D − R| > allowed`.
4. Because finished entries count towards `R`, one report serves several `apply` runs while it is
   fresh.

## Alternatives considered

- **Compare entry lists instead of counts:** stricter, but any new scan would block the run; the
  fresh walk decides what is done, the report only gates.
- **No age limit:** a report from last week would still allow an unattended `apply`.

## Consequences

A source that grows by more than the allowed share between `simulate` and `apply` makes `apply` end
with exit 2; running `simulate` again is the remedy. Unattended jobs run `simulate` right before
`apply`. A report with `counts.new = 0` allows no new file at all in the following `apply`.
