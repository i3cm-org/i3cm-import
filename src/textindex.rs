//! Existing texts per file hash: Markdown files with a sidecar JSON that names the hash of the
//! file they were made from. Field names of the JSON come from the configuration (JSON pointers).

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use serde_json::Value;

use crate::config::Texts;
use crate::source::open_read;

/// Largest sidecar JSON read.
const MAX_JSON: u64 = 4 * 1024 * 1024;

/// Reasons a text is not usable (the report lists them in this order).
pub const REASONS: [&str; 11] = [
    "schema",
    "no_origin",
    "size_mismatch",
    "text_loss",
    "data_image",
    "too_large",
    "not_utf8",
    "empty",
    "image_ref",
    "unreadable",
    "no_markdown",
];

/// A usable text.
#[derive(Clone, Debug)]
pub struct Text {
    pub source_index: usize,
    pub stage: String,
    pub tool: String,
    pub tool_version: String,
    pub backend: Option<String>,
    pub md: String,
}

#[derive(Clone, Debug)]
pub enum Lookup {
    Usable(Text),
    Unusable(&'static str),
    Missing,
}

struct Candidate {
    source_index: usize,
    name: Vec<u8>,
    md: PathBuf,
    /// The Markdown file beside the sidecar is missing or not a regular file.
    md_missing: bool,
    json: Value,
}

pub struct TextIndex {
    texts: Texts,
    by_hash: HashMap<String, Vec<Candidate>>,
    /// Pairs whose JSON could not be read or names no valid hash (they match no file).
    pub unindexed: u64,
    /// Sidecars without a Markdown file beside them (`<stem>.md`), whatever file they name.
    pub no_markdown: u64,
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// `data:<type>/<subtype>` somewhere in the bytes.
pub fn has_data_uri(b: &[u8]) -> bool {
    let tok = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'-');
    let mut i = 0;
    while let Some(p) = b[i..].windows(5).position(|w| w.eq_ignore_ascii_case(b"data:")) {
        let mut j = i + p + 5;
        let s = j;
        while j < b.len() && tok(b[j]) {
            j += 1;
        }
        if j > s && j < b.len() && b[j] == b'/' {
            let k0 = j + 1;
            let mut k = k0;
            while k < b.len() && tok(b[k]) {
                k += 1;
            }
            if k > k0 {
                return true;
            }
        }
        i = i + p + 5;
    }
    false
}

impl TextIndex {
    /// Reads the text directories (not recursive). Markdown files are read only on lookup.
    pub fn build(texts: &Texts) -> std::io::Result<TextIndex> {
        let mut by_hash: HashMap<String, Vec<Candidate>> = HashMap::new();
        let mut unindexed = 0;
        let mut no_markdown = 0;
        for (si, src) in texts.sources.iter().enumerate() {
            let mut names: Vec<Vec<u8>> = std::fs::read_dir(&src.dir)?
                .filter_map(|e| e.ok().map(|e| e.file_name().as_bytes().to_vec()))
                .collect();
            names.sort();
            for n in names {
                let Some(stem) = n.strip_suffix(src.sidecar_suffix.as_bytes()) else {
                    continue;
                };
                if stem.is_empty() {
                    continue;
                }
                let mut mdn = stem.to_vec();
                mdn.extend_from_slice(b".md");
                let md = src.dir.join(std::ffi::OsStr::from_bytes(&mdn));
                let json_path = src.dir.join(std::ffi::OsStr::from_bytes(&n));
                let is_file = |p: &PathBuf| std::fs::symlink_metadata(p).map(|m| m.file_type().is_file()).unwrap_or(false);
                if !is_file(&json_path) {
                    continue;
                }
                // a sidecar without its Markdown file is counted, never dropped silently
                let md_missing = !is_file(&md);
                if md_missing {
                    no_markdown += 1;
                }
                let mut buf = Vec::new();
                let ok = open_read(&json_path).and_then(|f| f.take(MAX_JSON + 1).read_to_end(&mut buf)).is_ok();
                let json: Option<Value> = if ok && (buf.len() as u64) <= MAX_JSON {
                    serde_json::from_slice(&buf).ok()
                } else {
                    None
                };
                let hash = json
                    .as_ref()
                    .and_then(|j| j.pointer(&src.fields.sha256))
                    .and_then(Value::as_str)
                    .filter(|s| is_hex64(s))
                    .map(str::to_ascii_lowercase);
                match (json, hash) {
                    (Some(json), Some(h)) => by_hash.entry(h).or_default().push(Candidate {
                        source_index: si,
                        name: stem.to_vec(),
                        md,
                        md_missing,
                        json,
                    }),
                    _ => unindexed += 1,
                }
            }
        }
        for v in by_hash.values_mut() {
            v.sort_by(|a, b| (a.source_index, &a.name).cmp(&(b.source_index, &b.name)));
        }
        Ok(TextIndex {
            texts: texts.clone(),
            by_hash,
            unindexed,
            no_markdown,
        })
    }

    /// The usable text for a file, else the reason of the first candidate, else `Missing`.
    pub fn lookup(&self, sha256: &str, size: u64) -> Lookup {
        let Some(cands) = self.by_hash.get(sha256) else { return Lookup::Missing };
        let mut first = None;
        for c in cands {
            match self.evaluate(c, size) {
                Ok(t) => return Lookup::Usable(t),
                Err(r) => {
                    first.get_or_insert(r);
                }
            }
        }
        first.map(Lookup::Unusable).unwrap_or(Lookup::Missing)
    }

    fn evaluate(&self, c: &Candidate, size: u64) -> Result<Text, &'static str> {
        let src = &self.texts.sources[c.source_index];
        let f = &src.fields;
        let ptr = |p: &Option<String>| p.as_ref().and_then(|p| c.json.pointer(p));
        if c.md_missing {
            return Err("no_markdown");
        }
        if let Some(want) = &src.schema_version
            && ptr(&f.schema) != Some(want)
        {
            return Err("schema");
        }
        let tv = c.json.pointer(&f.tool_version).and_then(Value::as_str).map(str::trim).unwrap_or("");
        if tv.is_empty() {
            return Err("no_origin");
        }
        if c.json.pointer(&f.bytes).and_then(Value::as_u64) != Some(size) {
            return Err("size_mismatch");
        }
        if ptr(&f.text_loss) == Some(&Value::Bool(true)) {
            return Err("text_loss");
        }
        if ptr(&f.data_image) == Some(&Value::Bool(true)) {
            return Err("data_image");
        }
        let len = std::fs::symlink_metadata(&c.md).map(|m| m.len()).map_err(|_| "unreadable")?;
        if len > self.texts.max_bytes {
            return Err("too_large");
        }
        let mut bytes = Vec::new();
        open_read(&c.md)
            .and_then(|f| f.take(self.texts.max_bytes + 1).read_to_end(&mut bytes))
            .map_err(|_| "unreadable")?;
        if bytes.len() as u64 > self.texts.max_bytes {
            return Err("too_large");
        }
        if has_data_uri(&bytes) {
            return Err("data_image");
        }
        let md = String::from_utf8(bytes).map_err(|_| "not_utf8")?;
        if md.trim().is_empty() || i3cm_text::to_mdplain(&md).trim().is_empty() {
            return Err("empty");
        }
        if md.contains("![") {
            return Err("image_ref");
        }
        let prefix = format!("{} ", src.tool);
        let tool_version = tv.strip_prefix(&prefix).unwrap_or(tv).to_string();
        let backend = ptr(&f.backend).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        Ok(Text {
            source_index: c.source_index,
            stage: src.stage.clone(),
            tool: src.tool.clone(),
            tool_version,
            backend,
            md,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_uri() {
        assert!(has_data_uri(b"x ![a](data:image/png;base64,AAA) y"));
        assert!(has_data_uri(b"DATA:text/plain,abc"));
        assert!(!has_data_uri(b"the data: was fine"));
        assert!(!has_data_uri(b"data:/x"));
    }
}
