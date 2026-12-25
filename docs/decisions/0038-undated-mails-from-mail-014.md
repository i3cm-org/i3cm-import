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

1. With `mail` 0.14 or later the tool reads the header block of an original without a received time from
   the metadata, before anything goes up. Neither a `Date` nor a `Received` line: under `skip` the mail is
   rejected with `mail.no_date` and counted as before (`no_date`, `limits.max_no_date`), without an
   upload; under `mtime` it is sent once, with the file time.
2. A date line that is there but that the module cannot read is left to the module. It stores the mail
   with the time of the import; the run counts it as `no_date_import_time` and logs a warning per mail.

## Alternatives considered

- **Leave it to the module:** the owner of the mails decided what happens to undated mails; a module
  version must not change that unnoticed.
- **Parse the date in the tool:** a second reading beside the module's, with other results in odd cases.

## Consequences

Undated mails stay out by default whatever the module version. Nothing changes below `mail` 0.14.
