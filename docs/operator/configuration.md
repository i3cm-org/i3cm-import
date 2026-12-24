# Configuration

The configuration is one YAML file, by convention `import.yaml`, passed with `--config FILE`. It holds
no secret: the token stays in its own file. `kind` selects the command family: `scan` (this page up to
[Mail configuration](#mail-configuration-kind-mail)) or `mail`. [../../examples/scan.yaml](../../examples/scan.yaml)
and [../../examples/mail.yaml](../../examples/mail.yaml) are complete examples with invented values.

## General rules

- Keys are fixed and English. An unknown key at any level is `config.invalid`, naming the key path
  (for example `target.colour`). The only free keys are the extensions under `source.extensions`.
- A key with the value `null` counts as absent. An optional string that is present must not be
  empty.
- A leading `~` or `~/` in a path stands for the home directory (`$HOME`); `~` elsewhere is literal.
- Errors name the key path, never the value: `(file)` when the file cannot be read, `(syntax)` when it
  is not YAML, `(root)` when it is not a mapping, `source.dirs[0]` for a list element.
- Defaults apply only when a key is absent, never when its value is unusable.

### `config_sha256`

Every report names `config_sha256`, the SHA-256 over the configuration with all defaults resolved,
**without** `limits.max_files` and `limits.max_bytes`. `apply` needs a simulate report with the same
value: changing any other key (also a default that now differs, a path, a text source) requires a new
`simulate`. The run limits can be changed between `simulate` and `apply`.

## Keys

| Key | Type | Required | Default | Validation |
|---|---|---|---|---|
| `version` | integer | yes | — | `1` |
| `kind` | string | yes | — | `scan` |
| `target` | mapping | yes | — | keys below only |
| `target.server` | string | yes | — | `http://` or `https://` with a host (and port), no path, query, fragment, user info or space; a trailing `/` is removed |
| `target.tenant` | string | yes | — | not empty, no `/`, not starting with `.`; must equal the tenant of the token (`target.wrong_tenant`) |
| `target.token_file` | path | yes | — | the file must exist, hold the token on its first line and have no group or other permission bits (`config.token_mode`, `config.token_missing`) |
| `target.ca_file` | path | no | none | PEM file with one or more root certificates trusted for `https://` besides the built-in web roots, e.g. the root of a local certificate authority. The file must be readable and hold at least one certificate and every certificate in it must be valid (`config.ca_unusable`). `~` is expanded; a relative path is taken from the working directory. For a `target.server` given as an IP address the server certificate must carry that address as a subject alternative name. The key is not part of `config_sha256` |
| `target.source` | string | yes | — | UUID (8-4-4-4-12 hexadecimal digits): the object id of the inbound channel (`dms` 0.6; a scan source keeps its id when it becomes a channel) or of the scan source |
| `target.source_room` | string | no | the room found by `check` | UUID: the room of the channel or scan source. Set it for continuous use (copy the value `check` prints) |
| `target.ticket_param` | string | no | `ticket` when the kernel names `dms` 0.5.0 or later; otherwise none | kernels with upload tickets only: name under which `dms:import` takes the ticket. Starts with an ASCII letter, then letters, digits or `_`, at most 64 characters, not `mediaType`, `filename` or `source`. Without it and without a `dms` version from 0.5.0 on the tool stops with `upload.param_unknown` |
| `source` | mapping | yes | — | keys below only |
| `source.dirs` | list of paths | yes | — | at least one; each absolute (after `~`) and readable (`source.unreadable`) |
| `source.extensions` | mapping | no | `{pdf: application/pdf}` | extension (without dot, no `/`, any case; compared in lower case) → media type (must contain `/`). Not empty. Files with other extensions are counted per extension, not imported |
| `source.exclude_dirs` | list of strings | no | `[]` | an entry without `/` excludes a directory of that name at any depth; an entry with `/` is a path relative to a root (`archive/2019`) and excludes that directory. No leading or trailing `/`, no empty segment, no `.` or `..` |
| `texts` | mapping | no | no text sources | keys below only |
| `texts.max_bytes` | integer | no | `4194304` (4 MiB) | 1 to `16777216` (16 MiB): largest Markdown file taken over |
| `texts.sources` | list | no | `[]` | text directories in order of rank; for a file, the first usable text wins. Against `dms` 0.5.0 or later texts are rejected until the tool is adapted ([decisions/0024](../decisions/0024-render-contract-follows-dms-version.md)); without text sources entries end with `none:missing`; a later run with a usable text attaches it to documents this tool created that have no text ([running.md](running.md#texts-that-become-usable-later)) |
| `texts.sources[].dir` | path | yes | — | absolute; a flat directory with pairs `<x>.md` and `<x>.json` (not recursive) |
| `texts.sources[].form` | string | yes | — | `sidecar_json` |
| `texts.sources[].stage` | string | yes | — | `docling` (sent as `stage` to `dms:render`) |
| `texts.sources[].tool` | string | yes | — | not empty; sent as `tool` to `dms:render`. A tool version starting with `<tool> ` has that prefix removed |
| `texts.sources[].schema_version` | any | no | not checked | if set, the value at `fields.schema` must equal it (else the text is unusable with reason `schema`); requires `fields.schema` |
| `texts.sources[].sidecar_suffix` | string | no | `.json` | end of a sidecar's file name, starting with `.` and ending with `.json`, no `/`; the Markdown file is the rest of the name plus `.md` (`.docling.json` pairs `Scan 001.docling.json` with `Scan 001.md`) |
| `texts.sources[].fields` | mapping | yes | — | JSON pointers (RFC 6901: empty or starting with `/`) into the sidecar JSON |
| `….fields.sha256` | pointer | yes | — | SHA-256 of the file the text was made from (64 hex digits) |
| `….fields.bytes` | pointer | yes | — | size of that file in bytes |
| `….fields.tool_version` | pointer | yes | — | version of the tool that made the text; empty → reason `no_origin` |
| `….fields.schema` | pointer | no | — | schema version of the sidecar |
| `….fields.backend` | pointer | no | — | backend name, reported as `pdf_backend=<value>` in the `note` of `dms:render` |
| `….fields.data_image` | pointer | no | — | `true` → reason `data_image` |
| `….fields.text_loss` | pointer | no | — | `true` → reason `text_loss` |
| `state_dir` | path | no | `~/.local/share/i3cm-import/<tenant>/state` | absolute; created with mode 700 (an existing one is set to 700); may not overlap a source or text directory (`config.overlap`) |
| `report_dir` | path | no | `~/.local/share/i3cm-import/<tenant>/reports` | as `state_dir` |
| `limits` | mapping | no | — | keys below only |
| `limits.max_files` | integer | no | `0` (none) | upper bound of files uploaded by one `apply` run; `--max-files` on the command line takes the smaller non-zero value |
| `limits.max_bytes` | integer | no | `0` (none) | upper bound of bytes uploaded by one `apply` run; `--max-bytes` likewise |
| `limits.max_open_uploads` | integer | no | `80` | 1 to 95: the tool's own bound of open uploads of the account on the upload path of kernel 0.11 (the kernel allows 100; kernel behaviour, not verified by this repository) |
| `limits.max_staged_bytes` | integer | no | `4294967296` (4 GiB) | 1 to 8589934592 (8 GiB): on the ticket path, the tool's own bound on the bytes of its unconsumed tickets (see [running.md](running.md#limits)); `max_open_uploads` does not apply there. Not part of `config_sha256` |
| `limits.report_max_age_h` | integer | no | `12` | at least 1: hours a simulate report stays valid for `apply` |
| `limits.drift_percent` | integer | no | `5` | 0 to 100: allowed difference between the number of new files in the report and in the `apply` run |

### Texts

A pair `<x>.md` / `<x><sidecar_suffix>` is indexed when the sidecar is a regular file (not a symbolic
link), the JSON is at most 4 MiB and valid, and `fields.sha256` points to 64 hexadecimal digits. Pairs
whose JSON cannot be read or parsed, or names no valid hash, are counted as `texts.unindexed`. A
sidecar without a regular `<x>.md` beside it is counted as `texts.no_markdown` and, for the file it
names, gives the reason `no_markdown` (checked first): a wrong `sidecar_suffix` shows up in the
report instead of silently finding no texts. A `.md` without a sidecar and symbolic links are skipped
without being counted. The file names do not matter: texts are found by the hash in the sidecar.

A text is checked in this order, and the first check that fails gives the reason:

1. the schema matches, if configured (`schema`);
2. the tool version is not empty (`no_origin`);
3. `fields.bytes` equals the size of the file (`size_mismatch`);
4. `text_loss` is not `true` (`text_loss`); `data_image` is not `true` (`data_image`);
5. the Markdown file's metadata can be read (`unreadable`) and its size is at most `texts.max_bytes`
   (`too_large`); then the file can be read (`unreadable`);
6. no `data:<type>/<subtype>` address in the Markdown (`data_image`);
7. valid UTF-8 (`not_utf8`);
8. not empty, also after conversion to plain text (`empty`);
9. no image references `![` (`image_ref`).

Reports list the reasons in a fixed order, independent of the order of the checks: `schema`,
`no_origin`, `size_mismatch`, `text_loss`, `data_image`, `too_large`, `not_utf8`, `empty`,
`image_ref`, `unreadable`, `no_markdown`.

### Drift

`apply` compares the number of new files in the report (`counts.new`) with the number it finds now
plus the entries finished since the report (imported, given a text or rejected; files skipped as
changed do not count). The allowed difference is `ceil(counts.new × drift_percent / 100)`; with
`counts.new = 0` no difference is allowed. Beyond it, `apply.drift`: run `simulate` again. One report
serves several `apply` runs while it is valid
([decisions/0022](../decisions/0022-report-freshness-and-drift.md)).

## Mail configuration (`kind: mail`)

The general rules above apply. `config_sha256` is computed the same way, **without**
`limits.max_mails`, `limits.max_bytes` and `approval`.

| Key | Type | Required | Default | Validation |
|---|---|---|---|---|
| `version` | integer | yes | — | `1` |
| `kind` | string | yes | — | `mail` |
| `target.server`, `target.tenant`, `target.token_file` | | yes | — | as for `scan` |
| `target.ca_file` | path | no | none | as for `scan` |
| `target.ticket_param` | string | no | none | kernels with upload tickets only: name under which `mail:import` takes the ticket (`upload` up to `mail` 0.16). Same form as for `scan`, not `mailbox`, `room`, `filename`, `folder`, `flags`, `receivedAt`, `base64`, `stripped` or `parts`. There is no default derived from the module version: on the ticket path without it the tool stops with `upload.param_unknown` |
| `source.form` | string | yes | — | `mirror` |
| `source.mirrors` | list | yes | — | at least one `{name, dir}`, **in order of rank**: for the same message in several mirrors the first mirror wins |
| `source.mirrors[].name` | string | yes | — | unique, not `*`, no `/`; used in `map` sources and in the mapping table |
| `source.mirrors[].dir` | path | yes | — | absolute and readable (`source.unreadable`) |
| `source.original` | string | no | `original.eml` | file name of the original in a mail directory |
| `source.metadata` | string | no | `metadata.json` | file name of the metadata in a mail directory; not equal to `source.original`. A name ending in `.yaml` or `.yml` (any case) is read as YAML, any other as JSON; both end up in the same value model, so the pointers below apply alike (at most 4 MiB; a file that does not parse makes the mail `skipped:metadata_unreadable`) |
| `source.flags_pointer` | pointer | no | `/maildir_flags` | JSON pointer to the object with the boolean flags (for YAML metadata such as `blocks: {mail_headers: {maildir_flags: {…}}}` it is `/blocks/mail_headers/maildir_flags`). Metadata that is read but has no object at the pointer is counted as `flags.absent` |
| `source.received_at_pointers` | list of pointers | no | `[]` | JSON pointers to the received time, tried in order |
| `source.no_date` | string | no | `skip` | `skip` or `mtime`: what happens to a mail without `Date` and `Received` (`mail.no_date`) (see [running.md](running.md#mail-import)). `mtime` records the time of the copy, not of the arrival, and becomes part of a frozen message; use it only after the owner of the mail decided so |
| `source.archive_pdf` | string | no | none (step off) | file name of the archive PDF in a mail directory (for example `archive-copy.pdf`); not equal to `source.original` or `source.metadata`. When set, archive PDFs are carried over after the import (see [running.md](running.md#archive-pdfs)) |
| `source.archive_accept_other_variant` | boolean | no | `false` | only with `source.archive_pdf`, from the kernel 0.12 contract on: carry an archive PDF over also to a mail of the target whose original has other bytes (another variant of the same mail), without `sha256` (`results.archive.sha_omitted`). With `false` these mails are passed over (`skipped.other_variant`, `skipped.variant_unknown`) and are left to the archive worker of the module. From `mail` 0.16 on the hash of the archive PDF itself is always sent; `sha_omitted` then counts the archive PDFs handed over to another variant. Part of `config_sha256` only when `true` |
| `source.archive_meta` | mapping | no | — | only with `source.archive_pdf`: `tool`, `tool_version`, `pdf_a` (strings, at most 200 bytes), sent as `tool`, `toolVersion`, `pdfA` with every archive PDF; not sent from `mail` 0.16 on, which takes no such values from an importer |
| `include.trash`, `include.junk`, `include.drafts` | boolean | no | `false` | map lines of that `kind` are imported only when the switch is `true` |
| `map` | list | yes | — | folder → mailbox lines, see below |
| `map[].source` | string | yes | — | `<mirror>/<account>/<folder>`: exactly three parts without `/`; each part is a name or `*` (any one name) |
| `map[].mailbox` | string | yes, unless `skip` | — | UUID of the target mailbox (`mail:Mailbox`) |
| `map[].folder` | string | no | the source folder's name | folder in the target, for example `Sent` for an `OUTBOX` |
| `map[].kind` | string | no | `normal` | `normal`, `trash`, `junk` or `drafts`; must fit the target folder, see [Target folder and kind](#target-folder-and-kind) |
| `map[].skip` | string | no | — | a reason; the folder is deliberately not imported. A skip line names nothing but `source` and `skip` |
| `approval.freeze_stock.by`, `approval.freeze_stock.date` | strings | for `mail apply --freeze-stock` | empty | the own consent to freeze the mails of the tenant ([running.md](running.md#freezing-the-holding---freeze-stock)); set only after the owner of the mails decided that this account freezes them. Not part of `config_sha256` or `map_sha256` |
| `approval.by`, `approval.date`, `approval.map_sha256` | strings | for `apply` | empty | set after the owner of the mail approved the mapping table; empty means "not approved" (`mail.mapping_not_approved`); `map_sha256` must equal the value of the mapping as it is now (`mail.mapping_changed`) |
| `state_dir`, `report_dir` | path | no | as for `scan` | as for `scan`; may not overlap a mirror or the key table |
| `limits.max_mails` | integer | no | `0` (none) | upper bound of mails uploaded by one `apply` run; `--max-mails` takes the smaller non-zero value. The first run into a mailbox needs a bound (`apply.first_run_unbounded`) |
| `limits.max_bytes` | integer | no | `0` (none) | upper bound of bytes uploaded by one run; `--max-bytes` likewise |
| `limits.max_original_bytes` | integer | no | `16777216` (16 MiB) | 1 to 16 MiB: larger originals are `skipped:too_large`, listed under `not_imported` with a warning each, and the run ends with exit code 1, unless `limits.max_large_original_bytes` takes them as large mails. Only below `mail` 0.14: from 0.14 on (on the ticket path) the module takes originals of any size as one upload and this limit does not apply |
| `limits.max_large_original_bytes` | integer | no | `0` (off) | above `max_original_bytes` and at most 1 GiB: originals up to this size go as large mails (the complete original, a `stripped` copy without the bodies of the parts over 4 MiB, and those parts decoded); larger ones are left out as above. Only below `mail` 0.14: from 0.14 on the tool cuts no mail. Enters `config_sha256` only when set |
| `limits.max_open_uploads`, `limits.max_staged_bytes`, `limits.report_max_age_h`, `limits.drift_percent` | integer | no | `80`, 4 GiB, `12`, `5` | as for `scan` |
| `limits.max_no_date` | integer | no | `100` | mails rejected with `mail.no_date` per run before the run stops with `apply.no_date_limit` (exit 3); `0`: no bound. These rejections do not count in the row of ten rejections. Not part of `config_sha256` |
| `texts.attachments` | mapping | for `mail texts` | none | where the texts already made for attachments lie and how to read them; see [Texts for mail attachments](#texts-for-mail-attachments). Part of `config_sha256` only when present |

### Texts for mail attachments

`mail texts` ([running.md](running.md#texts-for-mail-attachments)) reads, in every mail directory,
the directory `texts.attachments.dir`. Each regular file there is an attachment, the response of an
attachment (`<name><response_suffix>` beside a file `<name>`), or an ignored derived file (a name
ending in one of `ignore_suffixes`); directories and symbolic links are counted and never followed.
A response is a JSON document (or, with `plain_markdown`, a plain Markdown file; see below); the
pointers say where the Markdown and the outcome lie in it.

| Key | Type | Required | Default | Validation |
|---|---|---|---|---|
| `texts.attachments.dir` | string | no | `attachments` | plain file name; not `source.original` or `source.metadata` |
| `texts.attachments.response_suffix` | string | no | `.json` | end of a response file's name, at most 64 bytes, no `/` |
| `texts.attachments.md_pointer` | pointer | yes | — | JSON pointer to the Markdown (a string) |
| `texts.attachments.status_pointer` | pointer | no | none | JSON pointer to the outcome; when set, a response is usable only when the value there is the string `ok_status` |
| `texts.attachments.ok_status` | string | with `status_pointer` | — | the value of success; required exactly when `status_pointer` is set |
| `texts.attachments.errors_pointer` | pointer | no | none | JSON pointer to the errors of the conversion; a response is usable only when nothing is there, or an empty list or string |
| `texts.attachments.filename_pointer` | pointer | no | none | JSON pointer to the file name the response was made for; when the response names one (not empty), its last path component must equal the attachment's name, case ignored, else `name_mismatch` (guards against a stale response beside a replaced file) |
| `texts.attachments.tool` | string | yes | — | sent as `tool` with `dms:render`; at most 200 bytes |
| `texts.attachments.tool_version` | string | no | none | sent as `toolVersion` when set; at most 200 bytes |
| `texts.attachments.ignore_suffixes` | list of strings | no | `[]` | ends of names of other derived files; counted per suffix, never read; not equal to `response_suffix` |
| `texts.attachments.stages` | mapping | no | `{}` | media type (lower case, without parameters) → stage family of `dms:render`: `docling`, `ocr`, `convert`, `text`, or `none` (no text for that type). Without an entry, PDF and the Office Open XML formats (`.docx`, `.xlsx`, `.pptx` types) go to `docling` and every other type is counted as `stage_unsupported` |
| `texts.attachments.max_response_bytes` | integer | no | `4194304` (4 MiB) | 1 to 16 MiB: larger response files are `too_large` |
| `texts.attachments.plain_markdown` | boolean | no | `false` | when `true`, a response file that does not parse as JSON is taken as plain Markdown as a whole (see below). Part of `config_sha256` only when `true` |

A response is usable when it is JSON (or, with `plain_markdown`, a plain Markdown file; see below),
the status and errors pointers (when set) say success, and the Markdown is not empty (also after
reduction to plain text), holds no `data:` address and no image reference (`![`), and (with
`filename_pointer`) names the attachment's file. Otherwise its reason is counted: `unreadable`,
`too_large`, `not_json`, `not_utf8` (with `plain_markdown`), `status`, `errors`, `name_mismatch`,
`empty`, `data_image`, `image_ref`; an attachment without a response counts as `no_response`.

Some converter runs write the plain Markdown output under the response file's name instead of the
JSON answer. With `plain_markdown: true` such a file is taken: a response file that does not parse as
JSON is read as UTF-8 and its whole content is the Markdown. Valid JSON of any form (an object, but
also `null`, a number, a string or a list) is evaluated as JSON exactly as without the option. A
leading UTF-8 byte order mark is dropped first (a response with one is still read as JSON). A file
whose first character other than white space is `{` but that does not parse (a truncated or garbled
response) stays `not_json`. The status, errors and file name pointers do not apply to a plain file;
`tool` and `tool_version` are sent as for a JSON response; `max_response_bytes` and the Markdown
checks above (`empty`, `data_image`, `image_ref`) apply. A file that is not valid UTF-8 is counted as
`not_utf8`. An empty file, or one that holds only white space or only the byte order mark, is
`not_json` without the option and `empty` with it. Without the key (or with `false`) a file that is
not JSON stays `not_json`. The reports count the plain files separately
(`attachments.usable_plain`, `texts.would_write_plain`; both 0 without the option).

With the option on, any response file that does not parse as JSON, is valid UTF-8 and does not
begin with `{` is sent as a text when it passes the Markdown checks: an error page, a log or a stale file under the response's
name as well as a real conversion. No status, errors or file name guard applies to it. Proceed
like this:

1. Run `mail texts simulate` without the option and read `attachments.unusable.not_json`: these
   are the candidates.
2. Switch the option on only for holdings whose plain files came from the converter.
3. Run `mail texts simulate` again and compare `attachments.usable_plain` and
   `texts.would_write_plain` with the count from step 1.

Switching the key on or off changes `config_sha256`, so `mail texts apply` needs a fresh simulate
report afterwards.

Example for the JSON answer of docling-serve (`{document: {md_content, …}, status, errors, …}`), with
the response stored as `<name>.md` beside each attachment and two other derived files:

```yaml
texts:
  attachments:
    dir: attachments
    response_suffix: ".md"
    md_pointer: /document/md_content
    status_pointer: /status
    ok_status: success
    errors_pointer: /errors
    filename_pointer: /document/filename
    tool: docling-serve
    ignore_suffixes: ["-import.md", ".error.md"]
```

Texts a document converter made for images are sent only with an explicit `stages` entry. Which
family takes images depends on the `dms` version: `dms` 0.4.x takes them only in the OCR family
(`stages: { image/jpeg: ocr }`); `dms` 0.5.0 uses docling for every media type and refuses the stage
`ocr` (`dms.bad_stage`), so there the entry is `stages: { image/jpeg: docling }`.

### Map lines

For each folder `<mirror>/<account>/<folder>` found two levels below a mirror, the matching line with
the fewest `*` applies. Two matching lines with the same number of `*` are `config.map_ambiguous`
(both lines are named). A line that matches no folder is reported as `config.map_unused` (a warning).
A folder that no line matches is **not mapped**: it is listed in the mapping table with its counts,
but no file below it is opened and nothing is imported. One mailbox per account is the usual form:

```yaml
map:
  - { source: "current/alice/*", mailbox: 00000000-0000-4000-8000-0000000000a1 }
  - { source: "current/alice/OUTBOX", mailbox: 00000000-0000-4000-8000-0000000000a1, folder: Sent }
  - { source: "current/alice/DRAFT", mailbox: 00000000-0000-4000-8000-0000000000a1, kind: drafts }
```

### Target folder and kind

On kernels from 0.12 on, `mail:import` freezes every mail with its attachments, **except** when its
target folder is named `Trash`, `Junk` or `Drafts` (compared without case and surrounding white
space); the module decides by the folder name alone, and folder and flags of a frozen mail never
change. The tool therefore checks every folder found that is imported (mapped, not `skip`, and for
`trash`, `junk`, `drafts` only when its `include` switch is on) with its target folder (`folder` of
the line, else the source folder's name):

- `kind: trash`, `junk` or `drafts`: the target folder must be `Trash`, `Junk` or `Drafts`
  respectively;
- `kind: normal`: the target folder must be none of the three.

A folder that does not fit is reported by `mail check` and `mail simulate` as the warning
`config.kind_folder_mismatch` with the line number and the number of folders (no names); the count
report has `kind_folder_mismatch: {folders, lines}` and the mapping table marks the rows.
**On the ticket path `mail apply` stops with `config.kind_folder_mismatch` (exit 2)** before anything
is written: otherwise a draft under a folder named in another language would freeze for good, or an
ordinary mail in a folder named `Trash` would stay unprotected and get no archive PDF. On the upload
path of kernel 0.11 it stays a warning. Folders excluded by `include` (the default), unmapped folders
and `skip` lines are never checked; with `--only` only that account's folders count.

Remedy: when the line has no `*` in its folder part, set `folder` in that line. When it has one,
`folder` would apply to every folder the line matches: add an own, more specific line for the folder
(`<mirror>/<account>/<folder>` with `folder` and the fitting `kind`); it wins because it has fewer
`*`. A new line changes `map_sha256` and needs a new approval.

### `map_sha256`

The approval is bound to `map_sha256`, the SHA-256 over the mapping: the map lines, the `include`
switches, the mirror names in rank order, `source.no_date`, `source.flags_pointer` and
`source.received_at_pointers`, **and the list of mapped folders as found** (source, line, mailbox,
target folder, kind). A folder that a line with `*` maps after the approval (a new account, a new
folder) changes the value, so `apply` stops with `mail.mapping_changed` until the new mapping table is
approved; a new folder that no line maps does not change it. With `--only <account>` the value covers
that account's folders and names the account, so an approval for an `--only` mapping table fits only
runs with the same `--only`. Paths, limits and the approval itself are
not part of it. `mail
simulate` and `mail check` print it, and the mapping table names it.

## Overlap

`state_dir` and `report_dir` may not lie in a source or text directory (for mail: a mirror or the key
table), contain one, or equal one.
The check runs on resolved paths (also for directories that do not exist yet) and again by device and
inode of every ancestor, so bind mounts and symlinked parents are caught. The token file is not part
of the check; keep it outside the source anyway.

## Example

```yaml
version: 1
kind: scan
target:
  server: https://core.example
  tenant: example-tenant
  token_file: ~/.config/i3cm-import/scan.token
  source: 00000000-0000-4000-8000-000000000001
  source_room: 00000000-0000-4000-8000-000000000002
source:
  dirs: [/srv/scans]
  exclude_dirs: ["_overviews", "archive/2019"]
texts:
  sources:
    - dir: /srv/texts-a
      form: sidecar_json
      stage: docling
      tool: docling-serve
      fields:
        sha256: /source_sha256
        bytes: /source_bytes
        tool_version: /service_version
limits:
  max_files: 500
```

Use a separate `state_dir` per target (server and scan source): a state belongs to one kind, tenant
and target (`state.mismatch` otherwise).
