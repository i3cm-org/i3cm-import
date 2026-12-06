# 0014 — The folder → mailbox mapping needs an explicit approval bound to its hash; the first run per mailbox is bounded

- Status: proposed (the mail import is planned, not built)
- Date: 2026-12-06

## Context

Which source folder goes into which mailbox (and under which target folder) is a decision of the
owner of the mail, not of the operator or the tool. Under the kernel generation the tool targets,
imported mails cannot be removed again ([0015](0015-mails-frozen-on-import.md)): a wrong mapping
puts mails into the wrong mailbox for good. The decision is made on the basis of a report; the
configuration that `apply` later uses must be the one that was decided on, not a version edited
afterwards.

## Decision

1. `mail simulate` writes, besides the count report, a mapping table: one row per folder found
   (`<mirror>/<account>/<folder>`), mapped or not, with its state (`mapped` with line number, mailbox,
   target folder and kind; `unmapped`; `skip` with its reason; `excluded` with its kind), the number
   and bytes of its messages, the date range taken from directory names, and for mapped folders the
   numbers of new messages and duplicates.
2. Both reports name `map_sha256`: the SHA-256 over the parts of the configuration that decide what
   goes where and how, as JSON with sorted keys: the mirror names in order of rank, the date policy
   (`source.no_date`), the metadata pointers (`source.flags_pointer`,
   `source.received_at_pointers`), the folder switches (`include`) and the mapping lines (`map`).
3. `mail apply` runs only when `approval.by`, `approval.date` and `approval.map_sha256` are set
   (`mail.mapping_not_approved` otherwise) and `approval.map_sha256` equals the hash of the current
   mapping (`mail.mapping_changed` otherwise). The operator copies the hash from the report the owner
   decided on.
4. The first `apply` into a mailbox (no message of that mailbox imported yet according to the state)
   needs a run limit (`--max-mails` or `limits.max_mails` greater than 0), else
   `apply.first_run_unbounded`.
5. Mapping lines are resolved by specificity: the line with the fewest `*` wins; two equally specific
   lines matching the same folder are `config.map_ambiguous`. A line matching no folder is the warning
   `config.map_unused`.

## Alternatives considered

- **Approval as a flag (`--approved`):** says nothing about what was approved; a later edit of the
  mapping would pass unnoticed.
- **Hash over the whole configuration (`config_sha256`):** would invalidate the approval on every
  change of a path, limit or server name that does not change what goes where.
- **No bound on the first run:** a mistake in the mapping would show only after a whole mailbox had
  been imported.

## Consequences

Every change of the mapping, the date policy or the metadata pointers needs a new `simulate`, a new
decision by the owner and a new hash in `approval`. The first run per mailbox is a small sample that
the owner can check in the target before the rest follows. The tool cannot tell who set the approval;
it only ensures that the approved mapping and the used mapping are the same.
