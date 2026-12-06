//! The key table (`--keys FILE`): the duplicate key the `mail` module computes for each original,
//! produced by an external tool. The tool does not compute these keys itself.
//!
//! Form: UTF-8, one line per mail, five fields separated by a tab: `path`, `size`, `sha256`,
//! `contentHash`, `error`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::hex;
use crate::errors::Fail;

/// Largest key table read (about eight million lines of usual length).
pub const KEYS_MAX: u64 = 2 * 1024 * 1024 * 1024;

/// One line of the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRow {
    pub size: u64,
    /// Lower-case hex, or empty.
    pub sha256: String,
    /// The key in its normalised form ([`norm`]), or empty.
    pub key: String,
    /// The error id of the producing tool, or empty.
    pub error: String,
}

/// The loaded table.
#[derive(Debug, Default)]
pub struct Keys {
    /// By the path of the original, with configured mirror directories replaced by their resolved
    /// form.
    pub rows: HashMap<PathBuf, KeyRow>,
    /// SHA-256 of the file.
    pub sha256: String,
    /// Number of lines (empty lines not counted).
    pub lines: u64,
}

/// The normalised form of a duplicate key: lower case, without the `mailv2:` prefix the `mail`
/// module stores in `contentHash` (keys with another prefix keep it). Used on both sides, the key
/// table and the target snapshot.
pub fn norm(key: &str) -> String {
    let k = key.trim().to_ascii_lowercase();
    match k.strip_prefix("mailv2:") {
        Some(rest) => rest.to_string(),
        None => k,
    }
}

/// An error id of the producing tool as it may appear in a report: letters, digits, `.`, `_`, `-`,
/// at most 64 characters; anything else is counted as `invalid`.
pub fn error_label(e: &str) -> String {
    if !e.is_empty() && e.len() <= 64 && e.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        e.to_string()
    } else {
        "invalid".to_string()
    }
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Reads the table. `mirrors` are the configured mirror directories with their resolved form: a
/// path below a configured directory is rewritten below its resolved form, so that it compares
/// with the paths of the walk; other paths are compared as written. A malformed line is
/// `keys.invalid` with its line number; its content is never shown.
pub fn load(file: &Path, mirrors: &[(PathBuf, PathBuf)]) -> Result<Keys, Fail> {
    use std::io::Read;
    let unreadable = || Fail::new("source.unreadable").at("--keys");
    let f = std::fs::File::open(file).map_err(|_| unreadable())?;
    let mut bytes = Vec::new();
    f.take(KEYS_MAX + 1).read_to_end(&mut bytes).map_err(|_| unreadable())?;
    if bytes.len() as u64 > KEYS_MAX {
        return Err(Fail::new("keys.invalid").at("(size)"));
    }
    let mut k = Keys {
        sha256: hex(&Sha256::digest(&bytes)),
        ..Default::default()
    };
    for (i, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.is_empty() {
            continue;
        }
        let bad = || Fail::new("keys.invalid").at(format!("line {}", i + 1));
        let line = std::str::from_utf8(raw).map_err(|_| bad())?;
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 5 || f[0].is_empty() {
            return Err(bad());
        }
        let size: u64 = f[1].parse().map_err(|_| bad())?;
        if !f[2].is_empty() && !is_hex64(f[2]) {
            return Err(bad());
        }
        k.lines += 1;
        let mut path = PathBuf::from(f[0]);
        for (configured, resolved) in mirrors {
            if let Ok(rest) = path.strip_prefix(configured) {
                path = resolved.join(rest);
                break;
            }
        }
        k.rows.entry(path).or_insert(KeyRow {
            size,
            sha256: f[2].to_ascii_lowercase(),
            key: if f[3].trim().is_empty() { String::new() } else { norm(f[3]) },
            error: f[4].trim().to_string(),
        });
    }
    Ok(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_normalised_on_both_sides() {
        assert_eq!(norm("mailv2:ABCD"), "abcd");
        assert_eq!(norm("abcd"), "abcd");
        assert_eq!(norm("MAILV2:ab"), "ab");
        assert_eq!(norm("sha256:ab"), "sha256:ab");
    }

    #[test]
    fn error_labels_are_data_free() {
        assert_eq!(error_label("parse.failed"), "parse.failed");
        assert_eq!(error_label("bad value: x"), "invalid");
    }
}
