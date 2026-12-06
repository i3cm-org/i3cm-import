//! Reading mail mirror trees: `<mirror>/<account>/<folder>/…/<mail directory>`.
//!
//! The directories of the first level below a mirror root are accounts, those of the second level
//! folders. Below a folder, every directory of any depth that holds the original file (a regular
//! file, never a symbolic link) is one mail; the walk does not go deeper there. The walk only lists
//! directories (`lstat` per entry, symbolic links never followed); it opens no file. Reading the
//! metadata and hashing the originals is left to the caller, for the folders that are imported.

use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use crate::errors::Fail;

/// A folder found in a mirror (second level).
#[derive(Clone, Debug)]
pub struct FolderRef {
    /// Index of the mirror in `source.mirrors` (its rank).
    pub mirror: usize,
    pub account: String,
    pub folder: String,
    pub dir: PathBuf,
}

/// The first two levels of every mirror.
#[derive(Debug, Default)]
pub struct Listing {
    pub folders: Vec<FolderRef>,
    pub symlink: u64,
    pub name_lossy: u64,
    /// Files (and special files) at the account or folder level.
    pub other_files: u64,
    pub unreadable_dirs: Vec<PathBuf>,
}

/// A mail directory.
#[derive(Clone, Debug)]
pub struct MailDir {
    /// Path of the directory relative to the mirror root, as bytes.
    pub rel: Vec<u8>,
    pub dir: PathBuf,
    /// Path of the original (also when it is missing).
    pub original: PathBuf,
    /// The directory holds the original; else it holds only the metadata (`no_original`).
    pub has_original: bool,
    /// Size of the original from `lstat`.
    pub size: u64,
    /// Modification time of the original (seconds since the epoch) from `lstat`.
    pub mtime: i64,
    /// `YYYY-MM-DD` at the start of the directory name, if it is a valid date.
    pub date: Option<String>,
}

/// What the walk of one folder found.
#[derive(Debug, Default)]
pub struct FolderWalk {
    /// Mail directories in byte order of their relative paths (only when kept).
    pub mails: Vec<MailDir>,
    /// Mails (directories with an original) and the bytes of their originals.
    pub count: u64,
    pub bytes: u64,
    pub from: Option<String>,
    pub to: Option<String>,
    pub undated: u64,
    /// Directories with the metadata but without the original.
    pub no_original: u64,
    pub symlink: u64,
    pub name_lossy: u64,
    pub unreadable_dirs: Vec<PathBuf>,
}

thread_local! {
    /// Every path this module looked at (`lstat` or listing), recorded only while switched on
    /// (tests use it to show that the walk stays inside the accounts it should visit).
    static TOUCHED: std::cell::RefCell<Option<Vec<PathBuf>>> = const { std::cell::RefCell::new(None) };
}

/// Starts recording the paths looked at by this thread.
pub fn record_touched() {
    TOUCHED.with(|t| *t.borrow_mut() = Some(Vec::new()));
}

/// The paths looked at since [`record_touched`]; stops recording.
pub fn take_touched() -> Vec<PathBuf> {
    TOUCHED.with(|t| t.borrow_mut().take().unwrap_or_default())
}

fn touch(p: &std::path::Path) {
    TOUCHED.with(|t| {
        if let Some(v) = t.borrow_mut().as_mut() {
            v.push(p.to_path_buf());
        }
    });
}

/// `lstat`, recorded.
pub fn lstat(p: &std::path::Path) -> std::io::Result<std::fs::Metadata> {
    touch(p);
    std::fs::symlink_metadata(p)
}

fn sorted_names(dir: &std::path::Path) -> std::io::Result<Vec<std::ffi::OsString>> {
    touch(dir);
    let mut names: Vec<std::ffi::OsString> = std::fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names)
}

/// The date at the start of a directory name (`YYYY-MM-DD`), if valid.
pub fn date_prefix(name: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(name.get(..10)?).ok()?;
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if !(digits(0..4) && b[4] == b'-' && digits(5..7) && b[7] == b'-' && digits(8..10)) {
        return None;
    }
    let (y, m, d) = (s[0..4].parse().ok()?, s[5..7].parse().ok()?, s[8..10].parse().ok()?);
    chrono::NaiveDate::from_ymd_opt(y, m, d).map(|_| s.to_string())
}

/// Lists accounts and folders of every mirror root (resolved paths, in order of rank). `guard`:
/// device and inode of the output directories; entering one of them is `config.overlap`. `only`:
/// visit only this account in every mirror; the roots are not listed and other accounts are not
/// looked at (a mirror without the account adds nothing).
pub fn list(roots: &[PathBuf], guard: &[(u64, u64)], only: Option<&str>) -> Result<Listing, Fail> {
    let guard: HashSet<(u64, u64)> = guard.iter().copied().collect();
    let mut l = Listing::default();
    for (mi, root) in roots.iter().enumerate() {
        let key = format!("source.mirrors[{mi}].dir");
        let meta = lstat(root).map_err(|_| Fail::new("source.unreadable").at(key.clone()))?;
        if guard.contains(&(meta.dev(), meta.ino())) {
            return Err(Fail::new("config.overlap").at(key));
        }
        let accounts = match only {
            Some(a) => {
                let a = std::ffi::OsString::from(a);
                match lstat(&root.join(&a)) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    _ => vec![a],
                }
            }
            None => sorted_names(root).map_err(|_| Fail::new("source.unreadable").at(key.clone()))?,
        };
        for a in accounts {
            let adir = root.join(&a);
            let Ok(m) = lstat(&adir) else {
                l.unreadable_dirs.push(adir);
                continue;
            };
            if m.file_type().is_symlink() {
                l.symlink += 1;
                continue;
            }
            if !m.is_dir() {
                l.other_files += 1;
                continue;
            }
            if guard.contains(&(m.dev(), m.ino())) {
                return Err(Fail::new("config.overlap").at(key));
            }
            if std::str::from_utf8(a.as_bytes()).is_err() {
                l.name_lossy += 1;
            }
            let Ok(folders) = sorted_names(&adir) else {
                l.unreadable_dirs.push(adir);
                continue;
            };
            for f in folders {
                let fdir = adir.join(&f);
                let Ok(m) = lstat(&fdir) else {
                    l.unreadable_dirs.push(fdir);
                    continue;
                };
                if m.file_type().is_symlink() {
                    l.symlink += 1;
                    continue;
                }
                if !m.is_dir() {
                    l.other_files += 1;
                    continue;
                }
                if guard.contains(&(m.dev(), m.ino())) {
                    return Err(Fail::new("config.overlap").at(key));
                }
                if std::str::from_utf8(f.as_bytes()).is_err() {
                    l.name_lossy += 1;
                }
                l.folders.push(FolderRef {
                    mirror: mi,
                    account: a.to_string_lossy().into_owned(),
                    folder: f.to_string_lossy().into_owned(),
                    dir: fdir,
                });
            }
        }
    }
    Ok(l)
}

/// Walks one folder. `keep`: keep the mail directories (for folders that are imported); else only
/// count. Relative paths start with `<account>/<folder>`.
pub fn walk_folder(f: &FolderRef, original: &str, metadata: &str, keep: bool, guard: &[(u64, u64)], mut tick: impl FnMut(u64)) -> Result<FolderWalk, Fail> {
    let guard: HashSet<(u64, u64)> = guard.iter().copied().collect();
    let mut w = FolderWalk::default();
    let mut prefix = f.account.as_bytes().to_vec();
    prefix.push(b'/');
    prefix.extend_from_slice(f.folder.as_bytes());
    let mut stack: Vec<(PathBuf, Vec<u8>)> = vec![(f.dir.clone(), prefix)];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(names) = sorted_names(&dir) else {
            w.unreadable_dirs.push(dir);
            continue;
        };
        let mut subdirs = Vec::new();
        let mut orig: Option<std::fs::Metadata> = None;
        let mut has_meta = false;
        for name in &names {
            let p = dir.join(name);
            let Ok(m) = lstat(&p) else {
                continue;
            };
            let nb = name.as_bytes();
            if m.file_type().is_symlink() {
                w.symlink += 1;
            } else if m.is_dir() {
                if guard.contains(&(m.dev(), m.ino())) {
                    return Err(Fail::new("config.overlap").at(format!("source.mirrors[{}].dir", f.mirror)));
                }
                let mut r = rel.clone();
                r.push(b'/');
                r.extend_from_slice(nb);
                if std::str::from_utf8(nb).is_err() {
                    w.name_lossy += 1;
                }
                subdirs.push((p, r));
            } else if m.is_file() && nb == original.as_bytes() {
                orig = Some(m);
            } else if m.is_file() && nb == metadata.as_bytes() {
                has_meta = true;
            }
        }
        let dname = dir.file_name().map(|n| n.as_bytes().to_vec()).unwrap_or_default();
        if let Some(m) = orig {
            let date = date_prefix(&dname);
            w.count += 1;
            w.bytes += m.len();
            match &date {
                Some(d) => {
                    if w.from.as_ref().is_none_or(|x| d < x) {
                        w.from = Some(d.clone());
                    }
                    if w.to.as_ref().is_none_or(|x| d > x) {
                        w.to = Some(d.clone());
                    }
                }
                None => w.undated += 1,
            }
            if keep {
                w.mails.push(MailDir {
                    rel: rel.clone(),
                    original: dir.join(original),
                    dir: dir.clone(),
                    has_original: true,
                    size: m.len(),
                    mtime: m.mtime(),
                    date,
                });
            }
            tick(w.count);
            // a mail directory: the walk does not go deeper
            continue;
        }
        if has_meta {
            w.no_original += 1;
            if keep {
                w.mails.push(MailDir {
                    rel: rel.clone(),
                    original: dir.join(original),
                    dir: dir.clone(),
                    has_original: false,
                    size: 0,
                    mtime: 0,
                    date: date_prefix(&dname),
                });
            }
        }
        for s in subdirs.into_iter().rev() {
            stack.push(s);
        }
    }
    w.mails.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_at_the_start_of_names() {
        assert_eq!(date_prefix(b"2026-03-24_x").as_deref(), Some("2026-03-24"));
        assert_eq!(date_prefix(b"2026-02-30_x"), None);
        assert_eq!(date_prefix(b"x2026-03-24"), None);
        assert_eq!(date_prefix(b"2026-03"), None);
    }
}
