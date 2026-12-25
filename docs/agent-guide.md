# i3cm-import: guide for agents

This guide is for agents (and people) who run `i3cm-import` on behalf of an operator. It describes the
order of commands, the exit codes, every error code with explanation and remedy, and what the tool never does.
The configuration keys are in [operator/configuration.md](operator/configuration.md), reports and the
state in [operator/running.md](operator/running.md), the error codes grouped by occasion and the
classification of kernel errors in [developer/errors.md](developer/errors.md).

Status: upload tickets (kernel 0.12 and later) and the mail commands have been run against live
kernels, the upload path of kernel 0.11 only against the fake kernel ([README.md](README.md#status)); run
`scan check` and a small `apply --max-files` first. The text step speaks the `dms:render` contracts of `dms` 0.4.x
to 0.7.x; with another version the commands stop with `texts.render_contract_unknown`
(`check` prints `module dms:`). Against such a tenant, ask the operator whether to postpone `apply`
or to import without texts; without text sources the entries are finished with `none:missing`, and
a later run with text sources attaches texts to the documents this tool created that have no text
(counted as `texts.late`). See
[operator/running.md](operator/running.md#upgrading-the-target-kernel).

## Order of commands

1. `i3cm-import scan check --config FILE`: checks configuration, path overlap, token file, readable
   directories, the kernel (version, tenant, upload path, whether uploads can be deleted), the `dms`
   module and the scan source with its room. Writes nothing, creates nothing. Prints kernel version,
   upload path (`v0.11`, or `v0.12` with upload tickets and then also `ticket_param`), `delete: yes|no`, module versions (`unknown` when the kernel does not name them) and
   `source_room`. For continuous use, copy the printed room into `target.source_room`.
2. `i3cm-import scan simulate --config FILE`: walks the source, hashes every file, draws a snapshot of
   the target and classifies each file (`new`, `known`, `rejected`, `duplicate_target`,
   `duplicate_source`, `skipped:*`). Writes a report (`scan-simulate-<time>.json` and `.md`) to
   `report_dir`. Nothing is written to the target.
3. Read the report. Check `errors` (must be empty), `counts.skipped` and `counts.new`.
4. `i3cm-import scan apply --config FILE [--max-files N] [--max-bytes N] [--accept-skips] [--retry-rejected]`:
   needs a simulate report for the same configuration that is younger than `limits.report_max_age_h`,
   without errors, and without skipped files unless `--accept-skips` is given. Start with a small
   `--max-files`. The same report serves several apply runs; a later run continues where the previous
   one stopped.

After every kernel update run `scan check` again before the next `apply`.

### Mails

1. `i3cm-import mail check --config FILE`: as for scans, plus the `mail` module with `import` and
   every mailbox of `map` (readable `mail:Mailbox` with a room). Prints `mailbox <id>: room <room>`,
   the folders per state and `map_sha256`.
2. `i3cm-import mail simulate --config FILE [--keys FILE]`: writes the count report
   (`mail-simulate-<time>`) and the mapping table (`mail-mapping-<time>`, with plain account and
   folder names; give it only to the operator or the owner of the mail).
3. **Never set `approval` yourself.** The owner of the mail decides on the mapping table; the
   operator then sets `approval.by`, `approval.date` and `approval.map_sha256`.
4. `mail simulate` again, then `i3cm-import mail apply --config FILE --max-mails 20` for the first
   run into each mailbox (without a bound it stops with `apply.first_run_unbounded`), then without
   the bound. `--only ACCOUNT` (on `simulate` and `apply` alike) walks and imports one account only;
   the approval is then for that account's mapping table. Mails are frozen on import: an imported
   mail cannot be removed.
5. With `source.archive_pdf`, archive PDFs follow their mails; `mail apply --archive-only` carries
   them over to mails imported earlier (for example after `results.archive.stopped` named
   `mail.kernel_too_old` or `mail.not_archiver` and the cause was fixed). A stop during the run ends
   the run with 1; one known before the step starts (old kernel, no `storeArchivePdf`) is a warning
   that leaves the exit code unchanged.
6. With `texts.attachments` in the configuration: `i3cm-import mail texts simulate --config FILE
   [--keys FILE] [--only ACCOUNT]` pairs the attachment files of each mail directory with the
   attachment documents of its mail (only by SHA-256 = `contentHash`) and writes
   `mail-texts-simulate-<time>`; nothing is written to the target. Then `mail texts apply --max-docs 20`
   (the first run needs a bound), then without the bound. It needs the approval of the mapping and a
   fresh report of the same configuration and `--only`; it never replaces a text and sends images only
   with a configured `stages` entry. With a `dms` version other than 0.4.x to 0.7.x it stops with
   `texts.render_contract_unknown`.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Finished; no entry rejected or left open. Also when a run limit (`--max-files`, `--max-bytes`, `limits.*`) ended the run; the report names it under `results.stopped`. |
| 1 | Finished; at least one entry (or text) was rejected or left open **in this run** (see the report and the log), or the archive step or the freezing of the holding stopped during the run (`results.archive.stopped`, `results.archive.freeze_stock.stopped`). Entries rejected by earlier runs and not tried again do not count, nor does a stop of the archive step known before it starts (a warning). `simulate` also ends with 1 when its report lists errors. Both `simulate` and `apply` end with 1 while content is left out as too large (`not_imported`); this is never silent. |
| 2 | Configuration, overlap, precondition or check failed; nothing was written to the target. |
| 3 | The run stopped; the state is valid and the next run continues. Also for `check` when the kernel refuses the token (401, 403), offers no known upload path, or keeps failing after the retries. |

## Error codes

Kernel errors appear in the log by their `error_id` (or `http.<status>`, or `network`). The tool's own
codes are listed here; the log line repeats explanation and remedy.

The codes `config.map_ambiguous`, `config.map_unused`, `target.mailbox_not_readable`,
`apply.first_run_unbounded`, `keys.invalid`, `mail.mapping_not_approved` and `mail.mapping_changed`
belong to the mail commands; `apply.open_in_a_row` and `apply.locked_in_a_row` to `mail texts`;
`texts.render_contract_unknown` and `texts.frozen_not_derivable` to the text steps of `scan apply`
and `mail texts`. A report error (`snapshot.*`)
that occurs while `apply` draws the snapshot a second time stops the run with exit 3.

| Code | Exit | Explanation | Remedy |
|---|---|---|---|
| `config.invalid` | 2 | The configuration violates the schema (the key path is named). | Correct the named key. |
| `config.overlap` | 2 | An output path (state_dir, report_dir) and a source path overlap. | Choose state_dir and report_dir outside every source and text directory. |
| `config.token_mode` | 2 | The token file is readable or writable by group or others. | Set the mode of the token file to 600. |
| `config.token_missing` | 2 | The token file does not exist, cannot be read or is empty. | Create the token file (one line) or correct target.token_file. |
| `config.ca_unusable` | 2 | The file named by target.ca_file cannot be read or holds no usable PEM certificate. | Point target.ca_file to the PEM file of the root certificate that signed the server's certificate. |
| `config.map_ambiguous` | 2 | Two equally specific map lines match the same folder. | Make one of the lines more specific. |
| `config.map_unused` | warning | A map line matches no folder. | Check the line. |
| `source.unreadable` | 2 | A source or text directory cannot be read. | Check the path and the permissions of the account running the tool. |
| `target.unreachable` | 2 | The server does not answer. | Check target.server and the network. |
| `target.kernel_too_old` | 2 | The kernel is older than 0.11.0. | Upgrade the target kernel. |
| `target.wrong_tenant` | 2 | The token belongs to another tenant than target.tenant. | Correct the token or target.tenant. |
| `target.module_missing` | 2 | A required module is not active or lacks a required operation. | Have the module activated in the tenant. |
| `target.source_not_readable` | 2 | The object at target.source cannot be read by this account, or takes no documents of dms:import: it is neither an inbound channel (dms:Channel) nor, with dms before 0.6, a scan source (dms:ScanSource). | Have the account entered as a reader of the channel or scan source; check target.source. |
| `target.channel_closed` | 2 | The inbound channel is paused or retired and takes no documents. | Have a paused channel activated again in the target and repeat the command; for a retired channel set target.source to the channel that replaces it. |
| `import.maybe_stored` | warning | An earlier import of this file ended without an answer, and a document with the same content now lies in another room: it may be the imported one, moved since. The file is not sent, the entry is rejected. | Look for the document in the target. If the file is missing there, send it with --retry-rejected. |
| `texts.document_gone` | warning | A dms:render request succeeded with the mark document_gone: the document was deleted, or (from dms 0.7 on) lies where this account cannot read it. No text was stored. | Check whether the document still exists and the account may read it, then send the text with --retry-rejected. |
| `texts.ambiguous_document` | warning | An earlier import of this file ended without an answer, and several documents in the source room have its content. Which one this tool created cannot be told, so no text is sent. | Look at the documents in the target. Delete the surplus ones or add the text by hand; when one is left, --retry-rejected sends the text to it. |
| `target.source_room_unknown` | 2 | The room of the channel or scan source cannot be determined unambiguously. | Set target.source_room. |
| `target.mailbox_not_readable` | 2 | A mailbox cannot be read by this account or is not a mailbox. | Have the account entered as a reader of the mailbox. |
| `upload.unsupported_kernel` | 3 | The kernel offers no upload path this version of the tool knows. | Upgrade the tool to a version that supports the kernel's upload path. |
| `upload.param_unknown` | 3 | The kernel uses upload tickets, but target.ticket_param is not set and the module does not settle the parameter name (scans: dms from 0.5.0 on; mails: always needs target.ticket_param). | Ask the module maintainers for the parameter name and set target.ticket_param. |
| `upload.bad_address` | 3 | The upload address named by the kernel is not http or https, not on the host of target.server, or not an upload path of a tenant. | Make the kernel's public address use the host of target.server, or set target.server to the host the kernel names. |
| `config.ticket_param_old_module` | warning | target.ticket_param is set, but the dms module names a version before 0.5.0, which does not take pickup tickets. | Check the dms version in the tenant; imports will likely be rejected until it is upgraded. |
| `state.locked` | 2 | Another run holds the state. | Wait for the other run to end. |
| `state.io` | 3 | The state or a report could not be read or written. | Check free space and the permissions of state_dir and report_dir. |
| `state.mismatch` | 2 | The state belongs to another kind, tenant or target. | Use a separate state_dir per target. |
| `apply.no_report` | 2 | There is no simulate report for this configuration. | Run simulate again. |
| `apply.report_stale` | 2 | The latest simulate report is older than limits.report_max_age_h. | Run simulate again. |
| `apply.report_errors` | 2 | The latest simulate report (or this run's snapshot) contains errors. | Resolve the errors, then run simulate again. |
| `apply.skips` | 2 | The simulate report contains skipped files. | Review the skipped files, then pass --accept-skips. |
| `apply.drift` | 2 | The source changed more than limits.drift_percent allows since the report. | Run simulate again. |
| `apply.open_uploads` | 3 | Too many open uploads of the account (own count or refusal by the kernel). | Wait for the kernel's upload expiry (default 24 h) or use a kernel that can delete uploads or release tickets (0.12.7 and later). |
| `apply.text_race` | 3 | Five times in a row a freshly created document already had a text. | Coordinate with the operator of the rendering drones, then start again. |
| `apply.rejected_in_a_row` | 3 | Ten entries (or three access denials) in a row were rejected. | Clear up the cause from the first error_id in the log. |
| `apply.first_run_unbounded` | 2 | First mail run into a mailbox without a limit. | Start with a small --max-mails. |
| `keys.invalid` | 2 | A line of the key table is malformed (the line number is named), or the table is larger than 2 GiB. | Generate the key table again. |
| `mail.mapping_not_approved` | 2 | The folder mapping is not approved. | Set approval after the owner's decision. |
| `mail.mapping_changed` | 2 | The folder mapping differs from the approved one. | Have the changed mapping approved and set approval.map_sha256. |
| `snapshot.no_room` | report error | A document of the target snapshot has no room. | Report it to the kernel maintainers; the classification cannot be trusted. |
| `source.dir_unreadable` | report error | A directory below a source root cannot be read. | Check the permissions of the account running the tool. |
| `response.malformed` | 3 | A successful kernel answer had an unexpected form (not JSON, a missing field, or cut off). | Check that the server runs a supported kernel version; report the log line to the kernel maintainers. |
| `snapshot.malformed` | report error | A list or batch answer of the target snapshot had an unexpected form or paged inconsistently; the snapshot is incomplete. | Repeat simulate; if it stays, report it to the kernel maintainers. |
| `snapshot.no_hash` | report error | A document in the room of the channel or scan source has no content hash (neither content.sha256 nor the attribute contentHash). | Have the document clarified in the target; without the hash duplicates cannot be ruled out. |
| `apply.open_in_a_row` | 3 | Five texts in a row were left open (still in progress or an idempotency conflict). | Wait for the kernel to finish the pending requests, then start again; check the first error_id in the log. |
| `apply.locked_in_a_row` | 3 | Five documents in a row stayed locked by another account after the retries. | Coordinate with the operator of the rendering drones, then start again. |
| `config.kind_folder_mismatch` | 2 (warning in check and simulate) | The target folder of an imported folder does not fit the kind of its map line: kind trash, junk or drafts needs the folder Trash, Junk or Drafts, kind normal none of them (the module freezes mails by the folder name). A warning in check and simulate; mail apply on the ticket path stops. | In a map line without * in the folder part, set folder; otherwise add an own, more specific line for the folder with folder and kind. A new line changes map_sha256 and needs a new approval. |
| `apply.no_date_limit` | 3 | The number of mails rejected with mail.no_date in this run reached limits.max_no_date. | Clear up why the mails have no date lines (for example drafts, or a module version that drops every date); adjust limits.max_no_date. |
| `skipped.original_too_large` | 1 (the run goes on) | The original of a mail is larger than limits.max_original_bytes and limits.max_large_original_bytes: the mail is not imported. It is listed under not_imported.mails_too_large and the run ends with exit code 1. Only below mail module 0.14: from 0.14 on, on the ticket path, the module takes originals of any size and no mail is left out for its size. | Set limits.max_large_original_bytes so that the mail goes as a large mail (original, stripped copy and large parts), or upgrade the mail module to 0.14; run simulate again, then apply with --pending. |
| `skipped.archive_pdf_too_large` | 1 (the run goes on) | An archive PDF is larger than 16 MiB: it is not carried over. It is listed under not_imported.archive_pdfs_too_large and the run ends with exit code 1. Only below mail module 0.15: from 0.15 on, on the ticket path, archive PDFs of any size are carried over. | Keep the file; have the archive PDF made by the target's archive worker, or carry it over once the target takes files of this size (mail module 0.15). |
| `skipped.text_too_large` | 1 (the run goes on) | A text response file is larger than texts.attachments.max_response_bytes: the text is not taken. It is listed under not_imported.texts_too_large and the run ends with exit code 1. | Raise texts.attachments.max_response_bytes (at most 16 MiB), or leave the text to the target's text drones. |
| `archive.task_unreadable` | 1 (ends the archive step) | Three times in a row the archive task of a frozen mail (from mail 0.16 on: the archive PDFs of a mail) could not be read: the archive step ends for this run (the run goes on and ends with exit code 1). | Have mail:archiverRead assigned to the account on the room mail (from mail 0.16 on: mail:importer in the room of the mailbox), then run --archive-only again. |
| `archive.worker_race` | 1 (ends the archive step) | Five times in a row an archive PDF was already stored when this tool sent its own: an archive worker runs on the tenant. The archive step ends for this run (the run goes on and ends with exit code 1). | Have the archive worker on the tenant stopped, then run --archive-only again. |
| `archive.freeze_unsupported` | 2 | --freeze-stock needs --archive-only, the ticket path (kernel 0.12) and a mail module with the operation freezeStock; the preview needs freezeStock with dryRun. From mail 0.16 on (context mail-0.16) the module freezes its mails itself, last, and both switches are refused. | Use --freeze-stock only with --archive-only against a mail module before 0.16 that offers freezeStock; from 0.16 on leave the switch out. |
| `archive.freeze_unbounded` | 2 | --freeze-stock and --freeze-preview need --max-freeze greater than 0 in every run. | Give --max-freeze greater than 0. |
| `archive.freeze_not_approved` | 2 | approval.freeze_stock.by or .date is empty: the approval of the mapping does not cover freezing the holding. freezeStock acts on all mails of the tenant that the account can read, and cannot be undone: it freezes received and sent mails, also those of the IMAP drone and of other imports, with their attachments, embedded mails and deposits; it deletes deposits (mail:Deposit) in the state preview and confirmed and sets deposits in the state queued to failed; on received mails with a TNEF attachment waiting it sets waitsFor and moves the attachments to the work room mail-work/tnef (these mails freeze only after the TNEF worker reported), and on sent mails it sets tnefStatus of waiting attachments to skipped; it opens an archive task for every frozen mail without an archive PDF; mails in Junk, Trash and Drafts are left out. | After the owner of the mails decided that this account freezes the holding, set approval.freeze_stock.by and .date. |
| `archive.freeze_denied` | 2 | freezeStock answered rights.denied to the preview: the account lacks the right to freeze the mails of the tenant. | Have mail:mailboxAdmin assigned to the account for a limited time, run the preview, then have it withdrawn. |
| `archive.dry_run_unconfirmed` | 3 | An answer of the freezeStock preview did not confirm dryRun: true; it counts as a real run. The context names how many mails may have been frozen at most. | Repeat nothing; clear up the version of the mail module with its operator and report it. |
| `texts.render_contract_unknown` | 2 | Texts are configured, but the dms module names no version, or one whose dms:render contract this tool does not know (known: releases 0.4.x to 0.7.x and their release candidates x.y.z-rc.N, and the alpha and beta versions of 0.7; other pre-releases such as 0.6.0-alpha.1 are refused, their contract may differ). | Check the dms version with check. Import without texts: remove texts.sources and run simulate again; a later run with text sources attaches the texts to the documents this tool created. Or use a tool version that knows the contract. |
| `texts.frozen_not_derivable` | 3 | dms:render answered object.frozen three times in a row: the text cannot be written to frozen documents (it is not declared derived in the target, or the account lacks derive). | Have a profile with derive on the room of the documents assigned to the account, and check the dms version; the texts stay open and the next run sends them again. |

## Kernel errors during apply

- `dms.duplicate`, `integrity.not_unique`, `dms.md_present`: results, not errors. A duplicate is
  booked as `existing` (from `dms` 0.7 on the module refuses none; the tool looks a content up before
  every upload); an existing text is booked as `present` and never replaced.
- `idempotency.in_progress`, `upload.completing`: repeated with the same key; if it persists the entry
  stays open (exit 1). Run again later.
- `idempotency.conflict`: the entry stays open (exit 1); report it.
- `upload.checksum_mismatch` (or a ticket answer naming another SHA-256): the file changed during
  the run; booked as `skipped:changed`.
- A ticket left unassigned (after `dms.duplicate`, a rejection or a changed file) is released and
  counted as `uploads_deleted`; on kernels before 0.12.7 it is counted as `orphan_uploads` and expires
  by itself.
- `dms.channel_paused`, `dms.channel_retired`, `dms.bad_channel`: exit 3 at once; the entry keeps its
  ticket and key. After a paused channel is active again, run `apply` again.
- `ticket.invalid` from
  `dms:import` is handled like a vanished upload: the target is asked again, then the file is sent
  once more. `upload.token_expired` gets one new token; `upload.bad_token` and
  `upload.wrong_tenant` stop at once (exit 3).
- A token runs at most 8 uploads at once, open sessions included (operator setting). After
  `upload.too_many` the tool takes a new token once, then repeats like a busy code. Abandoned
  sessions expire after 24 hours.
- `upload.staging_full` and `ticket.too_many` (the account holds as many uploaded, unattached bytes
  or tickets as allowed) are repeated once after a pause, then the run stops with
  `apply.open_uploads` (exit 3); wait until tickets are attached or expire.
- A file larger than the kernel's `maxSize` is rejected as `upload.too_large` before it is sent.
- When the answer to completing a session is lost, the kernel may hold a ticket the tool never
  saw; the log line `complete_lost` marks it, the file is sent once more, and that ticket expires
  by itself.
- Pickup tickets are bearer credentials: they are kept in the state (`state_dir`, mode 700, files
  600) until used, never in logs or reports.
- `lock.held`, `version.changed` on a text: retried a few times, then `skipped:locked` /
  `skipped:conflict`; the next run tries the text again.
- Network errors, 5xx, 408, 429 and busy codes: repeated up to five times with growing pauses, then
  exit 3.
- 401, 403, `auth.*`, inactive modules or unknown operations: exit 3 at once.
- Any other 4xx: the entry is rejected (`rejected` in the report with its `error_id`); rejected entries
  are tried again only with `--retry-rejected`. Ten rejections in a row, or three missing rights (`rights.denied`, `room.unknown`) in a
  row, stop the run (exit 3).
- A rejected text (`skipped:<error_id>` in the text result) is counted the same way, separately from
  the import step, and is sent again only with `--retry-rejected`.
- Texts follow the `dms` version: `dms` 0.4.x (and a kernel 0.11 naming no version) gets `mdplain`,
  `dms` 0.5.x to 0.7.x get `contentHash` (`sha256:` and the hash of the uploaded file). Any other version with
  text sources configured stops `check`, `simulate` and `apply` with `texts.render_contract_unknown`
  before anything is written.
- Under `dms` 0.5 and later: a success with `done: "md_present"` is booked as `present`; `document_gone`
  is a rejected text (`skipped:texts.document_gone`); another `done` mark as
  `done:<mark>` (nothing stored, never sent again, not even with `--retry-rejected`);
  `dms.content_changed` is a rejected text; `dms.not_renderable` is `none:not_renderable` (no text
  for that media type, no rejection, never sent again); `object.frozen` leaves the text open
  (`skipped:object.frozen`, sent again by the next run without a switch), three in a row stop the run
  with `texts.frozen_not_derivable` (exit 3).
- Kernel 0.12: `tenant.upgrade_pending` (the tenant is still closed after the upgrade),
  `module.upgrade_pending`, `dms.source_closing` and `mail.cannot_freeze` stop at once (exit 3).
  A `simulate` report made before a kernel upgrade does not serve an `apply` after it
  (`apply.no_report` at `kernel`): run `simulate` again.
- A successful answer of an unexpected form (not JSON, a missing field, cut off) stops the run
  (`response.malformed`, exit 3); in the target snapshot it is a report error instead, which blocks
  `apply`.

## Freezing the holding

This applies to `mail` modules before 0.16; later ones freeze their mails themselves, and the tool
refuses both switches.

An `apply` whose archive step or `freezeStock` stopped ends with exit code 1; the report names the
code under `results.archive.stopped` or `results.archive.freeze_stock.stopped`. Never pass
`--freeze-stock` on your own (and never with `--only`, which it refuses): it freezes the mails of the whole tenant for good (see
[operator/running.md](operator/running.md#freezing-the-holding---freeze-stock)). It runs only with
`approval.freeze_stock` set by the operator after the owner's decision. `mail check
--freeze-preview --max-freeze <N>` changes nothing and gives the numbers for that decision; if it
ends with `archive.dry_run_unconfirmed`, stop and report at once.

## What the tool never does

- It never writes to, renames or deletes anything in the source or text directories, and never follows
  symbolic links. Run it under an account without write access to the source, or against a read-only
  mount.
- It never creates mailboxes, scan sources, accounts or rights, and never controls text renderers.
- It never ends, replaces or writes a text directly; texts are only taken over through `dms:render` with
  `outcome: ok`, and only for documents this tool created.
- It never prints paths, file names, tokens or kernel texts (`description`, `hint`, `params`). Logs and
  reports name salted path hashes and file hashes; the plain path is in the state only.
- It never applies without a fresh simulate report for the same configuration.
