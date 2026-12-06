# 0025 — A hash cache in the state, keyed by the file's identity and times

- Status: accepted (built); supersedes [0019](0019-no-hash-cache-no-inventory.md) point 1 and 3
- Date: 2026-12-06

## Context

[0019](0019-no-hash-cache-no-inventory.md) had every `simulate` and every `apply` read and hash the
whole source. On large holdings on network file systems this made the second step of every run (the
`apply` right after its `simulate`) as expensive as the first, and a nightly run over a source that
barely changed read everything again. The reason for 0019 stays valid: a hash that no longer matches
the file decides wrongly about duplicates and texts.

## Decision

1. The state keeps a table `hash_cache`: per plain path the size, modification time and change time
   (nanoseconds), device, inode and SHA-256 of the last hashing. It serves `scan` and `mail` alike.
2. Every file is still opened (an unreadable file is found as before). The values are taken from the
   open file (`fstat`); when all of them equal the row, the cached hash is used, else the file is
   read and hashed.
3. A hash is stored only when the values after reading equal those before (a file that changed while
   it was read is not cached), and not when the modification or change time lies within 2 seconds of
   now (a change in the same clock tick would keep the stamp).
4. A file the kernel finds changed after the upload (`skipped:changed`) loses its row (the row of the
   path read in this run).
5. `--rehash` ignores the cache for one run and renews every row.
6. Reports count `hashing.read` and `hashing.cached`. Point 2 of 0019 (no inventory database, no
   external list) stays in force: the cache is written only by the tool's own hashing.

## Alternatives considered

- **Keep hashing everything (0019):** safe, but each run costs a full read twice.
- **Size and modification time only:** a file changed in place with its time restored would keep its
  old hash; the change time cannot be set by ordinary tools, and device and inode catch a replaced
  file.
- **Take hashes from an inventory or the key table:** foreign data the tool cannot check.

## Consequences

An `apply` after its `simulate`, and repeated runs over a stable source, read only new and changed
files. A file system that keeps no change time, or a restore that brings back old times on the same
inode, can leave a stale hash; the kernel's check of every upload against the announced hash still
catches it (`skipped:changed`), and `--rehash` renews the cache. The drift rule is unchanged: it
compares counts, not hashes.
