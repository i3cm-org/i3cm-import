# 0001 — Every import runs as check, simulate, apply

- Status: accepted
- Date: 2026-12-05

## Context

An import moves many files into a live tenant under one account. Once a document exists, removing it
again is work for people. The operator must see what a run will do before it does it, and a run must
not act on a picture of the source or the target that is out of date or was made with other settings.

## Decision

1. Every import has three commands: `check` (configuration, paths, kernel, module, scan source; writes
   nothing), `simulate` (walks, hashes, compares with the target and writes a report; writes nothing to
   the target) and `apply`.
2. `apply` runs only when the latest simulate report in `report_dir` was made with the same
   configuration (same `config_sha256`, computed over the configuration with defaults resolved and
   without the run limits), is younger than `limits.report_max_age_h`, lists no errors, and lists no
   skipped files unless `--accept-skips` is given.
3. `apply` walks, hashes and reads the target again and compares the number of new files with the
   report; beyond `limits.drift_percent` it refuses (`apply.drift`). Entries finished since the report
   count towards the report's number, so one report serves several runs.
4. The run limits (`--max-files`, `--max-bytes`) are not part of the hash: a first small run and the
   rest use the same report.

## Alternatives considered

- **A single `import` command with a `--dry-run` flag:** nothing ties the real run to the dry run that
  was read; a changed configuration or a grown source would go unnoticed.
- **Apply the report's entry list as it is:** the source and the target change between the two
  commands; acting on stale data would upload changed files or miss duplicates. The report gates the
  run, the fresh walk decides.

## Consequences

Every `apply` reads and hashes the whole source again, which costs time on large sources. A changed
setting needs a new `simulate`. Unattended runs must call `simulate` before `apply` each time.
