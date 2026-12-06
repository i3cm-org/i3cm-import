# 0004 — Existing texts are taken over, never computed or replaced

- Status: accepted
- Date: 2026-12-05

## Context

For many files of a holding, Markdown texts already exist from earlier conversion runs. Computing them
again costs a lot of time. But a text attached to the wrong file, a text with lost content, or an
overwritten better text is worse than no text, and text renderers in the tenant may produce texts
at the same time.

## Decision

1. A text is taken over only when its sidecar JSON names the SHA-256 **and** the size of the file, and
   the tool version that made it; file names play no part. Further checks: schema version (optional),
   no text loss, no embedded images, size bound, valid UTF-8, not empty, no image references.
2. Texts go only through `dms:render` with `outcome: ok`, as a renderer would report them. The tool has
   no call that ends, replaces or writes a text directly.
3. Texts go only to documents this tool created (or found after its own import request whose answer
   was lost). A document that already has a text keeps it (`dms.md_present` is a result).
4. Documents that are already in the target and have a usable text available are only counted
   (`text_candidates`); replacing texts is left to a later decision.
5. The tool never computes a text and never controls text renderers. Five `dms.md_present` in a row
   on documents it had just created stop the run (`apply.text_race`).

## Alternatives considered

- **Match texts by file name:** names repeat and change; the hash in the sidecar is unambiguous.
- **Write texts directly to the document:** would bypass the module's checks and its record of
  renderings.
- **Replace weaker existing texts:** needs a quality judgement the tool cannot make.

## Consequences

Texts without a sidecar that names the file's hash are never used. Documents created by others get no
text from the tool. Changes to `dms:render` must be followed by the tool: the built request is the
contract of `dms` 0.4.x (it carries `mdplain`); `dms` 0.5.0 refuses `mdplain`, derives the plain text
itself and requires a `contentHash` of the rendered content. The adaptation is planned in
[0024](0024-render-contract-follows-dms-version.md); until it is built, the text step works with
`dms` 0.4.x only. Texts for mail attachments, for documents already in the target, and replacing
texts are a later step ([0018](0018-texts-for-attachments-later-step.md)); the text renderers are not paused
([0023](0023-renderers-keep-running.md)).
