# Usage

## Configuration

The configuration is a YAML file (`import.yaml`); keys are fixed, an unknown key is an error, and the
file holds no secret. A leading `~` in a path stands for the home directory. See
[../examples/scan.yaml](../examples/scan.yaml).

| Key | Required | Meaning |
|---|---|---|
| `version` | yes | always `1` |
| `kind` | yes | `scan` |
| `target.server` | yes | base address, `http://` or `https://`, without a path |
| `target.tenant` | yes | name of the tenant; compared with the tenant of the token |
| `target.token_file` | yes | file with the token (one line), mode 600 |
| `target.source` | yes | object id (UUID) of the scan source |
| `target.source_room` | no | object id of the room of the scan source; `check` prints the room it found, set it for continuous use |
| `target.ticket_param` | no | kernels with upload tickets: name of the `dms:import` parameter that takes the ticket. Default `ticket` when the kernel names `dms` 0.5.0 or later; without it and with an older or unnamed `dms` version the tool stops with `upload.param_unknown` |
| `source.dirs` | yes | absolute roots of the walk |
| `source.extensions` | no | extension (without dot, any case) → media type; default `{pdf: application/pdf}`. Other files are counted per extension |
| `source.exclude_dirs` | no | entry without `/`: directory name at any depth; with `/`: path prefix relative to the root (no leading or trailing `/`, else `config.invalid`) |
| `texts.max_bytes` | no | largest Markdown file taken over; default 4 MiB, at most 16 MiB |
| `texts.sources` | no | text directories in order of rank |
| `texts.sources[].dir`, `.form`, `.stage`, `.tool` | yes | flat directory with `<x>.md` and `<x>.json`; `form: sidecar_json`, `stage: docling`; `tool` is reported to `dms:render` |
| `texts.sources[].schema_version` | no | expected value under `fields.schema` |
| `texts.sources[].fields` | yes | JSON pointers into the sidecar JSON: `sha256`, `bytes`, `tool_version` required; `schema`, `backend`, `data_image`, `text_loss` optional |
| `state_dir`, `report_dir` | no | default `~/.local/share/i3cm-import/<tenant>/state` and `…/reports`, created with mode 700 |
| `limits.max_files`, `limits.max_bytes` | no | upper bound of one apply run (uploaded files, bytes); 0 = none |
| `limits.max_open_uploads` | no | default 80, at most 95 |
| `limits.report_max_age_h` | no | how old the simulate report may be; default 12 |
| `limits.drift_percent` | no | how much the number of new files may differ from the report; default 5 |

## Texts

A text is taken over when its sidecar JSON names the SHA-256 and the size of the file, names the
tool version, and the Markdown is valid UTF-8, not empty, not larger than `texts.max_bytes`, and
holds neither `data:` addresses nor image references. The first usable text in rank order wins.
Texts are only sent to documents this tool created; a document that already has a text keeps it.

## The run

1. `scan check`; fix every finding.
2. `scan simulate`; read the report in `report_dir`.
3. `scan apply --max-files 20` for a first small run, then `scan apply` for the rest. A run that
   stopped (exit 3) continues where it ended.

The state in `state_dir` belongs to one target; use a separate `state_dir` per target. On kernels
with upload tickets the state also holds the pickup tickets of files not yet imported (bearer
credentials for 24 hours); `state_dir` is kept at mode 700 and its files at 600, so keep it private.

On kernels with upload tickets one upload token runs at most 8 uploads at once, open sessions
included; the kernel also limits the uploaded, not yet attached bytes per account (default 8 GiB).
