# Architecture decisions

Decisions that shape `i3cm-import`, in the format of MADR (Markdown Architectural Decision Records).
Each record states its context, the decision, the alternatives considered and the consequences. A
record is never rewritten in substance: a later decision supersedes it and the old record points to
its successor.

New records start from [the template](0000-template.md).

Statuses: **accepted** — decided; where the record concerns code, "built" means the code in `src/`
follows it. **proposed** — the direction is set but not yet confirmed or not yet built ("planned").
**open question** — not decided; the record states what holds until it is. Open questions that other
documents rely on are marked there with a line starting "Open question:".

| Record | Decision | Status |
|---|---|---|
| [0001](0001-check-simulate-apply.md) | Every import runs as check, simulate, apply; apply needs a fresh report of the same configuration | accepted |
| [0002](0002-source-is-only-read.md) | The source is only ever read | accepted |
| [0003](0003-kernel-decides-duplicates.md) | The kernel decides duplicates; the tool predicts them by content hash in the room of the scan source | accepted (built); open question on rooms under kernel 0.12 |
| [0004](0004-texts-taken-over-not-computed.md) | Existing texts are taken over, never computed or replaced | accepted (built for `dms` 0.4.x; see 0024) |
| [0005](0005-state-first-and-idempotency-keys.md) | The state is written before every call; idempotency keys per stage | accepted |
| [0006](0006-upload-paths-detected-no-fallback.md) | Upload paths are detected by probes, behind one interface, without silent fallback | accepted |
| [0007](0007-fail-closed.md) | Fail closed on unknown kernels, modules and answers | accepted |
| [0008](0008-pseudonymised-logs-and-reports.md) | Logs and reports are pseudonymised with salted path hashes | accepted |
| [0009](0009-no-private-code-mail-keys-from-a-table.md) | No dependency on private code; mail duplicate keys come from an external table | accepted (built) |
| [0010](0010-own-error-codes-with-remedy.md) | Own error codes with a fixed explanation and remedy | accepted |
| [0011](0011-rejections-are-results.md) | Rejections are results of an entry; patterns of rejections stop the run | accepted |
| [0012](0012-synchronous-client-and-fake-kernel.md) | A small synchronous client of its own, tested against a scripted fake kernel | accepted |
| [0013](0013-mail-from-mirror-trees-only.md) | Mail import reads mirror trees only; Maildir and mbox are not supported | proposed (built) |
| [0014](0014-mapping-approval-bound-to-hash.md) | The folder → mailbox mapping needs an explicit approval bound to its hash; the first run per mailbox is bounded | proposed (built) |
| [0015](0015-mails-frozen-on-import.md) | Mails are frozen on import under kernel 0.12; the import is irreversible | proposed (built); changed by 0037 from `mail` 0.16 on |
| [0016](0016-folder-exclusions-and-spam.md) | Trash, junk and drafts folders; spam is kept and hidden, mechanism undecided | open question (switches built) |
| [0017](0017-mail-metadata-flags-and-dates.md) | Mail flags only from boolean true; received time only from configured pointers; mails without a date skipped | proposed (built); date policy open question |
| [0018](0018-texts-for-attachments-later-step.md) | Texts for mail attachments and for documents already in the target, and replacing texts, are a separate later step | proposed; the step for mail attachments is built by 0028 |
| [0019](0019-no-hash-cache-no-inventory.md) | No hash cache and no access to any holdings inventory; every run hashes the source again | superseded by 0025 (point 2, no inventory, stays) |
| [0020](0020-fields-as-json-pointers.md) | Sidecar and metadata fields are JSON pointers in the configuration | accepted (built) |
| [0021](0021-own-bound-on-open-uploads.md) | An own bound on open uploads in addition to the kernel's limits | accepted (built) |
| [0022](0022-report-freshness-and-drift.md) | Report freshness and the drift rule between simulate and apply | accepted (built) |
| [0023](0023-renderers-keep-running.md) | Text renderers keep running; five texts present on fresh documents stop the run | accepted (built) |
| [0024](0024-render-contract-follows-dms-version.md) | The render contract follows the dms version | accepted (built) |
| [0025](0025-hash-cache-in-the-state.md) | A hash cache in the state, keyed by size, times, device and inode; `--rehash` | accepted (built) |
| [0026](0026-archive-pdfs-carried-over.md) | Archive PDFs of mails are carried over unchanged after the import; never replaced | accepted (built) |
| [0027](0027-late-texts-for-own-documents.md) | A text that becomes usable later is attached to documents this tool created; sidecars without Markdown are counted | accepted (built) |
| [0028](0028-texts-for-mail-attachments.md) | Existing texts are attached to mail attachments that have none, paired by content hash | accepted (built) |
| [0029](0029-plain-markdown-responses.md) | Response files that hold plain Markdown are taken only when switched on | accepted (built) |
| [0030](0030-rooms-of-an-object.md) | The rooms of an object are read in both forms; a room is found, not guessed | accepted (built) |
| [0031](0031-own-bound-on-staged-bytes.md) | On the ticket path an own bound on the bytes of unconsumed tickets | accepted (built) |
| [0032](0032-no-date-outside-the-row.md) | Mails without a date are rejected outside the row of rejections, with a bound of their own | accepted (built) |
| [0033](0033-archive-step-under-frozen-mails.md) | Under kernel 0.12 archive PDFs go only to frozen mails with a task read as open | accepted (built) |
| [0034](0034-freezing-the-holding.md) | Freezing the holding needs its own consent, a budget per run, and a confirmed dry run | accepted (built) |
| [0035](0035-channels-content-hash-and-ticket-release.md) | With dms 0.6 the target is a channel, the hash is the kernel's; unused tickets are released | accepted (built) |
| [0036](0036-no-duplicate-refusal-from-dms-07.md) | From dms 0.7 on no duplicate is refused: the tool looks a content up in the target before every upload | accepted (built) |
| [0037](0037-archive-pdf-with-the-import.md) | From mail 0.16 on the archive PDF goes along with the import, and the module freezes the mails itself | accepted (built) |
| [0038](0038-undated-mails-from-mail-014.md) | From mail 0.14 on the tool itself looks for a missing date | accepted (built) |
