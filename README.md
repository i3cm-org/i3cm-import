# i3cm-import

Due to limitations in my Claude plan, work on the next milestone is paused: this repo contains the current implementation plus the spec and decisions for the next milestone; its implementation will be delivered soon.

Import tools for i3cm: bring existing holdings into i3cm rooms.

**Version 0.1 covers scans:** files from directory trees are uploaded into a scan source of the
`dms` module, files the scan source already holds are skipped, and Markdown texts that already exist
for a file (with a sidecar JSON naming the file's SHA-256) are taken over through `dms:render`
instead of being computed again. The text step speaks the `dms:render` contract of `dms` 0.4.x; the
adaptation to `dms` 0.5 is planned, not built (see below).

Every import runs as `check` → `simulate` (report) → `apply`.

```text
i3cm-import scan check    --config FILE
i3cm-import scan simulate --config FILE
i3cm-import scan apply    --config FILE [--accept-skips] [--retry-rejected] [--max-files N] [--max-bytes N]
```

- `check` verifies configuration, path overlap, token file, the kernel (version, tenant, upload path,
  whether uploads can be deleted), the `dms` module and the scan source. It writes nothing.
- `simulate` walks the source read-only, hashes every file, compares with the target and writes a
  report (JSON and Markdown) to `report_dir`. Nothing is written to the target.
- `apply` needs a fresh simulate report for the same configuration, then uploads new files, imports
  them with `dms:import` and takes over usable texts with `dms:render` (`outcome: ok` only; `dms`
  0.4.x). The state (SQLite in `state_dir`) makes every run resumable.

Exit codes: 0 done; 1 done with rejected or open entries; 2 configuration, overlap, precondition or
check failed (nothing written to the target); 3 stopped (the state is valid; run again).

The documentation starts at [docs/README.md](docs/README.md). See [docs/usage.md](docs/usage.md) for a first run, [docs/agent-guide.md](docs/agent-guide.md)
for every error code with explanation and remedy, and [examples/scan.yaml](examples/scan.yaml) for an
example configuration.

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

- Rust 1.88 or later (edition 2024; `rust-version` in `Cargo.toml`);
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

Texts and the `dms` version: with `dms` 0.4.x `dms:render` requires `mdplain`, which the tool sends.
With `dms` 0.5.0 (on kernel 0.12) the module refuses `mdplain` (`dms.bad_params`), derives it itself
and requires a `contentHash` of the rendered content. The tool does not follow this yet, so the text
step of the ticket path is not yet adapted to `dms` 0.5. Against such a tenant either postpone
`apply` until the tool is adapted, or import the scans without text sources and accept that this
tool will not add texts to them later. See
[docs/decisions/0024](docs/decisions/0024-render-contract-follows-dms-version.md).

Mail import (`mail check`, `mail simulate`, `mail apply`) from mail mirror trees is planned and not
part of 0.1; its design is recorded in [docs/decisions/](docs/decisions/README.md) (0013 to 0018).

`publish = false` in `Cargo.toml`: the crate is distributed as a program from this repository, not
through crates.io (it also depends on a git revision, which crates.io does not accept).

Security problems: see [SECURITY.md](SECURITY.md). Changes: [CHANGELOG.md](CHANGELOG.md).

License: Apache-2.0
