# Changelog

All notable changes to this project are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow semantic versioning.

## 0.1.1 — 2026-12-25

- Texts are taken over with `dms` 0.7, for scans and for the attachments of mails; its alpha and beta versions
  count as known too. The request is the one of `dms` 0.5 and 0.6. Documents this tool imported without
  texts get them from a later run with text sources (run `simulate` again after the change of the
  configuration), as long as they have none and still lie in the room of the source.
- With `dms` 0.7 several documents in the source room may have the same content. A late text now goes to
  the document this tool created, whatever the order of the list; before, it could be left out
  without notice. After an import without an answer the tool no longer picks one of several documents:
  the text is rejected with the new code `texts.ambiguous_document`. A document found after such an
  import also gets a text that turns up later.
- `done: "document_gone"` is now a rejected text (`texts.document_gone`, exit code 1) and can be sent
  again with `--retry-rejected`, which now uses a new idempotency key for every rejected text: from `dms` 0.7 on it also means that the account cannot read the
  document. `scan apply --retry-rejected` also sends those booked as `done:document_gone` before.

## 0.1.0 — 2026-12-25

### Channels and content hashes with dms 0.6

- The hash of a document in the target is the kernel's `content.sha256`; the attribute
  `contentHash`, which `dms` 0.6 no longer writes, is only the fallback for older targets. Earlier
  versions of this tool stop with `snapshot.no_hash` against `dms` 0.6.
- `target.source` may name an inbound channel (`dms:Channel`). Scan sources become channels with the
  same id, so the configuration stays. The import names `channel` instead of `source`, the room is
  read at `channelRoom`, and `scan check` prints `source_type`.
- New error code `target.channel_closed` (paused or retired channel). `dms.channel_paused`,
  `dms.channel_retired` and `dms.bad_channel` stop the run; the entry keeps its ticket and key.
- Texts: `dms` 0.6.x is taken with the `dms:render` contract of 0.5 (releases and `-rc.N`; other
  pre-releases are still refused with `texts.render_contract_unknown`).

### No second document with dms 0.7

- From `dms` 0.7 on the same content is stored as often as it is sent (no `dms.duplicate`). The tool now
  looks a content up in the target before every upload, so an import whose answer was lost no longer makes
  a second document. If the content lies in another room by then, the entry is rejected with the new code
  `import.maybe_stored` and sent only with `--retry-rejected`.
- `module.timeout` of a scan import leaves the entry open with its ticket and key instead of rejecting it;
  the next run asks again under the same key.
- Files whose content lies elsewhere in the tenant (`new:duplicate_elsewhere`) are stored as a second
  document by `dms` 0.7.
- An import attempt without an answer counts as sent although its automatic repeat in the same call is
  refused: no second document, and a document found then is looked up in a fresh snapshot. A refused
  resend, `lock.held` and `version.changed` no longer count as sent.

### Mails without a date with mail 0.14

- From `mail` 0.14 on the module takes a mail without `Date` and `Received` with the time of its import.
  The tool now looks for a valid date itself before the upload, with the parser the module uses, so
  `source.no_date` decides as before: `skip` leaves the mail out and counts it, `mtime` sends the file
  time. A mail the module still stores with the time of the import is counted as `no_date_import_time`,
  except one stored uncut, for which the module gives no warning.
- From `mail` 0.16 on any `Received` field with a valid time counts as a date, before only the last one.
  Mails left out for that reason earlier come in with `--retry-rejected`.
- Building needs Rust 1.98.

### Archive PDFs with mail 0.16

- From `mail` 0.16 on a mail stays open after its import and the module freezes it last. An archive PDF
  goes along with the import (`archivePdf`); mails stored earlier, open or frozen and in every folder,
  get it with `mail:attachArchivePdf` (`--archive-only`). A refused archive PDF does not keep the mail out.
- The import account needs neither the archiver profiles nor `mail:mailboxAdmin` for it, and
  `source.archive_meta` is not sent any more.
- `--freeze-stock` and `--freeze-preview` are refused there (`archive.freeze_unsupported`).
- The report of `mail apply` holds `results.waiting` instead of `results.frozen` and
  `results.not_frozen`, and `results.archive.with_import`. Older `mail` modules are served as before.

### Missing rights with kernel 0.13

- `room.unknown` (a room the account cannot read) counts as a missing right like `rights.denied`: the entry
  is rejected, and three in a row stop the run.

### Unused tickets are released

- On kernels from 0.12.7 on, a pickup ticket that is not needed any more (a duplicate, a rejection, a
  changed file) is released at once and counted as `uploads_deleted`; on older kernels it stays an
  orphan until it expires. The `stripped` copy and the parts of a large mail are now counted in
  `uploads_deleted` or `orphan_uploads`, and are released only after a final answer.
- A stop while the parts of a large mail go up, or while its uploads are released, no longer leaves
  uploads that are neither released nor recorded as orphans.

### Large archive PDFs with mail 0.15

- From `mail` module 0.15 on (a pre-release of 0.15.0 counts as below), on the ticket path,
  `mail:storeArchivePdf` takes archive PDFs of any size: they go as uploads like any other, and
  none is left out for its size (`not_imported.archive_pdfs_too_large` stays empty, its `limit` is
  `null`). The kernel's `maxSize` still rejects larger files (`upload.too_large`). Below 0.15 an
  archive PDF over 16 MiB is left out as before.

### Large mails with mail 0.14

- From `mail` module 0.14 on (a pre-release of 0.14.0 counts as below), on the ticket path, every original goes as one upload with the
  mailbox, whatever its size: the tool no longer cuts mails (no `stripped`, no `parts`) and leaves
  none out for its size; `limits.max_original_bytes` and `limits.max_large_original_bytes` apply
  only below 0.14. The kernel's `maxSize` still rejects larger files (`upload.too_large`).
- A mail stored uncut (`cut: "pending"`, `waiting: "cut"`, not frozen) counts as created and in
  `results.uncut` and `results.not_frozen.cut`; the archive step passes it over as
  `waiting_cut` until the module has cut it.
- `integrity.not_unique` books an uncut mail as existing (it has no key to look it up by): with the
  id from `params.existing`, or without an id when the kernel names none, counted in
  `results.existing_unnamed`. `not_imported.mails_too_large.limit` is `null` then.
- Archive PDFs stay bound to 16 MiB with `mail` 0.14, as its `mail:storeArchivePdf` takes no
  larger PDF.

### Modules that failed to load

- A module the kernel lists without `operations` (it failed to load) counts as offering none,
  instead of stopping with `response.malformed`.

### Own certificate authorities

- `target.ca_file` (scan and mail): root certificates in a PEM file are trusted besides the
  built-in web roots, for kernels behind a local certificate authority (`config.ca_unusable`).

### Large mails

- `limits.max_large_original_bytes` (off by default): originals above `limits.max_original_bytes`
  up to this size go as large mails, as the complete original, a `stripped` copy without the bodies
  of the parts over 4 MiB, and those parts decoded by their MIME path (`results.large`).

### Content left out is never silent

- Mail originals over `limits.max_original_bytes`, archive PDFs over 16 MiB and text responses over
  `texts.attachments.max_response_bytes` each get a warning line (`skipped.original_too_large`,
  `skipped.archive_pdf_too_large`, `skipped.text_too_large`), are listed under `not_imported` in the
  report (shown first in the Markdown form) and make `simulate` and `apply` end with exit code 1.
- Pending lists: `mail simulate` writes `mail-pending-*.jsonl` and `mail texts simulate` writes
  `mail-texts-pending-*.jsonl` with everything still left out or rejected, over all runs; the report
  counts them under `pending`. `mail apply --pending FILE` and `mail texts apply --pending FILE` work
  only on the listed mails and try rejected ones again.

### Kernel 0.12

- Rooms in both forms: `rooms` (kernel 0.12, ids or objects with `id`) and `room` (kernel 0.11); an
  object in further rooms still counts as in its room; an empty list counts as elsewhere
  (`counts.target_roomless`). The room of a scan source or mailbox comes from its end `room` when its
  rooms contain it, else from its one room; never guessed (decision 0030).
- New error classes: `tenant.upgrade_pending`, `dms.source_closing` and `mail.cannot_freeze` stop at
  once; `dms.content_changed`, `mail.content_changed` and `mail.not_a_pdf` reject the entry.
- Reports name `kernel.render_form`; `scan apply` and `mail apply` refuse a report made against
  another kernel version, upload path, render form or `dms`/`mail` version
  (`apply.no_report` at `kernel`). On the ticket path, uploads of the old path in the state are
  dropped without a request.
- The scan text step follows the `dms` version like `mail texts`: `dms` 0.5.x gets `contentHash`
  instead of `mdplain`; with text sources and an unknown form `scan check`, `simulate` and `apply`
  stop with `texts.render_contract_unknown`. A release candidate `x.y.z-rc.N` of a known `dms`
  line takes the form of its release; other pre-releases stay unknown.
- The upload path probe takes a bare 404 without an error body (as kernel 0.12 answers a path it
  does not route) as an absent path, like `request.unknown_path`. New answers: `done` marks (`present` for
  `md_present`, else `done:<mark>`, `results.text.done`), `dms.not_renderable`
  (`none:not_renderable`), `object.frozen` (open, sent again by the next run; three in a row:
  `texts.frozen_not_derivable`). Decision 0024 is accepted (built).
- `mail:import` under kernel 0.12: `frozen` and `waiting` of the answer are kept in the state and
  counted (`results.frozen`, `results.not_frozen`); `mail.cannot_freeze` stops the run.
- Target folder and kind: `config.kind_folder_mismatch` warns in `mail check` and `mail simulate`
  and stops `mail apply` on the ticket path when a target folder does not fit the kind of its line
  (the module freezes by folder name).
- `mail.no_date` is rejected outside the row of rejections, bounded by `limits.max_no_date`
  (`apply.no_date_limit`; decision 0032).
- On the ticket path `limits.max_staged_bytes` bounds the bytes of unconsumed tickets instead of
  `limits.max_open_uploads`; orphans are recorded with their size (decision 0031).
- Archive step under kernel 0.12 (`results.archive.contract: mail-0.12`): mails read ahead in
  batches of 200, the archive task read before every upload, `mail:storeArchivePdf` with the mail's
  id and `sha256` only for the same bytes (`source.archive_accept_other_variant` for other
  variants), passed-over mails counted per reason (`results.archive.skipped`), lost races and
  unreadable tasks ending the step (`archive.worker_race`, `archive.task_unreadable`), the hint
  `many_no_task`, and a bounded first `--archive-only` run (decision 0033).
- `mail apply --archive-only --freeze-stock --max-freeze <N>`: freezes the mails of the tenant with
  `mail:freezeStock` within a budget per run, with its own consent (`approval.freeze_stock`), the
  cursor in the state and the carrying over of archive PDFs interleaved; `mail check
  --freeze-preview --max-freeze <N>`: a dry run that starts with a probe of one mail and stops
  (`archive.dry_run_unconfirmed`) when an answer does not confirm it (decision 0034).
- `mail texts` under `dms` 0.5: `dms.not_renderable` is `none:not_renderable` and never sent again;
  `object.frozen` leaves the text open for the next run, three in a row stop the run
  (`texts.frozen_not_derivable`); the snapshot reads `rooms`.
- Fixes on the kernel 0.12 work: passed-over archive candidates leave no state entry, and
  outside `--archive-only` the archive step starts no upload for earlier mails (the first-run bound
  cannot be bypassed); any stop of the archive step or of `freezeStock` ends the run with exit code
  1; `--freeze-stock` refuses `--only`; the dry run names counts only, prints partial sums when it
  stops, and never repeats a call (not after a network error, 5xx, 408, 429, a busy code,
  `idempotency.in_progress` or `module.timeout`; it stops with exit code 3 and names the at-most
  count); `rooms: null` is malformed; the task is read before the variant check. Outside
  `--archive-only` archive uploads start only for mails the run created, not for mails booked
  `existing`; a stop of the archive step known before it starts keeps the exit code (a warning).

### Added

- `scan check`, `scan simulate`, `scan apply`: scanned files from directory trees into a scan source
  of the `dms` module, with duplicates predicted by content hash, a report before every apply, a
  resumable local state and idempotent kernel calls.
- Upload path of kernel 0.11 (`POST /v1/uploads`), single and multipart, with resume.
- Taking over existing Markdown texts with a sidecar JSON through `dms:render` (`outcome: ok`), only
  for documents the tool created.
- Upload path with upload tokens and pickup tickets (kernel 0.12 and later).
- Own error codes with explanation and remedy; reference documentation in `docs/`.
- Architecture decision records 0013 to 0024: the planned mail import (mirror trees only, approval
  bound to the mapping hash, irreversible import, folder exclusions and spam, metadata and dates),
  the later text step, and the built rules on hashing, JSON pointers, open uploads, report freshness
  and drift, and text renderers; the render contract by `dms` version (proposed).

- `mail check`, `mail simulate`, `mail apply`: mails from mirror trees into mailboxes of the `mail`
  module through `mail:import`, with a folder → mailbox mapping (`map`, fewest `*` wins), a mapping
  table for the owner of the mail, an approval bound to `map_sha256`, a bounded first run per
  mailbox, flags and received times from the metadata, `source.no_date`, duplicate prediction from an
  external key table (`--keys`, `contentHash` with or without `mailv2:`), `--upload-all`, `--only`,
  and the ticket path through `target.ticket_param`.
- Archive PDFs beside the originals are carried over unchanged through `mail:storeArchivePdf`
  (`source.archive_pdf`, `source.archive_meta`); `mail apply --archive-only` carries them over to
  mails imported earlier (decision 0026).
- A hash cache in the state for scans and mails: unchanged files (size, times, device, inode) are not
  read again; `--rehash` reads everything; reports count `hashing.read` and `hashing.cached`
  (decision 0025, superseding 0019 in part).
- `texts.sources[].sidecar_suffix` (for example `.docling.json`); sidecars without their Markdown
  file are counted (`texts.no_markdown`, reason `no_markdown`) instead of being skipped silently.
- Texts that become usable later are attached to documents this tool created without a text
  (`texts.late`, `results.text.late`; decision 0027).
- `examples/mail.yaml`; decision records 0025 to 0027.
- Mail review fixes: unreadable metadata is a skip (`skipped:metadata_unreadable`), absent metadata
  is counted (`metadata_absent`); `map_sha256` includes the mapped folders, so a new account under a
  wildcard needs a new approval; `integrity.not_unique` is booked `existing` only with the mail's id;
  `mail.not_waiting` counts as existing only when the mail has an archive PDF; the first-run bound
  counts only mails this tool created; the drift rule counts duplicates under `--upload-all`; the key
  table is bounded to 2 GiB; no cache row for files changed within 2 seconds; entries follow the path
  of the current walk.

- Mail metadata may be YAML (`source.metadata` ending in `.yaml` or `.yml`), read into the same
  value model as JSON so the pointers apply unchanged; metadata without an object at
  `source.flags_pointer` is counted (`flags.absent`).

- `--only <account>` on `mail simulate` and `mail apply` restricts the walk itself to that account
  in every mirror (other accounts are not looked at); `map_sha256`, the drift rule and the first-run
  bound follow the restricted set, and `apply --only` takes only a report made with the same
  `--only`.

- `mail texts simulate` and `mail texts apply`: Markdown a document converter already made for the
  attachments of a mail directory is attached to the attachment documents of the mail through
  `dms:render`, only to documents without a text, paired only by SHA-256 = `contentHash`; mails come
  from the state of the mail import or, with `--keys`, from the key table; `texts.attachments`
  configures the attachment directory, the response suffix, JSON pointers for Markdown, status and
  errors, ignored derived files and stage families per media type; `--only`, `--max-docs`,
  `--max-bytes`, `--retry-rejected`; the request form follows the `dms` version (0.4.x and 0.5.x;
  `texts.render_contract_unknown` otherwise) (decision 0028).
- `mail texts` review fixes: file types in reports only from a fixed list of extensions; `apply`
  compares key table, kernel, `dms` version and render form with the report and has a drift rule
  (it plans before it writes); `filename_pointer` refuses a response made for another file
  (`name_mismatch`); a further mail directory of the same target mail is tried until one gave a
  usable pair; after `version.changed` the document is read again; an odd attachment object is
  counted (`target_attachments.malformed`) instead of stopping; five documents in a row left open
  or locked stop the run (`apply.open_in_a_row`, `apply.locked_in_a_row`); the idempotency key of a
  text includes a hash of its Markdown; `dms` pre-release versions are not guessed.
- `texts.attachments.plain_markdown` (opt-in): a response file that holds plain Markdown instead of a
  JSON answer is taken as a whole. A leading UTF-8 byte order mark is dropped; a file that begins
  with `{` but does not parse (truncated JSON) stays `not_json`; valid JSON of any form is still
  read as JSON; a file that is not valid UTF-8 is counted as `not_utf8`. Plain texts are counted as
  `attachments.usable_plain` and `texts.would_write_plain` (decision 0029).

### Fixed

- Text sources whose sidecars are named `<stem>.docling.json` beside `<stem>.md` found no text at
  all and reported nothing; with `sidecar_suffix` they are found, and a wrong suffix shows up as
  `no_markdown`.

### Known limitations

- The upload path of kernel 0.11 has been run against the fake kernel only.
- Texts are not taken over with `dms` 0.7: `check` stops with `texts.render_contract_unknown` while text
  sources are configured. Without them the scans are imported, and a later version attaches the texts.
- `mail texts`: images get a text only with a configured `stages` entry (the `dms` module takes
  images only in the OCR family); attachments of nested mails and parts unpacked later by the module
  have no file in the mirror and stay unpaired.
- `source.no_date: mtime` is built, but whether to use it is an open question (decision 0017).
