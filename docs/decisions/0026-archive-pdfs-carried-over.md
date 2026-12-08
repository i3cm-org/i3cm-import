# 0026 — Archive PDFs of mails are carried over unchanged after the import

- Status: accepted (built); under kernel 0.12 extended by [0033](0033-archive-step-under-frozen-mails.md)
- Date: 2026-12-06

## Context

Mirror trees may hold, beside each original, an archive PDF (a PDF/A copy of the message made from
that same original). Producing these copies is expensive. The `mail` module stores an archive PDF
for a mail through `storeArchivePdf`, checking it against the SHA-256 of the mail's original; without
it, an archiving worker renders every imported mail again.

## Decision

1. An optional step after the import: when `source.archive_pdf` names a file, the file of a mail
   directory is uploaded unchanged as `application/pdf` and stored with `mail:storeArchivePdf`
   (`status: done`, `sha256` of the original, `filename: archive.pdf`, and `tool`, `toolVersion`,
   `pdfA` from `source.archive_meta` when set).
2. The step runs for mails this run created and for mails that existed already (`mail.duplicate`,
   found after a lost upload) when they have an id. A mail this run did not create is read first; if
   it has an archive PDF (`archivePdfAt`), nothing is stored: an archive PDF in the target is never
   replaced.
3. Each archive PDF is an entry of its own in the state (`<sha256>|<mailbox>|archive`), with the same
   upload, resume and idempotency rules as a mail. Archive entries do not count for the drift rule.
4. After `mail.not_waiting` the mail is read: it is booked `existing` only when it has an archive PDF
   (`archivePdfAt`); otherwise the archive PDF is rejected (tried again with `--retry-rejected`). `mail.kernel_too_old` and `mail.not_archiver` stop the
   archive step for the rest of the run, not the run (exit code 1); the step also does not start
   against a kernel older than 0.11.1 or a `mail` module without `storeArchivePdf` (a warning, exit
   code unchanged). Other refusals reject the archive
   entry; ten in a row stop the step.
5. Archive PDFs over 16 MiB are counted as `too_large` and not uploaded; a missing file is counted.
6. `mail apply --archive-only` imports no mail and carries archive PDFs over to mails imported
   earlier, bounded by `--max-mails` / `--max-bytes`. Without it, archive PDFs follow their mails
   without a bound of their own.

## Alternatives considered

- **Let the archiving worker render every mail again:** costs again what was already paid for.
- **Replace archive PDFs that exist:** could overwrite a newer rendering with an older copy.

## Consequences

An import with archive PDFs needs the `archiver` profile (or a profile that may write the mail) and a
kernel from 0.11.1 on. The archive step's results are reported separately (`results.archive`), and
its refusals make `apply` end with exit 1 like refused mails.
