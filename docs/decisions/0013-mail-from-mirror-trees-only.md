# 0013 — Mail import reads mirror trees only; Maildir and mbox are not supported

- Status: proposed (the mail import is planned, not built)
- Date: 2026-12-06

## Context

Mail holdings come in several forms: Maildir directories, mbox files, and mirror trees in which every
message lies in a directory of its own, as the unchanged original (`original.eml`) beside a metadata
file (`metadata.json`) with flags and further fields. Each form needs its own reader with its own
edge cases (locking, escaping of `From ` lines in mbox, flag letters in Maildir file names). The
holdings the tool is meant for exist as mirror trees; no Maildir or mbox holding has been found that
would need importing.

## Decision

1. The planned mail commands (`mail check`, `mail simulate`, `mail apply`) read mirror trees only
   (`source.form: mirror`, the only allowed value).
2. A mirror tree is read as `<mirror>/<account>/<folder>/…`: the directories of the first level
   below a mirror root are accounts, those of the second level folders; below a folder, every
   directory of any depth that contains the original file is one message, and the walk does not go
   deeper there.
3. Several mirror roots (variants of the same holding, for example a current and an older copy) are
   listed with a name and in order of rank; what is not listed is not read.
4. Maildir and mbox are not supported. A later version may add them as further values of
   `source.form`, behind the same walk interface.

## Alternatives considered

- **Support Maildir and mbox from the start:** three readers to build and test without a holding that
  needs them; the additional code is a risk for a tool whose import cannot be undone (see
  [0015](0015-mails-frozen-on-import.md)).
- **Convert other forms into mirror trees outside the tool:** remains possible for an operator who
  has such holdings; the tool does not need to know about it.

## Consequences

Operators with Maildir or mbox holdings cannot use the mail commands directly; they need a
conversion step outside the tool or a later version. The walk stays simple: one message per
directory, the original passed on unchanged.
