# 0019 — No hash cache and no access to any holdings inventory: every run hashes the source again

- Status: superseded by [0025](0025-hash-cache-in-the-state.md) in points 1 and 3; point 2 (no inventory) stays accepted
- Date: 2026-12-06

## Context

Hashing a large source takes a long time, and an operator may already keep an inventory database of
the holdings with paths, sizes and hashes. Reusing either would make runs faster. But a cached or
foreign hash that no longer matches the file decides wrongly about duplicates and about which text
belongs to which file, and the kernel compares the uploaded bytes with the announced hash.

## Decision

1. The tool keeps no hash cache between runs: every `simulate` and every `apply` reads and hashes
   every file of the source again (SHA-256 of the content).
2. The tool reads no inventory database or other external list of holdings. Its only inputs are the
   source and text directories, the configuration, the token file and, for the planned mail import,
   the key table of [0009](0009-no-private-code-mail-keys-from-a-table.md), whose hashes are checked
   against the walk before they are used.
3. The state stores the hash per entry to track progress, but a later run never takes a file's hash
   from the state instead of reading the file.

## Alternatives considered

- **Cache by path, size and modification time:** a file changed in place without a new time, or a
  restored backup, would keep its old hash.
- **Read an existing inventory:** ties the tool to a private format and to data it cannot check.

## Consequences

Each run costs a full read of the source. `--max-files` and `--max-bytes` bound the uploads of a run,
not the hashing. The tool works the same on snapshots, copies and read-only mounts.
