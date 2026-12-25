# Running

## Commands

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

`simulate` and `apply` of both families also take `--rehash` (see [Hash cache](#hash-cache)). The
mail flags are described under [Mail import](#mail-import).

| Flag | Effect |
|---|---|
| `--accept-skips` | run although the simulate report lists skipped files (unreadable, empty, over 16 GiB) |
| `--retry-rejected` | send rejected entries, and texts the kernel rejected, again |
| `--max-files N`, `--max-bytes N` | bound this run (uploaded files, uploaded bytes); combined with `limits.max_files` / `limits.max_bytes` by taking the smaller non-zero value |

The order is always `check`, `simulate`, read the report, `apply`. See [../usage.md](../usage.md) for
a first run and [../agent-guide.md](../agent-guide.md) for the steps as a checklist.

## Exit codes

| Code | Meaning | What to do |
|---|---|---|
| 0 | Finished; nothing rejected or left open in this run. Also when a run limit was reached (`results.stopped` names it). | nothing, or run again for the rest |
| 1 | Finished; at least one entry or text was rejected or left open in this run, or content was left out as too large (`not_imported`, also in `simulate`), or the archive step or the freezing of the holding stopped during the run (`results.archive.stopped`, `results.archive.freeze_stock.stopped`); `simulate`: the report lists errors. | read the report and the log; rejected entries are tried again only with `--retry-rejected`, open ones by every run; for a stopped step the log line names the remedy |
| 2 | Configuration, overlap, precondition or check failed; nothing was written to the target. | fix the named cause (the log line carries the remedy) |
| 3 | The run stopped; the state is valid. | fix the cause if one is named, then run again; the run continues where it ended |

Entries rejected by earlier runs and not tried again do not make a run end with 1. A stop of the
archive step that is known before it starts (a kernel older than 0.11.1, or a `mail` module without
`storeArchivePdf`) is a warning with the code in `results.archive.stopped` and does not change the
exit code; every stop during the run does.

### Content left out is never silent

A mail original over `limits.max_original_bytes`, an archive PDF over 16 MiB (below `mail` 0.15) and a text response
over `texts.attachments.max_response_bytes` are not imported. Each one gets a warning line
`WARN not_imported path=<path hash> code=<code>` (`skipped.original_too_large`,
`skipped.archive_pdf_too_large`, `skipped.text_too_large`), the report lists each one under
`not_imported` (path hash, size, bound; for texts the attachment's SHA-256; the bound `limit` of
`mails_too_large` is `null` when the `mail` module takes originals of any size, that of
`archive_pdfs_too_large` when it takes archive PDFs of any size), the Markdown report
shows that section first, and the command ends with exit code 1. This holds for every run in which
such content is still left out, until the target takes it. The lists cover the whole walk, also
with `--only` or `--pending`. Archive PDFs count only in folders that get them (not trash, junk,
drafts) and only for mails that are not left out themselves. A text counts only when its
attachment document is already in the target and has no text yet; texts of mails not imported yet
show up once the mail is in the target.

### Large mails

From `mail` module 0.14 on, on the ticket path (kernel 0.12), the tool hands in every original as
one upload with the mailbox and nothing else, whatever its size: no mail is cut by the tool and none
is left out for its size (`limits.max_original_bytes` and `limits.max_large_original_bytes` do not
apply; the kernel's `maxSize` still does, as `upload.too_large`). A mail the module cannot read
itself (over 16 MiB, too many parts, nested too deep) is stored uncut and cut later by the module's
cutting drone: its answer says `cut: "pending"`, `waiting: "cut"`, `frozen: false`. Such a mail
counts as created and in `results.uncut` (and in `results.not_frozen.cut`); it has no archive task
until it is cut, so the archive step passes it over (`results.archive.skipped.waiting_cut`) and a
later run carries its archive PDF over once it is cut and frozen. `simulate` counts these mails as
`new`. With `mail` 0.14 archive PDFs stay bound to 16 MiB, as its `mail:storeArchivePdf` takes no
larger PDF. From `mail` 0.15 on (a pre-release of 0.15.0 counts as below), on the ticket path,
`storeArchivePdf` takes archive PDFs of any size: they go as uploads, none is left out for its size,
and only the kernel's `maxSize` applies (`upload.too_large`, a rejection with exit code 1).

Below `mail` 0.14 the following holds. The `mail` module reads at most 16 MiB of a mail. With `limits.max_large_original_bytes` set,
a larger original goes as three kinds of uploads: the complete original (stored unchanged as the
mail's content), a `stripped` copy in which the bodies of all leaf parts over 4 MiB are empty (the
module parses this copy), and those parts, decoded, named by their MIME path in IMAP style (`1`,
`1.2`, `2.1.3`) with size and SHA-256. A large part inside an attached mail cuts the whole attached
mail. Transfer encodings other than base64 and quoted-printable are passed on as they are. The
mail is read and cut before anything goes up: a mail that changed since the walk is booked as
changed; one with no part to cut or whose `stripped` copy would still be over 16 MiB is rejected
with `mail.too_large`, one with more than 100 parts to cut with `mail.too_many_parts`. These
rejections do not count in the row of ten; they are tried again with `--retry-rejected` or
`--pending`. After the import the tool discards the `stripped` upload, and the part uploads too when
the import did not succeed (where the kernel allows it; unused tickets are released from kernel 0.12.7
on). What cannot be discarded is an orphan with its size and counts for 24 hours in
`limits.max_staged_bytes` (ticket path) or `limits.max_open_uploads` (kernel 0.11): on an older kernel
a run with many large mails can therefore stop earlier with `apply.open_uploads`; go on when the
orphans have expired. The `stripped` copy and the parts count in `results.bytes_uploaded` but not in
`--max-bytes`, and the bound on open uploads is not checked before they go up. A large mail is held in memory while it is sent: plan for up to twice the
size of the largest original. `results.large` counts the large mails imported in a run. To bring
mails left out earlier: set the key and run `mail simulate`; the mails it now takes count as `new`
(no longer as pending), and a plain `mail apply` imports them. To work on them alone, pass the
pending list written *before* the key was set: `mail apply --pending <that list>`; the list written
with the key no longer names them.

### Pending lists and `--pending`

Every `mail simulate` also writes `mail-pending-<time>.jsonl` to `report_dir`: one JSON object per
line for everything still pending over all runs, with `kind` (`mail_too_large`, `mail_rejected`,
`archive_pdf_too_large`, `archive_pdf_rejected`), `path_hash`, and as far as known `sha256`, `size`,
`error_id` and the map `line`. Every `mail texts simulate` writes `mail-texts-pending-<time>.jsonl`
with `text_too_large` and `text_rejected` (`mail` is the mail's path hash, `sha256` the
attachment's). The counts by kind are in the report under `pending`. The lists hold hashes, sizes
and error codes only.

`mail apply --pending FILE` and `mail texts apply --pending FILE` work only on the mails (and their
archive PDFs or attachment texts) named in the list; rejected ones among them are tried again
without `--retry-rejected`. All other rules hold (approval, a fresh simulate report, run limits,
`--accept-skips`); the drift rule does not apply to such a run. Content that is still too large for
the target stays left out, with its warning and exit code 1, until the target takes it.
`--pending` cannot be combined with `--freeze-stock`. A list is read before any request; a line
that is no JSON object, has no path hash, or whose `kind` belongs to the other command
(`mail_*`/`archive_pdf_*` for `mail apply`, `text_*` for `mail texts apply`) ends the command
with `config.invalid` (exit code 2). Rejected archive PDFs (`archive_pdf_rejected`) are tried
again only together with `--archive-only`.

## Output and logs

- **stdout:** the result of `check` (`kernel:`, `upload_path:`, `ticket_param:` on the ticket path,
  `delete:`, `module dms:`, `module mail:`, `source_type:`, `source_room:`).
- **stderr:** the event log, one line per event:

  ```text
  2026-01-31T10:00:00Z WARN rejected path=3f9a0c1d2e4b5a69 code=dms.bad_params http=400
  2026-01-31T10:00:05Z ERROR stop code=apply.drift | The source changed more than limits.drift_percent allows since the report. Remedy: Run simulate again.
  ```

  Fields: time (UTC), level, event, then optionally `path=` (salted path hash), `code=`, `http=`,
  `object=` (document id), `at=` (key path or context). For an own code, explanation and remedy follow
  after `|`. Events: `retry`, `check`, `report`, `imported`, `rejected`, `open`, `changed`,
  `text_rejected`, `complete_lost`, `existing`, `stop`, and a `progress` line at most every 30
  seconds during the walk, hashing and the snapshot (with the counts `read` and `cached` while
  hashing).
- The log never contains paths, file names, tokens or the kernel's texts. Collect stderr if you want
  to keep the log; the tool writes no log file of its own.

## Reports

`simulate` and `apply` write two files with the same numbers to `report_dir` (mode 600):
`scan-simulate-<YYYYMMDDTHHMMSSZ>.json` and `.md`, and `scan-apply-<…>.json` and `.md`. The Markdown
form shows the numbers as tables and counts the entries instead of listing them.

| Field | Content |
|---|---|
| `tool`, `command`, `at`, `config_sha256` | what ran, when, with which configuration |
| `kernel` | `version`, `revision`, `upload_path` (`v0.11` or `v0.12`), `delete`, `ticket_param`, `render_form` (`dms-0.4`, `dms-0.5`, or `null` without text sources) |
| `modules` | versions of `dms` and `mail` (`unknown` when the kernel does not name them) |
| `target` | `tenant`, `source`, `source_room` |
| `errors` | report errors (`snapshot.*`, `source.dir_unreadable`, with a path hash or object id); must be empty for `apply` |
| `counts` | `seen`, `new`, `known`, `rejected`, `duplicate_target`, `duplicate_elsewhere`, `duplicate_source`, `skipped.{unreadable,too_large,empty}`, `symlink`, `excluded_dirs`, `name_lossy`, `other_files` (per extension), `target_unhashed`, `target_roomless` (documents of the target that name no readable room; they count as "elsewhere"). From `dms` 0.7 on every file in `duplicate_elsewhere` becomes a second document: look at this count before `apply`, above all after a state was lost |
| `texts` | for new files: `usable` (per text source, tool and tool version), `unusable` (per reason), `missing`; `unindexed` and `no_markdown` (sidecars without their Markdown file, whatever file they name); `late` (known files whose document this tool created without a text and which get a text now, see below) |
| `text_candidates` | files already in the source room for which a usable text exists: `replace` (the document has a text) and `missing` (it has none). Counted only; the tool sends no text to these documents |
| `bytes_new` | bytes of the new files |
| `hashing` | `read` (files read and hashed) and `cached` (hashes taken from the hash cache) |
| `results` | `apply` only: `uploaded`, `created`, `existing`, `duplicate_elsewhere`, `rejected` and `open` (per code), `skipped_changed`, `text.{ok,present,none,skipped,rejected,late,done}` (`none` per reason, for example `not_renderable`; `skipped` per code, for example `object.frozen`; `done` per mark), `uploads_deleted`, `orphan_uploads`, `bytes_uploaded`, `deviation.{new_predicted,new_actual}`, `stopped` (the code that ended the run, or the run limit) |
| `entries` | one per walked file: `path_hash`, `sha256`, `status`, `text`; in `apply` also `result` (`stage`, `import`, `text`, `error_id`) |

Reports contain file hashes (SHA-256 of the content) and salted path hashes, never paths or names.
A file hash still identifies a known file; treat reports as internal.

## State

`state_dir` holds `lock` and `state.sqlite` (with SQLite's `-wal` and `-shm` files), mode 600 in a
directory with mode 700:

- the table `meta`: schema, tool version at creation, kind, tenant, target (`<server>#<scan source>`),
  the salt of the path hashes;
- the table `entry`: one row per file hash with the plain path, the stage and the results (see
  [../architecture.md](../architecture.md#the-life-of-an-entry));
- the table `orphan_upload`: uploads that could not be deleted and expire in the kernel;
- the table `hash_cache`: per plain path the size, modification and change time, device, inode and
  SHA-256 of the last hashing (see [Hash cache](#hash-cache)).

The state is the only place with plain paths and the kernel's full error answers. On kernels with
upload tickets it also holds the pickup tickets of files not yet imported; they are bearer credentials
for up to 24 hours. Keep `state_dir` private and back it up like the configuration. Deleting the state
is safe for the target (the kernel refuses duplicates), but the next run uploads every file that is not
predicted as a duplicate again, loses the history of rejections, and draws a new salt, so path hashes
in old reports no longer match.

A second command on the same state while one runs ends with `state.locked` (exit 2). `check` does not
open the state.

## Limits

| Limit | Value |
|---|---|
| Largest file | 16 GiB (larger files are `skipped:too_large`); on the ticket path also the kernel's `maxSize` (`upload.too_large`) |
| Single upload | up to 64 MiB in one request; larger files in parts of 8 MiB |
| Open uploads of the account | upload path of kernel 0.11: `limits.max_open_uploads` (default 80; the kernel allows 100: kernel behaviour, not verified by this repository; see [decisions/0021](../decisions/0021-own-bound-on-open-uploads.md)) |
| Unconsumed ticket bytes | ticket path: `limits.max_staged_bytes` (default 4 GiB, at most 8 GiB), see below and [decisions/0031](../decisions/0031-own-bound-on-staged-bytes.md) |
| Largest Markdown text | `texts.max_bytes` (default 4 MiB, at most 16 MiB); sidecar JSON at most 4 MiB |
| Snapshot | pages of 500 ids, batch reads of 200 |
| Kernel answer | at most 64 MiB |
| HTTP time limits | connect 20 s, read and write 600 s |
| Repeats | transient errors 5 times (2–32 s), "in progress" 5 times (5–120 s), staging limits once after 30 s |
| Run stops | 10 rejections in a row, 3 `rights.denied` or `room.unknown` in a row (separately for imports and texts), 5 `dms.md_present` in a row on documents just created |
| Simulate report | valid `limits.report_max_age_h` hours (default 12) |

On kernels with upload tickets the kernel adds its own limits: one upload token runs at most 8 uploads
at once (open sessions included), and the uploaded but not yet attached bytes and tickets per account
are bounded (default 8 GiB). These are kernel settings: kernel/module behaviour, see the [kernel docs](https://github.com/i3cm-org/i3cm-base/tree/main/docs); not verified by this repository.

On the ticket path the tool counts, before every upload, the bytes of its own unconsumed tickets:
entries holding a ticket or session in stage `seen` or `uploaded`, plus orphans younger than 24
hours (with their size; orphans recorded by older versions count with 0). If the next upload would
go beyond `limits.max_staged_bytes`, the run stops with `apply.open_uploads` (context
`limits.max_staged_bytes`, exit 3). While the tool holds no unconsumed ticket an upload is always
allowed, also one larger than the bound. From kernel 0.12.7 on a ticket not
consumed (a duplicate, a rejection) is released at once; on older kernels it binds its bytes for up to
24 hours. The kernel counts all tickets of the
account, also those of other programs under the same account and those of a lost state, so the own
count is a lower bound.

### Hash cache

The state keeps the SHA-256 of every file it hashed, together with the file's size, modification
time, change time, device and inode ([decisions/0025](../decisions/0025-hash-cache-in-the-state.md)).
A later `simulate` or `apply` opens every file as before, compares these values with the open file,
and reads the content again only when one of them differs. So an `apply` right after its `simulate`,
and a nightly run over a source that barely changed, read only new and changed files. The report
counts both kinds (`hashing.read`, `hashing.cached`).

- A cached hash is stored only when the file did not change while it was read, and not when its
  modification or change time lies within 2 seconds of now (a change in the same clock tick would
  keep the stamp).
- A file the kernel finds changed after the upload (`skipped:changed`) loses its cache row.
- `--rehash` ignores the cache for one run and reads every file again (the rows are renewed). Use it
  after restoring files with their old times, or when the source lies on a file system that does not
  keep change times.
- The cache never decides alone: the kernel still checks every upload against the announced hash.

Use `--max-files` / `--max-bytes` (`--max-mails` for mail) to keep a run short; the next run
continues.

### Texts that become usable later

A file imported while no usable text existed for it (text result `none:<reason>`, for example after a
wrong `sidecar_suffix`) gets its text in a later run once one exists: when this tool created the
document, the document is still in the scan source and has no text there
([decisions/0027](../decisions/0027-late-texts-for-own-documents.md)). `simulate` counts these as
`texts.late`, `apply` the texts attached as `results.text.late`. Documents that existed before
get no text from this tool. A document found in the target after an import without an answer counts as
this tool's; when several there have the content, the text is rejected with
`texts.ambiguous_document` until one is left.

## Repeated runs

To pull in scans that arrive later, run the three commands in sequence, for example nightly from cron
or a systemd timer:

```sh
#!/bin/sh
# import-scans.sh: one pass; exit code of the first step that fails
CFG=/etc/i3cm-import/scan.yaml
i3cm-import scan check    --config "$CFG" || exit $?
i3cm-import scan simulate --config "$CFG" || exit $?
i3cm-import scan apply    --config "$CFG"
```

- Run under an account without write access to the source, with `HOME` set (or use absolute paths
  instead of `~`).
- `simulate` right before `apply` keeps the drift small; files that arrive in between count against
  `limits.drift_percent`. With a source that grows steadily, `apply.drift` (exit 2) only means "run
  again".
- Skipped files (unreadable, empty, too large) block an unattended `apply` until someone looks at them
  or the job passes `--accept-skips` deliberately.
- Overlapping jobs are safe: the second one ends with `state.locked`.
- Alert on exit 1 (rejections or open entries), 2 and 3. Exit 3 after a kernel or network problem
  needs no action other than the next run.
- Set `target.source_room` for continuous use, so that moving the scan source does not change what
  counts as "already there".

## Upgrading the target kernel

After every kernel or module update, run `scan check` before the next `apply` and compare its output
with the previous one.

**From kernel 0.11 to a kernel with upload tokens (0.12 and later).**

1. `scan check` must print `upload_path: v0.12` and a `ticket_param`. If it stops with
   `upload.param_unknown`, the kernel does not name a `dms` version from 0.5.0 on: ask the module
   maintainers for the parameter name and set `target.ticket_param`. If it stops with
   `upload.unsupported_kernel`, this version of the tool does not know the kernel's upload path:
   upgrade the tool. If it stops with `upload.bad_address`, the kernel's public address uses another
   host than `target.server`. If it stops with `tenant.upgrade_pending`, the tenant is still closed
   after the upgrade: wait and try again.
2. `delete: no` is expected: it speaks of the upload path of kernel 0.11. Unused pickup tickets are
   released from kernel 0.12.7 on (`uploads_deleted`); on older kernels they are counted as
   `orphan_uploads` and expire by themselves.
3. `check` prints `render_form`: `dms-0.5` for `dms` 0.5.x to 0.7.x (the same contract). With text sources and a `dms` version
   this tool does not know a form for, `check` stops with `texts.render_contract_unknown`; then use
   a tool version that knows the contract, or remove `texts.sources` to import without texts (a
   later run with text sources attaches them to the documents this tool created, see
   [Texts that become usable later](#texts-that-become-usable-later)).
4. Run `scan simulate`; files already imported must appear as `known` or `duplicate_target`, not as
   `new`. `counts.target_roomless` counts documents that name no readable room; report it together
   with any `snapshot.*` error. Then `apply`, first with a small `--max-files`.
5. Under `dms` 0.5 and later the text step sends `contentHash` instead of `mdplain`. Texts rejected with
   `dms.bad_params` by an older tool version go out again with `--retry-rejected`. Texts answered
   with `object.frozen` stay open and are sent again by the next run; three in a row stop the run
   with `texts.frozen_not_derivable` (the account lacks `derive` on the documents, see
   [../tenant-admin/setup.md](../tenant-admin/setup.md)). `dms.not_renderable` means the module keeps
   no text for that media type (`none:not_renderable`).

The state stays valid across the upgrade. A `simulate` report made before the upgrade does not serve
an `apply` after it: `apply` compares kernel version, upload path, render form and the versions of
`dms` and `mail` with the report and stops with `apply.no_report` (context `kernel`) when one
differs; run `simulate` again. Uploads of the old path that were not yet imported are dropped at the
start of the first `apply` on the ticket path, without a request (they expired with the upgrade),
and the files are uploaded again. A change of the kernel's upload path never makes the tool switch
paths in the middle of a run.

## Mail import

Mails come from mirror trees ([decisions/0013](../decisions/0013-mail-from-mirror-trees-only.md)):
`<mirror>/<account>/<folder>/…/<mail directory>/` with the original (`original.eml`) and its metadata
(`metadata.json`, or a YAML file such as `metadata.yaml`). Mail directories may be nested at any depth below a folder (for example by year and
sender); a directory that holds the original is a mail directory and nothing below it is looked at.
A directory name starting with a date `YYYY-MM-DD` gives the range `from`/`to` of a folder in the
mapping table; other names count as `undated`. The tool reads the originals and metadata only of
mapped folders.

### Steps

1. `mail check`: kernel, upload path, the `mail` module with `import`, and every mailbox of `map`
   (must be a readable `mail:Mailbox` with a room; `target.mailbox_not_readable`). It prints
   `mailbox <id>: room <room>`, the number of folders per state and `map_sha256`.
2. `mail simulate [--keys FILE]`: writes the count report `mail-simulate-<…>.json`/`.md` and the
   **mapping table** `mail-mapping-<…>.json`/`.md`: one row per folder found, with the plain
   source (`<mirror>/<account>/<folder>`), its state (`mapped`, `unmapped`, `skip`, `excluded`), the
   map line, mailbox, target folder, kind, mails, bytes, date range and, for mapped folders, the
   classification counts. The mapping table holds plain account and folder names and stays in
   `report_dir`; it is meant for the owner of the mail.
3. The owner decides on every row. Then set `approval.by`, `approval.date` and
   `approval.map_sha256` (the value of the table) in the configuration. Any later change of the
   mapping needs a new approval ([decisions/0014](../decisions/0014-mapping-approval-bound-to-hash.md)).
4. `mail simulate` again (the approval is not part of `config_sha256`, but a changed mapping is), then
   `mail apply --max-mails 20` for the first run into each mailbox, then `mail apply` for the rest.

To go account by account (for example from a driver script on a slow network file system), run the
same steps with `--only <account>` each: `mail simulate --only alice`, approve the map_sha256 of that
mapping table, `mail apply --only alice`. Each run walks only that account's tree; reports of other
accounts in `report_dir` do not get in the way (apply picks the newest report with the same
configuration and the same `--only`).

`apply` checks the approval before it sends any request; then the report rules of `scan`
(freshness, `config_sha256`, empty `errors`, skipped mails need `--accept-skips`, drift). With
`--upload-all` the drift rule counts the predicted duplicates as work on both sides.

| Flag | Effect |
|---|---|
| `--keys FILE` | the key table (below); without it duplicates are not predicted |
| `--keys-label TEXT` | `simulate`: a label of the table for the report, for example the version of the producing tool |
| `--upload-all` | upload predicted duplicates too and leave the decision to the kernel (they come back as `existing`) |
| `--only ACCOUNT` | `simulate` and `apply`: walk only this account (the first level below a mirror), in every mirror. The mirror roots are not listed and other accounts are neither looked at nor counted, so a run costs only that account's tree. `map_sha256`, the drift rule and the first-run bound cover that account only. `apply --only A` takes only a simulate report made with `--only A`; `apply` without `--only` takes only a report without it (`apply.no_report` at `--only` otherwise). The approval must be for the mapping as the `--only` simulate shows it |
| `--max-mails N`, `--max-bytes N` | bound this run; the first run into a mailbox in which this tool has not created a mail yet needs a bound (`apply.first_run_unbounded`; mails booked as `existing` do not count) |
| `--archive-only` | import no mail; carry archive PDFs over to mails imported earlier (see [Archive PDFs](#archive-pdfs)); bounded by `--max-mails` / `--max-bytes`; no drift rule and no first-run rule |
| `--accept-skips`, `--retry-rejected` | as for `scan`; `--retry-rejected` also sends rejected archive PDFs again |

### Classification

Each mail of a mapped folder gets one status: `skipped:no_original` (metadata without original),
`skipped:too_large` (over `limits.max_original_bytes`), `skipped:unreadable`,
`skipped:metadata_unreadable` (the metadata file exists but cannot be read, is larger than 4 MiB or is
not JSON: its flags and received time would be lost for good, so the mail waits; like every skip it
blocks `apply` unless `--accept-skips` is given); a mail without a metadata file is imported without
flags and received time and counted as `metadata_absent`; `identical` (the same
bytes for the same mailbox came earlier in rank order; never uploaded); `known` (imported by an
earlier run); `rejected` (rejected by an earlier run); and with a key table `duplicate_source` (a mail
with the same key for the same mailbox came earlier in rank order), `duplicate_mailbox` (the key is in
the mailbox's room already); else `new`, marked `duplicate_elsewhere` when the key is in another room,
or `unpredicted` without a usable key.

### Import

Per mail: upload of the original as `message/rfc822`, then `mail:import` with `mailbox`, the upload
(or the ticket under `target.ticket_param`), `filename`, `folder` (the map line's `folder`, else the
source folder's name), `flags` and `receivedAt`. Flags come only from boolean `true` values at
`source.flags_pointer` (`seen` → `\Seen`, `replied` → `\Answered`, `flagged` → `\Flagged`, `draft` →
`\Draft`, `trashed` → `\Deleted`, `passed` → `$Forwarded`); the received time only from
`source.received_at_pointers`, sent in UTC
([decisions/0017](../decisions/0017-mail-metadata-flags-and-dates.md)). Without a received time the
module takes it from the headers.

| Answer | Result |
|---|---|
| success | `created`, or `duplicate_elsewhere` when the module names `duplicateOf`; warnings are counted, their texts stay in the state |
| `mail.duplicate` | `existing` with the id of the mail; the upload is discarded |
| `integrity.not_unique` | another import of the same mail won at the same time: with a key the mail is looked up in the mailbox's room and booked `existing` with its id; otherwise (or not found) the upload is discarded and the mail stays open for the next run, which then gets `mail.duplicate`. From `mail` 0.14 (an uncut mail has no key yet): an answer naming `params.existing` is booked `existing` with that id; one without it (the caller may not read that mail) is booked `existing` without an id and counted in `results.existing_unnamed` as well |
| `mail.no_date` | `source.no_date: skip`: rejected, counted as `no_date`, **outside the row of ten rejections** (neither counted nor resetting it); `limits.max_no_date` (default 100, `0` none) of them end the run with `apply.no_date_limit` (exit 3). `mtime`: sent once more with the file time of the original as `receivedAt`; when that succeeds only `no_date_mtime` counts; when it fails with another error it is an ordinary rejection, with `mail.no_date` again it counts as under `skip` ([decisions/0032](../decisions/0032-no-date-outside-the-row.md)). From `mail` 0.14 on the module takes such mails with the time of their import; the tool then looks for a valid date itself, before the upload, with the same outcome ([decisions/0038](../decisions/0038-undated-mails-from-mail-014.md)) |
| `mail.cannot_freeze` (kernel 0.12) | the account may not freeze in the room of the mailbox; nothing was created: the ticket is released (before kernel 0.12.7 counted as an orphan with its size) and the run stops (exit 3) |
| `mail.too_large`, `mail.too_many_parts`, `mail.unparsable`, `mail.bad_params` | rejected |
| `mail.not_a_mailbox` | the run stops (exit 3) |
| `dms.channel_paused`, `dms.channel_retired` (`dms` 0.6: the mailbox is a paused or retired channel) | the whole run stops (exit 3), also for the other mailboxes; the entry keeps its ticket and key. Have the mailbox activated, or take its lines out of `map` |

Under kernel 0.12 `mail:import` freezes the mail with its attachments and embedded mails and opens an
archive task, except in folders named `Trash`, `Junk`, `Drafts` and while an attachment waits for
TNEF. Its answer names `frozen` and `waiting` (`tnef`, `folder` or null); both are kept in the state
(`entry.frozen`, `entry.waiting`) and counted as `results.frozen` and
`results.not_frozen.{folder,tnef,other}` (from `mail` 0.14 also `cut`). Without these fields (kernel 0.11) the counters are absent.
From `mail` 0.16 on a mail stays open after its import, in every folder, and the module freezes it
once its work is done. The report then holds `results.waiting.{cut,tnef,recheck,archive,none,other}`
instead of the two: what the mails stored in this run wait for.
Before `apply` on the ticket path the target folders must fit the kinds of their lines
([configuration.md](configuration.md#target-folder-and-kind)).

`results` of `mail apply` hold `uploaded`, `created`, `existing`, `duplicate_elsewhere`, `rejected`
and `open` (per code), `skipped_changed`, `no_date`, `no_date_mtime`, `no_date_import_time` (from
`mail` 0.14: the module found no date where the tool did, stored with the time of the import; one
`WARN no_date_import_time` line per mail; not for mails stored uncut, for which the module gives no
warning), `warnings`, `frozen` and
`not_frozen` (kernel 0.12) or `waiting` (`mail` 0.16), `large`, `uncut` and `existing_unnamed` (from `mail` 0.14), `uploads_deleted`,
`orphan_uploads`, `bytes_uploaded`, `deviation`, `only`, `upload_all`, `archive_only`, `stopped`, and
with the archive step `archive` (below).

### Archive PDFs

With `source.archive_pdf` set, the archive PDF beside an original (a PDF/A copy of the message) is
carried over instead of being rendered again
([decisions/0026](../decisions/0026-archive-pdfs-carried-over.md)). After a mail is imported
(`created`, `duplicate_elsewhere`, or `existing` with an id), the file is uploaded unchanged as
`application/pdf` and stored with `mail:storeArchivePdf` (`status: done`, the SHA-256 of the
original, `filename: archive.pdf`, and `tool`, `toolVersion`, `pdfA` from `source.archive_meta`).

- A mail this run did not create is read first; when it already has an archive PDF nothing is
  stored. An archive PDF in the target is never replaced.
- `mail.not_waiting`: the mail is read; it counts as `existing` only when it has an archive PDF
  (`archivePdfAt`), else the archive PDF is rejected with `mail.not_waiting` (tried again with
  `--retry-rejected`). `mail.content_changed` (the mail's original is another
  variant), `mail.not_a_pdf`, `mail.too_large` and other refusals reject the archive PDF (exit 1);
  ten in a row stop the archive step.
- `mail.kernel_too_old` and `mail.not_archiver` answered during the run stop the archive step for
  the rest of the run; the mails go on, and the run ends with exit code 1. The step does not start
  at all against a kernel older than 0.11.1 or a `mail` module without `storeArchivePdf`: known
  before it starts, this is a warning, `results.archive.stopped` names the reason, and the exit code
  is not changed. Once fixed, run
  `mail apply --archive-only` to carry over the archive PDFs of the mails imported meanwhile.
- Files over 16 MiB are counted as `too_large`, mails without the file as `missing`; neither is
  uploaded.
- Each archive PDF is a state entry of its own (`<sha256>|<mailbox>|archive`) with the same resume
  and idempotency rules as a mail; archive entries do not count for the drift rule.

The rules above are those of the upload path of kernel 0.11 (`results.archive.contract:
mail-0.11`). On the ticket path the contract of kernel 0.12 applies, see below.

`simulate` counts the archive PDFs of the mapped mails (`archive_pdf.present`, `bytes`, `missing`,
`too_large`, and `excluded_folder`: files in lines of kind `trash`, `junk`, `drafts` that are
imported). `results.archive` of `apply` holds `contract` (`mail-0.11`, `mail-0.12` or `mail-0.16`), `stored`,
`existing`, `rejected` and `open` (per code), `too_large`, `missing`, `no_id`, `uploaded`,
`bytes_uploaded`, `skipped_changed`, `uploads_deleted`, `orphan_uploads`, `stopped`; under
`mail-0.12` and `mail-0.16` also `skipped` (per reason below), `sha_omitted`, `lost_race` and
`warnings`, and under `mail-0.16` `with_import`. Under
kernel 0.11 the account needs the `mail` module's `archiver` profile (or another profile that may
write the mail); for kernel 0.12 see [../tenant-admin/setup.md](../tenant-admin/setup.md#mailboxes).

#### Archive PDFs from mail 0.16 on

When the `mail` module offers `attachArchivePdf` on the ticket path (`results.archive.contract:
mail-0.16`), neither a frozen mail nor a task is needed, and the sections on kernel 0.12 and on
freezing the holding below do not apply
([decisions/0037](../decisions/0037-archive-pdf-with-the-import.md)):

- **New mails:** the archive PDF is uploaded before the import and goes along in the call
  (`archivePdf {ticket, sha256}`); counted in `stored` and in `with_import`.
- **The archive PDF never keeps the mail out.** When the module refuses it (`mail.not_a_pdf`,
  `mail.content_changed`, `mail.bad_archive_ref`, `mail.bad_params`), the mail is imported without it and the archive PDF is
  rejected (exit 1). After `module.timeout`, or when one of the two uploads was gone, the mail is
  imported alone and the archive PDF is handed over right after it. When the import had run through
  all the same, the mail is `existing` and its archive PDF is counted in `stored` and `with_import`.
  A mail left out for want of a date takes its archive PDF with it (`source.no_date: skip`).
- **Mails stored earlier**, open or frozen: `--archive-only` hands their archive PDFs over with
  `mail:attachArchivePdf`. The bound of the first run, `--retry-rejected` and the rules on variants
  (`skipped.other_variant`, `skipped.variant_unknown`) are those of kernel 0.12. A mail that has an
  archive PDF keeps it (`existing`); this is read before the upload. An archive PDF that is still open
  (work of the archive worker at a mail frozen earlier) is filled. A mail found as a duplicate while
  its archive PDF was already uploaded gets it in the same run.
- **Every folder:** mails in trash, junk and drafts folders get archive PDFs too
  (`archive_pdf.excluded_folder` is 0).
- `mail.not_importer` and `mail.kernel_too_old` stop the archive step for this run; the mails go on.
  `lock.held`, `version.changed` and a repeated `module.timeout` leave the entry open with its ticket:
  the next run of any kind goes on. Not readable: `skipped.unreadable` (the mail) or
  `skipped.task_unreadable` (its archive PDFs; three in a row end the step).
- `source.archive_meta` is not sent: the module takes no such values from an importer.
- The tool freezes nothing: `--freeze-stock` and `--freeze-preview` end with
  `archive.freeze_unsupported` (context `mail-0.16`).

#### Archive PDFs under kernel 0.12

Under kernel 0.12 `mail:import` freezes a mail and opens an archive task for it; an archive PDF is
then a frozen object of its own, stored only for a frozen mail with an open task, and never
replaced. The tool never computes an archive PDF and never reports a failed attempt: a mail it cannot
serve keeps its task for the module's archive worker
([decisions/0033](../decisions/0033-archive-step-under-frozen-mails.md)). Per mail, in the order of
the import:

1. **Work list:** mails imported (or found existing) with an id, whose archive PDF exists (at most 16
   MiB) and was not stored yet. Mails of lines with kind `trash`, `junk`, `drafts` never freeze and
   never get a task: passed over without a request (`skipped.folder`).
2. **Read ahead:** just before their turn, the next up to 200 mails are read in one batch read. Not
   readable → `skipped.unreadable`; an archive PDF that is part of the mail (`archivePdfAt`, mails
   imported before the upgrade) → `existing`, also when the mail has an open task (the tool never
   adds to an archive PDF); `frozen` missing → the archive step ends with `response.malformed` (the
   mails go on); not frozen and waiting for TNEF → `skipped.waiting_tnef`; not frozen and stored
   uncut (part `mail:CutRecord`, `mail` 0.14) → `skipped.waiting_cut`; not frozen →
   `skipped.not_frozen`. A mail this run imported is not read: `frozen: true` of the import answer
   leads straight to the upload; `frozen: false` to `skipped.folder`, `skipped.waiting_tnef`,
   `skipped.waiting_cut` or `skipped.not_frozen`.
3. **Variant:** `sha256` of the original is sent when the original in the mirror is byte for byte the
   mail in the target: the mail was imported by this tool, or the mail's `content.sha256` equals the
   original's hash. Otherwise `skipped.other_variant` (other bytes) or `skipped.variant_unknown` (no
   `content.sha256`), without an upload; with `source.archive_accept_other_variant: true` the archive
   PDF is taken without `sha256` (`sha_omitted`).
4. **Task before the upload:** kernels before 0.12.7 cannot release a ticket, so the tool uploads only for a task it read
   as `open` (`…/ends/archiveTask`, then the task). A `failed` task → `skipped.task_failed` (only an
   administrator's retry opens it again); no task and an archive copy → `existing`; no task and no
   copy → `skipped.no_task`; task not readable → `skipped.task_unreadable`. Three
   `skipped.task_unreadable` in a row end the archive step with `archive.task_unreadable` (the
   account probably lacks `mail:archiverRead`).
5. **Upload and `mail:storeArchivePdf`** with the ID of the mail. `mail.not_waiting`,
   `version.changed`, `object.not_found`, `rights.denied` and `room.unknown` are never repeated: the task is read again; an archive copy
   now → `existing` (a lost race when the tool had known the task as open, unless a
   `ticket.invalid` or a repeat after `module.timeout` came first for the entry), task `failed` or
   gone → `skipped.task_failed` or `skipped.no_task`, task still open → rejected with the code. Only
   rejections with `rights.denied` or `room.unknown` at an open task count, three in a row end the step (the account
   probably lacks `mail:archiverWrite` on the work room). `mail.not_frozen` → `skipped.not_frozen`.
   `module.timeout` is repeated once with the same key and body, then rejected. Five lost races in a
   row (a `stored` resets) end the step with `archive.worker_race`: an archive worker runs on the
   tenant.

Passed-over mails (`skipped.*`) are no end state: a ticket already uploaded is discarded (an orphan
with its size), and no entry is written with which a plain `mail apply` would start an upload; the
next `--archive-only` run looks at the mail again. Outside `--archive-only` the archive step starts
uploads only for mails the same run created (not for mails booked `existing` after
`mail.duplicate`), and otherwise carries on only entries that already hold a ticket, so every new
upload for an earlier mail goes through the bounded `--archive-only`. Rejected archive entries are
tried again only with `--archive-only --retry-rejected`. They never
lead to exit code 1 and count in no stop rule, except `task_unreadable`. Every stop of the archive
step (`results.archive.stopped`: `archive.task_unreadable`, `archive.worker_race`,
`response.malformed`, `mail.not_archiver`, three missing rights in a row, …) and every stop of
`freezeStock` (`results.archive.freeze_stock.stopped`) ends the run with exit code 1; only a stop
known before the step starts (see above) does not. When at least 20 and more
than a tenth of the frozen mails looked at had no task, `results.archive.warnings` names
`many_no_task`, and the Markdown report explains it: these mails cannot be served by this tool;
clear it up with the operator of the `mail` module.

#### Freezing the holding: `--freeze-stock`

Only with a `mail` module before 0.16; from 0.16 on the module freezes its mails itself.

Mails imported before the upgrade to kernel 0.12 are not frozen and have no archive task, so no
archive PDF can be carried over to them. Whether the kernel upgrade, the operator of the tenant, or
this tool freezes them is decided by the owner of the mails. The tool assumes none of it: it reads per
mail whether it is frozen and has an open task, and calls `mail:freezeStock` only with the switch
and the own consent ([decisions/0034](../decisions/0034-freezing-the-holding.md)).

**What `freezeStock` does.** freezeStock acts on all mails of the tenant that the account can read, and cannot be undone:

- it freezes received and sent mails, also those of the IMAP drone and of other imports, with their attachments, embedded mails and deposits;
- it deletes deposits (mail:Deposit) in the state preview and confirmed and sets deposits in the state queued to failed;
- on received mails with a TNEF attachment waiting it sets waitsFor and moves the attachments to the work room mail-work/tnef (these mails freeze only after the TNEF worker reported), and on sent mails it sets tnefStatus of waiting attachments to skipped;
- it opens an archive task for every frozen mail without an archive PDF;
- mails in Junk, Trash and Drafts are left out.

**Own consent.** The approval of the mapping covers the import only. `--freeze-stock` needs
`approval.freeze_stock.by` and `.date` (see [configuration.md](configuration.md)); set them only
after the owner of the mails decided that this account freezes the holding.

**Preconditions, in this order** (the first that fails ends the command with exit code 2 before
anything is written; 0 to 3 before any request): (0) no `--only`, else `config.invalid`
(`freezeStock` acts on the whole tenant); (1) `--archive-only`, else
`archive.freeze_unsupported`; (2) `--max-freeze <N>` greater than 0, in every run, else
`archive.freeze_unbounded` (`--max-freeze` without `--freeze-stock` is `config.invalid`); (3)
`approval.freeze_stock`, else `archive.freeze_not_approved`; (4) the other preconditions of
`mail apply` (approval of the mapping, report); (5) the ticket path (contract `mail-0.12`) and
(6) `freezeStock` in `GET /v1/modules`, else `archive.freeze_unsupported`.

**Run.** Pages of `freezeStock {limit, after}` from the cursor in the state. `--max-freeze <N>` is the
budget of mails `freezeStock` checks in this run: each page has the smaller of 100 and the rest of
the budget as its limit, and the budget drops by it. `--max-mails` and `--max-bytes` still count the
uploads of archive PDFs (an upload that ends as a lost race, a rejection or a passed-over mail uses
the budget as well); when they are reached the archive step ends and no further page is called.
`--freeze-stock` cannot be combined with `--only` (`config.invalid`): `freezeStock` acts on the whole
tenant. After every page its `next` is written to the state (`meta.freeze_stock_after`); a later run
goes on there; at the end of the tenant (`next: null`) the cursor is removed
(`meta.freeze_stock_done_at` set) and a further run starts at the beginning. When `next` has the form
of a UUID, the mails of the work list up to it (ordered by object id) are carried over after each
page; otherwise all pages come first. Mails of the work list behind the last page are worked on as
well: frozen ones are carried over, the others counted as `skipped.not_frozen` for a later run.

| Answer of `freezeStock` | Result |
|---|---|
| `rights.denied` | no further call (`freeze_stock.stopped`); the archive step goes on with the frozen mails |
| `module.timeout` | the cursor stays; once more with the same `after` and half the limit (a new key), which stays the limit for the run; its `next` becomes the cursor. A second timeout: no further call. `timeouts` counts every timeout; then the sums are lower bounds |
| `idempotency.in_progress` (after the repeats), `idempotency.conflict`, other refusals | no further call, the cursor stays |

`results.archive.freeze_stock` holds `pages`, `frozen`, `waiting`, `skipped` (sums of the answers),
`timeouts`, `done` and `stopped`. The account needs `mail:mailboxAdmin` for these runs only, assigned
for a limited time and withdrawn afterwards.

#### Dry run: `mail check --freeze-preview --max-freeze <N>`

Counts what `freezeStock` would do, without changing anything: pages of `freezeStock` with
`dryRun: true` from the beginning, within the budget `--max-freeze` (required). It reads no mails
and no deposits, opens no state and writes nothing. The first call is always a probe of one mail
(`{"dryRun": true, "limit": 1}`); every answer must repeat `dryRun: true`. An answer that does not
is taken as a real run: no further call, `archive.dry_run_unconfirmed` (exit 3), and the message
names how many mails it may have frozen at most (the limit of that call); report it at once. The dry
run never repeats a call: after a network error, a 5xx, 408 or 429, a busy code,
`idempotency.in_progress` or `module.timeout` it stops at once (exit 3) and names the limit of that
call as the most it may have touched. When a later page stops it, the sums of the pages confirmed
before are printed and marked partial. A
module that does not know the dry run or the operation answers the probe with `mail.bad_params` or
`mail.unknown_operation`: `archive.freeze_unsupported` (exit 2). Without the right to freeze:
`archive.freeze_denied` (exit 2; have `mail:mailboxAdmin` assigned for a limited time). Output:
`pages`, `checked`, `frozen`, `waiting`, `skipped`, `deposits.deleted`, `deposits.failed`, and
`complete` (`false` while the end of the tenant was not reached; then the numbers cover the checked
mails only). The dry run needs neither `approval.freeze_stock` nor the owner's decision; its numbers
are the basis of it.

**First run.** A stored archive PDF is frozen and never replaced: until a bounded `--archive-only` run
has stored one under this contract (`meta.archive_012_first_stored_at`; stores of a plain
`mail apply` for the mails it imported do not count), `mail apply --archive-only` needs `--max-mails`
greater than 0 (`apply.first_run_unbounded` at `archive`). Have the archive worker on the tenant
stopped while archive PDFs are carried over.

### Mail reports

The count report holds no plain names: `map_sha256`, `only` (with `--only`: the account as a salted
hash and `other_accounts: not walked`; else null), `prediction` (`keys` or `none`), `counts`
(as the classification, plus `symlink`, `name_lossy`, `other_files` and, with keys,
`target_unhashed`), `lines` (counts per map line), `unmapped` (folders, mails, bytes), `excluded`
(mails and bytes per `skip`, `trash`, `junk`, `drafts`), `flags` (`set` per flag, `dropped`
per `raw`, `unknown`, `not_boolean`, and `absent`: metadata read but nothing at `source.flags_pointer`, so a
wrong pointer shows up), `received_at` (`from_metadata`, `left_to_module`,
`unparsable`), `metadata_unreadable`, `metadata_absent`, `hashing`, `archive_pdf` (when configured),
`kind_folder_mismatch` (`folders`, `lines`: imported folders whose target folder does not fit the
kind of their line), `target_roomless` in `counts` (with keys: mails of the target that name no
readable room; they count as elsewhere), and with keys `keys` (`sha256`, `rows`, `matched`,
`label`), `key_errors` (per error id) and `key_stale`. `entries` carry `path_hash`, `sha256`, `line`
and `status`. Without a key table the duplicate counts are absent rather than 0, and the Markdown form
says "Duplicates not predicted".

### The key table

The duplicate prediction reads a key table (`--keys FILE`; see
[decisions/0009](../decisions/0009-no-private-code-mail-keys-from-a-table.md)). **The table is
produced by an external tool that is not part of this repository**; the operator runs it and passes
its output. Only the format is fixed here:

- UTF-8, one line per message, five fields separated by a tab character:

  | Field | Content |
  |---|---|
  | `path` | path of the message's original file in the mirror tree |
  | `size` | size of the original in bytes (decimal) |
  | `sha256` | SHA-256 of the original, 64 hexadecimal digits, or empty |
  | `contentHash` | the duplicate key the `mail` module computes for the message, with or without the prefix `mailv2:` |
  | `error` | an error id of the producing tool when it could not compute the key, else empty |

- A line with another number of fields, a non-numeric `size`, or a `sha256` that is neither empty nor
  64 hex digits stops the command with `keys.invalid` and its line number; the line's content is
  never printed. Empty lines are ignored. A table larger than 2 GiB is `keys.invalid` at `(size)`.
- Lines are matched to messages by the path of the original. A path below a configured
  `source.mirrors[].dir` is compared after that directory is resolved; other paths are compared as
  written. In `simulate` and in `apply` a key is used only when `size` and `sha256` equal the walk;
  otherwise the mail counts as `key_stale` and `unpredicted`. Lines with an `error` are counted per
  error id (ids outside letters, digits, `.`, `_`, `-` or longer than 64 characters as `invalid`);
  their messages count as `unpredicted`.
- Keys are compared in lower case and without the prefix `mailv2:`, on the table's side and on the
  side of the `contentHash` the module stores; a key with another prefix is compared as it is.
- With a key table the tool reads every `mail:Mail` of the target (pages of 500 ids, batch reads of
  200); mails without `contentHash` (nested messages) are counted as `target_unhashed`.
- The report names the SHA-256 and the number of lines of the table, the number of lines that matched
  a mail, and the label given with `--keys-label`.

Keep the key table as private as the state: it holds plain paths. It may not lie in `state_dir` or
`report_dir` (`config.overlap`).

### State of the mail commands

The mail commands keep their own state (kind `mail`, target `<server>#mail`); use a `state_dir` of
its own. An entry is one original for one mailbox (`<sha256>|<mailbox>`); the same mail for two
mailboxes is two entries. `mail texts` adds one entry per attachment document
(`text|<sha256>|<document id>`) in the same state; these entries never count for the drift rule or
the first-run bound of `mail apply`.

## Texts for mail attachments

The `mail` module stores every attachment of a mail as a document of its own. When the mirror holds,
beside each mail, the attachment files and a text a document converter already made for each of
them, `mail texts` attaches those texts to the attachment documents that have none, so that no
renderer has to compute them again
([decisions/0028](../decisions/0028-texts-for-mail-attachments.md)). It needs `texts.attachments`
in the configuration ([configuration.md](configuration.md#texts-for-mail-attachments)); it uploads
nothing and imports no mail.

### Steps

1. `mail texts simulate [--keys FILE] [--only ACCOUNT]`: walks the mapped folders as `mail simulate`
   does, finds the target mail of each mail directory, lists its attachment directory, hashes the
   attachment files (through the hash cache), reads the response files, reads the attachment
   documents of the mail from the target and pairs them. It writes the report
   `mail-texts-simulate-<time>.json`/`.md` and nothing to the target.
2. Read the report: `errors` must be empty; look at `pairing`, `texts.would_write` and the reasons.
   Many `attachments.unusable.not_json` may be plain Markdown files of earlier converter runs; see
   `plain_markdown` and the procedure for it in
   [configuration.md](configuration.md#texts-for-mail-attachments) before switching it on.
3. `mail texts apply --max-docs 20` for the first run (until the first text was stored a bound is
   required: `apply.first_run_unbounded`), then `mail texts apply`. `apply` needs the approval of the
   mapping and a simulate report of the same configuration and the same `--only` that is younger than
   `limits.report_max_age_h`, has no errors, and was made with the same key table (SHA-256 and lines,
   or none on both sides), the same kernel version, `dms` version and render form
   (`apply.no_report` at `--keys`, `kernel` or `render_form` otherwise).
4. `apply` plans first, exactly as `simulate` does, and writes nothing while it plans. Errors in the
   plan stop it (`apply.report_errors`). **Drift rule:** the texts planned now plus the texts finished
   since the report (a text planned again after a rejection counts once) may differ from the report's
   `texts.would_write` (plus `texts.rejected_before` with `--retry-rejected`) by at most
   `ceil(would_write × limits.drift_percent / 100)`, else `apply.drift`. Each response is read again
   just before its text is sent; one that is no longer usable is counted as
   `results.response_changed` and skipped.

| Flag | Effect |
|---|---|
| `--keys FILE` | the key table of the mail commands; needed to find mails another importer brought into the target |
| `--only ACCOUNT` | as for the mail commands; `apply --only A` takes only a report made with `--only A` |
| `--max-docs N` | send at most N texts in this run |
| `--max-bytes N` | send at most N bytes of Markdown in this run |
| `--retry-rejected` | send texts the kernel rejected again |
| `--rehash` | as for the other commands |

On the ticket path `mail texts` needs no `target.ticket_param`.

### Which mail, which document, which text

- **Mail:** a mail directory whose mail this tool imported (or found as existing) is matched through
  the state. Any other mail is found by its key in the room of its mailbox, with the key table and the
  mail snapshot as for the duplicate prediction. Without `--keys` such mails count as `unmatched`. A
  further mail directory that leads to the same target mail is counted as `same_target` and skipped
  only after an earlier one gave at least one pair with a usable response; until then each one is
  tried (its documents are then counted once per visit, a document decided with a usable response
  only once).
- **Document:** the attachments of the target mail are read
  (`GET /v1/objects/{mail}/ends/attachments`, batch reads). A local file and a document are paired
  only when the SHA-256 of the file equals the document's `contentHash` (`sha256:<hex>`). Names are
  never compared. Files without a document count as `unpaired_local`, documents without a file as
  `unpaired_target` (for example attachments of nested mails, or parts the module unpacked later).
  When the same bytes occur twice, each document gets the text of the first file with a usable
  response.
- **Text:** the response beside the file, if usable (see the reasons in
  [configuration.md](configuration.md#texts-for-mail-attachments)); with `plain_markdown` also a
  plain Markdown file under the response's name, without the guards of the JSON form (see
  [configuration.md](configuration.md#texts-for-mail-attachments)).
- **Write:** only to documents without `dms:md`, only when a stage family fits the document's media
  type (else `stage_unsupported`), only through `dms:render` with `outcome: ok`, `note: imported` and
  the configured `tool`/`tool_version`. The request form follows the `dms` version: `mdplain` for
  `dms` 0.4.x (also a kernel 0.11 that names no version), `contentHash` of the document for `dms`
  0.5.x to 0.7.x; any other version stops the command with `texts.render_contract_unknown` before anything is
  read.

| Answer of `dms:render` | Result |
|---|---|
| success | `ok`; with the mark `document_gone` rejected (`skipped:texts.document_gone`: deleted or, from `dms` 0.7 on, not readable by the account); with another `done` mark `done` (nothing stored, not repeated) |
| `dms.md_present` | `present` (never replaced); five in a row → `apply.text_race` |
| `lock.held` | pause 20 s, at most three tries, then `skipped:locked` (retried by the next run); five documents in a row → `apply.locked_in_a_row` |
| `version.changed` | the document is read again: with a text now → `present`; with other content → `skipped:changed` (counted as `results.changed`); unchanged → sent once more; a second `version.changed` → `skipped:conflict` (retried by the next run) |
| `idempotency.in_progress` (after its repeats), `idempotency.conflict` | left open, retried by the next run; five in a row → `apply.open_in_a_row` |
| `dms.content_changed`, `dms.stage_mismatch`, `dms.bad_params`, `rights.denied`, `room.unknown`, other 4xx | rejected (`skipped:<error_id>`); sent again only with `--retry-rejected`; ten rejections or three `rights.denied` or `room.unknown` in a row → `apply.rejected_in_a_row` |
| network, 5xx, 401/403 without `rights.denied` or `room.unknown` | stop as for the other commands |

The idempotency key of a text is
`op_key("mail-texts", tenant, document id, sha256, "render", "", <first 16 hex of sha256(md)>)`: a
changed response is a new request, not an idempotency conflict.

Only plain releases and release candidates `x.y.z-rc.N` count as known `dms` versions (`0.4.3`,
`v0.5.0`, `0.6.0-rc.1`), and the alpha and beta versions of 0.7 (`0.7.0-alpha.13`); a version with another
suffix such as `0.6.0-alpha.1` stops the command with `texts.render_contract_unknown`.

### Report of `mail texts`

Counts only; no paths, file names, folder or account names (with `--only` the account appears as a
salted hash as in the mail reports):

| Part | Counts |
|---|---|
| `render_form` | `dms-0.4` or `dms-0.5` |
| `keys` | SHA-256 and lines of the key table, or null |
| `mails` | `walked`, `skipped`, `identical`, `matched_state`, `matched_key`, `unmatched`, `same_target`, `target_unreadable`, `no_attachment_dir`, `attachment_dir_unreadable` |
| `attachments` | `local` (attachment files of every walked mail), `of_unmatched_mails`, `checked` (of matched mails), `unreadable`, `with_response`, `no_response`, `usable`, `usable_plain` (of `usable`: plain Markdown files; 0 without `plain_markdown`), `unusable` (per reason, for example `not_json`, `not_utf8`, `status`, `empty`; see [configuration.md](configuration.md#texts-for-mail-attachments)), `ignored` (per configured suffix), `other_entries` |
| `target_attachments` | `read`, `missing` (listed but not readable), `malformed` (an object without `id`, `parts` or `texts`: counted and left out), `unhashed` |
| `pairing` | `paired` (documents), `unpaired_local`, `unpaired_target` |
| `texts` | `already_text`, `no_text` (paired, but no usable response: per reason), `stage_unsupported`, `known` (stored or present in an earlier run), `rejected_before`, `would_write`, `would_write_plain` (of `would_write`: from plain Markdown files; 0 without `plain_markdown`), `bytes_md` |
| `by_extension` | per file type: a known lower-case extension from a fixed list (office, text, image, archive and mail types), `(none)`, or `(other)` for every other ending, so no part of a file name that merely contains a dot reaches a report: `local`, `paired`, `would_write` |
| `hashing` | `originals` and `attachments`: `read`, `cached` |
| `results` (`apply`) | `ok`, `present`, `done`, `not_renderable` (`dms` 0.5: no text for the media type, never sent again), `frozen` (`dms` 0.5: `object.frozen`, the text stays open for the next run), `locked`, `conflict`, `changed`, `response_changed`, `rejected` and `open` (per code), `sent`, `bytes_sent`, `drift` (`would_write_report`, `would_write_now`, `finished_since_report`), `stopped` |

Response files are evaluated and attachment files hashed only for mails whose target mail was found;
`attachments.local` and `by_extension.*.local` count the files of all walked mails.

## Upgrading the tool

Replace the binary, then run `scan check` (or `mail check`). A state written by 0.1.0 before the hash
cache existed gains the table `hash_cache` on first use. The state records the tool version that created it; a
newer tool keeps using an existing state of the same kind, tenant and target.
