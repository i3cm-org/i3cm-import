# 0037 — From mail 0.16 on the archive PDF goes along with the import, and the module freezes

- Status: accepted (built)
- Date: 2026-12-24
- Replaces [0033](0033-archive-step-under-frozen-mails.md) and [0034](0034-freezing-the-holding.md) from `mail` 0.16 on

## Context

(Behaviour of `mail` 0.16 as documented by the module before its release; not verified by this repository
against a running kernel.)

Up to `mail` 0.15 a mail freezes at its import, and an archive PDF is stored only for a frozen mail with an
open task, in the role of the archive worker. From 0.16 on a mail stays open after its import in every
folder, the module's schedule freezes it once its work is done, and a mail whose archive PDF is still
wanted does not freeze. An importer that has the PDF hands it over: in `mail:import` (`archivePdf`), or
for a mail already stored with `mail:attachArchivePdf`, which needs only the rights of the import.

## Decision

1. The contract is chosen by the operation `attachArchivePdf` in `GET /v1/modules` on the ticket path, not
   by a version number (`results.archive.contract: mail-0.16`). Older modules are served as before.
2. The archive PDF is uploaded before the import and goes along in the same call. Its ticket is part of
   the idempotency key.
3. An archive PDF never keeps a mail out. When the module refuses it (`mail.not_a_pdf`,
   `mail.content_changed`, `mail.bad_archive_ref`, `mail.bad_params` for it) or the call ends with `module.timeout`, the mail is
   imported without it. A refused PDF is booked as rejected; after a timeout, or when one of the two
   uploads was gone, the archive step hands the PDF over with `attachArchivePdf`. A call that timed out
   may have run through: then the mail is found in the target, and a used ticket shows that the archive
   PDF at the mail is the tool's own.
4. Mails stored earlier get their archive PDF with `--archive-only` through `attachArchivePdf`, open or
   frozen, in every folder. The rules on variants, on the bound of the first run, and that an archive
   PDF in the target is never replaced stay.
5. The tool freezes nothing. `--freeze-stock` and `--freeze-preview` are refused with
   `archive.freeze_unsupported`.
6. An open mail is the normal case: the report counts what the mails wait for (`results.waiting`) instead
   of `frozen` and `not_frozen`.

## Alternatives considered

- **Import first, then always `attachArchivePdf`:** the module would give every mail an archive order in
  between, and the archive worker would compute a PDF that is already there.
- **Reject the mail with its archive PDF:** a broken file beside a mail would lose the mail.
- **Keep `--freeze-stock` as a wrapper:** it would only do earlier what the schedule does anyway.

## Consequences

- `source.archive_meta` (`tool`, `tool_version`, `pdf_a`) is not sent any more: the module takes no such
  values from an importer and records `import` as the tool.
- Mails in trash, junk and drafts folders get archive PDFs too.
- The account needs neither `archiver` nor `mailboxAdmin`.
