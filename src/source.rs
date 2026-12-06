//! Reading the source: read-only opening, the walk, SHA-256.
//!
//! The source is never written: every file is opened through [`open_read`]
//! (`O_RDONLY | O_CLOEXEC | O_NOFOLLOW`, plus `O_NOATIME` where permitted), directories are read
//! with `lstat` per entry, and symbolic links are never followed.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::hex;
use crate::errors::Fail;

/// Files larger than this are skipped (`upload.too_large` of the kernel).
pub const MAX_FILE: u64 = 16 * 1024 * 1024 * 1024;

thread_local! {
    static OPENS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many source files this thread has tried to open through [`open_read`] (tests check that
/// folders that are not imported are only listed, never opened).
pub fn opens() -> u64 {
    OPENS.with(|c| c.get())
}

/// Opens a file of the source for reading. The only way this program opens source files.
pub fn open_read(path: &Path) -> io::Result<File> {
    OPENS.with(|c| c.set(c.get() + 1));
    let base = libc::O_CLOEXEC | libc::O_NOFOLLOW;
    match std::fs::OpenOptions::new().read(true).custom_flags(base | libc::O_NOATIME).open(path) {
        Err(e) if e.raw_os_error() == Some(libc::EPERM) => std::fs::OpenOptions::new().read(true).custom_flags(base).open(path),
        r => r,
    }
}

/// What identifies a file's content for the hash cache: size, modification and change time (in
/// nanoseconds), device and inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
    pub dev: u64,
    pub ino: u64,
}

impl Stamp {
    pub fn of(m: &std::fs::Metadata) -> Self {
        Stamp {
            size: m.len(),
            mtime_ns: m.mtime().saturating_mul(1_000_000_000).saturating_add(m.mtime_nsec()),
            ctime_ns: m.ctime().saturating_mul(1_000_000_000).saturating_add(m.ctime_nsec()),
            dev: m.dev(),
            ino: m.ino(),
        }
    }
}

/// Opens a source file through [`open_read`] and takes its stamp from the open file.
pub fn hash_open(path: &Path) -> io::Result<(File, Stamp)> {
    let f = open_read(path)?;
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok((f, Stamp::of(&m)))
}

/// Size and SHA-256 (hex) of an open file, read from its start.
pub fn hash_reader(f: &mut File) -> io::Result<(u64, String)> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, hex(&h.finalize())))
}

/// Size and SHA-256 (hex) of a file, read once.
pub fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let mut f = open_read(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, hex(&h.finalize())))
}

/// A file with a known extension found by the walk.
#[derive(Clone, Debug)]
pub struct Found {
    pub root: usize,
    /// Path relative to its root, as bytes.
    pub rel: Vec<u8>,
    pub abs: PathBuf,
    pub size: u64,
    pub media_type: String,
    /// File name without directory, lossy if it is not UTF-8.
    pub filename: String,
    pub name_lossy: bool,
}

/// Result of the walk.
#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<Found>,
    pub symlink: u64,
    pub excluded_dirs: u64,
    pub name_lossy: u64,
    /// Files with other extensions, per lower-case extension (`(none)` without one).
    pub other_files: BTreeMap<String, u64>,
    /// Directories below a root that could not be read.
    pub unreadable_dirs: Vec<PathBuf>,
}

/// What the walk needs.
pub struct WalkSpec<'a> {
    pub roots: &'a [PathBuf],
    pub extensions: &'a BTreeMap<String, String>,
    pub exclude_dirs: &'a [String],
    /// Device and inode of the output directories: entering one of them is `config.overlap`.
    pub guard: &'a [(u64, u64)],
}

fn excluded(spec: &WalkSpec<'_>, name: &[u8], rel: &[u8]) -> bool {
    spec.exclude_dirs.iter().any(|e| {
        let e = e.as_bytes();
        if e.contains(&b'/') {
            rel == e || (rel.starts_with(e) && rel.get(e.len()) == Some(&b'/'))
        } else {
            name == e
        }
    })
}

/// Walks the roots in byte order of the names; the files come back sorted by (root, relative path).
pub fn walk(spec: &WalkSpec<'_>, mut tick: impl FnMut(&Walk)) -> Result<Walk, Fail> {
    let guard: HashSet<(u64, u64)> = spec.guard.iter().copied().collect();
    let mut w = Walk::default();
    for (ri, root) in spec.roots.iter().enumerate() {
        let meta = std::fs::symlink_metadata(root).map_err(|_| Fail::new("source.unreadable").at(format!("source.dirs[{ri}]")))?;
        if guard.contains(&(meta.dev(), meta.ino())) {
            return Err(Fail::new("config.overlap").at(format!("source.dirs[{ri}]")));
        }
        // (absolute dir, relative bytes)
        let mut stack: Vec<(PathBuf, Vec<u8>)> = vec![(root.clone(), Vec::new())];
        while let Some((dir, rel)) = stack.pop() {
            let rd = match std::fs::read_dir(&dir) {
                Ok(r) => r,
                Err(e) => {
                    if rel.is_empty() {
                        let _ = e;
                        return Err(Fail::new("source.unreadable").at(format!("source.dirs[{ri}]")));
                    }
                    w.unreadable_dirs.push(dir.clone());
                    continue;
                }
            };
            let mut names: Vec<std::ffi::OsString> = rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
            names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            let mut subdirs = Vec::new();
            for name in names {
                let abs = dir.join(&name);
                let nb = name.as_bytes();
                let mut r = rel.clone();
                if !r.is_empty() {
                    r.push(b'/');
                }
                r.extend_from_slice(nb);
                let Ok(m) = std::fs::symlink_metadata(&abs) else {
                    w.unreadable_dirs.push(abs);
                    continue;
                };
                let ft = m.file_type();
                if ft.is_symlink() {
                    w.symlink += 1;
                } else if ft.is_dir() {
                    if guard.contains(&(m.dev(), m.ino())) {
                        return Err(Fail::new("config.overlap").at(format!("source.dirs[{ri}]")));
                    }
                    if excluded(spec, nb, &r) {
                        w.excluded_dirs += 1;
                    } else {
                        subdirs.push((abs, r));
                    }
                } else if ft.is_file() {
                    let ext = match nb.iter().rposition(|&c| c == b'.') {
                        Some(i) if i + 1 < nb.len() => String::from_utf8_lossy(&nb[i + 1..]).to_lowercase(),
                        _ => "(none)".to_string(),
                    };
                    match spec.extensions.get(&ext) {
                        Some(mt) => {
                            let lossy = std::str::from_utf8(nb).is_err();
                            if lossy {
                                w.name_lossy += 1;
                            }
                            w.files.push(Found {
                                root: ri,
                                rel: r,
                                abs,
                                size: m.len(),
                                media_type: mt.clone(),
                                filename: name.to_string_lossy().into_owned(),
                                name_lossy: lossy,
                            });
                        }
                        None => *w.other_files.entry(ext).or_insert(0) += 1,
                    }
                } else {
                    *w.other_files.entry("(special)".to_string()).or_insert(0) += 1;
                }
                tick(&w);
            }
            // depth first, in name order
            for s in subdirs.into_iter().rev() {
                stack.push(s);
            }
        }
    }
    w.files.sort_by(|a, b| (a.root, &a.rel).cmp(&(b.root, &b.rel)));
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_read_refuses_symlink() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a"), b"x").unwrap();
        std::os::unix::fs::symlink(d.path().join("a"), d.path().join("l")).unwrap();
        assert!(open_read(&d.path().join("a")).is_ok());
        assert!(open_read(&d.path().join("l")).is_err());
    }

    #[test]
    fn hash_known_value() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a"), b"abc").unwrap();
        let (n, h) = hash_file(&d.path().join("a")).unwrap();
        assert_eq!(n, 3);
        assert_eq!(h, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
