//! SQLite persistence: WAL, foreign keys, synchronous=FULL, busy_timeout,
//! schema version in user_version with migration and refusal of newer
//! schemas. One OS file lock per database for the owning process lifetime.

use crate::engine::{AbortPoint, EngineError};
use rusqlite::Connection;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

pub(crate) const SCHEMA_VERSION: i64 = 1;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS accounts (
  id TEXT PRIMARY KEY,
  display_name TEXT NOT NULL,
  provider TEXT NOT NULL,
  client_config_ref TEXT,
  generation INTEGER NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('connected','reauthorize','disconnected'))
);
CREATE TABLE IF NOT EXISTS counters (
  name TEXT PRIMARY KEY,
  value INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS runs (
  id INTEGER PRIMARY KEY,
  run_id TEXT NOT NULL UNIQUE,
  account TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  generation INTEGER NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('pending','running','waiting','paused','complete','cancelled','failed')),
  cutoff INTEGER NOT NULL,
  cursor TEXT,
  version INTEGER NOT NULL DEFAULT 0,
  reservation INTEGER,
  reservation_expires_at INTEGER,
  reservation_seq INTEGER NOT NULL DEFAULT 0,
  retries INTEGER NOT NULL DEFAULT 0,
  retry_at INTEGER,
  cause TEXT,
  high_water INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS runs_by_account ON runs(account, id);
CREATE UNIQUE INDEX IF NOT EXISTS runs_one_active ON runs(account)
  WHERE state IN ('pending','running','waiting','paused');
CREATE TABLE IF NOT EXISTS requests (
  account TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  generation INTEGER NOT NULL,
  request_id TEXT NOT NULL,
  cutoff INTEGER NOT NULL,
  run_id TEXT NOT NULL,
  PRIMARY KEY (account, generation, request_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS messages (
  run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
  remote_id TEXT NOT NULL,
  thread TEXT,
  sender TEXT,
  received INTEGER,
  unread INTEGER,
  estimated_bytes INTEGER,
  PRIMARY KEY (run_id, remote_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS excluded (
  run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
  remote_id TEXT NOT NULL,
  PRIMARY KEY (run_id, remote_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS visited (
  run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
  cursor TEXT NOT NULL,
  PRIMARY KEY (run_id, cursor)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS receipts (
  run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
  input_version INTEGER NOT NULL,
  digest TEXT NOT NULL,
  PRIMARY KEY (run_id, input_version)
);
CREATE TABLE IF NOT EXISTS published (
  account TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
  run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE
);
";

/// OS file lock slot. Kept alive while any handle exists; released when the
/// last handle in the process drops (registry uses weak entries).
struct LockSlot {
    _file: File,
}

static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<LockSlot>>>> = OnceLock::new();

pub(crate) struct StoreInner {
    pub conn: Mutex<Connection>,
    #[allow(dead_code)]
    path: PathBuf,
    lock: Arc<LockSlot>,
    pub abort_point: std::sync::atomic::AtomicU8,
}

/// Clonable handle over one SQLite store.
#[derive(Clone)]
pub(crate) struct Store(Arc<StoreInner>);

fn lock_path(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lock", path.display()))
}

fn registry_key(path: &Path) -> PathBuf {
    if let Ok(c) = path.canonicalize() {
        return c;
    }
    match path.parent().and_then(|p| p.canonicalize().ok()) {
        Some(parent) => parent.join(path.file_name().unwrap_or_default()),
        None => path.to_path_buf(),
    }
}

fn acquire_lock(path: &Path) -> Result<Arc<LockSlot>, EngineError> {
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().expect("lock registry poisoned");
    guard.retain(|_, weak| weak.strong_count() > 0);
    let key = registry_key(path);
    if let Some(slot) = guard.get(&key).and_then(Weak::upgrade) {
        return Ok(slot);
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path(path))?;
    // Exclusive lock for the lifetime of this handle set. A second process
    // gets StoreLocked; handles inside this process share the slot.
    file.try_lock().map_err(|_| EngineError::StoreLocked)?;
    let slot = Arc::new(LockSlot { _file: file });
    guard.insert(key, Arc::downgrade(&slot));
    Ok(slot)
}

/// Creates the database readable only by its owner; SQLite gives its journal
/// files the same mode. On Windows the profile folder already protects it.
#[cfg(unix)]
fn restrict(path: &Path) -> Result<(), EngineError> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict(_: &Path) -> Result<(), EngineError> {
    Ok(())
}

fn open_connection(path: &Path) -> Result<Connection, EngineError> {
    let conn = Connection::open(path).map_err(EngineError::Storage)?;
    let _: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(EngineError::Storage)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(EngineError::Storage)?;
    // Overwrite deleted content instead of leaving it in free pages.
    conn.pragma_update(None, "secure_delete", "ON")
        .map_err(EngineError::Storage)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(EngineError::Storage)?;
    conn.busy_timeout(Duration::from_millis(5000))
        .map_err(EngineError::Storage)?;
    Ok(conn)
}

pub(crate) fn migrate(conn: &Connection) -> Result<(), EngineError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(EngineError::Storage)?;
    if version > SCHEMA_VERSION {
        return Err(EngineError::SchemaTooNew);
    }
    if version == 0 {
        // One transaction: an interrupted first start leaves no partial schema.
        conn.execute_batch(&format!(
            "BEGIN IMMEDIATE; {SCHEMA_SQL} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
        ))?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Store, EngineError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let lock = acquire_lock(path)?;
        restrict(path)?;
        let conn = open_connection(path)?;
        migrate(&conn)?;
        Ok(Store(Arc::new(StoreInner {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
            lock,
            abort_point: std::sync::atomic::AtomicU8::new(0),
        })))
    }

    /// A second connection to the same store inside this process. The OS file
    /// lock is shared, so two threads can race for work on two connections.
    pub(crate) fn handle(&self) -> Result<Store, EngineError> {
        let conn = open_connection(&self.0.path)?;
        migrate(&conn)?;
        Ok(Store(Arc::new(StoreInner {
            conn: Mutex::new(conn),
            path: self.0.path.clone(),
            lock: Arc::clone(&self.0.lock),
            abort_point: std::sync::atomic::AtomicU8::new(0),
        })))
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.0.conn.lock().expect("store connection poisoned")
    }

    pub(crate) fn abort_point(&self) -> Option<AbortPoint> {
        match self
            .0
            .abort_point
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            1 => Some(AfterReserve),
            2 => Some(InsideCommitAfterRows),
            3 => Some(AfterCommit),
            _ => None,
        }
    }

    pub(crate) fn set_abort_point(&self, point: Option<AbortPoint>) {
        let v = match point {
            Some(AfterReserve) => 1,
            Some(InsideCommitAfterRows) => 2,
            Some(AfterCommit) => 3,
            None => 0,
        };
        self.0
            .abort_point
            .store(v, std::sync::atomic::Ordering::Relaxed);
    }
}

use crate::engine::AbortPoint::{AfterCommit, AfterReserve, InsideCommitAfterRows};
