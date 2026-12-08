# 0034 — Freezing the holding needs its own consent, a budget per run, and a confirmed dry run

- Status: accepted (built)
- Date: 2026-12-07

## Context

Mails imported before kernel 0.12 are not frozen and have no archive task; archive PDFs can be
carried over only to frozen mails with a task ([0033](0033-archive-step-under-frozen-mails.md)). The
`mail` module freezes them through `mail:freezeStock`. That operation acts on every mail of the
tenant the caller can read, including sent mails and mails of other importers, deletes and fails
deposits, and cannot be undone. Who freezes the holding is the decision of the owner of the mails.

## Decision

1. `mail apply --archive-only --freeze-stock` calls `freezeStock`; without the switch it is never
   called. The switch needs its own consent (`approval.freeze_stock.by`, `.date`); the approval of
   the mapping does not cover it.
2. Every run needs `--max-freeze <N>`: the budget of mails `freezeStock` checks in that run. It is
   independent of `--max-mails`, which still counts the archive PDFs carried over.
3. The preconditions are checked in a fixed order, the cheap and local ones before any request.
4. The cursor is kept in the state after every page; a later run goes on there. Refusals of
   `freezeStock` (for example `rights.denied`, a second `module.timeout`, `idempotency.*`) end the
   paging, not the carrying over of PDFs to mails already frozen, and the run ends with exit code 1.
   Errors of the classes "everything stops" and transient (after their repeats) end the whole run,
   as for every other call.
5. `--freeze-stock` cannot be combined with `--only`: `freezeStock` acts on the whole tenant.
6. The numbers for the decision come from a dry run (`mail check --freeze-preview`), which starts
   with a probe of one mail and requires every answer to confirm `dryRun: true`; an answer that does
   not is taken as a real call and stops everything at once. The dry run never repeats a call, not
   even after a network error, a 5xx or `module.timeout`; it stops and names how many mails the call
   may have touched at most.
7. The help text of the switch, the operator documentation and the message of the missing consent
   name every effect of `freezeStock` in the same words.

## Alternatives considered

- **Freeze as part of every `--archive-only` run:** acts on the whole tenant without anyone deciding.
- **Bound freezing by `--max-mails`:** would take hundreds of runs for a large holding, and couples
  two different things.
- **Trust the dry-run parameter:** a module that ignored it would freeze for real; the probe bounds
  that to one mail.

## Consequences

Freezing is slow and explicit, and the operator sees per run how far it got. The account needs the
right to freeze only for these runs.
