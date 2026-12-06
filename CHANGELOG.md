# Changelog

All notable changes to this project are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow semantic versioning.

## 0.1.0 — unreleased

### Added

- `scan check`, `scan simulate`, `scan apply`: scanned files from directory trees into a scan source
  of the `dms` module, with duplicates predicted by content hash, a report before every apply, a
  resumable local state and idempotent kernel calls.
- Upload path of kernel 0.11 (`POST /v1/uploads`), single and multipart, with resume.
- Taking over existing Markdown texts with a sidecar JSON through `dms:render` (`outcome: ok`), only
  for documents the tool created.
- Upload path with upload tokens and pickup tickets (kernel 0.12 and later): built and tested against
  the fake kernel, not yet run against a live kernel.
- Own error codes with explanation and remedy; reference documentation in `docs/`.
- Architecture decision records 0013 to 0024: the planned mail import (mirror trees only, approval
  bound to the mapping hash, irreversible import, folder exclusions and spam, metadata and dates),
  the later text step, and the built rules on hashing, JSON pointers, open uploads, report freshness
  and drift, and rendering drones; the render contract by `dms` version (proposed).

### Known limitations

- Neither upload path has been run against a live kernel yet; both are tested against the fake
  kernel only.
- The text step speaks the `dms:render` contract of `dms` 0.4.x (it sends `mdplain`, no
  `contentHash`). With `dms` 0.5.0 every text is refused with `dms.bad_params`; the adaptation is
  planned. The text step of the ticket path is therefore not yet adapted to `dms` 0.5.
- Mail import is planned, not built.
