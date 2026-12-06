# Architecture decisions

Decisions that shape `i3cm-import`, in the format of MADR (Markdown Architectural Decision Records).
Each record states its context, the decision, the alternatives considered and the consequences. A
record is never rewritten in substance: a later decision supersedes it and the old record points to
its successor.

New records start from [the template](0000-template.md).

| Record | Decision | Status |
|---|---|---|
| [0001](0001-check-simulate-apply.md) | Every import runs as check, simulate, apply; apply needs a fresh report of the same configuration | accepted |
| [0002](0002-source-is-only-read.md) | The source is only ever read | accepted |
| [0003](0003-kernel-decides-duplicates.md) | The kernel decides duplicates; the tool predicts them by content hash in the room of the scan source | accepted |
| [0004](0004-texts-taken-over-not-computed.md) | Existing texts are taken over, never computed or replaced | accepted |
| [0005](0005-state-first-and-idempotency-keys.md) | The state is written before every call; idempotency keys per stage | accepted |
| [0006](0006-upload-paths-detected-no-fallback.md) | Upload paths are detected by probes, behind one interface, without silent fallback | accepted |
| [0007](0007-fail-closed.md) | Fail closed on unknown kernels, modules and answers | accepted |
| [0008](0008-pseudonymised-logs-and-reports.md) | Logs and reports are pseudonymised with salted path hashes | accepted |
| [0009](0009-no-private-code-mail-keys-from-a-table.md) | No dependency on private code; mail duplicate keys come from an external table | accepted (mail import planned) |
| [0010](0010-own-error-codes-with-remedy.md) | Own error codes with a fixed explanation and remedy | accepted |
| [0011](0011-rejections-are-results.md) | Rejections are results of an entry; patterns of rejections stop the run | accepted |
| [0012](0012-synchronous-client-and-fake-kernel.md) | A small synchronous client of its own, tested against a scripted fake kernel | accepted |
