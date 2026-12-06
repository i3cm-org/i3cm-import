# 0024 — The render contract follows the dms version

- Status: proposed (built for `mail texts`, see [0028](0028-texts-for-mail-attachments.md); the scan
  text step still speaks 0.4.x)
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

The built tool always sends `mdplain` and never `contentHash`: it speaks the 0.4.x contract only.
Against `dms` 0.5.0 every text would be refused with `dms.bad_params`, booked as a rejected text, and
ten in a row would stop the run (`apply.rejected_in_a_row`).

## Decision

1. The form of the `dms:render` request is chosen by the `dms` version that `GET /v1/modules` names,
   not guessed: with 0.4.x the tool sends `mdplain` (as built); from 0.5.0 on it will send no
   `mdplain` and a `contentHash` of the rendered content.
2. `dms.content_changed` will be a rejection of the text (counted, sent again only with
   `--retry-rejected`); a success with `done` will be booked as a result of its own and not retried.
3. When the kernel names no `dms` version, or a version the tool does not know, the text step will
   not guess a contract (fail closed, [0007](0007-fail-closed.md)).
4. Until this is built, the text step works with `dms` 0.4.x only. Against `dms` 0.5.0 or later the
   documentation offers two ways: postpone `apply`, or import without text sources.

## Alternatives considered

- **Always send the new form:** breaks the built and tested path against `dms` 0.4.x on kernel 0.11.
- **Try one form, then the other:** a silent fallback that hides a mismatch between tool and module
  (see [0006](0006-upload-paths-detected-no-fallback.md) for the same reasoning on upload paths).

## Consequences

Until the adaptation is built, the ticket path (kernel 0.12 with `dms` 0.5.0) can import scans but
not take over their texts. Scans imported without text sources are finished with the text result
`none:missing` and are never visited again by this tool (`--retry-rejected` revives only texts the
kernel rejected); only the later step of [0018](0018-texts-for-attachments-later-step.md) could add
texts to them. Operators who want the texts postpone `apply` until the adaptation. The idempotency key of a text does not change with the request form; the
kernel stores only successful answers, so a text rejected under the old form can be sent again under
the same key after the adaptation. `done` and `dms.content_changed` need new report fields.
