# Usage

A first run, step by step. Every key of the configuration is in
[operator/configuration.md](operator/configuration.md); exit codes, reports, the state and repeated
runs are in [operator/running.md](operator/running.md); what the tenant administrator prepares is in
[tenant-admin/setup.md](tenant-admin/setup.md).

## Configuration

The configuration is a YAML file (`import.yaml`); keys are fixed, an unknown key is an error, and the
file holds no secret. A leading `~` in a path stands for the home directory. Start from
[../examples/scan.yaml](../examples/scan.yaml) and set at least:

| Key | Meaning |
|---|---|
| `target.server` | base address, `http://` or `https://`, without a path |
| `target.tenant` | name of the tenant; compared with the tenant of the token |
| `target.token_file` | file with the token (one line), mode 600 |
| `target.source` | object id (UUID) of the scan source |
| `source.dirs` | absolute roots of the walk |
| `texts.sources` | text directories in order of rank (optional) |

`state_dir` and `report_dir` default to `~/.local/share/i3cm-import/<tenant>/state` and `…/reports`.

## Texts

A text is taken over when its sidecar JSON names the SHA-256 and the size of the file, names the
tool version, and the Markdown is valid UTF-8, not empty, not larger than `texts.max_bytes`, and
holds neither `data:` addresses nor image references. The first usable text in rank order wins.
Texts are only sent to documents this tool created; a document that already has a text keeps it.
The reasons a text is not usable are listed in
[operator/configuration.md](operator/configuration.md#texts).

## The run

1. `scan check`; fix every finding. For continuous use, copy the printed `source_room` into
   `target.source_room`.
2. `scan simulate`; read the report in `report_dir` (`errors` must be empty; look at `counts.new` and
   `counts.skipped`).
3. `scan apply --max-files 20` for a first small run, then `scan apply` for the rest. A run that
   stopped (exit 3) continues where it ended. The same simulate report serves several apply runs
   while it is younger than `limits.report_max_age_h` (default 12 hours).

The state in `state_dir` belongs to one target; use a separate `state_dir` per target. On kernels
with upload tickets the state also holds the pickup tickets of files not yet imported (bearer
credentials for 24 hours); `state_dir` is kept at mode 700 and its files at 600, so keep it private.

On kernels with upload tickets one upload token runs at most 8 uploads at once, open sessions
included; the kernel also limits the uploaded, not yet attached bytes per account (default 8 GiB).
These limits are kernel/module behaviour, see the [kernel docs](https://github.com/i3cm-org/i3cm-base/tree/main/docs); not verified by this repository.
The ticket path has been run against live kernels, the path of kernel 0.11 only against the fake kernel
([README.md](README.md#status)).
Texts are taken over with the `dms:render` contracts of `dms` 0.4.x, 0.5.x and 0.6.x; with another
version either postpone `apply`, or import without text sources; a later run with
text sources attaches texts to the documents this tool created, as long as they have no text (see
[operator/running.md](operator/running.md#upgrading-the-target-kernel)).

## Mails

Start from [../examples/mail.yaml](../examples/mail.yaml): `source.mirrors` (in rank order), one `map`
line per account (`{ source: "current/alice/*", mailbox: <id> }`), more specific lines for `OUTBOX` →
`folder: Sent` and drafts (`kind: drafts`, imported only with `include.drafts: true`). Then:

1. `mail check`; fix every finding.
2. `mail simulate` (with `--keys FILE` when a key table exists); hand the mapping table
   (`mail-mapping-<time>.md` in `report_dir`) to the owner of the mail.
3. After the owner's decision set `approval.by`, `approval.date` and `approval.map_sha256`.
4. `mail simulate` again, `mail apply --max-mails 20`, then `mail apply`. To take one account at a
   time, give `--only <account>` to `simulate` and `apply` alike (only that account is walked; the
   approval is then for that account's mapping table).

Imported mails are frozen under kernel 0.12 and cannot be removed. Details:
[operator/running.md](operator/running.md#mail-import).

## Texts for mail attachments

When the mirror holds the attachment files of each mail with a text a document converter already
made for them, add `texts.attachments` to the mail configuration (see
[operator/configuration.md](operator/configuration.md#texts-for-mail-attachments); the example in
[../examples/mail.yaml](../examples/mail.yaml) fits the JSON answer of docling-serve). Then:

1. `mail texts simulate` (with `--keys FILE` when mails were imported by another importer); read the
   report `mail-texts-simulate-<time>.md`: `errors` empty, `pairing`, `texts.would_write`.
2. `mail texts apply --max-docs 20`, then `mail texts apply`.

Files and documents are paired only by the SHA-256 of the bytes; only attachment documents without a
text get one, and images only with a configured `stages` entry. Details:
[operator/running.md](operator/running.md#texts-for-mail-attachments).
