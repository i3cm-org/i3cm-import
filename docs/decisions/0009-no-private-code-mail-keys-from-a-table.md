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
3. Format of the key table: UTF-8, one line per message, five fields separated by a tab:
   `path` (path of the original), `size` (bytes, decimal), `sha256` (64 hex digits of the original,
   or empty), `contentHash` (the duplicate key the `mail` module computes for the message), `error`
   (an error id of the producing tool, or empty).
   - A line with another number of fields, a `size` that is not a number, or a `sha256` that is
     neither empty nor 64 hex digits is `keys.invalid` with its line number; the content of the line is
     never printed.
   - Lines are matched to messages by the path of the original, resolved on both sides. A `size` that
     differs from the file is counted as `key_stale`; in `apply` a key counts only when its `sha256`
     equals the hash of the walk.
   - Lines with an `error` are counted per error id; their message is `unpredicted`.
   - The report names the SHA-256 and the number of lines of the table, and a label given with
     `--keys-label` (the version of the producing tool, entered by the operator).
4. Whoever does not trust the table can upload every mapped message (`--upload-all`) and let the
   kernel decide.

## Alternatives considered

- **An optional dependency on the module's code:** Cargo still needs the source to resolve it.
- **Reimplement the key:** a second implementation of a key that decides duplicates.

## Consequences

The mail import will need a separate step, outside this repository, that produces the key table. Version 0.1 contains no mail
command; the error codes for it are reserved.
