# 0008 — Logs and reports are pseudonymised with salted path hashes

- Status: accepted
- Date: 2026-12-05

## Context

Paths and file names in a holding of scans or mails are personal data: they name people, matters,
illnesses, addresses. Logs and reports are shared with operators, agents and reviewers and end up in
tickets. The kernel's error texts may quote data too.

## Decision

1. Logs and reports name files by a salted path hash (first 16 hex characters of
   `sha256(salt || path)`, one random salt per state) and by the SHA-256 of the content; never by path
   or name.
2. Kernel errors appear by `error_id` and status only. The kernel's `description`, `hint` and `params`
   are kept, with the full answer, in the state only.
3. The token is never printed, logged or written; debug forms of requests and responses show header
   names and body sizes only.
4. Plain paths live only in the state; `state_dir` and `report_dir` have mode 700, their files 600.

## Alternatives considered

- **Unsalted path hashes:** short paths could be recovered by trying candidates.
- **Paths in reports, reports kept private:** reports are meant to be passed on.

## Consequences

To find the file behind a report line, look up the path hash in the state. Deleting the state loses
the salt and the mapping. Content hashes still identify a known file; reports are pseudonymous, not
anonymous.
