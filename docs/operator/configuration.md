# Configuration

The configuration is one YAML file, by convention `import.yaml`, passed with `--config FILE`. It holds
no secret: the token stays in its own file. [../../examples/scan.yaml](../../examples/scan.yaml) is a
complete example with invented values.

## General rules

- Keys are fixed and English. An unknown key at any level is `config.invalid`, naming the key path
  (for example `target.colour`). The only free keys are the extensions under `source.extensions`.
- A key with the value `null` counts as absent. An optional string that is present must not be
  empty.
- A leading `~` or `~/` in a path stands for the home directory (`$HOME`); `~` elsewhere is literal.
- Errors name the key path, never the value: `(file)` when the file cannot be read, `(syntax)` when it
  is not YAML, `(root)` when it is not a mapping, `source.dirs[0]` for a list element.
- Defaults apply only when a key is absent, never when its value is unusable.

### `config_sha256`

Every report names `config_sha256`, the SHA-256 over the configuration with all defaults resolved,
**without** `limits.max_files` and `limits.max_bytes`. `apply` needs a simulate report with the same
value: changing any other key (also a default that now differs, a path, a text source) requires a new
`simulate`. The run limits can be changed between `simulate` and `apply`.

## Keys

| Key | Type | Required | Default | Validation |
|---|---|---|---|---|
| `version` | integer | yes | — | `1` |
| `kind` | string | yes | — | `scan` |
| `target` | mapping | yes | — | keys below only |
| `target.server` | string | yes | — | `http://` or `https://` with a host (and port), no path, query, fragment, user info or space; a trailing `/` is removed |
| `target.tenant` | string | yes | — | not empty, no `/`, not starting with `.`; must equal the tenant of the token (`target.wrong_tenant`) |
| `target.token_file` | path | yes | — | the file must exist, hold the token on its first line and have no group or other permission bits (`config.token_mode`, `config.token_missing`) |
| `target.source` | string | yes | — | UUID (8-4-4-4-12 hexadecimal digits): the object id of the scan source |
| `target.source_room` | string | no | the room found by `check` | UUID: the room of the scan source. Set it for continuous use (copy the value `check` prints) |
| `target.ticket_param` | string | no | `ticket` when the kernel names `dms` 0.5.0 or later; otherwise none | kernels with upload tickets only: name under which `dms:import` takes the ticket. Starts with an ASCII letter, then letters, digits or `_`, at most 64 characters, not `mediaType`, `filename` or `source`. Without it and without a `dms` version from 0.5.0 on the tool stops with `upload.param_unknown` |
| `source` | mapping | yes | — | keys below only |
| `source.dirs` | list of paths | yes | — | at least one; each absolute (after `~`) and readable (`source.unreadable`) |
| `source.extensions` | mapping | no | `{pdf: application/pdf}` | extension (without dot, no `/`, any case; compared in lower case) → media type (must contain `/`). Not empty. Files with other extensions are counted per extension, not imported |
| `source.exclude_dirs` | list of strings | no | `[]` | an entry without `/` excludes a directory of that name at any depth; an entry with `/` is a path relative to a root (`archive/2019`) and excludes that directory. No leading or trailing `/`, no empty segment, no `.` or `..` |
| `texts` | mapping | no | no text sources | keys below only |
| `texts.max_bytes` | integer | no | `4194304` (4 MiB) | 1 to `16777216` (16 MiB): largest Markdown file taken over |
| `texts.sources` | list | no | `[]` | text directories in order of rank; for a file, the first usable text wins. Against `dms` 0.5.0 or later texts are rejected until the tool is adapted ([decisions/0024](../decisions/0024-render-contract-follows-dms-version.md)); without text sources entries end with `none:missing` and get no text from this tool later ([running.md](running.md#upgrading-the-target-kernel)) |
| `texts.sources[].dir` | path | yes | — | absolute; a flat directory with pairs `<x>.md` and `<x>.json` (not recursive) |
| `texts.sources[].form` | string | yes | — | `sidecar_json` |
| `texts.sources[].stage` | string | yes | — | `docling` (sent as `stage` to `dms:render`) |
| `texts.sources[].tool` | string | yes | — | not empty; sent as `tool` to `dms:render`. A tool version starting with `<tool> ` has that prefix removed |
| `texts.sources[].schema_version` | any | no | not checked | if set, the value at `fields.schema` must equal it (else the text is unusable with reason `schema`); requires `fields.schema` |
| `texts.sources[].fields` | mapping | yes | — | JSON pointers (RFC 6901: empty or starting with `/`) into the sidecar JSON |
| `….fields.sha256` | pointer | yes | — | SHA-256 of the file the text was made from (64 hex digits) |
| `….fields.bytes` | pointer | yes | — | size of that file in bytes |
| `….fields.tool_version` | pointer | yes | — | version of the tool that made the text; empty → reason `no_origin` |
| `….fields.schema` | pointer | no | — | schema version of the sidecar |
| `….fields.backend` | pointer | no | — | backend name, reported as `pdf_backend=<value>` in the `note` of `dms:render` |
| `….fields.data_image` | pointer | no | — | `true` → reason `data_image` |
| `….fields.text_loss` | pointer | no | — | `true` → reason `text_loss` |
| `state_dir` | path | no | `~/.local/share/i3cm-import/<tenant>/state` | absolute; created with mode 700 (an existing one is set to 700); may not overlap a source or text directory (`config.overlap`) |
| `report_dir` | path | no | `~/.local/share/i3cm-import/<tenant>/reports` | as `state_dir` |
| `limits` | mapping | no | — | keys below only |
| `limits.max_files` | integer | no | `0` (none) | upper bound of files uploaded by one `apply` run; `--max-files` on the command line takes the smaller non-zero value |
| `limits.max_bytes` | integer | no | `0` (none) | upper bound of bytes uploaded by one `apply` run; `--max-bytes` likewise |
| `limits.max_open_uploads` | integer | no | `80` | 1 to 95: the tool's own bound of open uploads of the account (the kernel allows 100; kernel behaviour, not verified by this repository) |
| `limits.report_max_age_h` | integer | no | `12` | at least 1: hours a simulate report stays valid for `apply` |
| `limits.drift_percent` | integer | no | `5` | 0 to 100: allowed difference between the number of new files in the report and in the `apply` run |

### Texts

A pair `<x>.md` / `<x>.json` is indexed when both are regular files (not symbolic links), the JSON is
at most 4 MiB and valid, and `fields.sha256` points to 64 hexadecimal digits. Only pairs whose JSON
cannot be read or parsed, or names no valid hash, are counted as `texts.unindexed`. A `.json` without
a regular `.md` beside it, a `.md` without a `.json`, and symbolic links are skipped without being
counted. The file names do not matter: texts are found by the hash in the sidecar.

A text is checked in this order, and the first check that fails gives the reason:

1. the schema matches, if configured (`schema`);
2. the tool version is not empty (`no_origin`);
3. `fields.bytes` equals the size of the file (`size_mismatch`);
4. `text_loss` is not `true` (`text_loss`); `data_image` is not `true` (`data_image`);
5. the Markdown file's metadata can be read (`unreadable`) and its size is at most `texts.max_bytes`
   (`too_large`); then the file can be read (`unreadable`);
6. no `data:<type>/<subtype>` address in the Markdown (`data_image`);
7. valid UTF-8 (`not_utf8`);
8. not empty, also after conversion to plain text (`empty`);
9. no image references `![` (`image_ref`).

Reports list the reasons in a fixed order, independent of the order of the checks: `schema`,
`no_origin`, `size_mismatch`, `text_loss`, `data_image`, `too_large`, `not_utf8`, `empty`,
`image_ref`, `unreadable`.

### Drift

`apply` compares the number of new files in the report (`counts.new`) with the number it finds now
plus the entries finished since the report (imported, given a text or rejected; files skipped as
changed do not count). The allowed difference is `ceil(counts.new × drift_percent / 100)`; with
`counts.new = 0` no difference is allowed. Beyond it, `apply.drift`: run `simulate` again. One report
serves several `apply` runs while it is valid
([decisions/0022](../decisions/0022-report-freshness-and-drift.md)).

## Overlap

`state_dir` and `report_dir` may not lie in a source or text directory, contain one, or equal one.
The check runs on resolved paths (also for directories that do not exist yet) and again by device and
inode of every ancestor, so bind mounts and symlinked parents are caught. The token file is not part
of the check; keep it outside the source anyway.

## Example

```yaml
version: 1
kind: scan
target:
  server: https://core.example
  tenant: example-tenant
  token_file: ~/.config/i3cm-import/scan.token
  source: 00000000-0000-4000-8000-000000000001
  source_room: 00000000-0000-4000-8000-000000000002
source:
  dirs: [/srv/scans]
  exclude_dirs: ["_overviews", "archive/2019"]
texts:
  sources:
    - dir: /srv/texts-a
      form: sidecar_json
      stage: docling
      tool: docling-serve
      fields:
        sha256: /source_sha256
        bytes: /source_bytes
        tool_version: /service_version
limits:
  max_files: 500
```

Use a separate `state_dir` per target (server and scan source): a state belongs to one kind, tenant
and target (`state.mismatch` otherwise).
