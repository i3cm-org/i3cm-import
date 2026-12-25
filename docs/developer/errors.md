# Errors

Two kinds of codes appear in logs and reports:

- the tool's **own codes** (table `CODES` in `src/errors.rs`), each with a fixed exit code, a
  data-free explanation and a remedy;
- **kernel errors**, named by their `error_id`, or `http.<status>` when the answer has none, or
  `network` when there was no answer.

Explanation and remedy of every own code are listed in [agent-guide.md](../agent-guide.md#error-codes);
a test (`case_74_error_codes`) fails when a code of the table is missing there or its explanation
differs. This page groups the codes by when they occur and adds the classification of kernel errors.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Finished; nothing was rejected or left open in this run. Also a clean end at a run limit (`limits.max_files`, `limits.max_bytes`). |
| 1 | Finished; at least one entry or text was rejected or left open **in this run**. `simulate` ends with 1 when its report lists errors. |
| 2 | Configuration, overlap, precondition or check failed; nothing was written to the target. |
| 3 | The run stopped; the state is valid and the next run continues. |

## Own codes by occasion

Severity in `src/errors.rs`: `Exit2`, `Exit3`, `Warning` (logged, the run goes on) and `ReportError`
(recorded in the `errors` list of a report). A report error never ends a command by itself:
`simulate` writes the report and ends with 1, and a later `apply` refuses that report with
`apply.report_errors` (exit 2).

| Occasion | Codes | Exit |
|---|---|---|
| Configuration and local checks (every command) | `config.invalid`, `config.overlap`, `config.token_mode`, `config.token_missing`, `config.ca_unusable`, `source.unreadable` | 2 |
| Kernel checks (every command) | `target.unreachable`, `target.kernel_too_old`, `target.wrong_tenant`, `target.module_missing`, `target.source_not_readable`, `target.source_room_unknown` | 2 |
| Upload path (every command) | `upload.unsupported_kernel`, `upload.param_unknown`, `upload.bad_address` | 3 |
| Upload path, warning | `config.ticket_param_old_module` | — |
| State | `state.locked`, `state.mismatch` (2); `state.io` (3) | 2 / 3 |
| Preconditions of `apply` | `apply.no_report`, `apply.report_stale`, `apply.report_errors`, `apply.skips`, `apply.drift` | 2 |
| During `apply` | `apply.open_uploads`, `apply.text_race`, `apply.rejected_in_a_row` | 3 |
| Kernel answer of unexpected form | `response.malformed` | 3 |
| Report errors (`simulate` exits 1, `apply` refuses) | `snapshot.no_room`, `snapshot.malformed`, `snapshot.no_hash`, `source.dir_unreadable` | — |
| Mail: mapping (local checks) | `config.map_ambiguous` (2); `config.map_unused` (warning) | 2 / — |
| Mail: kernel checks | `target.mailbox_not_readable` | 2 |
| Mail: key table | `keys.invalid` | 2 |
| Mail: preconditions of `apply` | `mail.mapping_not_approved`, `mail.mapping_changed` (before any request), `apply.first_run_unbounded` | 2 |
| `mail texts`: configuration and kernel checks | `config.invalid` at `texts.attachments` (section missing), `texts.render_contract_unknown` | 2 |
| `mail texts apply`: preconditions | `mail.mapping_not_approved`, `mail.mapping_changed`, `apply.no_report` (also at `--keys`, `kernel`, `render_form`), `apply.report_stale`, `apply.report_errors`, `apply.drift`, `apply.first_run_unbounded` | 2 |
| `mail texts apply`: during the run | `apply.text_race`, `apply.rejected_in_a_row` (context `text`, `text rights.denied`), `apply.open_in_a_row`, `apply.locked_in_a_row` | 3 |

Notes:

- `check` also ends with exit 3 when the kernel refuses the token (401, 403, `auth.*`), keeps failing
  after the retries, or answers a probe in an unknown way.
- When the snapshot drawn again **during** `apply` has an error, the run stops with that code
  (`snapshot.*`) and exit 3, not as a report error.
- `apply.rejected_in_a_row` carries a context: none (ten import rejections in a row), `rights.denied`
  (three in a row, `room.unknown` included), `text` or `text rights.denied` (the same counts in the text step).
- `apply.open_uploads` carries the kernel code as context when the kernel refused
  (`upload.too_many_open`, `upload.staging_full`, `ticket.too_many`), none when the tool's own count
  reached `limits.max_open_uploads`.
- A log line of an own code repeats explanation and remedy after a `|`. Context is at most a key
  path, a line number or the names of overlapping keys, never a value.

## Kernel errors

`classify()` in `src/api.rs` reads the `error_id` first, then the status:

| Class | Error ids / statuses | Handling |
|---|---|---|
| Outcome | `dms.duplicate`, `mail.duplicate`, `integrity.not_unique`, `dms.md_present` | a result, booked and the run goes on |
| Changed | `upload.checksum_mismatch` | `skipped:changed`; the upload is discarded |
| In progress | `idempotency.in_progress`, `upload.completing` | repeated with the same key (5, 15, 30, 60, 120 s), then the entry stays open |
| Key conflict | `idempotency.conflict` | the entry stays open; report it |
| Upload gone | `upload.expired`, `upload.not_found`, `upload.consumed`, `ticket.invalid`, `upload.session_not_found` | look for the document in a fresh snapshot, else upload once more; after a `dms:import` without an answer in the same call the entry stays open for the next run instead |
| Upload incomplete | `upload.incomplete` | send the missing parts once |
| Upload broken | `upload.bad_part`, `upload.part_conflict`, `upload.bad_checksum`, `upload.part_too_large` | discard, upload once more |
| Wait for document | `lock.held`, `version.changed` | text step: a few tries, then `skipped:locked` / `skipped:conflict` |
| Transient | no answer, 5xx, 408, 429, `order.retry`, `tenant.busy`, `tenant.syncing`, `upload.too_many` | repeated (2, 4, 8, 16, 32 s), then stop (exit 3) |
| Open limit | `upload.too_many_open` (at once), `upload.staging_full`, `ticket.too_many` (after one repeat) | stop with `apply.open_uploads` (exit 3) |
| Rejected | `rights.denied`, `room.unknown`, `dms.bad_params`, `mail.bad_params`, `dms.stage_mismatch`, `dms.md_inline_image`, `dms.render_ok_without_texts`, `dms.no_content`, `dms.too_many_duplicates`, `mail.too_large`, `mail.too_many_parts`, `mail.unparsable`, `mail.no_date`, `upload.too_large`, `module.content_too_large`, `module.timeout` (after one repeat; on `dms:import` the entry stays open with ticket and key and counts in the row), any other 4xx | the entry (or text) is rejected; ten in a row, or three `rights.denied` or `room.unknown` in a row, stop the run |
| Halt | 401, 403, `auth.*`, `upload.bad_token`, `upload.wrong_tenant`, `module.inactive`, `module.unknown_operation`, `module.upgrade_pending`, `dms.bad_source`, `dms.bad_channel`, `dms.channel_retired`, `dms.channel_paused` (the entry keeps its ticket and key), `mail.not_a_mailbox`, `upload.unsupported_kernel`, `upload.param_unknown`, `upload.bad_address`, any other status | stop at once (exit 3) |

The mail commands handle some ids before this classification: `mail.duplicate` books `existing`;
`integrity.not_unique` books `existing` when the mail is found by its key in the mailbox's room, else
the entry stays open; `mail.no_date` is rejected, or repeated once with the file
time under `source.no_date: mtime`. In the archive step `mail.not_waiting` books `existing` only when the mail has an archive PDF (else it
rejects the archive entry), and
`mail.kernel_too_old` and `mail.not_archiver` stop the archive step only (the mails go on; during the
run the exit code becomes 1, known before the step starts it stays and a warning is logged); other
archive refusals (`mail.content_changed`, `mail.not_a_pdf`, `mail.too_large`) reject the archive
entry, and ten in a row stop the archive step, not the run.

What the tool keeps of a kernel error: the `error_id` and status go to log and report; the full
answer (with the kernel's `description`, `hint` and `params`) is written to the column `detail` of the
entry in the state only. The debug forms of requests, responses and errors show no header values and
no bodies.
