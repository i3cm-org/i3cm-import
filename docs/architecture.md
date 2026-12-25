# Architecture

`i3cm-import` is a single synchronous command line program in Rust. It reads a directory tree,
compares it with what the target tenant already holds and brings what is missing into the tenant
through the operations of the `dms` module (scans) or of the `mail` module (mails from mirror trees). It never talks to a database and never writes to the
source; everything it does in the target goes through the kernel's HTTP API under the rights of one
account.

```mermaid
flowchart LR
  subgraph Host["Host running i3cm-import"]
    Src[("Source directories<br/>(read only)")]
    Txt[("Text directories<br/>&lt;x&gt;.md + &lt;x&gt;.json<br/>(read only)")]
    Cfg["import.yaml<br/>token file (600)"]
    Tool["i3cm-import"]
    State[("state_dir<br/>state.sqlite, lock")]
    Rep[("report_dir<br/>JSON + Markdown")]
  end
  subgraph Kernel["i3cm kernel"]
    API["/v1 API"]
    Up["upload path<br/>/v1/uploads (0.11)<br/>/upload/&lt;tenant&gt; (tickets)"]
    DMS["module dms<br/>import, render"]
    MAIL["module mail<br/>import, attachArchivePdf, storeArchivePdf"]
  end
  Src --> Tool
  Txt --> Tool
  Cfg --> Tool
  Tool <--> State
  Tool --> Rep
  Tool -->|"read: version, me, modules,<br/>objects, lists, batch"| API
  Tool -->|"file bytes"| Up
  Tool -->|"dms:import, dms:render"| DMS
  Tool -->|"mail:import, mail:storeArchivePdf"| MAIL
  Tool -->|"dms:render (mail texts)"| DMS
```

The source of the mail commands is one or more mirror trees
(`<mirror>/<account>/<folder>/…/<mail directory>/` with `original.eml`, `metadata.json` and
optionally an archive PDF) and, for duplicate prediction, a key table made by an external tool.

## Modules

| Module | Responsibility |
|---|---|
| `main.rs` | Command line (`clap`): `scan check|simulate|apply`, `mail check|simulate|apply`, `mail texts simulate|apply` and their flags; maps the result to the exit code. |
| `config` | Reads and checks `import.yaml`: fixed keys, unknown keys are errors, defaults resolved, `~` expanded. Computes `config_sha256` over a canonical form (run limits excluded). Errors name the key path, never a value. |
| `paths` | Path resolution (`realpath`, also for paths that do not exist yet), the overlap guard between output and source paths, salted path hashes. |
| `source` | The read-only walk: `lstat` per entry, symbolic links never followed, files opened only through one function (`O_RDONLY`, `O_NOFOLLOW`, `O_CLOEXEC`, `O_NOATIME` where permitted); SHA-256 of each file and the identity and times used by the hash cache. |
| `textindex` | Index of existing texts by file hash: flat directories with `<x>.md` and a sidecar `<x>.json` (or another configured suffix) that names the SHA-256 and size of the file the text was made from. Decides whether a text is usable. |
| `state` | The local state: SQLite in `state_dir` (WAL, `synchronous=FULL`), an exclusive `flock` per state, owner check (kind, tenant, target), the salt for path hashes, the hash cache. |
| `transport` | One HTTP request, one response. `http` is the real transport (`ureq` with rustls, redirects off, answers over 64 MiB refused); `mock` is a scripted fake kernel for the tests. |
| `api` | The kernel API over a transport: reads, module operations, the classification of kernel errors, retries, idempotency keys. No upload call lives here. |
| `upload` | All upload calls, behind the trait `Uploader`, with two implementations: `UploaderV011` (`POST /v1/uploads`, kernel 0.11) and `UploaderV012` (upload tokens and pickup tickets, later kernels). Also checks the upload address the kernel names. |
| `errors` | The tool's own error codes, each with a fixed exit code, explanation and remedy. |
| `common` | What both command families share: the environment, the overlap and token checks, the kernel checks and the detection of the upload path, the choice of uploader, hashing through the hash cache. |
| `engine` | The upload step of an entry shared by both families (`Core`): run limits, the bound on open uploads, upload keys, resume, discarding uploads, rejected and open entries, the stop rules. |
| `mirror` | Listing of mirror trees (two levels: account, folder) and the walk of a folder to its mail directories; opens no file. |
| `mailmap` | Which `map` line applies to a folder (fewest `*` wins; ties are errors) and what follows from it (mapped, skip, excluded, unmapped). |
| `keys` | Reads the key table; the normalised form of duplicate keys. |
| `mail` | The mail commands: local and kernel checks, the mailbox checks, the mail snapshot, metadata (flags, received time), classification, the count report and the mapping table. `mail::apply` holds the approval, the per-mail import and the archive step; `mail::texts` the text step for attachments (listing of the attachment directory, response files, pairing by hash, `dms:render`). |
| `render` | The form of a `dms:render` request by the `dms` version (0.4.x with `mdplain`, 0.5.x to 0.7.x with `contentHash`); used by `mail texts`. |
| `scan` | The commands: local checks, kernel checks (with detection of the upload path), the target snapshot, the walk-hash-classify step shared by `simulate` and `apply`, the report. `scan::apply` holds the per-entry state machine. |
| `report` | Writes reports as JSON and Markdown (files 600 in a directory 700); finds the latest simulate report. |
| `log` | The event log on stderr (one line per event, never paths, file names, tokens or kernel texts), command output on stdout, progress lines, the clock (a mock clock in tests). |

The uploaders share one interface:

```rust
trait Uploader {
    fn param(&self) -> &str;                  // "upload" or the ticket parameter of dms:import
    fn put(&self, file, size, sha256, media_type, key, resume, on_open) -> Result<String, PutError>;
    fn state(&self, handle) -> Result<UploadState, ApiError>;   // Unknown for tickets
    fn discard(&self, handle) -> Result<Discard, ApiError>;     // Unsupported for tickets
}
```

`put` returns the handle that `dms:import` takes: an upload id (`upl_…`) on kernel 0.11, a pickup
ticket (`tk_…`) on kernels with upload tokens. `on_open` is called as soon as a multipart upload or
session exists, so that its id is in the state before the first part is sent.

## Data flow: check → simulate → apply

Every command starts with the same two steps, before anything is written anywhere:

1. **Local checks:** configuration, the overlap guard, the token file (exists, mode without group or
   other bits, not empty), every source and text directory readable.
2. **Kernel checks:** `GET /v1/version` (at least 0.11.0), `GET /v1/me` (tenant equals
   `target.tenant`), detection of the upload path, `GET /v1/modules` (`dms` active with the
   operations `import` and `render`), the scan source (readable, of type `dms:ScanSource`) and its
   room.

Then:

- **`check`** prints what it found (kernel version, upload path, ticket parameter, whether uploads can
  be deleted, the versions of `dms` and `mail`, the room of the scan source) and ends. It opens no
  state and creates no file.
- **`simulate`** opens the state, walks the source, hashes every file (through the hash cache), draws a snapshot of the
  target, classifies each file and writes a report. It records new files in the state (stage
  `seen`) but writes nothing to the target.
- **`apply`** first checks the latest simulate report (same `config_sha256`, younger than
  `limits.report_max_age_h`, no errors, no skipped files unless `--accept-skips`; see
  [decisions/0022](decisions/0022-report-freshness-and-drift.md)). Then it walks,
  hashes and draws the snapshot **again**, checks the drift against the report, and works through
  the entries one by one in walk order: upload, `dms:import`, `dms:render`. At the end it writes an
  apply report.

### Classification

Each walked file with a configured extension gets one status:

| Status | Meaning | Apply does |
|---|---|---|
| `skipped:unreadable`, `skipped:empty`, `skipped:too_large` | cannot be read, 0 bytes, or over 16 GiB | nothing; blocks `apply` unless `--accept-skips` |
| `duplicate_source` | the same content was already seen earlier in this walk | nothing |
| `known` | the state has the entry in stage `imported` or `text` | resumes the text step if it was left open |
| `rejected` | an earlier run had the import rejected | nothing, unless `--retry-rejected` |
| `duplicate_target` | a document with this `contentHash` lies in the room of the scan source | nothing (no upload) |
| `new` / `new:duplicate_elsewhere` | not in the room of the scan source (but perhaps elsewhere in the tenant) | upload, import, text |

Files with other extensions are only counted per extension; symbolic links, excluded directories
and file names that are not UTF-8 are counted too.

The **snapshot** lists the ids of every readable `dms:Document` (pages of 500 by id), reads them in
batches of 200 and keeps, per document, its room, its `contentHash` and whether it already has the
text `dms:md`. Documents in the room of the scan source without an `archiveId` form the set "in the
source"; all others form "elsewhere". A document without a room, a document in the source room
without a hash, or an answer of an unexpected form is a report error, which blocks `apply`: an
incomplete snapshot is never read as "nothing there". Up to `dms` 0.6 the prediction only saves uploads;
the kernel decides duplicates (see [decisions/0003](decisions/0003-kernel-decides-duplicates.md)). From
0.7 on it decides: a file marked `new:duplicate_elsewhere` is stored as a second document (see
[decisions/0036](decisions/0036-no-duplicate-refusal-from-dms-07.md)).

Open question: room semantics under kernel 0.12. There an object may lie in several rooms. Whether
object views keep a single `room` field, and so whether the prediction "in the source" by room still
holds, is not verified. Without `room` the snapshot reports `snapshot.no_room` and blocks `apply`
rather than classifying wrongly; with several rooms per object the classification needs a new
decision.

## The life of an entry

An entry is keyed by the file's SHA-256 and lives in the table `entry` of the state. Each step is
written to the state **before** the next call goes to the kernel.

```mermaid
stateDiagram-v2
  [*] --> seen: walk finds a new file
  seen --> seen: upload_key written,\nmultipart id recorded on open
  seen --> uploaded: upload complete\n(upload_id, uploaded_at)
  uploaded --> uploaded: import_sent_at written,\nthen dms:import
  uploaded --> imported: created / duplicate_elsewhere /\nexisting (dms.duplicate)
  imported --> text: dms:render ok / present /\nnone:reason / skipped:reason
  uploaded --> seen: upload gone or stale:\ndiscard, upload again
  seen --> seen: rejected (import_result=rejected)\nor skipped:changed
  text --> text: skipped:locked / skipped:conflict\nretried by the next run
  text --> [*]
```

| Field | Written when |
|---|---|
| `upload_key` | before the first upload request (kernel 0.11 idempotency key) |
| `upload_id` | as soon as the kernel names a multipart upload or session; again with the final handle |
| `uploaded_at`, stage `uploaded` | after the upload completed |
| `import_sent_at`, `filename` | before `dms:import` is sent; repeats send the same file name, so the body under the same key stays the same |
| `first_sent_at` | with the first `dms:import` of the content; kept when the upload expires, cleared when the module refuses the import, unless an earlier run or an attempt of the same call got no answer |
| `object_id`, `import_result`, `done_at`, stage `imported` | after the answer of `dms:import` |
| `text_result`, stage `text` | after the text step |
| `error_id`, `http_status`, `detail` | after a rejection or an entry left open; `detail` is the kernel's full answer and is kept in the state only |

**Import results:** `created`; `duplicate_elsewhere` (created, and the answer names a document
with the same content elsewhere in the tenant, from `dms` 0.7 on perhaps in the same channel); `existing` (`dms.duplicate` or `integrity.not_unique`:
the document already exists; the upload is discarded); `rejected` (with its `error_id`);
`skipped:changed` (the file changed during the run; the changed file is walked again under its new
hash by a later run).

**Text results:** `ok`; `present` (`dms.md_present`: the document already has a text, which is never
replaced); `none:<reason>` (no usable text, see [usage.md](usage.md#texts)); `skipped:locked` and
`skipped:conflict` (`lock.held`, `version.changed`; retried by the next run); `skipped:no_id`
(the document id is unknown); `skipped:not_ours` (the document existed before this tool sent an
import for this file: texts go only to documents the tool created);
`skipped:texts.ambiguous_document` (an import ended without an answer and several documents in the
source room have the content: nothing is guessed; while no usable text exists the result is `none:<reason>`); `skipped:<error_id>` (the kernel
rejected the text; sent again only with `--retry-rejected`).

**Entries left open** (`idempotency.in_progress` after its repeats, `upload.completing`,
`idempotency.conflict`, an unreadable source file) keep their stage and `error_id`; the next run
tries them again. They count towards exit code 1.

**Orphans.** An upload that will not be assigned (after `dms.duplicate`, a rejection, a changed file,
a vanished or stale upload) is discarded: deleted when the kernel allows `DELETE /v1/uploads/{id}`,
a pickup ticket released when the kernel has the route (0.12.7 and later), otherwise recorded in the table `orphan_upload` with time and reason and counted as `orphan_uploads`
in the report. Orphans expire in the kernel by themselves (default 24 hours). Upload
sessions are not released.

**Open uploads.** Before each new upload the tool counts its own open uploads (entries with an
upload id in stage `seen` or `uploaded`, plus orphans younger than 24 hours). At
`limits.max_open_uploads` (default 80) the run stops with `apply.open_uploads` before the kernel would
refuse. The count is a lower bound: the kernel counts every upload of the account (see
[decisions/0021](decisions/0021-own-bound-on-open-uploads.md)).

## Crash, resume and idempotency

A run may end at any point (crash, kill, network loss, exit 3); the next run continues from the
state. The rules that make this safe:

- **The state is written first.** Every stage change is committed to SQLite before the next kernel
  call. A crash therefore leaves the entry at the last step that is known to have been started.
- **Upload (kernel 0.11):** the key `i3cm-import/up/<sha256>/<16 random hex>` is written before the
  first request. A repeat after a crash sends the same key and the same bytes and gets the same
  upload id back from the kernel (24 hours). A multipart upload records its id at once; on resume,
  `GET /v1/uploads/{id}` tells which parts the kernel has; only the missing ones are sent, then
  `complete` (key `<upload key>/c`).
- **Upload (tickets):** this path has no idempotency key. A single upload interrupted by a crash is
  sent again (a ticket the tool never saw expires by itself). A session younger than a day is
  resumed from the parts the kernel lists (a part with the wrong size is sent again); after
  `upload.session_not_found` a new session is opened; a resumed session that ends in
  `upload.checksum_mismatch` is redone once in a fresh session with every part.
- **Module operations:** the key is
  `i3cm-import/op/` + hex(sha256(`scan` \n tenant \n scan source \n file hash \n stage \n handle \n variant)),
  with stage `import` or `render`, the upload handle for `import` and empty for `render`. The handle is
  part of the key because the kernel compares the body under a key. A repeat returns the stored
  answer (`Idempotent-Replay: true`) and is treated like the first answer. The kernel stores only
  successful answers, so a rejected request can be sent again under the same key.
- **Lost import answer:** an entry whose `import_sent_at` is set stays in work even if its hash now
  lies in the source room (it would otherwise look like `duplicate_target`). The import is sent again
  under the same key; if the upload is gone in the meantime, the snapshot is drawn once more and the
  document found there is booked as `existing`, with the text step (the document may be ours).
- **Stale uploads at the start of `apply`:** entries in stage `uploaded` whose upload is no longer
  assignable (open, expired, not found, or older than 24 hours), and entries in stage `seen` whose
  multipart upload cannot be resumed, are discarded first, so they do not count against the open
  uploads.
- **Before every upload** the tool looks the content up in the snapshot of this run. If it lies in the
  source room already (an import whose answer was lost and whose upload has expired), nothing is sent
  and the document is booked as `existing`. `first_sent_at` outlives the upload and tells whether the
  document may be ours; only then the text step runs. If the content of a file sent before lies in
  another room, `dms` 0.7 would store it again: the entry is rejected with `import.maybe_stored` and
  sent only with `--retry-rejected`.
- **`module.timeout` of an import** (after one repeat) leaves the entry open with ticket and key: the next
  run gets the answer under the same key. Ten in a row end the run.
- **The last guard up to `dms` 0.6 is the kernel:** whatever the state says, `dms` refuses a second
  document with the same content in the same scan source or channel (`dms.duplicate`), and the tool
  books that as a result. From `dms` 0.7 on the content is stored again and `duplicateOf` names the
  other document. Then the idempotency key (24 hours), the used ticket and the snapshot are the guards; a file
  another client files while a run is under way is stored twice, and so is one that lies elsewhere in
  the tenant.

A second run started while one is running ends at once with `state.locked` (exit 2): the state is
held with an exclusive `flock`.

## Detection of the upload path

The kernel 0.11 path and the ticket path are detected by probes, after `GET /v1/me` and before any
write:

1. `GET /v1/uploads/upl_probe`: an answer whose `error_id` starts with `upload.` (expected
   `upload.not_found`) means the 0.11 path is there.
2. Only if it is there: `DELETE /v1/uploads/upl_probe`: an `upload.*` answer means uploads can be
   deleted (`delete: yes`); otherwise unassigned uploads become orphans.
3. Only if the 0.11 path is absent: `POST /v1/upload-tokens`. Success means the ticket path is there;
   the token in the answer is dropped at once, its upload address is checked.

| Probe answer | Meaning |
|---|---|
| `upload.*` error (probes 1, 2), success (probe 3) | present |
| 404 `request.unknown_path`, or 405 | absent |
| 401, 403 | stop (exit 3) |
| network error, 5xx, 408, 429 | repeated, then stop (exit 3) |
| anything else | stop with `upload.unsupported_kernel` |

| 0.11 path | ticket path | Result |
|---|---|---|
| present | (not probed) | `UploaderV011`, `upload_path: v0.11` |
| absent | present | `UploaderV012`, `upload_path: v0.12`; needs the ticket parameter (below) |
| absent | absent | `upload.unsupported_kernel` (exit 3); nothing written |

On the ticket path `dms:import` takes the ticket under a parameter whose name the tool does not
guess: `target.ticket_param` when set, else `ticket` when the kernel names `dms` 0.5.0 or later in
`GET /v1/modules`; otherwise `upload.param_unknown` (exit 3). The upload address in the token answer
must use `http` or `https`, the host of `target.server` and the path `/upload/<tenant>`, else
`upload.bad_address` (exit 3): the upload token is never sent to another host.

Detection runs at the start of every command. There is no fallback between the paths during a run:
an error on the chosen path is handled on that path or stops the run (see
[decisions/0006](decisions/0006-upload-paths-detected-no-fallback.md)).

## Source protection

- Source and text files are opened only through one function, read-only, with `O_NOFOLLOW`; the walk
  uses `lstat` and never follows symbolic links (they are counted).
- **Overlap guard**, before every command: `state_dir` and `report_dir` may not lie in, contain or
  equal any source or text directory, compared on resolved paths and again by device and inode of
  every ancestor (bind mounts, symlinked parents). During the walk, entering a directory with the
  device and inode of an output directory stops the run with `config.overlap`.
- The tool has no mode that writes to the source. The operator should still run it under an account
  without write access to the source, or against a read-only mount.
- Plain paths appear only in the state (column `path`). Logs and reports name salted path hashes
  (first 16 hex characters of `sha256(salt || path)`; one random salt per state) and file hashes.
- `state_dir` and `report_dir` are created with mode 700 (an existing one is set to 700); state and
  report files have mode 600.

## What the tool never does

- It never writes, renames or deletes anything in the source or text directories.
- It never creates scan sources, mailboxes, accounts, rights or tokens, and never controls text
  renderers.
- It never ends, replaces or writes a text directly: texts go only through `dms:render` with
  `outcome: ok`, only to documents this tool created, and an existing text is left as it is.
- It never runs `apply` without a fresh simulate report for the same configuration.
- It never follows redirects, never sends the account token to an address other than
  `target.server`, and never sends an upload token to another host.
- It never prints paths, file names, tokens or kernel texts (`description`, `hint`, `params`).
- It never guesses: an unknown kernel, module, upload path, ticket parameter or answer form stops the
  run instead of falling back to a default.
- It never computes texts and never reads the content back from the kernel. It reuses a file's hash
  only from its own hash cache, when size, times, device and inode are unchanged
  ([decisions/0025](decisions/0025-hash-cache-in-the-state.md)); it reads no inventory of the
  holdings ([decisions/0019](decisions/0019-no-hash-cache-no-inventory.md)).
- It never replaces an archive PDF that a mail has already, and never imports a mail without an
  approved mapping.

## Text step and the `dms` version

The text step sends `dms:render` in the form of the `dms` version that `GET /v1/modules` names: 0.4.x
gets `mdplain`; 0.5.x to 0.7.x refuse it, derive it themselves and require a `contentHash` of the
rendered content
([decisions/0024](decisions/0024-render-contract-follows-dms-version.md); details in
[developer/kernel-interface.md](developer/kernel-interface.md#dmsrender)). Text renderers are not
paused; five texts already present on documents the run has just created stop it
([decisions/0023](decisions/0023-renderers-keep-running.md)).

## Mail import

The mail commands follow the same check → simulate → apply flow and reuse the uploaders, the client,
the state, the report writer and the per-entry upload step (`engine::Core`). What differs:

- **Mapping.** Folders are found two levels below each mirror (`<account>/<folder>`) and mapped by
  the `map` lines to mailboxes ([operator/configuration.md](operator/configuration.md#map-lines)).
  Only mapped folders are walked to their mail directories and only their files are opened.
  `simulate` writes a mapping table with plain names for the owner of the mail; `apply` needs an
  approval bound to `map_sha256` (the mapping and the mapped folders as found) ([0014](decisions/0014-mapping-approval-bound-to-hash.md)) and a
  bound on the first run into each mailbox.
- **Entries.** An entry is one original for one mailbox (`<sha256>|<mailbox>`). Byte-identical
  originals for the same mailbox are one entry; the later ones are counted as `identical`.
- **Duplicates.** Without a key table nothing is predicted: every new original is uploaded and the
  kernel decides (`mail.duplicate` → `existing`; `integrity.not_unique` → `existing` when the mail is
  found by its key, else the mail stays open). With a key table the tool
  reads every `mail:Mail` and compares the keys in the mailbox's room
  ([0009](decisions/0009-no-private-code-mail-keys-from-a-table.md)); keys are used only when size
  and SHA-256 of the table equal the walk.
- **Metadata.** Flags only from boolean `true`, the received time only from configured pointers
  ([0017](decisions/0017-mail-metadata-flags-and-dates.md)).
- **Import.** Upload as `message/rfc822`, then `mail:import` with the idempotency key
  `op_key("mail", tenant, mailbox, sha256, "import", handle, variant)`; `variant` is `mtime` for the
  one repeat after `mail.no_date` with `source.no_date: mtime`. Mails are frozen on import under
  kernel 0.12 ([0015](decisions/0015-mails-frozen-on-import.md)).
- **Archive PDFs.** Optionally, the archive PDF beside each original is carried over after the import
  through `mail:storeArchivePdf` (from `mail` 0.16 on together with the mail in `mail:import`, or
  through `mail:attachArchivePdf`: [0037](decisions/0037-archive-pdf-with-the-import.md)), as an entry of its own (`<sha256>|<mailbox>|archive`); it never
  replaces an archive PDF the mail has ([0026](decisions/0026-archive-pdfs-carried-over.md)).

Trash, junk, drafts and spam stay an open question
([0016](decisions/0016-folder-exclusions-and-spam.md)); the switches are built and off by default.
Texts for attachments are a separate command pair, `mail texts simulate|apply`
([0028](decisions/0028-texts-for-mail-attachments.md)): it reuses the walk and classification of the
mail commands (without recording anything for the import), finds the target mail through the state or
the key table, reads the mail's attachment documents (reference end `attachments`, batch reads), pairs
local attachment files with documents only by SHA-256 = `contentHash`, and sends the Markdown of a
usable response file through `dms:render` (`outcome: ok`) to documents without a text. Its state
entries (`text|<sha256>|<document id>`) live in the mail state and never count for the rules of
`mail apply`.
