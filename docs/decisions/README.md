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
| [0009](0009-no-private-code-mail-keys-from-a-table.md) | No dependency on private code; mail duplicate keys come from an external table | accepted (the mail import it concerns is planned) |
| [0010](0010-own-error-codes-with-remedy.md) | Own error codes with a fixed explanation and remedy | accepted |
| [0011](0011-rejections-are-results.md) | Rejections are results of an entry; patterns of rejections stop the run | accepted |
| [0012](0012-synchronous-client-and-fake-kernel.md) | A small synchronous client of its own, tested against a scripted fake kernel | accepted |
| [0013](0013-mail-from-mirror-trees-only.md) | Mail import reads mirror trees only; Maildir and mbox are not supported | proposed (planned) |
| [0014](0014-mapping-approval-bound-to-hash.md) | The folder → mailbox mapping needs an explicit approval bound to its hash; the first run per mailbox is bounded | proposed (planned) |
| [0015](0015-mails-frozen-on-import.md) | Mails are frozen on import under kernel 0.12; the import is irreversible | proposed (planned) |
| [0016](0016-folder-exclusions-and-spam.md) | Trash, junk and drafts folders; spam is kept and hidden, mechanism undecided | open question |
| [0017](0017-mail-metadata-flags-and-dates.md) | Mail flags only from boolean true; received time only from configured pointers; mails without a date skipped | proposed (planned); date policy open question |
| [0018](0018-texts-for-attachments-later-step.md) | Texts for mail attachments and for documents already in the target, and replacing texts, are a separate later step | proposed (planned) |
| [0019](0019-no-hash-cache-no-inventory.md) | No hash cache and no access to any holdings inventory; every run hashes the source again | accepted (built) |
| [0020](0020-fields-as-json-pointers.md) | Sidecar and metadata fields are JSON pointers in the configuration | accepted for sidecars (built); mail planned |
| [0021](0021-own-bound-on-open-uploads.md) | An own bound on open uploads in addition to the kernel's limits | accepted (built) |
| [0022](0022-report-freshness-and-drift.md) | Report freshness and the drift rule between simulate and apply | accepted (built) |
| [0023](0023-renderers-keep-running.md) | Rendering drones keep running; five texts present on fresh documents stop the run | accepted (built) |
| [0024](0024-render-contract-follows-dms-version.md) | The render contract follows the dms version | proposed (adaptation to dms 0.5 planned) |
