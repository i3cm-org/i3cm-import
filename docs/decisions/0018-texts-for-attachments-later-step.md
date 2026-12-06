# 0018 — Texts for mail attachments and for documents already in the target, and replacing texts, are a separate later step

- Status: proposed; the step for mail attachments is built by [0028](0028-texts-for-mail-attachments.md)
  (texts for other documents already in the target and replacing texts stay open)
- Date: 2026-12-06

## Context

Existing Markdown texts could also serve attachments of mails and documents that are already in the
target. Under kernel 0.12, attachments are frozen with their message; their texts are added through
a separate role of the `dms` module that may derive texts for frozen documents, not through the
`dms:render` path the scan import uses (module behaviour, not verified by this repository).
Replacing a text that a document already has needs a rule for which text is better, which the tool
cannot judge.

## Decision

1. Version 0.1 takes over texts only for documents the tool created itself
   ([0004](0004-texts-taken-over-not-computed.md)). The mail import has no text step.
2. Texts for mail attachments, texts for documents already in the target, and replacing existing
   texts are a separate, later step, not part of the scan or mail commands.
3. The later step starts only when all of these hold (the triggers):
   1. the `dms` module running in the target offers the way to add texts to frozen documents;
   2. the question whether and when existing texts may be replaced is decided;
   3. the mail import has run for at least one mailbox.
4. Until then the reports provide the numbers for that decision: `text_candidates` (`replace`,
   `missing`) for documents in the source room with a usable text.

## Alternatives considered

- **Send texts for attachments through `dms:render` during the mail import:** the attachments are
  frozen and the path would not apply; the tool would also need to read every attachment back.
- **Replace weaker texts now:** needs a quality judgement and a decision that has not been made.

## Consequences

After a mail import, attachments have no texts from existing holdings until the later step exists.
Operators see in the reports how many documents could receive or replace a text.
