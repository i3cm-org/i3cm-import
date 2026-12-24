# 0036 — The tool guards against second documents itself

- Status: accepted (built)
- Date: 2026-12-24
- Changes [0003](0003-kernel-decides-duplicates.md) for scans, from `dms` 0.7 on

## Context

(Behaviour of `dms` 0.7 as announced by the module's maintainers; not verified by this repository.)

Up to `dms` 0.6 an import of a content that the scan source or channel holds already is refused with
`dms.duplicate`. From 0.7 on `dms` stores the same content as often as it is sent and names the other
document in `duplicateOf`. Only the idempotency key still catches a repeat, for 24 hours.

The tool relied on the refusal in three cases: an entry whose import answer was lost and whose upload had
expired was uploaded and imported again; `--retry-rejected` sent an import again that had ended with
`module.timeout` although the module may have carried it out; and a document moved out of the source room
was uploaded again when the state did not know it.

## Decision

1. Before an upload the content is looked up in the snapshot of the run, whatever the version of `dms`. If
   it lies in the source room, nothing is sent; the entry is booked as `existing`.
2. The state keeps `first_sent_at` from the first import request on, also when the upload expires. A refusal
   clears it, unless an earlier request had no answer, in an earlier run or in the same call (a broken
   connection, 408, a 5xx or `module.timeout` before the automatic repeat; the codes for a busy or closed module are refusals).
   A refused resend with `--retry-rejected` clears it too, unless the resend itself got no answer. When an attempt had no answer and its
   repeat finds the ticket used, nothing is uploaded again in that run: the module may still be storing
   the document, and the next run looks into the target first. The text step runs for a document found this way only when it is set; otherwise the text
   result is `skipped:not_ours`, as before.
3. When it is set and the content lies in another room only, the document may be ours, moved since, or
   another one. From `dms` 0.7 on (and when the module names no version on the ticket path) the entry is then rejected with `import.maybe_stored` instead of being
   sent; `--retry-rejected` sends it.
4. `module.timeout` on `dms:import` leaves the entry open with its ticket and key instead of rejecting it.
   The next run asks under the same key. Ten in a row end the run like ten rejections.
5. Both answers are understood: `dms.duplicate` (`existing`) and success with `duplicateOf`
   (`duplicate_elsewhere`; from 0.7 on the other document may lie in the same channel).

## Alternatives considered

- **Draw the snapshot again before every import:** lists the whole tenant per file.
- **Keep the entry in stage `uploaded` after the upload expired:** the ticket cannot be used any more, and
  the key no longer replays.
- **Book a document in another room as `existing`:** if it is another client's, the file would be missing
  in the channel without a word.

## Consequences

- From `dms` 0.7 on a file whose content lies elsewhere in the tenant (`new:duplicate_elsewhere` in the
  simulate report) is stored as a second document. This matters when the state is lost after the
  documents were moved out of the source room: keep the state, and read that count before `apply`.
- A file that another client files during a run is stored a second time, with `duplicateOf`.
- For an entry with `import.maybe_stored`, `--retry-rejected` takes any document in the source room with
  this content as the tool's own; it gets the text, also when another client filed it.
- The switch is needed once more when the run stops before the new upload is recorded, or when the
  resend itself gets no answer. When the run stops after the new upload and the document is moved back to
  the source room before the next run, the entry is taken as known and the document stays without its text.
- States of earlier versions do not show every lost answer: an import whose upload had been given up
  before the upgrade, in a run that then stopped, left no trace. If its document was moved out of the
  source room, the file is stored a second time.
- With older versions an upload that would only have been refused is saved.
- Mails are not concerned: `mail:import` goes on refusing the same mail in the same mailbox
  (`mail.duplicate`), as stated by the maintainers of `mail`.
