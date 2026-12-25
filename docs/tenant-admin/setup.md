# Setting up a tenant for i3cm-import

What a tenant administrator prepares before an operator can run `i3cm-import scan`. The tool creates
nothing of this itself: no scan source, no account, no right, no token. Profiles, accounts and tokens
are described in full in the kernel's tenant administrator guide (in the `docs/` of
[i3cm-org/i3cm-base](https://github.com/i3cm-org/i3cm-base)) and in the documentation of the
`dms` module; this page names what the tool needs and why.

## Overview

| What | Why |
|---|---|
| Module `dms` active, with the operations `import` and `render` | the tool creates documents with `dms:import` and reports existing texts with `dms:render`; `check` stops with `target.module_missing` otherwise |
| An inbound channel (`dms:Channel`, `dms` 0.6) or a scan source (`dms:ScanSource`, before) and its room | the target of the import; its object id goes to `target.source` |
| One account for the import, with the profiles below | everything the tool does in the tenant runs under this account |
| The account in `readers` of the scan source (`dms` 0.4.x), or its reader profile at the source's or channel's room (from 0.5 on) | so that it can read the target and its documents |
| A token for the account, in a file | the tool reads it from `target.token_file` |

`dms` is a mandatory module and active in every tenant; on kernels with upload tickets the tenant
needs a `dms` version that takes pickup tickets (0.5.0 or later, or the parameter name given to the
operator for `target.ticket_param`). The tool's text step speaks the `dms:render` contract of
`dms` 0.4.x, 0.5.x and 0.6.x ([../developer/kernel-interface.md](../developer/kernel-interface.md#dmsrender));
with another version the operator either postpones the import or imports without texts
([../operator/running.md](../operator/running.md#upgrading-the-target-kernel)).

## Channel (`dms` 0.6)

With `dms` 0.6 every scan source becomes an inbound channel with the same object id and room: an
existing configuration stays valid. A frozen scan source does not become a channel; `check` then stops
with `target.source_not_readable`, and a new channel is needed. For a new target create a channel with
the `dms` operation `createChannel` (profile `dms:channelAdmin`) and give the operator its object id
for `target.source`. A paused or retired channel takes no documents (`target.channel_closed`). The
account reads the channel with `dms:channelReader` at the channel's room (it replaces
`dms:sourceReader`, which stays an alias for one release).

## Scan source (`dms` before 0.6)

Create the scan source with the `dms` operation `createScanSource` (profile `dms:sourceAdmin`); it also
creates the source's room. Give the operator:

- the **object id** of the scan source (for `target.source`);
- the **id of its room** (for `target.source_room`; `check` also prints the room it finds).

The tool predicts duplicates per room: a file is skipped as `duplicate_target` when a document with
the same content lies in the room of the scan source and is not part of an unpacked archive. Keep
documents of other origins out of that room, or the tool may skip a file that the scan source does not
hold yet. If the scan source moves to another room, update `target.source_room`.

## Account and profiles

What each profile allows is kernel/module behaviour, see the [kernel docs](https://github.com/i3cm-org/i3cm-base/tree/main/docs); not verified by this repository; the table says what the tool expects.

Use an account of its own for the import, for example a drone account (`POST /v1/drones` with its
profiles answers a token once) or an agent account with a token. Give it these `dms` profiles:

| Profile | What the tool needs it for |
|---|---|
| `dms:importer` | create documents in the scan sources (`dms:import`); it reads nothing |
| `dms:sourceReader` (from `dms` 0.6 on `dms:channelReader`) | read the scan source and its documents (the check of `target.source`, the snapshot of the source room). `dms` 0.4.x: it reads the scan sources that name the account in `readers`. `dms` 0.5: it is assigned by hand per scan source at the source's room (see [Profiles under kernel 0.12](#profiles-under-kernel-012)); `readers` gives no right by itself |
| `dms:renderer` | read documents in every room: the snapshot compares the walk with all documents of the tenant (`duplicate_elsewhere`, documents outside the source room); report texts through `dms:render` |

With `dms` 0.4.x, enter the account (or a group it belongs to) in **`readers`** of the scan source;
with `dms` 0.5, assign `dms:sourceReader` to the account at the room of the scan source
(`POST /v1/assignments` with `room`). Without it, `check` ends with `target.source_not_readable`.

`dms:renderer` sees the documents of every room, also attachments in the rooms of other modules: give
it only to the tenant's own import account. Without it the snapshot is limited to what the account can
read, so duplicates elsewhere in the tenant are not predicted (the kernel still refuses duplicates in
the same scan source), and the module may refuse the texts (`rights.denied`, counted as rejected
texts).

Open question: whether an account with `dms:renderer` may still report texts through `dms:render`
under the rights of kernel 0.12 is not verified. If it may not, texts are rejected with
`rights.denied`, and three in a row stop the run (`apply.rejected_in_a_row`); the imports themselves
are not affected.

The tool never sends a lock with `dms:render`; if a text renderer (an account that computes texts on its own) works on the same document at the
same moment, the tool books `skipped:locked` or `skipped:conflict` and tries again in a later run.
Five texts in a row that a renderer wrote first on documents the tool had just created stop the run
(`apply.text_race`): coordinate the text renderers and the import.

## Token

Issue a token for the account and hand it to the operator as a file:

- one line, the token only;
- mode 600 (`check` refuses a file readable or writable by group or others: `config.token_mode`);
- outside the source directories and outside any repository.

The tool reads the token, sends it only to `target.server` (never to another host, redirects are not
followed) and never writes it anywhere. On kernels with upload tokens it also asks the kernel for
short-lived upload tokens with this token; they stay in memory.

A token that lapses or is revoked makes every command end with exit 3 (`auth.*`, 401); issue a new one
and replace the file.

## Limits that concern the account

The values below are kernel/module behaviour, see the [kernel docs](https://github.com/i3cm-org/i3cm-base/tree/main/docs); not verified by this repository. The tool only keeps its own bound (`limits.max_open_uploads`) and
reacts to the kernel's refusals.

- **Open uploads:** the kernel allows 100 open uploads per account; the tool keeps below
  `limits.max_open_uploads` (default 80). Unassigned uploads expire after the kernel's upload time to
  live (default 24 hours). Run no other uploading program under the same account.
- **Kernels with upload tickets:** one upload token runs at most 8 uploads at once, and the uploaded
  but not yet attached bytes and tickets per account are bounded (default 8 GiB). Unused tickets
  expire by themselves.

## Mailboxes

The mail commands need:

- a separate account (with its own token file) with the `mail` module's import profile and an entry
  in `readers` of every target mailbox (`mail check` reports `target.mailbox_not_readable` otherwise);
- the mailboxes themselves: the tool never creates mailboxes; give the operator the id of each one
  for the `map` lines;
- a folder → mailbox mapping approved by the owner of the mail before anything is imported
  ([decisions/0014](../decisions/0014-mapping-approval-bound-to-hash.md)); the operator hands the
  mapping table of `mail simulate` to the owner;
- for carrying over archive PDFs (`source.archive_pdf`): under kernel 0.11 the profile `archiver`
  (or another profile that may write the mails) and a kernel from 0.11.1 on
  ([decisions/0026](../decisions/0026-archive-pdfs-carried-over.md)); under kernel 0.12 see below;
- on kernels with upload tickets: the name under which `mail:import` takes a ticket, for
  `target.ticket_param`;
- for `mail texts` (texts for attachments,
  [decisions/0028](../decisions/0028-texts-for-mail-attachments.md)): the `dms` module with `render`,
  the right to read the mails and their attachments in the mailboxes' rooms, and a profile that may
  report texts through `dms:render` on those attachment documents (under `dms` 0.5 on frozen
  documents: the profile the module names for deriving texts; module behaviour, not verified by this
  repository). An access denial counts as a rejected text; three in a row stop the run.

Under kernel 0.12 imported mails are frozen and cannot be removed
([decisions/0015](../decisions/0015-mails-frozen-on-import.md)).

### Profiles under kernel 0.12

Assignments of profiles that carried conditions under kernel 0.11 are not taken over by the kernel
upgrade; check the assignments of the import accounts after it. What each profile allows is module
behaviour as its maintainers state it, not verified by this repository.

| Account | Profile | Assigned on | For |
|---|---|---|---|
| scan import | `dms:importer` | room `dms` | `dms:import` |
| | `dms:renderer` | room `root` | `dms:render` (deriving texts, writing the render record in `dms/work`), the snapshot |
| | `dms:sourceReader`, assigned per scan source at the source's room (`POST /v1/assignments` with `room`) | room of the scan source | reading the scan source and its room. From `dms` 0.5 on, an entry in `readers` gives no right by itself, and `sourceReader` assigned without a room reads nothing |
| mail import | `mail:importer` | room `mail` | `mail:import` |
| | entry in `readers` of every target mailbox | — | mailbox, snapshot, attachments |
| | `mail:archiverRead` and `mail:archiverWrite` | room `mail` and work room `mail-work/archive` | the archive step (not `mail:archiver` any more) |
| | `mail:mailboxAdmin` | room `mail` | only for `mail check --freeze-preview` and `mail apply --freeze-stock`, assigned for the duration of these runs and withdrawn afterwards; in normal operation the import account has no right to write mailboxes |
| | `dms:renderer` or `mail:textWorker` | room `mail` | `mail texts apply`: attachments are frozen with their mail; their text is a derived text and needs `derive` |

From `mail` 0.16 on `mail:importer` is enough for the archive step: neither `mail:archiverRead` and
`mail:archiverWrite` nor `mail:mailboxAdmin` is needed, and the archive worker may keep running. The
rest of this section applies to earlier versions.

Which profiles the import account gets for the archive step is decided by the operator of the
tenant. Without `mail:archiverRead` the archive step ends with `archive.task_unreadable`; without
`mail:archiverWrite` archive PDFs are rejected with `rights.denied` or `room.unknown` and three in a row end the step.
Stop the module's archive worker on the tenant while archive PDFs are carried over; otherwise it
computes what this tool would take over (`archive.worker_race`).
