//! SQLite persistence: WAL, foreign keys, synchronous=FULL, busy_timeout,
//! schema version in user_version with migration and refusal of newer
//! schemas. One OS file lock per database for the owning process lifetime.

use crate::engine::{AbortPoint, EngineError};
use crate::report::RunFigures;
use rusqlite::Connection;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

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

struct CachedRun {
    account: String,
    version: u64,
    figures: Arc<RunFigures>,
}

struct ReportCacheInner {
    /// Incremented on every `delete_account_data` so a concurrent reader that
    /// computed figures before the deletion cannot re-insert them afterwards.
    epoch: u64,
    entries: HashMap<String, CachedRun>,
}

/// Process-local figure cache shared by every handle of the same database.
/// Never held while running SQL or waiting on the connection mutex.
pub(crate) struct ReportCache {
    inner: Mutex<ReportCacheInner>,
}

impl ReportCache {
    fn new() -> Self {
        ReportCache {
            inner: Mutex::new(ReportCacheInner {
                epoch: 0,
                entries: HashMap::new(),
            }),
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.inner.lock().expect("report cache poisoned").epoch
    }

    pub(crate) fn get(
        &self,
        run_id: &str,
        run_version: u64,
        is_running: bool,
        allow_stale_running: bool,
    ) -> Option<Arc<RunFigures>> {
        let guard = self.inner.lock().expect("report cache poisoned");
        let entry = guard.entries.get(run_id)?;
        if entry.version > run_version {
            return None;
        }
        let age = run_version - entry.version;
        let max_age = if is_running && allow_stale_running {
            entry.figures.processed / 5_000
        } else {
            0
        };
        if age <= max_age {
            Some(Arc::clone(&entry.figures))
        } else {
            None
        }
    }

    pub(crate) fn insert(
        &self,
        read_epoch: u64,
        account: &str,
        run_id: &str,
        version: u64,
        figures: Arc<RunFigures>,
        keep_run_ids: &[String],
    ) {
        let mut guard = self.inner.lock().expect("report cache poisoned");
        if guard.epoch != read_epoch {
            return;
        }
        // Keep only entries belonging to live current/published runs of this account.
        guard
            .entries
            .retain(|id, entry| entry.account != account || keep_run_ids.contains(id));
        match guard.entries.get(run_id) {
            Some(existing) if existing.version > version => return,
            _ => {}
        }
        guard.entries.insert(
            run_id.to_string(),
            CachedRun {
                account: account.to_string(),
                version,
                figures,
            },
        );
    }

    pub(crate) fn invalidate_account(&self, account: &str) {
        let mut guard = self.inner.lock().expect("report cache poisoned");
        guard.epoch = guard.epoch.wrapping_add(1);
        guard.entries.retain(|_, entry| entry.account != account);
    }
}

pub(crate) struct StoreInner {
    pub conn: Mutex<Connection>,
    #[allow(dead_code)]
    path: PathBuf,
    lock: Arc<LockSlot>,
    pub cache: Arc<ReportCache>,
    pub abort_point: std::sync::atomic::AtomicU8,
    key: Option<Zeroizing<[u8; 32]>>,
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

fn set_key(conn: &Connection, key: &[u8; 32]) -> Result<(), EngineError> {
    use std::fmt::Write;
    let mut sql = String::with_capacity(96);
    sql.push_str("PRAGMA key = \"x'");
    for byte in key {
        let _ = write!(&mut sql, "{byte:02x}");
    }
    sql.push_str("'\";");
    let result = conn.execute_batch(&sql);
    sql.zeroize();
    result.map_err(EngineError::Storage)
}

fn read_user_version(conn: &Connection) -> Result<i64, EngineError> {
    match conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)) {
        Ok(version) => Ok(version),
        Err(rusqlite::Error::SqliteFailure(error, _))
            if error.code == rusqlite::ErrorCode::NotADatabase =>
        {
            Err(EngineError::WrongKey)
        }
        Err(error) => Err(EngineError::Storage(error)),
    }
}

fn open_connection(path: &Path, key: Option<&[u8; 32]>) -> Result<Connection, EngineError> {
    let conn = Connection::open(path).map_err(EngineError::Storage)?;
    if let Some(key) = key {
        set_key(&conn, key)?;
        // First read after the key: a wrong key answers NotADatabase.
        let _ = read_user_version(&conn)?;
    }
    conn.execute_batch("PRAGMA temp_store = MEMORY")
        .map_err(EngineError::Storage)?;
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

/// What a database file holds, told by its first bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DatabaseKind {
    Missing,
    Plain,
    Encrypted,
}

pub fn database_kind(path: &Path) -> Result<DatabaseKind, EngineError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DatabaseKind::Missing);
        }
        Err(error) => return Err(error.into()),
    };
    let mut header = [0u8; 16];
    let mut filled = 0;
    while filled < header.len() {
        let read = file.read(&mut header[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    if filled == 0 {
        return Ok(DatabaseKind::Missing);
    }
    if filled == header.len() && header == *b"SQLite format 3\0" {
        Ok(DatabaseKind::Plain)
    } else {
        Ok(DatabaseKind::Encrypted)
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{}", path.display(), suffix))
}

fn convert_temp_path(path: &Path) -> PathBuf {
    with_suffix(path, ".encrypt-tmp")
}

fn remove_if_exists(path: &Path) -> Result<(), EngineError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn cleanup_convert_temp(temp: &Path) -> Result<(), EngineError> {
    remove_if_exists(temp)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        remove_if_exists(&with_suffix(temp, suffix))?;
    }
    Ok(())
}

fn table_counts(conn: &Connection) -> Result<Vec<(String, u64)>, EngineError> {
    let mut statement = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
         ORDER BY name",
    )?;
    let names: Vec<String> = statement
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut counts = Vec::with_capacity(names.len());
    for name in names {
        let quoted = format!("\"{}\"", name.replace('"', "\"\""));
        let count: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM {quoted}"), [], |r| r.get(0))?;
        counts.push((name, count as u64));
    }
    Ok(counts)
}

fn attach_encrypted(conn: &Connection, temp: &Path, key: &[u8; 32]) -> Result<(), EngineError> {
    use std::fmt::Write;
    let path = temp.to_string_lossy();
    let mut sql = String::with_capacity(path.len() + 128);
    sql.push_str("ATTACH DATABASE '");
    for ch in path.chars() {
        if ch == '\'' {
            sql.push_str("''");
        } else {
            sql.push(ch);
        }
    }
    sql.push_str("' AS encrypted KEY \"x'");
    for byte in key {
        let _ = write!(&mut sql, "{byte:02x}");
    }
    sql.push_str("'\";");
    let result = conn.execute_batch(&sql);
    sql.zeroize();
    result.map_err(EngineError::Storage)
}

fn verify_converted(
    temp: &Path,
    key: &[u8; 32],
    version: i64,
    counts: &[(String, u64)],
) -> Result<(), EngineError> {
    let conn = Connection::open(temp).map_err(EngineError::Storage)?;
    set_key(&conn, key)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY")
        .map_err(EngineError::Storage)?;
    let actual_version = read_user_version(&conn)?;
    if actual_version != version {
        return Err(EngineError::Invalid("converted database version mismatch"));
    }
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Err(EngineError::Invalid(
            "converted database failed integrity check",
        ));
    }
    if table_counts(&conn)? != counts {
        return Err(EngineError::Invalid("converted database row counts differ"));
    }
    Ok(())
}

fn sync_file(path: &Path) -> Result<(), EngineError> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    file.sync_all()?;
    Ok(())
}

fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn convert_plain_to_encrypted(path: &Path, key: &[u8; 32]) -> Result<(), EngineError> {
    let temp = convert_temp_path(path);
    cleanup_convert_temp(&temp)?;
    let result = (|| -> Result<(), EngineError> {
        let conn = Connection::open(path).map_err(EngineError::Storage)?;
        conn.execute_batch("PRAGMA temp_store = MEMORY")
            .map_err(EngineError::Storage)?;
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(EngineError::Storage)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(EngineError::Storage)?;
        let counts = table_counts(&conn)?;
        let (busy, _, _): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(EngineError::Storage)?;
        if busy != 0 {
            return Err(EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "database checkpoint did not finish",
            )));
        }
        attach_encrypted(&conn, &temp, key)?;
        conn.execute_batch("SELECT sqlcipher_export('encrypted');")
            .map_err(EngineError::Storage)?;
        conn.pragma_update(Some("encrypted"), "user_version", version)
            .map_err(EngineError::Storage)?;
        conn.execute_batch("DETACH DATABASE encrypted;")
            .map_err(EngineError::Storage)?;
        drop(conn);

        verify_converted(&temp, key, version, &counts)?;
        restrict(&temp)?;
        sync_file(&temp)?;
        // Never leave an old plain WAL or shared-memory file next to the new
        // encrypted database: SQLite must not replay it over the new file.
        remove_if_exists(&with_suffix(path, "-wal"))?;
        remove_if_exists(&with_suffix(path, "-shm"))?;
        remove_if_exists(&with_suffix(path, "-journal"))?;
        std::fs::rename(&temp, path)?;
        sync_parent(path);
        Ok(())
    })();
    if result.is_err() {
        let _ = cleanup_convert_temp(&temp);
    }
    result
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
        let conn = open_connection(path, None)?;
        migrate(&conn)?;
        Ok(Store(Arc::new(StoreInner {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
            lock,
            cache: Arc::new(ReportCache::new()),
            abort_point: std::sync::atomic::AtomicU8::new(0),
            key: None,
        })))
    }

    pub(crate) fn open_encrypted(path: &Path, key: &[u8; 32]) -> Result<Store, EngineError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let lock = acquire_lock(path)?;
        let kind = database_kind(path)?;
        restrict(path)?;
        if matches!(kind, DatabaseKind::Plain) {
            convert_plain_to_encrypted(path, key)?;
        }
        let conn = open_connection(path, Some(key))?;
        migrate(&conn)?;
        Ok(Store(Arc::new(StoreInner {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
            lock,
            cache: Arc::new(ReportCache::new()),
            abort_point: std::sync::atomic::AtomicU8::new(0),
            key: Some(Zeroizing::new(*key)),
        })))
    }

    /// A second connection to the same store inside this process. The OS file
    /// lock is shared, so two threads can race for work on two connections.
    pub(crate) fn handle(&self) -> Result<Store, EngineError> {
        let key = self.0.key.as_deref();
        let conn = open_connection(&self.0.path, key)?;
        migrate(&conn)?;
        Ok(Store(Arc::new(StoreInner {
            conn: Mutex::new(conn),
            path: self.0.path.clone(),
            lock: Arc::clone(&self.0.lock),
            cache: Arc::clone(&self.0.cache),
            abort_point: std::sync::atomic::AtomicU8::new(0),
            key: key.map(|key| Zeroizing::new(*key)),
        })))
    }

    pub(crate) fn cache(&self) -> &ReportCache {
        &self.0.cache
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            let path = std::env::temp_dir().join(format!(
                "mailherd-store-unit-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            std::fs::create_dir_all(&path).expect("temp dir");
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn figures(processed: u64) -> Arc<RunFigures> {
        Arc::new(RunFigures {
            processed,
            excluded_after_cutoff: 0,
            threads: 0,
            unread: 0,
            read: 0,
            unknown_read: 0,
            senders: Default::default(),
            periods: Default::default(),
            top_senders: Vec::new(),
            estimated_bytes: 0,
            known: 0,
            missing: processed,
        })
    }

    #[test]
    fn a_deletion_drops_figures_and_refuses_those_computed_before_it() {
        let cache = ReportCache::new();
        let held = |run: &str| cache.get(run, 1, false, false).is_some();
        let keep = |run: &str| vec![run.to_string()];
        let before = cache.epoch();
        cache.insert(before, "A", "run-1", 1, figures(1), &keep("run-1"));
        cache.insert(before, "B", "run-2", 1, figures(1), &keep("run-2"));
        assert!(held("run-1") && held("run-2"));

        cache.invalidate_account("A");
        assert!(!held("run-1") && held("run-2"));
        cache.insert(before, "A", "run-1", 1, figures(1), &keep("run-1"));
        assert!(!held("run-1"), "a reader slower than the deletion");
    }

    #[test]
    fn figures_of_superseded_runs_are_not_kept() {
        let cache = ReportCache::new();
        let keep = |run: &str| vec![run.to_string()];
        cache.insert(0, "A", "run-1", 1, figures(1), &keep("run-1"));
        cache.insert(0, "A", "run-2", 1, figures(1), &keep("run-2"));
        assert!(cache.get("run-1", 1, false, false).is_none());
        assert!(cache.get("run-2", 1, false, false).is_some());
    }

    #[test]
    fn connections_use_memory_temp_store() {
        let dir = TempDir::new();
        let key = [0xAB; 32];
        let path = dir.0.join("encrypted.sqlite");
        let conn = open_connection(&path, Some(&key)).expect("encrypted conn");
        let temp_store: i64 = conn
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .expect("temp_store");
        assert_eq!(temp_store, 2, "temp_store must be MEMORY");
        drop(conn);
        let plain_path = dir.0.join("plain.sqlite");
        let plain = open_connection(&plain_path, None).expect("plain conn");
        let temp_store: i64 = plain
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .expect("temp_store");
        assert_eq!(temp_store, 2, "plain connections also avoid temp files");
    }
}
