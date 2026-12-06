# 0002 — The source is only ever read

- Status: accepted
- Date: 2026-12-05

## Context

The source directories are often the only copy of a holding. A tool that writes into them, even
by accident through a misconfigured output path, a followed symbolic link or a "mark as imported"
feature, can destroy what it was meant to bring over.

## Decision

1. The tool has no feature that writes to the source: no move, rename, delete, marker file or time
   stamp. Source and text files are opened through a single function, read-only, with `O_NOFOLLOW`
   (and `O_NOATIME` where permitted); the walk uses `lstat` and never follows symbolic links.
2. Before every command, `state_dir` and `report_dir` are checked against every source and text
   directory: no containment either way and no equality, on resolved paths and again by device and
   inode of every ancestor. During the walk, meeting an output directory stops the run
   (`config.overlap`).
3. The documentation asks operators to run the tool under an account without write access to the
   source, or against a read-only mount.

## Alternatives considered

- **Record progress next to the files (marker files, extended attributes):** convenient for resuming,
  but a write to the source. Progress lives in the state instead.
- **Rely on the operator's mount options alone:** a mistake in one place must not be enough.

## Consequences

Progress, the salt and the plain paths live in `state_dir`, which the operator must keep. The tool can
be run against snapshots and read-only mounts without change.
