# 0033 — Under kernel 0.12 archive PDFs go only to frozen mails with a task read as open

- Status: accepted (built)
- Date: 2026-12-07

## Context

Under kernel 0.12 the `mail` module freezes a mail on import and opens an archive task for it; an
archive PDF becomes a frozen object of its own, stored by `mail:storeArchivePdf` only for a frozen
mail with an open task, and never replaced. An archive worker of the module computes the PDFs that
nobody carries over. Upload tickets cannot be deleted: every upload that is not consumed binds its
bytes for a day ([0031](0031-own-bound-on-staged-bytes.md); released from kernel 0.12.7 on,
[0035](0035-channels-content-hash-and-ticket-release.md)). Mails imported before the upgrade are
frozen only by a separate step; how and by whom is not settled.

## Decision

1. The contract follows the upload path: on the ticket path that of kernel 0.12, else the built one
   of kernel 0.11 ([0026](0026-archive-pdfs-carried-over.md)). The report names it.
2. The tool reads before it uploads: the mails in batches of 200 just before their turn (frozen,
   waiting for TNEF, an archive PDF that is part of the mail, the content hash), then the task of the
   mail. It uploads only for a task it read as `open`, or for a mail this run imported frozen.
3. It never computes an archive PDF, never replaces or adds to one, and never reports a failed
   attempt: a mail it cannot serve is passed over (`skipped.*`), keeps its task for the worker, and
   is looked at again by the next run.
4. `sha256` of the original is sent only when the original in the mirror is byte for byte the mail
   in the target; another variant is passed over unless `source.archive_accept_other_variant` is set.
5. Answers that may mean "someone else stored it" are never repeated; the task is read again. Five
   lost races in a row end the step (a worker runs), three unreadable tasks in a row end it (a
   missing read profile); both end the run with exit code 1.
6. `--archive-only` under this contract needs `--max-mails` until a bounded `--archive-only` run
   has stored an archive PDF; stores of a plain `mail apply` do not lift the bound.

## Alternatives considered

- **Upload first, let the module answer:** every refusal would bind a ticket for a day.
- **Report `failArchivePdf` for files that cannot be taken:** that is the worker's statement about
  its own attempt; a missing file in the mirror is none.
- **Take every variant:** an archive PDF of other bytes may differ from what the target holds; it is
  frozen for good.

## Consequences

The step is slower by one read per mail and one batch read per 200 mails. Mails of the holding that
are not frozen or have no task are counted, not served; the hint `many_no_task` points at a freezing
without tasks. Freezing the holding itself is a separate, explicitly approved step.
