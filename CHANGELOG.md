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
- Upload path with upload tokens and pickup tickets (kernel 0.12 and later): **in progress**, tested
  against the fake kernel only.
- Own error codes with explanation and remedy; reference documentation in `docs/`.

Not yet run against a live kernel. Mail import is planned.
