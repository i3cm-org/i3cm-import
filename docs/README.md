# Documentation

`i3cm-import` brings existing holdings into the rooms of an i3cm tenant. Version 0.1 handles
scans: files from directory trees go into a scan source of the `dms` module, and Markdown texts
that already exist for a file are taken over instead of being computed again. Every import runs as
`check` → `simulate` (report) → `apply`.

Where to start, by what you want to do:

| You want to | Read |
|---|---|
| Run a first import | [usage.md](usage.md), then [operator/configuration.md](operator/configuration.md) |
| Run the tool on behalf of an operator (agents) | [agent-guide.md](agent-guide.md): order of commands, exit codes, every error code with remedy |
| Configure it | [operator/configuration.md](operator/configuration.md): every key of `import.yaml` |
| Run it repeatedly, read reports, upgrade the target kernel | [operator/running.md](operator/running.md) |
| Prepare the tenant: account, profiles, token, scan source | [tenant-admin/setup.md](tenant-admin/setup.md) |
| Understand how the parts fit together | [architecture.md](architecture.md), then [decisions/](decisions/README.md) for why |
| Know exactly what the tool calls on the kernel | [developer/kernel-interface.md](developer/kernel-interface.md) |
| Look up an error code or a kernel `error_id` | [developer/errors.md](developer/errors.md), [agent-guide.md](agent-guide.md#error-codes) |
| Change the code and run the tests | [developer/testing.md](developer/testing.md) |
| See what changed, report a security problem | [../CHANGELOG.md](../CHANGELOG.md), [../SECURITY.md](../SECURITY.md) |

## Status

| Part | Status |
|---|---|
| Scans into a scan source, kernel 0.11 upload path (`POST /v1/uploads`), single and multipart uploads, crash and resume | built and tested against the fake kernel; not yet run against a live kernel |
| Taking over existing texts through `dms:render` (`outcome: ok`) for documents the tool created, `dms` 0.4.x contract | built and tested against the fake kernel; not yet run against a live kernel |
| Scans on kernels with upload tokens and pickup tickets (kernel 0.12 and later) | built and tested against the fake kernel; not yet run against a live kernel |
| Text step against `dms` 0.5.0 (no `mdplain`, `contentHash` required, `done` answer) | planned, not built: the text step of the ticket path is not yet adapted to `dms` 0.5 ([decisions/0024](decisions/0024-render-contract-follows-dms-version.md)) |
| `mail check` and `mail simulate`: read mail mirror trees, propose a folder → mailbox mapping, predict duplicates from an external key table | built and tested against the fake kernel; not yet run against a live kernel |
| `mail apply`: import mails into mailboxes through `mail:import`, after an approved folder → mailbox mapping; carry archive PDFs over through `mail:storeArchivePdf` | built and tested against the fake kernel; not yet run against a live kernel |
| Hash cache in the state (scan and mail) | built ([decisions/0025](decisions/0025-hash-cache-in-the-state.md)) |
| `mail texts simulate` and `mail texts apply`: texts already made for mail attachments, attached to the attachment documents without a text, paired by content hash ([decisions/0028](decisions/0028-texts-for-mail-attachments.md)) | built and tested against the fake kernel; not yet run against a live kernel |
| Texts for other documents that are already in the target; replacing existing texts | planned for a later version; the tool only counts the candidates |

**Neither upload path has been run against a live kernel yet.** Everything marked "built" is
verified by the test suite against a fake kernel only; runs against live kernels (0.11 and a kernel
with upload tokens) are planned before the tool is relied on.

Open questions that the documentation relies on are marked with "Open question:" where they matter:
room semantics under kernel 0.12 ([decisions/0003](decisions/0003-kernel-decides-duplicates.md),
[architecture.md](architecture.md#classification)), whether a renderer account may report texts under
the rights of kernel 0.12 ([tenant-admin/setup.md](tenant-admin/setup.md#account-and-profiles)),
trash, junk, drafts and spam ([decisions/0016](decisions/0016-folder-exclusions-and-spam.md)) and
the date policy for mails ([decisions/0017](decisions/0017-mail-metadata-flags-and-dates.md)).


## The documents

- [usage.md](usage.md): a first run, texts, the state.
- [agent-guide.md](agent-guide.md): the guide for agents and people who run the tool; it lists every
  own error code (a test keeps it in step with the code).
- [architecture.md](architecture.md): modules, data flow, the life of an entry, crash and resume,
  detection of the upload path, source protection, what the tool never does.
- [operator/configuration.md](operator/configuration.md), [operator/running.md](operator/running.md)
- [tenant-admin/setup.md](tenant-admin/setup.md)
- [developer/kernel-interface.md](developer/kernel-interface.md),
  [developer/errors.md](developer/errors.md), [developer/testing.md](developer/testing.md)
- [decisions/](decisions/README.md): architecture decision records.

The kernel's own documentation (API, profiles, tokens, limits) lives in the kernel repository
[i3cm-org/i3cm-base](https://github.com/i3cm-org/i3cm-base), in its `docs/` (developer API reference,
tenant administrator guide). This documentation names the kernel routes the tool uses but does not
repeat the kernel's reference.

## Glossary

| Term | Meaning |
|---|---|
| Tenant | One isolated customer space of an i3cm instance; every token belongs to one tenant (`target.tenant`). |
| Room | A place in the tenant's room tree where objects live; rights are given on rooms. |
| Scan source | An object of type `dms:ScanSource` that stands for one origin of scanned files (a scanner, a folder); it has a room of its own and a list of `readers`. The import target (`target.source`). |
| Document | An object of type `dms:Document`: one file with its `contentHash` and optional texts (`dms:md`). |
| Profile | A named set of rights (for example `dms:importer`) assigned to accounts or groups on rooms. |
| Drone | The kernel's name (`/v1/drones`) for an account of a program that works for the tenant on its own (rendering, import); it gets profiles and a token but never grants rights. |
| Text renderer | An account that computes texts for documents on its own and reports them through `dms:render` (for example with the profile `dms:renderer`). |
| Upload | On kernel 0.11, a file sent to `/v1/uploads`, identified by an upload id (`upl_…`) that a module operation then assigns. |
| Pickup ticket | On kernels with upload tokens, the handle (`tk_…`) the upload address answers for a stored file; a module operation takes it instead of an upload id. Tickets expire after a day; from kernel 0.12.7 on an unused one can be released. |
| Text | The Markdown of a document (`dms:md`) with its plain form, reported through `dms:render`. |
