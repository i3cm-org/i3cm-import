# 0030 — The rooms of an object are read in both forms; a room is found, not guessed

- Status: accepted (built)
- Date: 2026-12-07

## Context

Kernel 0.11 names one room per object (`room`). Kernel 0.12 names the list of rooms the caller can
read (`rooms`); an object can lie in work rooms besides its own room, and an object whose rooms the
caller cannot read names an empty list. The tool decides by the room whether a document lies in the
scan source and whether a mail lies in its mailbox; a wrong answer predicts duplicates wrongly or
imports into the wrong place.

## Decision

1. One function reads the rooms of an object: the entries of `rooms` (ids, or objects with `id`);
   without `rooms`, the one `room`; without either, unknown. Any other form of `rooms` is a malformed
   answer, never "no room".
2. "Lies in room R" means R is one of the rooms. Further rooms do not change the result.
3. An empty list is not an error: the object counts as "elsewhere" and is counted
   (`counts.target_roomless`). An unknown room stays the report error `snapshot.no_room`.
4. The room of a scan source or a mailbox is the first id of its reference end `room` when the
   object's rooms contain it; when the end is empty or cannot be read, the one room the object
   names; otherwise the command stops (`target.source_room_unknown`, `target.mailbox_not_readable`).
   The tool never picks one of several rooms. For an inbound channel (`dms` 0.6) see
   [0035](0035-channels-content-hash-and-ticket-release.md).

## Alternatives considered

- **Take the first entry of `rooms`:** the order is not specified; a work room could come first.
- **Treat an empty list as an error:** it is a legal answer of the kernel for objects the caller
  cannot see the room of; stopping on it would block every apply on a shared tenant.

## Consequences

Both kernel versions are served by the same code. A document that lies only in rooms the account
cannot read is predicted as "elsewhere", so its import is sent and the kernel decides. The counts
`target_roomless` and the errors `snapshot.*` show what the snapshot could not place.
