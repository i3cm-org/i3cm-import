# 0036 — The tool guards against second documents itself

- Status: accepted (built)
- Date: 2026-12-24
- Changes [0003](0003-kernel-decides-duplicates.md) for scans, from `dms` 0.7 on

## Context

(Behaviour of `dms` 0.7 as announced by the module's maintainers; not verified by this repository.)

Up to `dms` 0.6 an import of a content that the scan source or channel holds already is refused with
`dms.duplicate`. From 0.7 on `dms` stores the same content as often as it is sent and names the other
document in `duplicateOf`. Only the idempotency key still catches a repeat, for 24 hours.

Two paths of the tool relied on the refusal: an entry whose import answer was lost and whose upload
had expired was uploaded and imported again, and `--retry-rejected` sent an import again that had ended
with `module.timeout` although the module may have carried it out.

## Decision

1. Before an upload the content is looked up in the snapshot drawn at the start of the run, whatever the
   version of `dms`. If it lies in the source room, nothing is sent; the entry is booked as `existing`.
2. The text step runs for such a document only when an earlier request of this tool may have made it;
   otherwise the text result is `skipped:not_ours`, as before.
3. Both answers are understood: `dms.duplicate` (`existing`) and success with `duplicateOf`
   (`duplicate_elsewhere`; from 0.7 on the other document may lie in the same channel).

## Alternatives considered

- **Draw the snapshot again before every import:** lists the whole tenant per file.
- **Keep the entry in stage `uploaded` after the upload expired:** the ticket cannot be used any more, and
  the key no longer replays.

## Consequences

- A file that another client files during a run is stored a second time, with `duplicateOf`. That is
  what `dms` 0.7 intends.
- With older versions an upload that would only have been refused is saved.
