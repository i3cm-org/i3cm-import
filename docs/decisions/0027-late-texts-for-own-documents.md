# 0027 — A text that becomes usable later is attached to the documents this tool created

- Status: accepted (built)
- Date: 2026-12-06

## Context

A scan import may run before its texts are usable, for example while a text source is misconfigured.
Its entries end with `none:<reason>` and, by [0004](0004-texts-taken-over-not-computed.md), would
never be visited again: the documents would stay without the text that exists for them.
[0018](0018-texts-for-attachments-later-step.md) leaves texts for documents already in the target to a
later step, because the tool does not know who made them.

## Decision

1. A known entry gets its text after all when: it ended without a usable text (`none:<reason>`), its
   document was created by this tool (`created` or `duplicate_elsewhere`), the document is still in
   the scan source with the same id and without a text, and a usable text exists now.
2. The text step is the same as for a new document (`dms:render`, `outcome: ok`); `dms.md_present`
   books `present`, and such a document never counts for the `apply.text_race` rule.
3. `simulate` counts these entries as `texts.late`, `apply` the texts attached as
   `results.text.late`.
4. Sidecars whose Markdown file is missing are counted (`texts.no_markdown`, and the reason
   `no_markdown` for a file they name) instead of being skipped silently; the end of a sidecar's name
   is configurable (`sidecar_suffix`, default `.json`).

## Alternatives considered

- **Leave such documents to the later step of 0018:** the tool knows that it created them, so the
  reason of 0018 does not apply.
- **Attach texts to every document without a text:** would touch documents others made.

## Consequences

Fixing a text source and running again repairs earlier runs. Documents that existed before
(`existing`) still get no text from this tool.
