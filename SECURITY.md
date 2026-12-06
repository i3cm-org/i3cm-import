# Security

## Reporting a problem

Please report security problems privately, not in public issues: open a private report through
**GitHub security advisories** of this repository (Security → Advisories → Report a vulnerability).
The maintainers will answer there.

Useful in a report: the version or commit, the command and configuration (without the token and
without real paths or file names), what happened and what you expected.

## Scope

In scope: anything in this repository that could leak the token, paths, file names or kernel texts;
write access to the source directories; sending credentials to a host other than `target.server`;
importing into the wrong tenant or scan source.

Problems in the i3cm kernel or its modules belong to their repositories; the kernel is
[i3cm-org/i3cm-base](https://github.com/i3cm-org/i3cm-base).

## Handling secrets

The tool reads its token from a file with mode 600 and never writes it. Never attach token files,
state directories (they hold plain paths and, on kernels with upload tickets, unused pickup tickets)
or real reports to an issue or advisory.
