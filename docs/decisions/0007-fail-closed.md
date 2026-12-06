# 0007 — Fail closed on unknown kernels, modules and answers

- Status: accepted
- Date: 2026-12-05

## Context

The tool depends on the exact form of kernel answers and on the operations of the `dms` module. A
kernel answer it does not understand, read with lenient defaults, turns into wrong decisions: a
snapshot read as empty predicts no duplicates, a missing field read as "no text" sends texts that
should not go.

## Decision

1. The kernel must be 0.11.0 or later; the tenant of the token must equal `target.tenant`; `dms` must be
   active with `import` and `render`; the scan source must be readable and of type `dms:ScanSource`.
2. A successful answer that is not JSON, lacks a field the tool reads, has the wrong type, or is cut off
   is `response.malformed` and stops the run; in the snapshot it is a report error that blocks `apply`.
   Paging that is not strictly ascending is malformed too.
3. Unknown probe answers, unknown statuses outside the known classes, 401, 403 and `auth.*` stop the run.
4. Defaults apply only to absent settings, never to unreadable ones; an unknown configuration key is
   an error.

## Alternatives considered

- **Lenient parsing with defaults:** keeps the tool running against changed kernels, at the price of
  silent wrong results.

## Consequences

A kernel change in a field the tool reads stops the tool until it is adapted, visibly and before it
writes. The fake kernel of the tests encodes the expected forms and has to follow kernel changes.
