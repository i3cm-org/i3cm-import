# 0023 — Rendering drones keep running; a run stops after five texts present on its own fresh documents

- Status: accepted (built)
- Date: 2026-12-06

## Context

Rendering drones in the tenant compute texts for new documents. When the tool creates a document and
then reports an existing text for it, a drone may have written its own text first; the module then
refuses the second text (`dms.md_present`). Pausing the drones during an import would need rights
and coordination the tool does not have, and stops text production for everyone else.

## Decision

1. The tool does not pause, stop or control other text producers.
2. `dms.md_present` is a result: the text is booked as `present` and never replaced.
3. When five texts in a row are refused with `dms.md_present` on documents the current run has just
   created itself (at the first attempt, without a lock or version conflict before), the run stops
   with `apply.text_race` (exit 3): the drones are evidently faster than the import, and the existing
   texts would be wasted.
4. Any successful text resets the count; documents found as `existing`, or texts retried after a
   lock, do not count.

## Alternatives considered

- **Pause the drones during the import:** outside the tool's rights and role.
- **Ignore `dms.md_present` entirely:** the import would go on wasting its texts on every document.
- **Replace the drone's text:** see [0004](0004-texts-taken-over-not-computed.md); never.

## Consequences

Operators coordinate drones and imports themselves when `apply.text_race` appears. Some documents
get the drone's text instead of the existing one; the report counts them as `present`.
