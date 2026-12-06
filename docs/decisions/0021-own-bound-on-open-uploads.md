# 0021 — An own bound on open uploads in addition to the kernel's limits

- Status: accepted (built)
- Date: 2026-12-06

## Context

The kernel limits the open (unassigned) uploads per account; on kernel 0.11 the documented limit is
100 (kernel behaviour, not verified by this repository). Uploads that cannot be deleted
(`DELETE /v1/uploads` absent, or pickup tickets) stay open until they expire, by default after
24 hours. A run that hits the kernel's limit gets refusals in the middle of an upload, and other
programs of the same account are blocked as well.

## Decision

1. Before every new upload, `apply` counts its own open uploads: entries of the state that hold an
   upload handle in stage `seen` or `uploaded`, plus orphaned uploads recorded in the last 24 hours.
2. At `limits.max_open_uploads` (default 80, allowed 1 to 95) the run stops with `apply.open_uploads`
   (exit 3) before the kernel would refuse.
3. A refusal by the kernel (`upload.too_many_open`, and on the ticket path `upload.staging_full` or
   `ticket.too_many` after one repeat) stops the run with the same code.
4. The count is a lower bound: it does not see uploads of other programs under the same account.

## Alternatives considered

- **Rely on the kernel's refusal only:** the refusal comes in the middle of work and also hits other
  programs of the account.
- **Make the bound equal to the kernel's limit:** no room for uploads the tool does not know of.

## Consequences

On kernels that cannot delete uploads, many duplicates or rejections in one run fill the bound with
orphans; the run stops and the next one can continue after they expire. The account should not be
shared with another uploading program.
