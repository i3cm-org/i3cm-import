# Running

## Commands

```text
i3cm-import scan check    --config FILE
i3cm-import scan simulate --config FILE
i3cm-import scan apply    --config FILE [--accept-skips] [--retry-rejected] [--max-files N] [--max-bytes N]
```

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
| 1 | Finished; at least one entry or text was rejected or left open in this run; `simulate`: the report lists errors. | read the report and the log; rejected entries are tried again only with `--retry-rejected`, open ones by every run |
| 2 | Configuration, overlap, precondition or check failed; nothing was written to the target. | fix the named cause (the log line carries the remedy) |
| 3 | The run stopped; the state is valid. | fix the cause if one is named, then run again; the run continues where it ended |

Entries rejected by earlier runs and not tried again do not make a run end with 1.

## Output and logs

- **stdout:** the result of `check` (`kernel:`, `upload_path:`, `ticket_param:` on the ticket path,
  `delete:`, `module dms:`, `module mail:`, `source_room:`).
- **stderr:** the event log, one line per event:

  ```text
  2026-01-31T10:00:00Z WARN rejected path=3f9a0c1d2e4b5a69 code=dms.bad_params http=400
  2026-01-31T10:00:05Z ERROR stop code=apply.drift | The source changed more than limits.drift_percent allows since the report. Remedy: Run simulate again.
  ```

  Fields: time (UTC), level, event, then optionally `path=` (salted path hash), `code=`, `http=`,
  `object=` (document id), `at=` (key path or context). For an own code, explanation and remedy follow
  after `|`. Events: `retry`, `check`, `report`, `imported`, `rejected`, `open`, `changed`,
  `text_rejected`, `complete_lost`, `stop`, and a `progress` line at most every 30 seconds during the
  walk, hashing and the snapshot.
- The log never contains paths, file names, tokens or the kernel's texts. Collect stderr if you want
  to keep the log; the tool writes no log file of its own.

## Reports

`simulate` and `apply` write two files with the same numbers to `report_dir` (mode 600):
`scan-simulate-<YYYYMMDDTHHMMSSZ>.json` and `.md`, and `scan-apply-<…>.json` and `.md`. The Markdown
form shows the numbers as tables and counts the entries instead of listing them.

| Field | Content |
|---|---|
| `tool`, `command`, `at`, `config_sha256` | what ran, when, with which configuration |
| `kernel` | `version`, `revision`, `upload_path` (`v0.11` or `v0.12`), `delete`, `ticket_param` |
| `modules` | versions of `dms` and `mail` (`unknown` when the kernel does not name them) |
| `target` | `tenant`, `source`, `source_room` |
| `errors` | report errors (`snapshot.*`, `source.dir_unreadable`, with a path hash or object id); must be empty for `apply` |
| `counts` | `seen`, `new`, `known`, `rejected`, `duplicate_target`, `duplicate_elsewhere`, `duplicate_source`, `skipped.{unreadable,too_large,empty}`, `symlink`, `excluded_dirs`, `name_lossy`, `other_files` (per extension), `target_unhashed` |
| `texts` | for new files: `usable` (per text source, tool and tool version), `unusable` (per reason), `missing`, `unindexed` |
| `text_candidates` | files already in the source room for which a usable text exists: `replace` (the document has a text) and `missing` (it has none). Counted only; the tool sends no text to these documents |
| `bytes_new` | bytes of the new files |
| `results` | `apply` only: `uploaded`, `created`, `existing`, `duplicate_elsewhere`, `rejected` and `open` (per code), `skipped_changed`, `text.{ok,present,none,skipped,rejected}`, `uploads_deleted`, `orphan_uploads`, `bytes_uploaded`, `deviation.{new_predicted,new_actual}`, `stopped` (the code that ended the run, or the run limit) |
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
- the table `orphan_upload`: uploads that could not be deleted and expire in the kernel.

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
| Open uploads of the account | `limits.max_open_uploads` (default 80; the kernel allows 100: kernel behaviour, not verified by this repository; see [decisions/0021](../decisions/0021-own-bound-on-open-uploads.md)) |
| Largest Markdown text | `texts.max_bytes` (default 4 MiB, at most 16 MiB); sidecar JSON at most 4 MiB |
| Snapshot | pages of 500 ids, batch reads of 200 |
| Kernel answer | at most 64 MiB |
| HTTP time limits | connect 20 s, read and write 600 s |
| Repeats | transient errors 5 times (2–32 s), "in progress" 5 times (5–120 s), staging limits once after 30 s |
| Run stops | 10 rejections in a row, 3 `rights.denied` in a row (separately for imports and texts), 5 `dms.md_present` in a row on documents just created |
| Simulate report | valid `limits.report_max_age_h` hours (default 12) |

On kernels with upload tickets the kernel adds its own limits: one upload token runs at most 8 uploads
at once (open sessions included), and the uploaded but not yet attached bytes and tickets per account
are bounded (default 8 GiB). These are kernel settings: kernel/module behaviour, see the [kernel docs](https://github.com/i3cm-org/i3cm-base/tree/main/docs); not verified by this repository.

Each `apply` hashes every file again (there is no hash cache, see
[decisions/0019](../decisions/0019-no-hash-cache-no-inventory.md)): a large source costs a full read per
run. Use `--max-files` / `--max-bytes` to keep a run short; the next run continues.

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

**From kernel 0.11 to a kernel with upload tokens (0.12 and later).** This path is built and tested
against the fake kernel, not yet run against a live kernel. Its text step is not yet adapted to
`dms` 0.5 (see step 4).

1. `scan check` must print `upload_path: v0.12` and a `ticket_param`. If it stops with
   `upload.param_unknown`, the kernel does not name a `dms` version from 0.5.0 on: ask the module
   maintainers for the parameter name and set `target.ticket_param`. If it stops with
   `upload.unsupported_kernel`, this version of the tool does not know the kernel's upload path:
   upgrade the tool. If it stops with `upload.bad_address`, the kernel's public address uses another
   host than `target.server`.
2. `delete: no` is expected: pickup tickets cannot be deleted, unused ones are counted as
   `orphan_uploads` and expire by themselves.
3. Run `scan simulate`; files already imported must appear as `known` or `duplicate_target`, not as
   `new`. Then `apply` as usual.
4. **Texts and `dms` 0.5.** If `check` prints `module dms:` 0.5.0 or later, the module's
   `dms:render` contract has changed: it refuses `mdplain` (`dms.bad_params`), derives the plain
   text itself, requires `contentHash` = `"sha256:<hex>"` of the rendered content (a mismatch is
   `dms.content_changed`, 409, nothing written) and may answer success with a `done` mark ("nothing
   stored, do not retry"). This version of the tool still sends `mdplain` and no `contentHash`, so
   every text would be rejected and ten in a row stop the run. Choose one of two ways:
   - **Postpone `apply`** until a tool version that follows the `dms` 0.5 contract is available
     (planned, [decisions/0024](../decisions/0024-render-contract-follows-dms-version.md)). This
     keeps the texts for the new scans.
   - **Import the scans without texts:** remove `texts.sources` from the configuration and run
     `simulate` again. Accept that this tool will not add texts to these documents later: without a
     text source each entry is finished with the text result `none:missing`, and no later run (also
     not with `--retry-rejected`, which only revives texts the kernel rejected) visits it again. Only
     the separate later step of [decisions/0018](../decisions/0018-texts-for-attachments-later-step.md)
     could add texts to documents that are already in the target.

   Texts that were already rejected with `dms.bad_params` before the run stopped can be sent again
   with `--retry-rejected` once the tool is adapted. With `dms` 0.4.x nothing changes.

The state stays valid across the upgrade. Uploads from the old path that were not yet imported are
discarded or sent again by the next run (an upload id from the old path is not a ticket;
the kernel is expected to refuse it with `ticket.invalid`, and the tool then looks for the document
in the snapshot and otherwise uploads the file again; ids older than a day are dropped at the start; how the kernel answers an old upload id is kernel/module behaviour, see the [kernel docs](https://github.com/i3cm-org/i3cm-base/tree/main/docs); not verified by this repository). A change of the
kernel's upload path never makes the tool switch paths in the middle of a run.

## Mail import (planned): the key table

The mail commands are not part of version 0.1. Their duplicate prediction will read a key table
(`mail simulate --keys FILE`; see
[decisions/0009](../decisions/0009-no-private-code-mail-keys-from-a-table.md)). **The table is
produced by an external tool that is not part of this repository**; the operator runs it and passes
its output. Only the format is fixed here:

- UTF-8, one line per message, five fields separated by a tab character:

  | Field | Content |
  |---|---|
  | `path` | path of the message's original file in the mirror tree |
  | `size` | size of the original in bytes (decimal) |
  | `sha256` | SHA-256 of the original, 64 hexadecimal digits, or empty |
  | `contentHash` | the duplicate key the `mail` module computes for the message |
  | `error` | an error id of the producing tool when it could not compute the key, else empty |

- A line with another number of fields, a non-numeric `size`, or a `sha256` that is neither empty nor
  64 hex digits stops the command with `keys.invalid` and its line number; the line's content is
  never printed.
- Lines are matched to messages by the path of the original (resolved on both sides). A `size` that
  differs from the file counts as `key_stale`; in `apply` a key is used only when its `sha256` equals
  the hash of the walk. Lines with an `error` are counted per error id; their messages count as
  `unpredicted`.
- The report names the SHA-256 and the number of lines of the table, and the label given with
  `--keys-label` (for example the version of the producing tool).
- Without `--keys` the report says "duplicates not predicted" (`prediction: none`), and the duplicate
  counts are absent rather than 0. `--upload-all` uploads every mapped message and leaves the decision
  to the kernel.

Keep the key table as private as the state: it holds plain paths.

## Upgrading the tool

Replace the binary, then run `scan check`. The state records the tool version that created it; a
newer tool keeps using an existing state of the same kind, tenant and target.
