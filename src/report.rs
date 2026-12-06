//! Reports: JSON and Markdown with the same numbers, in `report_dir` (files 600).
//!
//! Reports name path hashes and file hashes only, and kernel errors by `error_id` and status.

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::errors::Fail;
use crate::state::{make_dir, touch_600};

/// Writes `<prefix>-<YYYYMMDDTHHMMSSZ>.json` and `.md`; returns the JSON path.
pub fn write(dir: &Path, prefix: &str, at: DateTime<Utc>, report: &Value) -> Result<PathBuf, Fail> {
    make_dir(dir).map_err(|_| Fail::new("state.io"))?;
    let stamp = at.format("%Y%m%dT%H%M%SZ").to_string();
    let json_path = dir.join(format!("{prefix}-{stamp}.json"));
    let md_path = dir.join(format!("{prefix}-{stamp}.md"));
    let body = serde_json::to_string_pretty(report).unwrap_or_default();
    write_600(&json_path, body.as_bytes())?;
    write_600(&md_path, markdown(report).as_bytes())?;
    Ok(json_path)
}

fn write_600(p: &Path, bytes: &[u8]) -> Result<(), Fail> {
    let mut f = touch_600(p).map_err(|_| Fail::new("state.io"))?;
    f.set_len(0).map_err(|_| Fail::new("state.io"))?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|_| Fail::new("state.io"))
}

/// The latest report `<prefix>-*.json` in `dir` (by time stamp in the name).
pub fn latest(dir: &Path, prefix: &str) -> Option<Value> {
    let start = format!("{prefix}-");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
        .filter(|n| n.starts_with(&start) && n.ends_with(".json"))
        .collect();
    names.sort();
    let last = names.pop()?;
    let text = std::fs::read_to_string(dir.join(last)).ok()?;
    serde_json::from_str(&text).ok()
}

fn flatten(prefix: &str, v: &Value, rows: &mut Vec<(String, String)>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&key, x, rows);
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                flatten(&format!("{prefix}[{i}]"), x, rows);
            }
        }
        Value::Null => rows.push((prefix.to_string(), "-".to_string())),
        Value::String(s) => rows.push((prefix.to_string(), s.clone())),
        other => rows.push((prefix.to_string(), other.to_string())),
    }
}

fn table(title: &str, v: &Value) -> String {
    let mut rows = Vec::new();
    flatten("", v, &mut rows);
    let mut s = format!("## {title}\n\n| Key | Value |\n|---|---|\n");
    if rows.is_empty() {
        s.push_str("| - | - |\n");
    }
    for (k, x) in rows {
        s.push_str(&format!("| {} | {} |\n", if k.is_empty() { "-" } else { &k }, x.replace('|', "\\|")));
    }
    s.push('\n');
    s
}

/// The Markdown form: the same numbers as tables (entries are counted, not listed).
pub fn markdown(r: &Value) -> String {
    let mut s = format!("# {} report\n\n", r.get("command").and_then(Value::as_str).unwrap_or("i3cm-import"));
    let head = serde_json::json!({
        "tool": r.get("tool"), "at": r.get("at"), "config_sha256": r.get("config_sha256"),
        "kernel": r.get("kernel"), "modules": r.get("modules"), "target": r.get("target"),
    });
    s.push_str(&table("Run", &head));
    for (title, key) in [
        ("Errors", "errors"),
        ("Counts", "counts"),
        ("Texts", "texts"),
        ("Text candidates", "text_candidates"),
        ("Results", "results"),
    ] {
        if let Some(v) = r.get(key) {
            s.push_str(&table(title, v));
        }
    }
    s.push_str(&format!(
        "Bytes new: {}\n\nEntries: {}\n",
        r.get("bytes_new").cloned().unwrap_or(Value::Null),
        r.get("entries").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0)
    ));
    s
}
