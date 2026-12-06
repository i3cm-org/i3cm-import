# 0006 — Upload paths are detected by probes, behind one interface, without silent fallback

- Status: accepted
- Date: 2026-12-05

## Context

Kernel 0.11 takes files through `POST /v1/uploads` with upload ids. Later kernels replace this with
upload tokens, a separate upload address and pickup tickets, and the `dms` operations take the ticket
under a new parameter. The tool must work against the kernel the tenant runs, through an update, and
must not send files the wrong way or under a guessed parameter.

## Decision

1. All upload calls live behind one trait `Uploader` with two implementations, one per path; the rest
   of the tool sees only handles.
2. The path is detected at the start of every command by probes after `GET /v1/me`: only 404
   `request.unknown_path` and 405 mean "absent"; an `upload.*` error (or, for the token probe, success)
   means "present"; anything else stops. The 0.11 path is preferred when present.
3. No fallback during a run: an error on the chosen path is handled on that path or stops the run.
4. The ticket parameter is not guessed: `target.ticket_param`, else `ticket` when the kernel names
   `dms` 0.5.0 or later, else `upload.param_unknown`.
5. The upload address named by the kernel must use the host of `target.server` and the path
   `/upload/<tenant>`; the upload token never goes to another host.

## Alternatives considered

- **Choose by kernel version number:** versions on development lines do not say which path they
  offer; a probe does.
- **Try the other path when one fails:** hides a misconfigured or half-updated kernel and can leave
  uploads on both paths.

## Consequences

`check` on a ticket kernel issues one upload token and drops it. A kernel with neither known path stops
the tool with `upload.unsupported_kernel` before anything is written; a new tool version is needed for
a new path. Both paths are built and tested against the fake kernel; neither has been run against a
live kernel yet.
