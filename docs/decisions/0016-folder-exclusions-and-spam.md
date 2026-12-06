# 0016 — Trash, junk and drafts folders; handling of spam

- Status: open question (the switches of point 1 are built, all off by default)
- Date: 2026-12-06

## Context

Mail holdings contain folders that are not ordinary correspondence: trash, junk (spam) and drafts.
Imported messages are frozen ([0015](0015-mails-frozen-on-import.md)): whatever is imported stays.
Removing or redacting spam after the import is therefore not possible, and spam that is imported
would show up in lists and search of the mailbox. On the other hand, a holding should be taken over
completely where possible, and a message filed as junk may have been filed wrongly.

## Decision

Open question: whether trash, junk and drafts folders are imported, and in which form, is not
decided. Until it is:

1. Mapping lines can mark a folder with `kind: trash`, `junk` or `drafts`; such lines are imported
   only when the matching switch `include.trash`, `include.junk` or `include.drafts` is `true`. The
   default of each switch is `false` (planned; this default is a precaution, not a decision of the
   owner).
2. Messages flagged as deleted inside ordinary folders are imported with the flag `\Deleted`
   (see [0017](0017-mail-metadata-flags-and-dates.md)); the exclusion concerns folders, not flags.
3. Direction for spam: spam is to be **kept** (imported and frozen like any other message) and
   **hidden** from lists and search, rather than left out, removed or redacted. The mechanism that
   hides it (a target folder, a flag, a parameter of the module, or a module feature not yet
   present) is not decided; it depends on what the `mail` module offers. Open question: how the
   module recognises, at import, a message that is to be hidden or treated differently.
4. Until the mechanism is decided, junk folders are listed separately in the mapping table of
   `mail simulate` (state `excluded`, kind `junk`, with counts and bytes), so that the owner decides
   on them explicitly with the rest of the mapping.

## Alternatives considered

- **Leave junk out for good:** loses messages filed as junk by mistake, and the holding is no longer
  complete.
- **Import junk like any other folder:** spam would appear in lists and search, and could not be
  removed afterwards.
- **Remove or redact spam after the import:** not possible for frozen messages.

## Consequences

Junk, trash and drafts folders are not imported by any run until the owner decides and the
configuration says so; the mapping table keeps them visible with their size. A decision on the
mechanism may need a change in the `mail` module and a later version of this record.
