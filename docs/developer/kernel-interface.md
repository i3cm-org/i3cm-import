# Kernel interface

Every kernel route and module operation `i3cm-import` calls, with the fields it sends and reads and
the error ids it handles. The authoritative reference for the routes is the kernel's API
documentation; this page records what the tool depends on, so that a kernel change can be checked
against it.

All paths are relative to `target.server`. Unless noted, requests carry
`Authorization: Bearer <token>` (the token from `target.token_file`). Redirects are never followed.
A successful answer that is not JSON, lacks a field the tool reads, or is cut off is
`response.malformed` (exit 3); in the target snapshot it is the report error `snapshot.malformed`
instead.

Status: the routes of the ticket path (`/v1/upload-tokens`, `/upload/<tenant>…`) have been run against
live kernels (0.12.4 and 0.13 alpha versions), the kernel 0.11 routes only against the fake kernel of the tests
([README.md](../README.md#status)).
`dms:render` chooses its form by the `dms` version and speaks the contracts of `dms` 0.4.x
to 0.7.x, for the scan text step and for `mail texts` (see
[decisions/0024](../decisions/0024-render-contract-follows-dms-version.md)). What the live runs did not
cover is built from the modules' stated contracts and tested against the fake kernel only.

## Kernel checks

### `GET /v1/version` (no token)

Reads `version` and `revision` (strings). The leading `x.y.z` of `version` (a `v` prefix is allowed)
must be at least `0.11.0`, else `target.kernel_too_old`. No answer at all is `target.unreachable`;
5xx is repeated like any transient error.

### `GET /v1/me`

Reads `_tenant.name` and compares it with `target.tenant` (`target.wrong_tenant` on a difference).
401 or 403 stop the run (exit 3).

### Upload path probes

| Request | Purpose |
|---|---|
| `GET /v1/uploads/upl_probe` | 0.11 path present when the error id starts with `upload.` |
| `DELETE /v1/uploads/upl_probe` | only when the 0.11 path is present: deleting uploads supported when the error id starts with `upload.` |
| `POST /v1/upload-tokens` with `{}` | only when the 0.11 path is absent: ticket path present on success; the token is dropped, its `url` is checked |

404 `request.unknown_path` and 405 mean "absent". See [architecture.md](../architecture.md#detection-of-the-upload-path)
for the full table.

### `GET /v1/modules`

Reads an array of `{name, active, operations: [string], version?}`. Requires `dms` with
`active: true` and the operations `import` and `render` (`target.module_missing` otherwise).
`version` is optional (kernel 0.11 does not name it); the versions of `dms` and `mail` are printed by
`check` and written to reports as `unknown` when absent. The mail commands require `mail` with
`active: true` and the operation `import` (`target.module_missing` at `mail`); the archive step also
needs `storeArchivePdf`, or `attachArchivePdf` from `mail` 0.16 on (otherwise it does not start). On the ticket path the `dms` version decides
the default ticket parameter (`ticket` from `dms` 0.5.0 on). The form of
`dms:render` follows the `dms` version as well (see below).

### The target of a scan import

`GET /v1/objects/{target.source}`: the type `dms:Channel` makes it an inbound channel, `dms:ScanSource`
alone a scan source (refused from `dms` 0.6 on). Of a channel the tool reads the attributes `state`
(`paused` and `retired` stop with `target.channel_closed`; every other value goes on) and `ingestTypes`
(a list without `dms:Document` is a channel of another module: `target.source_not_readable`), and its
room at `GET /v1/objects/{id}/ends/channelRoom` (exactly one id, else `target.source_room_unknown`).

The hash of a document is `content.sha256`; the attribute `contentHash` is read only when that is
missing.

### Rooms of an object

Kernel 0.11 names one room per object (`room`, an id). Kernel 0.12 names the readable rooms of an
object (`rooms`, a list). The tool reads both, in this order:

1. `rooms` present: its entries, each an id or an object with `id`. An empty list means the object
   lies only in rooms this account cannot read. Any other form of `rooms` is `response.malformed`
   (`snapshot.malformed` in the target snapshot).
2. No `rooms`, but `room`: this one id.
3. Neither: the room is unknown.

"Lies in room R" means R is one of these rooms. Under kernel 0.12 an object can lie in work rooms
besides its own room; that does not change the result.

### `GET /v1/objects/{source}`

The scan source (`target.source`). Reads `types` (an array of `{type, …}`, which must contain
`dms:ScanSource`) and its rooms. An error answer that is not "everything stops" or transient is
`target.source_not_readable`.

### `GET /v1/objects/{source}/ends/room`

Only when `target.source_room` is not set. The room of the scan source is the first id of this end
(an array of `{id, …}`) if the source's rooms contain it, else `target.source_room_unknown`. When
the end is empty or cannot be read, it is the one room the source names; with no room or more than
one, `target.source_room_unknown`. "Everything stops" and transient errors stop the command. The
room of a mailbox (`map[].mailbox`) is found the same way, with `target.mailbox_not_readable` in
place of `target.source_room_unknown`.

## Target snapshot (simulate and apply)

### `GET /v1/types/dms:Document/objects?limit=500[&after=<id>]`

Reads an array of `{id, …}`. Paging is by id: each page must be ascending and start after the last id
of the previous page, at most 500 entries; a shorter page ends the listing. Anything else is the
report error `snapshot.malformed`.

### `POST /v1/objects/batch` with `{"ids": [...]}`

At most 200 ids per request. Reads `{objects: [...], missing: [...]}`; ids in `missing` are left out.
From each object:

| Field | Use |
|---|---|
| `id` | document id |
| `rooms` or `room` | [rooms of the object](#rooms-of-an-object); the document is "in the source" when they contain the room of the scan source; neither → report error `snapshot.no_room`; an empty list → "elsewhere", counted as `target_roomless` |
| `parts[].attributes.contentHash` | `sha256:<hex>` (prefix optional, case ignored); missing in the source room → `snapshot.no_hash`, elsewhere counted as `target_unhashed` |
| `parts[].attributes.archiveId` | present → the document is a part of an unpacked archive and counts as "elsewhere" |
| `texts` | array of text kinds; `dms:md` present → the document has a text |

The snapshot is drawn at the start of `simulate` and `apply`, and at most once more during an
`apply` run (after `dms.duplicate` without `existing`, or after a vanished upload).

## Uploads, kernel 0.11 (`UploaderV011`)

Handles are upload ids; `dms:import` takes them under `upload`.

| Request | Sent | Read |
|---|---|---|
| `POST /v1/uploads?single=1&mediaType=<mt>&sha256=<hex>` | file bytes (`application/octet-stream`), `Idempotency-Key: <upload key>`; for files up to 64 MiB | `id` |
| `POST /v1/uploads` | `{"sha256", "mediaType"}`, `Idempotency-Key: <upload key>`; for larger files | `id` |
| `PUT /v1/uploads/{id}/parts/{n}` | part `n` (8 MiB parts, numbered from 1) | — |
| `POST /v1/uploads/{id}/complete` | `{"parts": <count>}`, `Idempotency-Key: <upload key>/c` | — |
| `GET /v1/uploads/{id}` | — | `state` (`open`, `completing`, `complete`, `consumed`, `expired`), `parts[].part` |
| `DELETE /v1/uploads/{id}` | only when the delete probe succeeded | — |

The file name is never part of the address. Handled error ids: `upload.incomplete` (its
`params.missing` names the parts; they are sent once, then `complete` again),
`upload.checksum_mismatch` (the file changed: `skipped:changed`), `upload.not_found`,
`upload.expired`, `upload.consumed` (gone; on `DELETE` they mean "already gone"),
`upload.bad_part`, `upload.part_conflict`, `upload.bad_checksum`, `upload.part_too_large` (broken:
discarded and uploaded once more), `upload.completing` (repeated), `upload.too_many_open` (stop with
`apply.open_uploads`).

## Uploads with upload tokens and pickup tickets (`UploaderV012`)

Handles are pickup tickets (`tk_…`); `dms:import` takes them under the ticket parameter.

### `POST /v1/upload-tokens` with `{}`

Reads `token`, `url`, `expires` (RFC 3339), `maxSize` (optional; `maxPartSize` is not used). The
token is renewed when it expires within five minutes (a token fetched within the last minute is kept
while valid), after `upload.token_expired`, and once after `upload.too_many`. `url` must be
`http(s)://<host of target.server>[:port]/upload/<tenant>`; the tool sends the upload requests to
`target.server` with that path, never to another host (`upload.bad_address` otherwise). A file larger
than `maxSize` is rejected locally as `upload.too_large` before any byte is sent.

### `/upload/{tenant}…` with `Authorization: Upload <token>` (no bearer token)

| Request | Sent | Read |
|---|---|---|
| `POST /upload/{tenant}?single=1&mediaType=<mt>&sha256=<hex>` | file bytes; for files up to 64 MiB | `ticket`, `sha256` |
| `POST /upload/{tenant}/sessions` | — | `id` |
| `GET /upload/{tenant}/sessions/{id}` | — (resume) | `parts[].part`, `parts[].size` |
| `PUT /upload/{tenant}/sessions/{id}/parts/{n}` | part `n` (8 MiB parts) | — |
| `POST /upload/{tenant}/sessions/{id}/complete` | `{"parts", "sha256", "mediaType"}` | `ticket`, `sha256` |

A `sha256` in the answer that differs from the walk's hash means the file changed
(`skipped:changed`; the ticket is released, see below). There is no idempotency key on this path; tickets
cannot be queried (`state` is always "unknown").

### `POST /v1/tickets/release` (bearer token)

Sent for a ticket (`tk_…`) that will not be used, with `{"ticket": "<tk_…>"}`, without an idempotency
key (kernel 0.12.7 and later). `released: true` counts as `uploads_deleted`; `released: false` (used,
released or expired) counts nothing. 404 `request.unknown_path`, a 404 without an error id, or 405 mean the
kernel has no such route: it is not asked again in this run; nor is it after a
release that failed through all repeats (network, 5xx, busy). Then, and after any other refusal, the ticket is an orphan that expires
by itself. 401 and the other codes of the class Halt stop the run. Upload sessions are not released; one
left behind by a failed part of a large mail is recorded as an orphan. The `stripped` copy and the
parts of a large mail are released only after a final answer of `mail:import`; without one (a stop,
`idempotency.in_progress`) the order may still take them, and they are orphans.

Handled error ids: `upload.token_expired` (one new token), `upload.too_many` (one new token, then
repeated like a busy code), `upload.bad_token` and `upload.wrong_tenant` (stop, exit 3),
`upload.session_not_found` (a new session; after a lost `complete` answer the log line
`complete_lost` marks a ticket the tool never saw), `upload.incomplete` (missing parts sent once),
`upload.checksum_mismatch`, `upload.staging_full` and `ticket.too_many` (repeated once after a pause,
then `apply.open_uploads`).

## Module operations

`POST /v1/modules/{module}/ops/{op}` with a JSON body and `Idempotency-Key` (see
[architecture.md](../architecture.md#crash-resume-and-idempotency)). An answer with
`Idempotent-Replay: true` counts like the first answer. `module.timeout` is repeated once at once,
then the entry is rejected; on `dms:import` it stays open instead and is sent again by the next run under
the same key.

### `dms:import`

Body:

```json
{"upload": "<upl_…>", "mediaType": "application/pdf", "filename": "<file name>", "source": "<scan source id>"}
```

With an inbound channel (`dms` 0.6) the id goes under `channel` instead of `source`, and the
idempotency key carries the variant `channel`.

On the ticket path the handle goes under the ticket parameter instead of `upload`
(`{"ticket": "<tk_…>", …}` by default). `filename` is the name without directory (lossy if not
UTF-8), stored in the state at the first request and reused for every repeat.

| Answer | Result |
|---|---|
| `{id}` | `created` |
| `{id, duplicateOf}` (not null) | `duplicate_elsewhere` (created; same content elsewhere in the tenant, from `dms` 0.7 on perhaps in the same channel) |
| `dms.duplicate` (up to `dms` 0.6) | `existing`; `params.existing` names the document, else the snapshot is drawn again |
| `integrity.not_unique` | `existing` (two imports of the same content at once) |
| `upload.not_found`, `upload.expired`, `upload.consumed`, `ticket.invalid` | the upload is gone: look in a fresh snapshot, else upload once more, else reject; after an attempt without an answer in the same call nothing is uploaded again and the entry stays open |
| `dms.bad_source`, `dms.bad_channel`, `dms.channel_retired` | stop (exit 3) |
| `dms.channel_paused` | stop (exit 3); the entry keeps its ticket and key and is sent again by the next run |
| `dms.bad_params`, `dms.no_content`, `dms.too_many_duplicates`, `upload.too_large`, `module.content_too_large`, `rights.denied`, `room.unknown`, other 4xx | the entry is rejected |

### `mail:import`

Body (keys sorted; `flags` and `receivedAt` only when present):

```json
{"filename": "original.eml", "flags": ["\\Seen"], "folder": "INBOX", "mailbox": "<mailbox id>", "receivedAt": "2026-01-31T10:00:00Z", "upload": "<upl_…>"}
```

On the ticket path the handle goes under `target.ticket_param` (required: the module names no ticket
parameter; the `mail` module is stated to keep the name `upload` for the ticket under kernel 0.12,
which is an allowed value). Before: `GET /v1/objects/{mailbox}` for every mailbox of `map` (type
`mail:Mailbox`) and its room as for the scan source ([rooms](#rooms-of-an-object);
`target.mailbox_not_readable` otherwise). With a key table: `GET
/v1/types/mail:Mail/objects` and batch reads; the key is `attributes.contentHash` of a part
(`mailv2:<hex>`), compared in lower case without the prefix.

| Answer | Result |
|---|---|
| `{mail, attachments, embedded, duplicateOf, warnings}` | `created`, or `duplicate_elsewhere` when `duplicateOf` is not null; `warnings` counted, kept in the state. Kernel 0.12 adds `frozen` (boolean) and `waiting` (`"tnef"`, `"folder"` or null), kept as `entry.frozen` and `entry.waiting` |
| `mail.cannot_freeze` (422, kernel 0.12) | stop (exit 3); nothing was created, the ticket is released (on older kernels counted as an orphan with its size) |
| `mail.duplicate` | `existing`; `params.existing` names the mail |
| `integrity.not_unique` | with a key: look in a fresh mail snapshot and book `existing` with the id; else discard the upload and leave the entry open |
| `mail.no_date` | rejected outside the row of rejections, bounded by `limits.max_no_date` (`no_date: skip`), or once more with `receivedAt` = file time and the variant `mtime` in the idempotency key (`no_date: mtime`) |
| upload gone | with a key, look in a fresh mail snapshot; else upload once more, else reject |
| `mail.not_a_mailbox` | stop (exit 3) |
| `mail.bad_params`, `mail.too_large`, `mail.too_many_parts`, `mail.unparsable`, other 4xx | rejected |

From `mail` 0.16 on (told by the operation `attachArchivePdf`), with `source.archive_pdf`, the body also
holds `"archivePdf": {"ticket": "<ticket of the PDF>", "sha256": "<sha256 of the PDF>"}`, and the
idempotency key has `|pdf:<ticket>` in its variant. The answer names `archivePdf` (the id; not
for a mail stored uncut: there the archive step finds the copy at the mail and the ticket used) and `waiting`
(`cut`, `tnef`, `recheck`, `archive` or null); `frozen` is always false.

| Answer to an import with `archivePdf` | Result |
|---|---|
| `mail.not_a_pdf`, `mail.content_changed`, `mail.bad_archive_ref`, `mail.bad_params` (`param` `ticket` or `archivePdf…`) | the archive PDF is rejected; the mail is imported again without it (another key) |
| `module.timeout` (after the repeat) | the mail is imported again without it; then `attachArchivePdf` with the same ticket, or `stored` when the first call had run through |
| upload gone | the mail is uploaded once more and imported without the archive PDF, then `attachArchivePdf`, with a new upload only when its ticket is gone |

### `mail:attachArchivePdf`

From `mail` 0.16 on, for a mail already stored (stated contract of the module, not verified by this
repository). Before: the batch read of the mail (`content.sha256`), `GET
/v1/objects/{mail}/ends/archivePdf` and `…/ends/archiveCopies`, and each copy (`state` `open`: no PDF
yet). Body `{"mail": "<id>", "ticket": "<ticket>", "sha256": "<sha256 of the PDF>"}`; idempotency key
`op_key("mail", tenant, mailbox, sha256 of the PDF, "attach", ticket, mail)`.

| Answer | Result |
|---|---|
| `{mail, archivePdf, existing: false}` | `stored` |
| `existing: true` | `existing`; the ticket is released |
| `mail.not_importer`, `mail.kernel_too_old` | the archive step stops for this run; exit code 1 |
| `lock.held`, `version.changed`, `module.timeout` (after the repeat) | left open with ticket and key |
| upload gone | one new upload, then rejected |
| other 4xx | rejected; ten in a row end the step |

### `mail:storeArchivePdf`

Only before `mail` 0.16. Only with `source.archive_pdf`, after the mail is imported. A mail the run did not create is read first
(`GET /v1/objects/{mail}`); with `attributes.archivePdfAt` set nothing is sent. Body:

```json
{"filename": "archive.pdf", "id": "<mail id>", "mediaType": "application/pdf", "pdfA": "…", "sha256": "<sha256 of the original>", "status": "done", "tool": "…", "toolVersion": "…", "upload": "<upl_…>"}
```

Idempotency key: `op_key("mail", tenant, mailbox, sha256 of the PDF, "archive", handle, "")`.

| Answer | Result |
|---|---|
| `{mail, archivePdf, replaced}` | `stored` |
| `mail.not_waiting` | read the mail: `existing` when `archivePdfAt` is set, else rejected (`mail.not_waiting`) |
| `mail.kernel_too_old`, `mail.not_archiver` | the archive step stops for this run; the mails go on; exit code 1 (a kernel older than 0.11.1 or a module without `storeArchivePdf` is known before the step: a warning, exit code unchanged) |
| `mail.content_changed`, `mail.not_a_pdf`, `mail.too_large`, other 4xx | the archive PDF is rejected |

The table above is the contract of `mail` under kernel 0.11 (`mail-0.11`, the upload path of
kernel 0.11). On the ticket path the contract of kernel 0.12 applies (`mail-0.12`; stated by the
module's maintainers, not verified by this repository):

- `POST /v1/objects/batch` with up to 200 mail ids, read just before their turn. Read: `id`,
  `parts[].attributes.archivePdfAt` (an archive PDF that is part of the mail), the boolean `frozen`
  of the object view, `parts[].attributes.waitsFor` (`"tnef"`), `content.sha256` of the mail.
- `GET /v1/objects/{mail}/ends/archiveTask` (the open or failed archive task), then
  `GET /v1/objects/{task}` with the attribute `status` (`open`, `failed`) of a part; without a task
  `GET /v1/objects/{mail}/ends/archiveCopies` (stored archive PDFs). Read before every upload, and
  again after `mail.not_waiting`, `version.changed`, `object.not_found`, `rights.denied` and `room.unknown`.
- `mail:storeArchivePdf` with `id` = the mail, `status: done`, the ticket under
  `target.ticket_param`, `mediaType`, `filename`, `sha256` only when the original is byte for byte
  the mail in the target, and `tool`, `toolVersion`, `pdfA` from `source.archive_meta`; no `pages`,
  no `warnings`. Answer: `archivePdf` (the id of the new `mail:ArchivePdf`) when named as a string;
  the tool does not depend on it. `mail:failArchivePdf` is never called.

| Answer (`mail-0.12`) | Result |
|---|---|
| success | `stored` |
| `mail.not_waiting` (409), `version.changed` (409), `object.not_found`, `rights.denied`, `room.unknown` | never repeated; read the task again: a copy → `existing` (`lost_race` when the task was known as open), no task → `skipped.no_task`, `failed` → `skipped.task_failed`, still open → rejected (three `rights.denied` or `room.unknown` in a row end the step) |
| `mail.not_frozen` (409) | `skipped.not_frozen` |
| `module.timeout` | once more with the same key and body, then rejected |
| `ticket.invalid` | one new upload (new ticket, new key), then rejected |
| `mail.content_changed`, `mail.not_a_pdf`, `mail.too_large`, `mail.bad_params`, other 4xx | rejected; ten in a row end the step |
| `mail.kernel_too_old`, `mail.not_archiver` | the archive step stops for this run; exit code 1 |

#### `mail:freezeStock`

Only before `mail` 0.16, with `mail apply --archive-only --freeze-stock` and with `mail check --freeze-preview`, only
when `GET /v1/modules` names `freezeStock` for `mail` (stated contract of the module, not verified by
this repository). Body `{"limit": L, "after": "<next of the page before>"}` (no `after` at the start;
the dry run adds `"dryRun": true` and starts with `{"dryRun": true, "limit": 1}`). Idempotency key:
`op_key("mail", tenant, "freezeStock", "", "freeze", "", [dry|]<after>|<L>|<start of the run>)`.
Answer: `frozen`, `waiting`, `skipped` (numbers; a list counts by its length), `next` (a string, or
`null` at the end); the dry run also `dryRun: true` (required, else `archive.dry_run_unconfirmed`)
and `deposits: {deleted, failed}` (required, else `response.malformed`).

### `dms:render`

Sent only for a usable text, only to a document this tool created, only with `outcome: ok`. The form
follows the version `dms` names (the same choice as for [`mail texts`](#mail-texts)):

- `dms` 0.4.x, and a kernel 0.11 that names no module version: with `mdplain`, without
  `contentHash`;
- `dms` 0.5.x to 0.7.x: without `mdplain` (the module derives the plain text), with `contentHash`;
- any other version, also one with a suffix (`0.5.0-rc1`), and no version on a later kernel: no
  form. With text sources configured, `scan check`, `scan simulate` and `scan apply` stop with
  `texts.render_contract_unknown` (exit 2) before anything is written; without text sources the form
  is not needed and not checked.

`dms` 0.4.x:

```json
{"id": "<document id>", "stage": "docling", "outcome": "ok", "tool": "<tool>", "toolVersion": "<version>",
 "chars": 1234, "md": "<Markdown>", "mdplain": "<plain text>", "note": "imported; pdf_backend=<backend>"}
```

`dms` 0.5.x to 0.7.x:

```json
{"id": "<document id>", "stage": "docling", "outcome": "ok", "tool": "<tool>", "toolVersion": "<version>",
 "chars": 1234, "md": "<Markdown>", "contentHash": "sha256:<hex>", "note": "imported; pdf_backend=<backend>"}
```

`chars` is the number of Unicode characters of `md`; `mdplain` is computed with the kernel's own
`i3cm-text` crate (pinned revision); `contentHash` is `sha256:` and the SHA-256 of the file this tool
walked and uploaded; `note` is `imported`, with `; pdf_backend=<value>` when the sidecar names a
backend. The tool sends no lock header. The check "the plain text of `md` is empty" (`none:empty`)
runs in the tool in both forms. The idempotency key does not depend on the form.

| Answer | Result |
|---|---|
| success without `done` | `ok` |
| success with `done: "md_present"` (`dms` 0.5) | `present`, counted for `apply.text_race` like `dms.md_present` |
| success with `done: "document_gone"` | `skipped:texts.document_gone` (text rejected): the document was deleted or, from `dms` 0.7 on, cannot be read by the account (without rights on the record the module answers `object.not_found`). `--retry-rejected` sends every rejected text under a new idempotency key, because the module repeats a success under the old one |
| success with another `done` mark | `done:<mark>` (letters, digits, `_`, at most 64; else `done:other`), counted under `results.text.done`; nothing stored; never sent again, not even with `--retry-rejected` |
| `dms.md_present` | `present` (never replaced); five in a row on documents just created → `apply.text_race` |
| `lock.held` | pause 20 s, at most three tries, then `skipped:locked` (open; the next run tries again) |
| `version.changed` | at most two tries, then `skipped:conflict` (open; the next run tries again) |
| `object.frozen` (409, `dms` 0.5) | `skipped:object.frozen`: no rejected text, open; the next run tries again without a switch. Three in a row (any other answer resets) stop the run with `texts.frozen_not_derivable` (exit 3): `md` is not declared derived in the target, or the account lacks `derive` |
| `dms.not_renderable` (409, `dms` 0.5) | `none:not_renderable`: the module keeps no text for this media type; no rejected text, in no stop rule, never sent again |
| `dms.content_changed` (409, `dms` 0.5) | `skipped:dms.content_changed` (text rejected; nothing written) |
| `dms.md_inline_image`, `dms.render_ok_without_texts`, `dms.stage_mismatch`, `dms.bad_params`, `rights.denied`, `room.unknown`, other 4xx | `skipped:<error_id>` (text rejected; sent again only with `--retry-rejected`) |

The module stores only successes under an idempotency key: a text rejected under the old form goes
out again with `--retry-rejected` under the same key.

## `mail texts`

Before anything is read: `GET /v1/modules` must list `dms` active with `render`
(`target.module_missing` at `dms`). The request form of `dms:render` is chosen by the version `dms`
names: `0.4.x` → with `mdplain`, without `contentHash`; `0.5.x` to `0.7.x` → without `mdplain`, with
`contentHash`; no version on a kernel `0.11.x` → as `0.4.x`; anything else, also a version with a
suffix (`0.5.0-rc1`) →
`texts.render_contract_unknown` (exit 2). `mail texts` uploads nothing, so the ticket path needs no
`target.ticket_param`.

### `GET /v1/objects/{mail}/ends/attachments?limit=200&offset=<n>`

The attachments of a mail (`mail:MailAttachment.mail`, other end `attachments`), paged by `offset`
until a page has fewer than 200 entries (at most 10 000; more, or a page longer than asked, is
`response.malformed`). Reads an array of `{id, …}`. A mail that cannot be read (`rights.denied`,
`object.not_found`, other 4xx) is counted as `mails.target_unreadable`; an answer of unexpected form
is the report error `snapshot.malformed` in `simulate` and stops `apply` with it (exit 3).

### `POST /v1/objects/batch` (attachments)

The ids above in batches of 200. From each object:

| Field | Use |
|---|---|
| `id` | document id |
| `parts[].attributes.contentHash` | `sha256:<hex>` (case ignored) → the hash compared with the local file; another prefix → `target_attachments.unhashed`; missing → `content.sha256` is used |
| `content.mediaType` | the stage family (parameters and case ignored) |
| `texts` | `dms:md` present (as a name, or as an object with `type`, `textType` or `name`) → `texts.already_text`, nothing is sent |

Ids in `missing` are counted as `target_attachments.missing`; an object without `id`, `parts` or
`texts` as `target_attachments.malformed` (left out, the run goes on). After `version.changed` the
document is read again with `GET /v1/objects/{id}` (same fields) before the text is sent once more.

### `dms:render` for an attachment

```json
{"id": "<document id>", "stage": "docling", "outcome": "ok", "tool": "<texts.attachments.tool>",
 "toolVersion": "<texts.attachments.tool_version, when set>", "chars": 1234, "md": "<Markdown>",
 "note": "imported", "mdplain": "<plain text, dms 0.4.x only>", "contentHash": "sha256:<hex, dms 0.5.x to 0.7.x>"}
```

`contentHash` is the SHA-256 of the local file, which equals the document's `contentHash` (that is how
the pair was made). Idempotency key: `op_key("mail-texts", tenant, document id, sha256, "render", "",
<first 16 hex of sha256(md)>)`.
The answers and results are listed in
[../operator/running.md](../operator/running.md#which-mail-which-document-which-text); a success with
`done` is booked as `done`, `dms.content_changed` as a rejected text. Under `dms` 0.5:
`dms.not_renderable` (409) is `none:not_renderable` (counted as `results.not_renderable`, no
rejection, never sent again); `object.frozen` (409) leaves the text open (`skipped:object.frozen`,
counted as `results.frozen`, sent again by the next run without a switch), and three in a row stop
the run with `texts.frozen_not_derivable`. Under kernel 0.12 attachments are frozen with their mail:
their `md` is a derived text, and `dms:render` needs read on the document, write on the render
record in `dms/work` and `derive` on the document; without it the module answers `rights.denied`
(three in a row stop the run).

## Error classes and retries

The `error_id` is read first, then the HTTP status ([errors.md](errors.md#kernel-errors) has the
full table):

- Network errors, 5xx, 408, 429, `order.retry`, `tenant.busy`, `tenant.syncing`, `upload.too_many`:
  repeated up to five times with pauses of 2, 4, 8, 16, 32 s (a `Retry-After` up to 60 s takes
  precedence), then the run stops (exit 3).
- `idempotency.in_progress`, `upload.completing`: repeated up to five times with pauses of 5, 15, 30,
  60, 120 s with the same key, then the entry stays open.
- 401, 403, `auth.*`, `module.inactive`, `module.unknown_operation`, `module.upgrade_pending`,
  `tenant.upgrade_pending` (the tenant is still closed after a kernel upgrade), `dms.source_closing`
  (the scan source is being taken down), `mail.cannot_freeze` (the account may not freeze in the room
  of the mailbox; nothing was created): stop at once (exit 3).
- `upload.staging_full`, `ticket.too_many`: repeated once after a pause, then the run stops with
  `apply.open_uploads` (exit 3). The kernel's bound holds per account, over all its tickets.
- `dms.content_changed`, `mail.content_changed`, `mail.not_a_pdf`: the entry is rejected.

### Reports and a change of kernel

Every report names under `kernel` the `version`, `upload_path` and `render_form` (the form of
`dms:render` the command uses: `dms-0.4`, `dms-0.5`, or `null` without a text step), and under
`modules` the versions of `dms` and `mail`. `scan apply` and `mail apply` need a `simulate` report
whose five values equal those found now, else `apply.no_report` with the context `kernel`; a report
made before a kernel upgrade does not serve after it.

On the ticket path, `apply` drops at the start, without a request and without an orphan, every
upload of the old path the state still holds: a handle that is no ticket (`tk_…`) in stage
`uploaded`, and a multipart upload `upl_…` in stage `seen`. Uploads of the old path expire with the
upgrade. Sessions of the ticket path in stage `seen` are kept for resuming.

HTTP timeouts: connect 20 s, read and write 600 s each.
