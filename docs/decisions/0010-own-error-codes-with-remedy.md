# 0010 — Own error codes with a fixed explanation and remedy

- Status: accepted
- Date: 2026-12-05

## Context

The tool is run by operators and by agents. Both need to know from one log line what went wrong and
what to do next, without the line leaking data.

## Decision

1. Every failure of the tool has a code (`config.invalid`, `apply.drift`, …) with a fixed exit code, a
   fixed explanation and a fixed remedy, kept in one table in the code. Texts hold no data; the only
   context is a key path, a line number or the names of overlapping keys.
2. Exit codes say what happened to the target: 2 means nothing was written, 3 means the run stopped
   with a valid state and can be repeated, 1 means some entries were rejected or left open.
3. Kernel errors keep their own `error_id`.
4. The agent guide lists every code with explanation and remedy; a test fails when the table and the
   guide differ.

## Alternatives considered

- **Free-text error messages:** hard to act on automatically, and tempting to fill with data.

## Consequences

A new failure needs a new code, a table entry and a guide row. Codes for planned commands may exist in
the table before the commands do.
