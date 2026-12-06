//! Path resolution, the overlap guard between outputs and sources, and path hashes.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::hex;
use crate::errors::Fail;

/// `realpath`; for a path that does not exist yet, the nearest existing ancestor resolved plus the rest.
pub fn resolve(p: &Path) -> PathBuf {
    if let Ok(r) = std::fs::canonicalize(p) {
        return r;
    }
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    let mut cur = p;
    loop {
        match cur.parent() {
            Some(parent) => {
                if let Some(name) = cur.file_name() {
                    rest.push(name);
                }
                cur = parent;
                if let Ok(r) = std::fs::canonicalize(cur) {
                    let mut out = r;
                    for n in rest.iter().rev() {
                        out.push(n);
                    }
                    return out;
                }
            }
            None => return p.to_path_buf(),
        }
    }
}

/// `a` lies in `b` or equals it (component-wise).
pub fn within(a: &Path, b: &Path) -> bool {
    a.starts_with(b)
}

/// Fails with `config.overlap` if an output path lies in a source path, a source path in an output
/// path, or both are the same. Paths must be resolved; the message names the keys, not the paths.
pub fn check_overlap(outputs: &[(String, PathBuf)], sources: &[(String, PathBuf)]) -> Result<(), Fail> {
    for (ok, op) in outputs {
        for (sk, sp) in sources {
            if within(op, sp) || within(sp, op) {
                return Err(Fail::new("config.overlap").at(format!("{ok} / {sk}")));
            }
        }
    }
    Ok(())
}

/// Device and inode of an existing path (following links).
pub fn dev_ino(p: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// The first 16 hexadecimal characters of `sha256(salt || absolute path)`.
pub fn path_hash(salt: &[u8], path: &Path) -> String {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(path.as_os_str().as_bytes());
    hex(&h.finalize())[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within_is_component_wise() {
        assert!(within(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(within(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!within(Path::new("/a/bc"), Path::new("/a/b")));
    }

    #[test]
    fn resolve_missing_tail() {
        let d = tempfile::tempdir().unwrap();
        let r = resolve(&d.path().join("x/y"));
        assert_eq!(r, std::fs::canonicalize(d.path()).unwrap().join("x/y"));
    }

    #[test]
    fn hash_has_16_chars() {
        assert_eq!(path_hash(b"salt", Path::new("/x")).len(), 16);
        assert_ne!(path_hash(b"salt", Path::new("/x")), path_hash(b"pepper", Path::new("/x")));
    }
}
