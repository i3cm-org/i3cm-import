# 0009 — No dependency on private code; mail duplicate keys come from an external table

- Status: accepted (the mail import it concerns is planned)
- Date: 2026-12-05

## Context

The tool is meant to be publishable. The planned mail import needs the same duplicate key the `mail`
module computes for a message, but that code is not public. Copying or depending on it would tie the
tool to private code; a reimplementation could drift and mispredict.

## Decision

1. The tool depends only on public crates and on the kernel's `i3cm-text` crate at a pinned revision
   (used to compute plain text exactly as the kernel does).
2. The planned `mail simulate` will take the duplicate keys from a key table passed as a file
   (`--keys FILE`). The table is produced by an external tool that is not part of this repository;
   this repository documents only its format. Without a table the report says "duplicates not
   predicted" (`prediction: none`) instead of guessing.
3. Format and handling of the key table: see
   [../operator/running.md](../operator/running.md#mail-import-planned-the-key-table). Clarification:
   the column first called "key" is named `contentHash` there, after the duplicate key the `mail`
   module computes; the meaning is unchanged.
4. Whoever does not trust the table can upload every mapped message and let the kernel decide.

## Alternatives considered

- **An optional dependency on the module's code:** Cargo still needs the source to resolve it.
- **Reimplement the key:** a second implementation of a key that decides duplicates.

## Consequences

The mail import will need a separate step, outside this repository, that produces the key table. Version 0.1 contains no mail
command; the error codes for it are reserved.
