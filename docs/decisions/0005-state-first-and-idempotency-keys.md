# 0005 — The state is written before every call; idempotency keys per stage

- Status: accepted
- Date: 2026-12-05

## Context

A run over many large files will be interrupted: crashes, kills, network loss, stops on purpose.
Repeating a step must not create a second document, lose a document whose answer never arrived, or
leave uploads behind without notice.

## Decision

1. The tool keeps a local state (SQLite, `synchronous=FULL`, exclusive lock) with one entry per file
   hash and its stage (`seen`, `uploaded`, `imported`, `text`). Every step is committed before the next
   kernel call: the upload key before the upload, a multipart id as soon as it exists,
   `import_sent_at` and the file name before `dms:import`.
2. Kernel 0.11 uploads carry `i3cm-import/up/<sha256>/<random>`; completing a multipart upload adds
   `/c`. A repeat gets the same upload back.
3. Module operations carry `i3cm-import/op/` + hex(sha256(`scan`, tenant, scan source, file hash, stage,
   upload handle, variant)), joined by newlines; the first field names the tool's import kind and is
   `scan` for every scan operation. The handle is part of the key because the kernel compares the body under a
   key; a new upload therefore means a new key.
4. An entry whose import was sent but not answered stays in work even if its hash now appears in the
   target, so that the lost document is found (`existing`) and given its text.
5. The kernel's duplicate check stays the last guard.

## Alternatives considered

- **Keep progress in memory and start over:** large sources would be re-uploaded after every
  interruption.
- **Random keys per request:** a repeat after a lost answer would run again instead of returning the
  stored answer.

## Consequences

The ticket path of later kernels has no idempotency key: after a crash a file is sent again and the
first ticket expires unused. The state belongs to one target and must be kept private (it holds plain
paths and, on the ticket path, unused tickets).
