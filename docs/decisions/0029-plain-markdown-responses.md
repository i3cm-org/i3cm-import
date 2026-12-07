# 0029 — Response files that hold plain Markdown are taken only when switched on

- Status: accepted (built)
- Date: 2026-12-07

## Context

`mail texts` ([0028](0028-texts-for-mail-attachments.md)) expects beside each attachment the JSON
answer of a document converter and reads the Markdown, the outcome and the errors through JSON
pointers. Earlier runs of the same converter pipeline in some holdings wrote the converter's plain
Markdown output under exactly the same file name instead of the JSON answer. These files are valid
conversions, but were counted as `not_json` and their texts would have to be computed again. A plain
file carries no outcome, no errors and no file name, so the guards of the JSON form cannot be
applied to it.

## Decision

1. A new key `texts.attachments.plain_markdown` (boolean, default `false`). Absent or `false`, the
   tool behaves exactly as before, and the key does not enter `config_sha256`; `true` does.
2. This extends point 4 of [0028](0028-texts-for-mail-attachments.md). When the key is `true`, a
   response file that does not parse as JSON is plain Markdown: it must be valid UTF-8 (else
   `not_utf8`) and its whole content is the Markdown. Valid JSON of any form is evaluated as JSON,
   exactly as without the option. A leading UTF-8 byte order mark is dropped first; a file whose
   first character other than white space is `{` but that does not parse (a truncated or garbled
   response) stays `not_json` and is never taken as Markdown. An empty or white-space-only file is
   `empty` with the option and `not_json` without it. Without the option the bytes are parsed as
   they are.
3. The status, errors and file name pointers do not apply to a plain file. `max_response_bytes` and
   the checks of the Markdown (`empty`, `data_image`, `image_ref`) apply as for a JSON response.
   `tool` and `tool_version` are sent as configured.
4. Simulate and apply use the same evaluation; apply reads the file again before sending, as for a
   JSON response.
5. The reports count plain files separately: `attachments.usable_plain` (of `usable`) and
   `texts.would_write_plain` (of `would_write`).

## Alternatives considered

- **Take plain files always:** a file that is not JSON may be anything (a truncated answer, an
  error page); taking it without an explicit choice of the operator would change the meaning of
  existing configurations and their reports.
- **A separate suffix for plain files:** the files lie under the same name as the JSON answers, so a
  suffix cannot tell them apart; only the content can.
- **Guess the outcome from the content:** a plain file says nothing about success; the operator
  decides by switching the option on after looking at the simulate counts.

## Consequences

Texts converted by earlier runs are taken over without computing them again. A stale plain file
beside a replaced attachment is not caught by a file name check: the text is bound to a document
only through the attachment file it lies beside. Likewise an error page or a log under the
response's name is sent as a text when it passes the Markdown checks. The operator should therefore
switch the option on only for holdings whose plain files came from the converter, after comparing
`not_json` of a simulate without the option with `usable_plain` of one with it. Switching the key
changes `config_sha256`, so apply needs a fresh simulate report. The simulate report shows how many
texts come from plain files before anything is sent.
