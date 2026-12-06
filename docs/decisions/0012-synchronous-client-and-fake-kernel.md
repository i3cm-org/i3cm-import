# 0012 — A small synchronous client of its own, tested against a scripted fake kernel

- Status: accepted
- Date: 2026-12-05

## Context

The tool makes one call at a time and must control exactly what goes over the wire: no redirects, no
retries it does not know of, no logging of headers or bodies, and repeatable failure points for crash
tests. Its correctness depends on reactions to dozens of kernel answers that a live kernel rarely
produces on demand.

## Decision

1. A synchronous client on `ureq` with rustls: a `Transport` (one request, one response; redirects
   off; answers over 64 MiB refused), above it `Api` (reads, module operations, error classes,
   retries) and the uploaders.
2. Tests run the real commands against `transport::mock`, a model of the kernel endpoints the tool
   uses with scripted rules: fixed answers, dropped connections, crashes before or after the kernel
   acted, and hooks that change the model.
3. A mock clock replaces every pause.

## Alternatives considered

- **An async HTTP stack:** concurrency is not needed for one call at a time and would complicate
  ordering the state writes.
- **Tests against a kernel in a container:** slow and unable to produce most failure cases on cue;
  live checks stay a separate step before relying on a new kernel.

## Consequences

Uploads are serial; throughput is bounded by one connection. The fake kernel must be kept in step with
the kernel's real behaviour; where it was built ahead of a released kernel, the documentation marks the
behaviour as not yet verified live.
