//! The state: SQLite in `state_dir`, locked with `flock`.
//!
//! Every stage is written at once, before the next call goes to the kernel. Paths appear in plain
//! text only here.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::config::hex;
use crate::errors::Fail;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS entry (
  key TEXT PRIMARY KEY,
  path TEXT NOT NULL,
  path_hash TEXT NOT NULL,
  size INTEGER NOT NULL,
  sha256 TEXT NOT NULL,
  stage TEXT NOT NULL,
  upload_key TEXT,
  upload_id TEXT, uploaded_at TEXT,
  import_sent_at TEXT,
  object_id TEXT,
  import_result TEXT,
  text_result TEXT,
  error_id TEXT, http_status INTEGER,
  detail TEXT,
  updated_at TEXT NOT NULL,
  done_at TEXT,
  filename TEXT);
CREATE TABLE IF NOT EXISTS orphan_upload (upload_id TEXT PRIMARY KEY, at TEXT NOT NULL, reason TEXT NOT NULL);
";

/// One row of `entry`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub path: String,
    pub path_hash: String,
    pub size: u64,
    pub sha256: String,
    pub stage: String,
    pub upload_key: Option<String>,
    pub upload_id: Option<String>,
    pub uploaded_at: Option<String>,
    pub import_sent_at: Option<String>,
    pub object_id: Option<String>,
    pub import_result: Option<String>,
    pub text_result: Option<String>,
    pub error_id: Option<String>,
    pub http_status: Option<u16>,
    pub detail: Option<String>,
    pub updated_at: String,
    /// When the entry first reached `imported`, was rejected or skipped as changed (drift rule).
    pub done_at: Option<String>,
    /// The file name sent with the first `dms:import` (repeats send the same body).
    pub filename: Option<String>,
}

/// What the state must belong to.
pub struct Owner<'a> {
    pub kind: &'a str,
    pub tenant: &'a str,
    pub target: &'a str,
    pub tool_version: &'a str,
}

pub struct State {
    db: Connection,
    _lock: File,
    pub salt: Vec<u8>,
}

/// Creates a directory (and missing parents) with mode 700.
pub fn make_dir(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)?;
    }
    // an existing directory open to others is closed (state and reports name paths and hashes)
    if std::fs::metadata(p)?.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Creates (if needed) a file with mode 600.
pub fn touch_600(p: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(p)
}

fn lock(f: &File) -> bool {
    // SAFETY: flock on a file descriptor we own; no memory is shared.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

fn sql_err(_: rusqlite::Error) -> Fail {
    Fail::new("state.io")
}

const COLS: &str = "key, path, path_hash, size, sha256, stage, upload_key, upload_id, uploaded_at, import_sent_at, object_id, import_result, text_result, error_id, http_status, detail, updated_at, done_at, filename";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        key: r.get(0)?,
        path: r.get(1)?,
        path_hash: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        sha256: r.get(4)?,
        stage: r.get(5)?,
        upload_key: r.get(6)?,
        upload_id: r.get(7)?,
        uploaded_at: r.get(8)?,
        import_sent_at: r.get(9)?,
        object_id: r.get(10)?,
        import_result: r.get(11)?,
        text_result: r.get(12)?,
        error_id: r.get(13)?,
        http_status: r.get::<_, Option<i64>>(14)?.map(|x| x as u16),
        detail: r.get(15)?,
        updated_at: r.get(16)?,
        done_at: r.get(17)?,
        filename: r.get(18)?,
    })
}

impl State {
    /// Takes the lock, opens or creates the state, checks that it belongs to `owner`.
    /// `salt` is used only when the state is created (tests pass a fixed one).
    pub fn open(dir: &Path, owner: &Owner<'_>, salt: Option<&[u8]>) -> Result<State, Fail> {
        make_dir(dir).map_err(|_| Fail::new("state.io"))?;
        let lockf = touch_600(&dir.join("lock")).map_err(|_| Fail::new("state.io"))?;
        if !lock(&lockf) {
            return Err(Fail::new("state.locked"));
        }
        let dbp = dir.join("state.sqlite");
        touch_600(&dbp).map_err(|_| Fail::new("state.io"))?;
        let db = Connection::open(&dbp).map_err(sql_err)?;
        db.pragma_update(None, "journal_mode", "WAL").map_err(sql_err)?;
        db.pragma_update(None, "synchronous", "FULL").map_err(sql_err)?;
        db.execute_batch(SCHEMA).map_err(sql_err)?;
        let get = |k: &str| -> Result<Option<String>, Fail> {
            db.query_row("SELECT value FROM meta WHERE key=?1", [k], |r| r.get(0))
                .optional()
                .map_err(sql_err)
        };
        let salt = match get("schema")? {
            Some(_) => {
                for (k, want) in [("kind", owner.kind), ("tenant", owner.tenant), ("target", owner.target)] {
                    if get(k)?.as_deref() != Some(want) {
                        return Err(Fail::new("state.mismatch"));
                    }
                }
                let s = get("salt")?.unwrap_or_default();
                (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()
            }
            None => {
                let salt = match salt {
                    Some(s) => s.to_vec(),
                    None => {
                        let mut b = [0u8; 16];
                        getrandom::getrandom(&mut b).map_err(|_| Fail::new("state.io"))?;
                        b.to_vec()
                    }
                };
                for (k, v) in [
                    ("schema", "1"),
                    ("tool_version", owner.tool_version),
                    ("kind", owner.kind),
                    ("tenant", owner.tenant),
                    ("target", owner.target),
                ] {
                    db.execute("INSERT INTO meta (key, value) VALUES (?1, ?2)", params![k, v]).map_err(sql_err)?;
                }
                db.execute("INSERT INTO meta (key, value) VALUES ('salt', ?1)", [hex(&salt)]).map_err(sql_err)?;
                salt
            }
        };
        Ok(State { db, _lock: lockf, salt })
    }

    pub fn get(&self, key: &str) -> Result<Option<Entry>, Fail> {
        self.db
            .query_row(&format!("SELECT {COLS} FROM entry WHERE key=?1"), [key], row)
            .optional()
            .map_err(sql_err)
    }

    pub fn all(&self) -> Result<Vec<Entry>, Fail> {
        let mut st = self.db.prepare(&format!("SELECT {COLS} FROM entry ORDER BY key")).map_err(sql_err)?;
        let rows = st.query_map([], row).map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }

    /// Inserts a new entry in stage `seen`, unless the key exists.
    pub fn insert_seen(&self, e: &Entry) -> Result<(), Fail> {
        self.db
            .execute(
                "INSERT OR IGNORE INTO entry (key, path, path_hash, size, sha256, stage, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, 'seen', ?6)",
                params![e.key, e.path, e.path_hash, e.size as i64, e.sha256, e.updated_at],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    /// Writes all fields of an entry.
    pub fn put(&self, e: &Entry) -> Result<(), Fail> {
        self.db
            .execute(
                &format!("INSERT OR REPLACE INTO entry ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)"),
                params![
                    e.key,
                    e.path,
                    e.path_hash,
                    e.size as i64,
                    e.sha256,
                    e.stage,
                    e.upload_key,
                    e.upload_id,
                    e.uploaded_at,
                    e.import_sent_at,
                    e.object_id,
                    e.import_result,
                    e.text_result,
                    e.error_id,
                    e.http_status.map(|x| x as i64),
                    e.detail,
                    e.updated_at,
                    e.done_at,
                    e.filename
                ],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    pub fn add_orphan(&self, upload_id: &str, at: &str, reason: &str) -> Result<(), Fail> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO orphan_upload (upload_id, at, reason) VALUES (?1, ?2, ?3)",
                params![upload_id, at, reason],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    /// Own open uploads: entries with a handle in stage `seen` or `uploaded`, plus orphans since `since`.
    pub fn open_uploads(&self, since: &str) -> Result<u64, Fail> {
        let a: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM entry WHERE upload_id IS NOT NULL AND stage IN ('seen', 'uploaded')",
                [],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        let b: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM orphan_upload WHERE at > ?1", [since], |r| r.get(0))
            .map_err(sql_err)?;
        Ok((a + b) as u64)
    }

    pub fn orphans(&self) -> Result<Vec<(String, String, String)>, Fail> {
        let mut st = self
            .db
            .prepare("SELECT upload_id, at, reason FROM orphan_upload ORDER BY at")
            .map_err(sql_err)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }

    /// Entries finished since `since`: reached stage `imported` or `text` or were rejected. Entries
    /// skipped as changed are left out: the changed file is walked again under its new hash.
    pub fn done_since(&self, since: &str) -> Result<u64, Fail> {
        let n: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM entry WHERE done_at IS NOT NULL AND done_at >= ?1 AND COALESCE(import_result, '') <> 'skipped:changed'",
                [since],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        Ok(n as u64)
    }
}
