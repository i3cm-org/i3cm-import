# 0015 — Mails are frozen on import under kernel 0.12; the import is irreversible

- Status: proposed (built); from `mail` 0.16 on the module freezes later by itself ([0037](0037-archive-pdf-with-the-import.md))
- Date: 2026-12-06

## Context

From kernel 0.12 on, the `mail` module freezes a message and its attachments when it imports them:
the message cannot be changed or deleted afterwards (kernel/module behaviour, see the kernel and
module documentation; not verified by this repository). A scan import can be cleaned up by people
if it goes wrong; a mail import cannot. Every safeguard of the mail import has to act before the
first message is sent.

## Decision

1. The tool treats `mail apply` as irreversible on every kernel and designs its safeguards for that
   case.
2. Nothing is imported without the approved mapping of [0014](0014-mapping-approval-bound-to-hash.md);
   the first run per mailbox is bounded.
3. Every value the tool adds to a message (target folder, flags, received time) is derived by a fixed,
   documented rule from the configuration and the metadata, and is part of the approved hash where
   it depends on configuration ([0017](0017-mail-metadata-flags-and-dates.md)).
4. Policies that would add a guessed value (for example a received time taken from a file time) stay
   off until they are decided explicitly.
5. The original is sent unchanged (`message/rfc822`); the tool never edits a message.
6. Which folders are imported at all (trash, junk, drafts) is part of the approval
   ([0016](0016-folder-exclusions-and-spam.md)).

## Alternatives considered

- **Import first, correct later:** not possible for frozen messages.
- **Import into a staging mailbox and move later:** moving would need module operations that do not
  exist for frozen messages, and doubles the work of the owner.

## Consequences

The mail import is slower to start: report, decision, approval, a bounded first run, a check in the
target, then the rest. Open questions about folders and dates block the affected folders or messages
instead of being settled by a default that adds data.
