# 0024 — The render contract follows the dms version

- Status: accepted (built): for `mail texts` (see [0028](0028-texts-for-mail-attachments.md)) and
  for the scan text step
- Date: 2026-12-06

## Context

The tool reports existing texts through `dms:render` ([0004](0004-texts-taken-over-not-computed.md)).
The contract of that operation changes with the `dms` version (module behaviour as stated by the
module's maintainers; not verified by this repository):

- **`dms` 0.4.x** (kernel 0.11): `outcome: ok` requires `md` and `mdplain`.
- **`dms` 0.5.0** (kernel 0.12): `mdplain` is no longer accepted; a request that carries it is
  refused with `dms.bad_params`, and the module derives the plain text itself. The request must carry
  `contentHash` = `"sha256:<hex>"` of the rendered content; a mismatch is refused with
  `dms.content_changed` (409) and nothing is written. A successful answer may carry a `done` mark,
  meaning "nothing stored, do not retry".

A tool that always sent `mdplain` would see every text refused with `dms.bad_params` against
`dms` 0.5.0, and ten in a row would stop the run (`apply.rejected_in_a_row`).

## Decision

1. The form of the `dms:render` request is chosen by the `dms` version that `GET /v1/modules` names,
   not guessed: with 0.4.x (and on a kernel 0.11 that names no version) the tool sends `mdplain`;
   with 0.5.x to 0.7.x no `mdplain` and `contentHash` = `sha256:` and the hash of the file it uploaded.
2. `dms.content_changed` is a rejection of the text (counted, sent again only with
   `--retry-rejected`); a success with `done: "md_present"` is booked as `present`,
   `done: "document_gone"` as a rejected text (`texts.document_gone`), any other `done`
   mark as `done:<mark>` and never retried. `dms.not_renderable` is `none:not_renderable` (no
   rejection, never retried). `object.frozen` leaves the text open for the next run; three in a row
   stop the run (`texts.frozen_not_derivable`).
3. When the kernel names no `dms` version, or a version the tool does not know, and text sources are
   configured, the commands stop before anything is written (`texts.render_contract_unknown`, fail
   closed, [0007](0007-fail-closed.md)). Without text sources no form is needed.
4. The alpha and beta versions of `dms` 0.7 count as known: the request and the error ids of
   `dms:render` were compared up to 0.7.0-alpha.13 and are those of 0.6, and a run against a live
   kernel with that version passed. Later versions of 0.7 are assumed to keep them, not checked.
   One answer changed: `document_gone` now also stands for a document the account cannot read.
   Pre-releases of other lines stay unknown.

## Alternatives considered

- **Always send the new form:** breaks the built and tested path against `dms` 0.4.x on kernel 0.11.
- **Try one form, then the other:** a silent fallback that hides a mismatch between tool and module
  (see [0006](0006-upload-paths-detected-no-fallback.md) for the same reasoning on upload paths).

## Consequences

The scan text step and `mail texts` share one choice of form and one request body. The idempotency
key of a text does not change with the form; the kernel stores only successful answers, so a text
rejected under the old form goes out again under the same key with `--retry-rejected`. Scans that
were imported without text sources (`none:missing`) get their texts from a later run with text
sources ([0027](0027-late-texts-for-own-documents.md)). Reports name the form as
`kernel.render_form`, and `apply` needs a report made with the same form.
