# 0028 — Existing texts are attached to mail attachments that have none, paired by content hash

- Status: accepted (built)
- Date: 2026-12-06

## Context

The `mail` module turns every attachment of an imported mail into a document of its own
(`mail:MailAttachment`, also a `dms:Document`) with the attachment's bytes as content and
`contentHash` = `sha256:<hex>` of them. Text renderers would compute a text for every one of them,
which is expensive. Mirror trees often hold, beside each mail, the attachment files and a text a
document converter already made for each of them (in a JSON answer of the converter). The mails
may have been imported by this tool or by another importer.
[0018](0018-texts-for-attachments-later-step.md) left texts for attachments to a later step; its
triggers hold for attachments: `dms` 0.5 writes `md` on frozen documents through `render`
(module behaviour as stated by the module's maintainers; not verified by this repository), the
question of replacing texts is avoided by never replacing one, and the mail import has run.

## Decision

1. A separate command pair, `mail texts simulate` and `mail texts apply`, with `--only` and `--keys`
   as for the mail commands. It needs the configuration section `texts.attachments`; it uploads
   nothing and imports no mail.
2. **Which mail:** the state of the mail import names the mail for mails this tool imported or found
   as existing; other mails are found by their key in the room of their mailbox, from the key table
   and the mail snapshot exactly as the duplicate prediction does. A mail found neither way is
   counted, never guessed.
3. **Which document:** the attachments of the mail are read from the target (reference end
   `attachments`, then batch reads). A local attachment file and a document are paired **only** when
   the SHA-256 of the file's bytes equals the document's `contentHash`. File names are never compared.
   Files without a document and documents without a file are counted.
4. **Which text:** the response file beside the attachment is used only when it is JSON of at most
   `max_response_bytes`, the configured status pointer names the success value, the configured errors
   pointer holds nothing, a file name the response names (configured pointer) is the attachment's,
   and the Markdown at the configured pointer is not empty and holds neither
   `data:` addresses nor image references (the rules of the scan texts). Pointers, suffixes and the
   attachment directory are configuration; the tool knows no converter.
5. **Which documents get a text:** only documents without `dms:md` when they are read, only when a
   stage family of `dms:render` fits the document's media type (`docling` for PDF and the Office Open
   XML formats built in; anything else, images included, only through `stages`), and only through
   `dms:render` with `outcome: ok`. `dms.md_present` is booked and never answered with a replacement.
6. The request form follows the `dms` version ([0024](0024-render-contract-follows-dms-version.md)):
   `mdplain` for 0.4.x, `contentHash` of the document for 0.5.x, no guess for any other version
   (`texts.render_contract_unknown`), also not for pre-releases. A kernel 0.11 that names no version
   carries `dms` 0.4.x.
7. Each document is an entry of the state (`text|<sha256>|<document id>`), written before the request;
   a later run skips documents whose text was stored or found present, retries `lock.held` and
   `version.changed` results, and sends rejected texts again only with `--retry-rejected`. After
   `version.changed` the document is read again; a text or other content ends the step for it. The
   idempotency key includes a hash of the Markdown. The stop rules of the scan text step apply (five
   texts present in a row, ten rejections or three access denials in a row), and five documents in a
   row left open or locked stop the run too.
8. `apply` needs a fresh simulate report of the same configuration, `--only`, key table, kernel and
   `dms` version and render form, the approval of the mapping, and a bound (`--max-docs`) until the
   first text was stored. It plans first and checks the plan against the report with the drift rule
   of the mail import before it sends anything.
9. Reports count file types only from a fixed list of known extensions; every other ending is
   `(other)`.

## Alternatives considered

- **Pair by file name:** attachment names repeat, are changed by the module (`_2`, `attachment-<n>`)
  and may differ between mirrors; a wrong pair would attach a foreign text to a frozen document.
- **Send images as `ocr`:** the texts were made by another tool family; the stage would misstate the
  record. It stays an explicit choice of the operator through `stages`.
- **Fold the step into `mail apply`:** the mails may come from another importer, and the step must be
  repeatable on its own after a converter has run again.
- **Replace weaker texts:** still needs a quality judgement ([0018](0018-texts-for-attachments-later-step.md)).

## Consequences

Attachments of imported mails receive the texts that already exist for them, without a renderer and
without a name ever being trusted. Mails of other importers need the key table. Nested mails and
attachments unpacked later by the module (for example from TNEF) have no file of their own in the
mirror and are counted as unpaired documents. The response files are read whole (up to
`max_response_bytes`), which costs time on large holdings; the attachment files go through the hash
cache.
