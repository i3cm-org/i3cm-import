# 0031 — On the ticket path an own bound on the bytes of unconsumed tickets

- Status: accepted (built)
- Date: 2026-12-07

## Context

On the upload path of kernel 0.11 the kernel bounds the number of open uploads, and the tool keeps a
lower bound of its own ([0021](0021-own-bound-on-open-uploads.md)). On the ticket path the kernel
bounds instead the bytes uploaded but not yet attached per account (default 8 GiB,
`upload.staging_full`) and the uploads running at once per token. Tickets cannot be deleted: every
ticket that is not consumed (a duplicate, a rejection, a skipped archive PDF) binds its bytes for up
to 24 hours. The kernel counts every ticket of the account, also those of other programs and those
of a lost state.

## Decision

1. On the ticket path the tool counts, before every upload, the bytes of its own unconsumed tickets:
   entries with a ticket or session in stage `seen` or `uploaded` (their size), plus orphans younger
   than 24 hours (with the size recorded with them).
2. If the next upload would go beyond `limits.max_staged_bytes` (default 4 GiB, at most 8 GiB), the
   run stops with `apply.open_uploads` (exit 3). While no unconsumed ticket is held an upload is
   always allowed, so that a file larger than the bound still gets its turn.
3. `limits.max_open_uploads` does not apply on this path; on the path of kernel 0.11 nothing
   changes.
4. Orphans are recorded with their size; rows from older states count with 0 bytes.

## Alternatives considered

- **Count tickets instead of bytes:** the kernel's bound is in bytes; a count says nothing about it.
- **Rely on `upload.staging_full` alone:** it comes only when the account is full, also for other
  programs of the same account; the own bound stops earlier and leaves room for them.

## Consequences

The own count is a lower bound (other programs, lost states). A run that rejects many entries stops
before it fills the account; the bound frees itself as tickets expire after 24 hours. From kernel
0.12.7 on unused tickets are released ([0035](0035-channels-content-hash-and-ticket-release.md)).
