# 0020 — Sidecar and metadata fields are JSON pointers in the configuration

- Status: accepted for text sidecars (built); planned for mail metadata
- Date: 2026-12-06

## Context

Sidecar JSON files of existing texts and metadata files of mails come from different tools and tool
versions; the field that names the file's SHA-256, its size, the tool version or a flag differs
between them. Fixing the field names in the code would tie the tool to one producer.

## Decision

1. Every field the tool reads from a sidecar JSON is named in the configuration as a JSON pointer
   (RFC 6901): `texts.sources[].fields.sha256`, `.bytes` and `.tool_version` are required (a missing
   one is `config.invalid`); `.schema`, `.backend`, `.data_image` and `.text_loss` are optional, but
   `.schema` becomes required as soon as `texts.sources[].schema_version` is set. Built.
2. The planned mail import names its metadata fields the same way: `source.flags_pointer` and
   `source.received_at_pointers`.
3. A required field that is missing or of the wrong type is never replaced by a default: without a
   valid SHA-256 the sidecar is not indexed (counted as `texts.unindexed`); a missing tool version or
   a size that does not match makes the text unusable with a counted reason (`no_origin`,
   `size_mismatch`). Optional flags count only when they are the JSON value `true`. For mail
   metadata, a value that cannot be used is dropped and counted
   ([0017](0017-mail-metadata-flags-and-dates.md)).

## Alternatives considered

- **Fixed field names per known producer:** every new producer or version would need a new release.
- **A small expression language:** more than needed; pointers are standard and easy to check.

## Consequences

The configuration must know the layout of the sidecars. A change of the producer's format needs a
configuration change, which changes `config_sha256` (and, for mail, the approved mapping hash) and
therefore a new `simulate`.
