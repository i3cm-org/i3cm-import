# Testing

The tests need no network, no root and no real data. They run the real commands (`scan check`,
`scan simulate`, `scan apply`) against a synthetic source tree in a temporary directory and a fake
kernel, with a mock clock so that no test actually waits.

## Prerequisites

- Rust 1.98 or later (edition 2024; `rust-version` in `Cargo.toml`; let chains in `if let` need 1.88);
- a C compiler (SQLite is built from source through `rusqlite`'s `bundled` feature);
- network access to github.com for the first build: `i3cm-text` comes from the public kernel
  repository [i3cm-org/i3cm-base](https://github.com/i3cm-org/i3cm-base) at a pinned revision.

## Running

```sh
cargo test --locked --workspace --all-features
```

What CI runs on every push and pull request (`.github/workflows/ci.yml`, through the organisation's
shared Rust workflow):

```sh
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo build --locked --workspace --all-features
cargo test --locked --workspace --all-features
```

Formatting follows `rustfmt.toml`. Clippy warnings fail the build.

## Layout

| Path | Content |
|---|---|
| `src/**` (`#[cfg(test)]`) | unit tests: UUID and server forms, `~` expansion, component-wise path containment, path hashes, read-only opening refuses symbolic links, SHA-256, `data:` URI detection, version parsing, key lengths, upload address check, ticket parameter choice, debug forms hide header values and bodies |
| `tests/common/mod.rs` | the harness `H`: a temporary home with source tree, text directory, token file (mode 600), configuration, state and report directories; the fake kernel; a mock clock; helpers to run commands and read state, reports, stdout and stderr |
| `tests/phase_a.rs` | acceptance cases of the scan import on the kernel 0.11 upload path |
| `tests/phase_a2.rs` | acceptance cases of the upload path with upload tokens and pickup tickets |
| `tests/phase_bc.rs` | acceptance cases of the mail commands, with a harness of its own (two invented mirror trees, two mailboxes, invented messages, key tables generated from them) |
| `tests/fixtures/report-simulate.json` | the expected simulate report of case 32 (normalised: time stamp, configuration hash and path hashes replaced); set `I3CM_UPDATE_GOLDEN=1` to rewrite it after an intended change |

## The fake kernel

`src/transport/mock.rs` implements `Transport` with a small model of the kernel endpoints the tool
uses: version, me, modules, uploads of kernel 0.11 (single, multipart, state, delete), upload tokens
with sessions and pickup tickets, their release (`release`), `dms:import` (duplicates per scan source or, with `dms_v06`, channel, `duplicateOf`),
`dms:render` (`dms.md_present`, `dms.md_inline_image`, …; with `render_v05` the contract of `dms`
0.5 and 0.6: no `mdplain`, `contentHash` checked, `dms.content_changed`), mailboxes, mail attachments with
the reference end `attachments` (paged by `limit`/`offset`), `mail:import` (duplicate keys
per room computed by `fake_mail_key`, `duplicateOf`, `mail.no_date`, warnings), `mail:storeArchivePdf`
(`mail.not_waiting`, `mail.content_changed`, `mail.not_a_pdf`, `mail.kernel_too_old` before 0.11.1), `archivePdf` in `mail:import` and `mail:attachArchivePdf` as in `mail` 0.16,
objects, ends, lists and batch reads, and
the kernel's idempotency (stored answers with `Idempotent-Replay`, `idempotency.conflict`).

It logs every request (method, path, headers, body). Tests add scripted rules that match method,
path prefix and optionally a body fragment and then answer with a fixed response, drop the
connection, let the model run, let the model run and then drop the connection or "crash" (panic,
caught by the test), or change the model through a hook. Error answers carry the marker words
`MARKER-DESC`, `MARKER-HINT` and `MARKER-PARAM` in `description`, `hint` and `params`, so tests can
check that no kernel text leaks into logs or reports.

## Acceptance cases

Test functions are named after numbered cases (`case_NN_…`); a number may have several functions.
Unnumbered functions cover findings of code reviews and later additions: the hash cache (scan and
mail), the ticket path for mails, archive PDFs (follow the mails, backfill with `--archive-only`, a too
old kernel, a missing profile), sidecar suffixes and sidecars without Markdown, and texts attached
later to documents imported without one. `tests/phase_d.rs` covers `mail texts`: pairing by hash only
(a target document named like a local file but with other bytes stays unpaired), every reason a
response is unusable, ignored derived files, mails found through the state and through the key table,
read-only `simulate`, reports without names, the first-run bound and resuming, both `dms:render`
forms (`dms` 0.4 and 0.5, the latter checked by the fake kernel), a configured image stage, an
unknown `dms` version, rejected texts and `--retry-rejected`, `dms.md_present`, `--only`, the hash
cache for attachments, three access denials in a row, the apply gate (key table, drift), five locked
or open documents in a row, `version.changed` with the document read again, an attachment object of
odd form, and a second mail directory of the same mail.

| Cases | Topic |
|---|---|
| 01–05 | configuration schema and `config_sha256`; token file mode; overlap guard (paths, symlinked parents, device and inode); the source is unchanged after every command; the walk (extensions, excluded directories, symbolic links, special files) |
| 07–09 | text sources in rank order; every reason a text is unusable; missing texts |
| 10–11 | no known upload path writes nothing; single and multipart uploads |
| 12 | the happy path: simulate, apply, report, state |
| 13–15, 18 | crashes between upload and import, during a (multipart) upload, after the import answer was stored, between import and text |
| 16–17, 22 | `dms.duplicate` with and without `existing`; `duplicateOf` |
| 19–21 | `dms.md_present`, `lock.held`, `version.changed` in the text step |
| 24–26 | idempotency errors; rejected entries and `--retry-rejected`; the error classes; retries with the same key |
| 27–29 | apply preconditions (report missing, stale, with errors, with skips, drift); predicted duplicates; run limits and a second run |
| 31–33 | state lock and owner; reports without personal data (no paths, names, tokens, kernel texts); `scan check` output |
| 34–39 | only `outcome: ok`; upload path probes (405 writes nothing); a kernel without `DELETE`; vanishing uploads; the snapshot; the room of the scan source |
| 70–75 | changed files (`upload.checksum_mismatch`, many changed files are no rejections); the text race; text candidates; non-UTF-8 names; every error code documented in `docs/agent-guide.md`; redirects are not followed and cut-off answers are no answers (real HTTP transport against a loopback listener) |
| 40–43 | mail: configuration and `map_sha256`; the mapping (fewest `*`, unmapped folders listed but never opened, ambiguous lines); trash, junk and drafts switches; the walk of mirror trees |
| 46–51 | mail: without and with a key table (duplicates in the mailbox, elsewhere, in the source, for two mailboxes); malformed and stale key tables; read-only `check` and `simulate`; reports without names and the mapping table |
| 53–59 | mail: approval; flags and received time; `mail.duplicate` and `integrity.not_unique`; `mail.no_date` (`skip`, `mtime`); rejected mails and stops; rank, `--upload-all`, `--only`; crashes, repeats and vanishing uploads |
| 90 | mail: the first run into a mailbox needs a bound |
| 80–87 | ticket path: detection, single upload, sessions, the ticket parameter, tokens (renewal, expiry, `upload.too_many`), `ticket.invalid`, no delete and orphans, wrong token or tenant |

Not part of the test suite: runs against a live kernel. Behaviour that depends on a real kernel
(both upload paths) is described as "built and tested against the fake kernel, not yet run against a
live kernel" in the documentation until it has been checked against one.

## Rules for new tests

- Use invented data only: the harness generates small PDF-like files; ids, tenant and server names
  are placeholders (`example-tenant`, `core.example`).
- Never sleep: use the mock clock (`MockClock` records every pause).
- Case 4 refuses to run as root (root could write to the read-only test tree).
- A new own error code needs an entry in `src/errors.rs` and a row in `docs/agent-guide.md` with the
  same explanation; `case_74_error_codes` checks both.
- Check leaks with the marker words and the fixed test token whenever a test produces a log line or
  a report.
