# 0038 — From mail 0.14 on the tool itself looks for a missing date

- Status: accepted (built)
- Date: 2026-12-25
- Adds to [0032](0032-no-date-outside-the-row.md)

## Context

Up to `mail` 0.13 a mail without `Date` and `Received` is refused with `mail.no_date`, and
`source.no_date` says what happens then. From 0.14 on the module takes such a mail with the time of its
import and only warns. Under `source.no_date: skip` the mail would be stored, and later frozen, with a
time that says nothing about the mail; the configuration would have no effect.

## Decision

1. With `mail` 0.14 or later the tool looks for the time of receipt itself, before anything goes up, in
   every original without a received time from the metadata. It counts as undated when neither the last
   `Received` field (the oldest hop) nor `Date` gives a valid time, as in the module; from `mail` 0.16
   on any `Received` field with a valid time counts. Under `skip` the mail is rejected
   with `mail.no_date` and counted as before (`no_date`, `limits.max_no_date`), without an upload; under
   `mtime` it is sent once, with the file time.
2. The tool reads the header with `mail-parser`, in the version the module uses, so both judge alike.
   Should the module still find no date, it stores the mail with the time of the import; the run counts it
   as `no_date_import_time` and logs a warning per mail. For a mail stored uncut the module gives no such
   warning.
3. A request an earlier version of the tool sent and got no answer to is repeated as it was: the mail may
   be stored already, or is stored by the repeat. If its upload is gone, the mail is not uploaded again under `skip`.

## Alternatives considered

- **Leave it to the module:** the owner of the mails decided what happens to undated mails; a module
  version must not change that unnoticed.
- **Look for the field names only:** a line like `Date: unknown` would count as a date, and the mail would
  be stored with the time of the import.

## Consequences

Undated mails stay out by default whatever the module version. Nothing changes below `mail` 0.14. The
version of `mail-parser` is pinned; it must be compared with the module's lock file whenever a new
`mail` version is taken up.
