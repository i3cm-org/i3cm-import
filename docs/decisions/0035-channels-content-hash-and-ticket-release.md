# 0035 — Channels, the kernel's content hash and released tickets

- Status: accepted (built)
- Date: 2026-12-24

## Context

`dms` 0.6 changes three things the scan import relies on (module behaviour as stated by the module's
maintainers; not verified by this repository):

- A scan source becomes an inbound channel (`dms:Channel`) with the same object id. Its room is at the
  end `channelRoom`; `dms:import` takes the id as `channel` (`source` stays an alias for one release).
  A channel can be paused or retired and then takes no documents.
- The attribute `dms:Document.contentHash` is no longer written. The hash of a document is the one the
  kernel computes, `content.sha256`.
- `dms:render` keeps the contract of 0.5.

A tool that reads only the attribute finds no hash on any document stored by `dms` 0.6 and stops with
`snapshot.no_hash`. Separately, kernel 0.12.7 can release a pickup ticket that is not needed any more;
before, its bytes counted against the account for a day.

## Decision

1. The hash of a document is `content.sha256`; the attribute `contentHash` is read only when the object
   names no `content.sha256`. A value that is no SHA-256 is a malformed answer, never "no hash".
2. The type of the object at `target.source` decides, not a switch: with `dms:Channel` the room is
   `channelRoom` and the import names `channel`; with `dms:ScanSource` alone (before 0.6) nothing
   changes. The configuration key stays `target.source`, so an upgraded target needs no new
   configuration. From `dms` 0.6 on, a scan source that did not become a channel is refused
   (`target.source_not_readable`).
3. A channel without exactly one `channelRoom` stops with `target.source_room_unknown`; the rooms the
   channel object itself lies in are not used instead.
4. A paused or retired channel stops `check`, `simulate` and `apply` (`target.channel_closed`); when it
   is closed during a run, the run stops and the entry keeps its ticket and its idempotency key.
5. The idempotency key of an import into a channel differs from the one into a scan source, because the
   body differs. An import whose answer was lost before the upgrade is sent under a new key; its used
   ticket is refused (`ticket.invalid`) and the document is found in a fresh snapshot.
6. An unused ticket is released (`POST /v1/tickets/release`). Without the route (asked once per run),
   after a refusal, or once a release failed through all repeats (then for the rest of the run) it is
   an orphan as before. Upload sessions are left to expire, those of a failed part of a large mail
   recorded as orphans; so are the tickets beside a large mail when `mail:import` gave no final answer: its order may still take
   them.

## Alternatives considered

- **Keep sending `source`:** works for one release only.
- **Decide by the `dms` version alone:** says nothing about a scan source the upgrade left out, and a
  kernel need not name a version.

## Consequences

One version of the tool serves `dms` 0.4 to 0.6. A report made before the `dms` upgrade does not serve an
`apply` after it (the versions are compared), so `simulate` runs once more. A document whose content was
replaced in the target (a redaction) has another hash there: its original file counts as new, for the
module as well. A paused mailbox stops a whole mail run, not only its own mails.
