# 0017 — Mail metadata: flags only from boolean true, received time only from configured pointers, mails without a date skipped

- Status: proposed (built); the default `skip` is decided; the option `mtime` is built but stays an open question and must not be used before it is decided
- Date: 2026-12-06

## Context

Each message of a mirror tree has a metadata file (JSON) beside the original. It holds the flags of
the message as booleans and possibly other fields; the field names are not fixed across holdings.
Flags and the received time become part of a frozen message ([0015](0015-mails-frozen-on-import.md));
a wrong value cannot be corrected afterwards. The `mail` module takes the received time from the
`receivedAt` parameter, else from the topmost `Received` header, else from `Date`, and refuses a
message with none of them (`mail.no_date`; module behaviour, not verified by this repository).

## Decision

1. Flags are read from the object at the JSON pointer `source.flags_pointer` and mapped by a fixed
   table: `seen` → `\Seen`, `replied` → `\Answered`, `flagged` → `\Flagged`, `draft` → `\Draft`,
   `trashed` → `\Deleted`, `passed` → `$Forwarded` (an approximation), sent in this order.
2. A flag is set **only when its value is the JSON value `true`**. Other values, unknown keys and a
   raw flag string are dropped and counted per kind; the tool does not check flags against a list
   of allowed flags.
3. The received time is taken only from metadata fields named as JSON pointers in
   `source.received_at_pointers`, tried in order; the first value in RFC 3339 form is sent as
   `receivedAt` (UTC). Without such a value the tool sends no `receivedAt` and leaves the date to the
   module. A present but unreadable value is counted as `received_at_unparsable`.
4. A message the module refuses with `mail.no_date` is skipped (`source.no_date: skip`): booked as
   rejected and counted as `no_date`. This default is itself decided, as a precaution: it adds
   nothing to a frozen message. Only the alternatives to it are open.
5. Open question: alternative date policies. One candidate is the file time of the original
   (`source.no_date: mtime`, one retry with that time as `receivedAt`); it records when the copy was
   made, not when the message arrived, and would become a frozen part of the message. No alternative
   is enabled before it is decided.
6. The pointers and the date policy are part of the approved mapping hash
   ([0014](0014-mapping-approval-bound-to-hash.md)).
7. A metadata file that cannot be read or is not JSON (at most 4 MiB) is counted as
   `metadata_unreadable`; the message goes on without flags and without `receivedAt`.

## Alternatives considered

- **Treat any truthy value as set:** a string `"false"` or a number would set a flag.
- **Take the received time from the file time by default:** adds a guessed date to a frozen message.
- **Fixed field names instead of pointers:** holdings differ; see
  [0020](0020-fields-as-json-pointers.md).

## Consequences

Messages without a date in their headers or metadata are not imported until a date policy is
decided; the report counts them. Flags that the metadata expresses in another form are dropped and
counted rather than guessed.
