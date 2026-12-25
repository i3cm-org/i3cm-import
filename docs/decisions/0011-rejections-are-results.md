# 0011 — Rejections are results of an entry; patterns of rejections stop the run

- Status: accepted
- Date: 2026-12-05

## Context

In a large source some files will be refused by the kernel (malformed, too large, not allowed). One
bad file must not stop the import of thousands of good ones, but a systematic problem (missing rights,
a broken setting) must not burn through the whole source either.

## Decision

1. A 4xx answer that is not otherwise classified rejects the entry: it is booked with its `error_id`,
   its upload is discarded, and the run goes on. Rejected entries are tried again only with
   `--retry-rejected`.
2. Ten rejections in a row, or three missing rights (`rights.denied`, `room.unknown`) in a row, stop the run (`apply.rejected_in_a_row`,
   exit 3); the same counts apply separately to the text step.
3. `idempotency.conflict` and "still in progress" after the repeats leave the entry open for the next
   run; `upload.checksum_mismatch` means the file changed and is booked as `skipped:changed`, not as a
   rejection.
4. Transient errors are repeated with growing pauses, then stop the run with a valid state.

## Alternatives considered

- **Stop at the first rejection:** one bad file blocks everything.
- **Never stop on rejections:** a missing right would reject the whole source.

## Consequences

Exit code 1 tells the operator to read the report; the reason per entry is in the state (`error_id`,
full answer).
