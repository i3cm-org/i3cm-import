# i3cm-import

Due to limitations in my Claude plan, work on the next milestone is paused: this repo contains the current implementation plus the spec and decisions for the next milestone; its implementation will be delivered soon.

Import tools for i3cm: bring existing holdings into i3cm rooms.

**Version 0.1 covers scans:** files from directory trees are uploaded into a scan source of the
`dms` module, files the scan source already holds are skipped, and Markdown texts that already exist
for a file (with a sidecar JSON naming the file's SHA-256) are taken over through `dms:render`
instead of being computed again. The text step follows the `dms:render` contract of the `dms`
version the kernel names (0.4.x, 0.5.x and 0.6.x; see below).

**Mails:** mails from mirror trees are imported into mailboxes of the `mail` module through
`mail:import`, after the owner of the mail approved a folder → mailbox mapping. Duplicates are
predicted from a key table made by an external tool (or left to the kernel), and existing archive
PDFs of the mails can be carried over instead of being rendered again. Texts a document converter
already made for the attachments of a mail are attached to the attachment documents that have none
(`mail texts`), paired only by content hash.

Every import runs as `check` → `simulate` (report) → `apply`.

```text
i3cm-import scan check    --config FILE
i3cm-import scan simulate --config FILE
i3cm-import scan apply    --config FILE [--accept-skips] [--retry-rejected] [--max-files N] [--max-bytes N]
i3cm-import mail check    --config FILE [--freeze-preview --max-freeze N]
i3cm-import mail simulate --config FILE [--keys FILE [--keys-label TEXT]] [--only ACCOUNT]
i3cm-import mail apply    --config FILE [--keys FILE] [--upload-all] [--accept-skips] [--retry-rejected]
                          [--max-mails N] [--max-bytes N] [--only ACCOUNT]
                          [--archive-only [--freeze-stock --max-freeze N]]
i3cm-import mail texts simulate --config FILE [--keys FILE] [--only ACCOUNT]
i3cm-import mail texts apply    --config FILE [--keys FILE] [--only ACCOUNT] [--retry-rejected]
                                [--max-docs N] [--max-bytes N]
```

`simulate` and `apply` take `--rehash` to ignore the hash cache of the state for one run.

- `check` verifies configuration, path overlap, token file, the kernel (version, tenant, upload path,
  whether uploads can be deleted), the `dms` module and the scan source. It writes nothing.
- `simulate` walks the source read-only, hashes every file (new and changed ones; unchanged files
  through the hash cache of the state), compares with the target and writes a
  report (JSON and Markdown) to `report_dir`. Nothing is written to the target.
- `apply` needs a fresh simulate report for the same configuration, then uploads new files, imports
  them with `dms:import` and takes over usable texts with `dms:render` (`outcome: ok` only; `dms`
  0.4.x). The state (SQLite in `state_dir`) makes every run resumable.

Exit codes: 0 done; 1 done with rejected or open entries, or content left out as too large
(`not_imported`, never silent), or the archive step or the freezing of
the holding stopped during the run (`results.archive.stopped`, `results.archive.freeze_stock.stopped`);
2 configuration, overlap, precondition or check failed (nothing written to the target); 3 stopped
(the state is valid; run again).

The documentation starts at [docs/README.md](docs/README.md). See [docs/usage.md](docs/usage.md) for a first run, [docs/agent-guide.md](docs/agent-guide.md)
for every error code with explanation and remedy, and [examples/scan.yaml](examples/scan.yaml) and
[examples/mail.yaml](examples/mail.yaml) for example configurations.

## Safety

- The source is only ever read: files are opened read-only without following symbolic links, and
  output paths that overlap a source path are refused. Run the tool under an account without write
  access to the source, or against a read-only mount.
- Logs and reports contain no paths or file names, only salted path hashes and file hashes; plain
  paths are kept in the state only. The token is read from a file with mode 600 and never written
  anywhere.
- `http://` transmits the token unencrypted; use it only inside your own network. Redirects are
  never followed.

## Building

Prerequisites:

- Rust 1.98 or later (edition 2024; `rust-version` in `Cargo.toml`);
- a C compiler (SQLite is built from source through `rusqlite`'s `bundled` feature);
- network access to github.com: the crate depends on `i3cm-text` from the public kernel repository
  [i3cm-org/i3cm-base](https://github.com/i3cm-org/i3cm-base) at a pinned revision.

```sh
cargo build --release --locked
cargo test --locked --workspace --all-features
```

The tool speaks two upload paths and picks the one the kernel offers: `POST /v1/uploads` (i3cm 0.11),
or upload tokens with pickup tickets (`POST /v1/upload-tokens`, later kernels; the ticket goes to
`dms:import` under `target.ticket_param`, default `ticket` for `dms` 0.5.0 and later). A kernel with
neither path stops the tool with `upload.unsupported_kernel` before anything is written. Both paths
are built and tested against the fake kernel; neither has been run against a live kernel yet.

Texts and the `dms` version: with `dms` 0.4.x `dms:render` gets `mdplain`; with `dms` 0.5.x and 0.6.x it gets
`contentHash` instead, and the module derives the plain text itself. A `dms` version the tool knows
no contract for (also a pre-release such as `0.6.0-alpha.1`) stops `check`, `simulate` and `apply`
with `texts.render_contract_unknown` when text sources are configured; without text sources the
scans are imported, and a later run with text sources attaches the texts to the documents this tool
created ([docs/decisions/0024](docs/decisions/0024-render-contract-follows-dms-version.md),
[0027](docs/decisions/0027-late-texts-for-own-documents.md)).

With `dms` 0.6 the target of a scan import is an inbound channel: a scan source becomes one with the
same id, so the configuration stays
([docs/decisions/0035](docs/decisions/0035-channels-content-hash-and-ticket-release.md)).

Kernel 0.12: objects name their readable `rooms`; a report made before a kernel upgrade does not
serve an `apply` after it; mails are frozen on import, and archive PDFs are carried over only to
frozen mails with an open archive task. Freezing the mails imported before the upgrade
(`--freeze-stock`, only before `mail` 0.16) is a separate step with its own consent and a dry run
([docs/operator/running.md](docs/operator/running.md#upgrading-the-target-kernel), decisions 0030 to
0034). Built and tested against the fake kernel only.

The mail commands are described in [docs/operator/running.md](docs/operator/running.md#mail-import);
their design is recorded in [docs/decisions/](docs/decisions/README.md) (0013 to 0018, 0026, 0028, 0029).

`publish = false` in `Cargo.toml`: the crate is distributed as a program from this repository, not
through crates.io (it also depends on a git revision, which crates.io does not accept).

Security problems: see [SECURITY.md](SECURITY.md). Changes: [CHANGELOG.md](CHANGELOG.md).

License: Apache-2.0
