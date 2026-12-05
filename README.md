# i3cm-import

Import tools for i3cm: bring existing holdings into i3cm rooms.

- **Scan rooms:** pick up new files, skip duplicates, take over texts that already exist (OCR, Markdown) instead of recomputing them.
- **Mail:** assign Maildir/mbox folders to a mailbox and import them, with per-mailbox duplicate detection; take over existing Markdown renditions.
- **Inventory:** read-only, resumable SHA-256 inventory of file trees, to compare copies and find duplicates before importing.

Every import runs as `check` → `simulate` (report) → `apply`.

License: Apache-2.0
