# 0003 — The kernel decides duplicates; the tool predicts them by content hash in the room of the scan source

- Status: accepted
- Date: 2026-12-05
- Changed by [0036](0036-no-duplicate-refusal-from-dms-07.md) for scans, from `dms` 0.7 on

## Context

Sources hold copies of the same file under several names, and part of a source may already be in the
target from an earlier import. The `dms` module refuses a second document with the same content in
the same scan source (`dms.duplicate`). Uploading every file only to have it refused wastes uploads,
open-upload slots and time; skipping on a weak criterion loses files.

## Decision

1. Identity is the SHA-256 of the content, never the name or the path.
2. The kernel decides: `dms.duplicate` and `integrity.not_unique` are results (`existing`), not
   errors. The tool's prediction only saves uploads.
3. The prediction skips a file (`duplicate_target`) only when a document with the same `contentHash`
   lies in the room of the scan source and carries no `archiveId` (parts of unpacked archives lie in
   the same room but do not belong to the scan source). Documents elsewhere in the tenant do not stop
   an upload; the import is reported as `duplicate_elsewhere` when the kernel names one.
4. Within one walk, the second and later copies of the same content are `duplicate_source`.
5. A snapshot that is incomplete (an answer of unexpected form, a document without room, a document in
   the source room without hash) is a report error that blocks `apply`, never "nothing there".

## Alternatives considered

- **Predict by scan source reference instead of room:** the snapshot reads documents without their
  references (cheaper batch reads); the room is the practical equivalent while the room holds only the
  source's documents.
- **No prediction, upload everything:** correct, but every known file costs an upload and an
  orphaned upload.

## Consequences

If documents of another origin lie in the room of the scan source, a file could be skipped although
the scan source does not hold it; the tenant administrator keeps that room for the source. A document
of the source moved to another room is uploaded again and refused by the kernel: the tool may upload
too much, never skip too much because of a move. From `dms` 0.7 on it is not refused but stored a second
time ([0036](0036-no-duplicate-refusal-from-dms-07.md)).

Open question: room semantics under kernel 0.12. On kernel 0.12 an object may lie in several rooms.
Whether object views (single reads and batch reads) keep a single `room` field, and therefore whether
the prediction "in the source" by room still holds, is not verified. If `room` is missing, the
snapshot reports `snapshot.no_room` and `apply` is blocked instead of classifying wrongly; if objects
report several rooms, this record needs a successor that says which room counts.
