// Encrypted stores at rest (T6, S14 a-c): SQLCipher, key kept by handles,
// plain conversion, interruption states, no plaintext in any data file.
mod common;

use common::*;
use mailherd_engine::{Engine, EngineError, Metadata, SyntheticProvider};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

const SENDER: &str = "known-sender@example.com";
const MESSAGE_MARK: &str = "known-message-";

fn rows(prefix: &str, count: usize) -> Vec<Metadata> {
    (0..count)
        .map(|i| Metadata {
            id: format!("{prefix}{i:02}"),
            thread: Some(format!("thread-{i}")),
            sender: Some(SENDER.to_string()),
            received: Some(CUTOFF - 1_000_000 - i as i64),
            unread: Some(i % 2 == 0),
            estimated_bytes: Some(1024),
        })
        .collect()
}

fn keyed_connection(path: &Path, key: &[u8; 32]) -> rusqlite::Connection {
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let conn = rusqlite::Connection::open(path).expect("raw open");
    conn.execute_batch(&format!("PRAGMA key = \"x'{hex}'\";"))
        .expect("raw key");
    conn
}

fn hex_of(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

fn start_with_rows(engine: &Engine, id: &str, rows: Vec<Metadata>) -> u64 {
    engine
        .add_account(id, id, "gmail", None)
        .expect("add account");
    engine.authorize(id, None).expect("authorize");
    engine
        .start_inventory(id, &format!("req-{id}"), CUTOFF)
        .expect("start");
    let mut provider = SyntheticProvider::from_rows(rows, 6);
    let report = engine.step(id, &mut provider, T0).expect("first page");
    report.processed
}

fn collect_hits(dir: &Path, needles: &[&str], hits: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("read dir {}: {error}", dir.display()),
    };
    for entry in entries {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            collect_hits(&path, needles, hits);
            continue;
        }
        // Windows forbids reading the file that holds the store lock.
        if path
            .extension()
            .is_some_and(|extension| extension == "lock")
        {
            assert_eq!(entry.metadata().expect("lock metadata").len(), 0);
            continue;
        }
        let bytes = fs::read(&path).expect("read file");
        for needle in needles {
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                hits.push(format!("{} contains {needle}", path.display()));
            }
        }
    }
}

fn assert_no_plaintext(dir: &Path, needles: &[&str]) {
    let mut hits = Vec::new();
    collect_hits(dir, needles, &mut hits);
    assert!(hits.is_empty(), "plaintext leaked: {hits:?}");
}

fn file_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect()
}

fn is_plain_sqlite(bytes: &[u8]) -> bool {
    bytes.starts_with(b"SQLite format 3\0")
}

#[test]
fn engine_open_stays_plain_and_readable_without_key() {
    let db = TempDb::new();
    let engine = db.engine();
    let processed = start_with_rows(&engine, "gmail:plain@example.com", rows(MESSAGE_MARK, 2));
    assert_eq!(processed, 2);
    drop(engine);
    let bytes = fs::read(&db.path).expect("plain db bytes");
    assert!(
        is_plain_sqlite(&bytes),
        "Engine::open writes a plain database"
    );
    let conn = rusqlite::Connection::open(&db.path).expect("plain raw connection");
    let sender: String = conn
        .query_row("SELECT sender FROM messages LIMIT 1", [], |r| r.get(0))
        .expect("plain row readable without key");
    assert_eq!(sender, SENDER);
    let reopened = Engine::open(&db.path).expect("reopen plain");
    let report = reopened
        .report(&reopened.owner_access(), "gmail:plain@example.com")
        .expect("plain report");
    assert_eq!(report.processed, 2);
}

#[test]
fn open_encrypted_keeps_key_for_handles_and_hides_data_in_every_file() {
    let db = TempDb::new();
    let key = [0xAB; 32];
    let address = "gmail:owner@example.com";
    let needles = [SENDER, "owner@example.com", MESSAGE_MARK];
    let engine = Engine::open_encrypted(&db.path, &key).expect("open encrypted");
    assert_eq!(start_with_rows(&engine, address, rows(MESSAGE_MARK, 2)), 2);
    assert!(!format!("{engine:?}").contains(&hex_of(&key)));
    assert_no_plaintext(&db.dir, &needles);
    let db_bytes = fs::read(&db.path).expect("db bytes");
    assert!(!is_plain_sqlite(&db_bytes), "file is encrypted");
    let handle = engine.handle().expect("second handle keeps key");
    let report = handle
        .report(&handle.owner_access(), address)
        .expect("handle report");
    assert_eq!(report.processed, 2);
    drop(handle);
    drop(engine);
    assert_no_plaintext(&db.dir, &needles);
    let reopened = Engine::open_encrypted(&db.path, &key).expect("reopen encrypted");
    let report = reopened
        .report(&reopened.owner_access(), address)
        .expect("report after reopen");
    assert_eq!(report.processed, 2);
}

#[test]
fn wrong_key_is_a_distinct_error_without_key_text_and_changes_nothing() {
    let db = TempDb::new();
    let key = [0x11; 32];
    let wrong = [0x22; 32];
    let engine = Engine::open_encrypted(&db.path, &key).expect("open encrypted");
    let address = "gmail:owner@example.com";
    assert_eq!(start_with_rows(&engine, address, rows(MESSAGE_MARK, 1)), 1);
    drop(engine);
    let before: Vec<(PathBuf, Vec<u8>)> = fs::read_dir(&db.dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .filter(|(path, _)| path.extension().is_none_or(|e| e != "lock"))
        .collect();
    let error = Engine::open_encrypted(&db.path, &wrong).unwrap_err();
    assert_eq!(error, EngineError::WrongKey);
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains(&hex_of(&wrong)));
    assert!(!rendered.contains(&hex_of(&key)));
    for (path, bytes) in before {
        assert_eq!(
            fs::read(&path).expect("still there"),
            bytes,
            "{} unchanged",
            path.display()
        );
    }
}

#[test]
fn two_handles_race_for_encrypted_work() {
    let db = TempDb::new();
    let key = [0x33; 32];
    let engine = Engine::open_encrypted(&db.path, &key).expect("open encrypted");
    setup_account(&engine, "A");
    let second = engine.handle().expect("second handle");
    let barrier = Arc::new(Barrier::new(2));
    let other = Arc::clone(&barrier);
    let handle = std::thread::spawn(move || {
        other.wait();
        second.reserve("A", T0)
    });
    barrier.wait();
    let first = engine.reserve("A", T0).expect("first reserve");
    let second = handle.join().expect("join").expect("second reserve");
    assert_eq!([first, second].into_iter().flatten().count(), 1);
}

#[test]
fn concurrent_reader_sees_encrypted_writer_progress() {
    let db = TempDb::new();
    let key = [0x44; 32];
    let engine = Engine::open_encrypted(&db.path, &key).expect("open encrypted");
    setup_account(&engine, "A");
    let reader = engine.handle().expect("reader handle");
    let owner = reader.owner_access();
    let writer = std::thread::spawn(move || {
        let mut provider = SyntheticProvider::csv("A");
        let mut now = T0;
        loop {
            let report = engine.step("A", &mut provider, now).expect("writer step");
            if report.complete {
                break report;
            }
            now += 1;
        }
    });
    let mut reads = 0;
    loop {
        let report = reader.report(&owner, "A").expect("reader report");
        reads += 1;
        assert!(report.processed <= 12);
        if writer.is_finished() {
            break;
        }
        assert!(reads < 100_000, "reader ran away");
    }
    let report = writer.join().expect("writer finished");
    assert_eq!(report.processed, 12);
    assert!(reads > 0);
}

#[test]
fn delete_account_data_on_encrypted_store_removes_only_that_account() {
    let db = TempDb::new();
    let key = [0x55; 32];
    let engine = Engine::open_encrypted(&db.path, &key).expect("open encrypted");
    let one = "gmail:one@example.com";
    let two = "gmail:two@example.com";
    assert_eq!(
        start_with_rows(&engine, one, rows("deleted-message-", 2)),
        2
    );
    assert_eq!(start_with_rows(&engine, two, rows("kept-message-", 2)), 2);
    engine.delete_account_data(one).expect("delete account");
    let owner = engine.owner_access();
    assert_eq!(engine.report(&owner, one).unwrap_err(), EngineError::Denied);
    assert_eq!(engine.report(&owner, two).expect("two").processed, 2);
    assert_no_plaintext(&db.dir, &[SENDER, "one@example.com", "deleted-message-"]);
    drop(engine);
    assert_no_plaintext(&db.dir, &[SENDER, "one@example.com", "deleted-message-"]);
    let reopened = Engine::open_encrypted(&db.path, &key).expect("reopen");
    let owner = reopened.owner_access();
    assert_eq!(
        reopened.report(&owner, one).unwrap_err(),
        EngineError::Denied
    );
    assert_eq!(reopened.report(&owner, two).expect("two").processed, 2);
}

#[test]
fn plain_database_is_converted_keeping_rows_user_version_and_pending_runs() {
    let db = TempDb::new();
    let key = [0x66; 32];
    let shape = [
        ("gmail:one@example.com", 12usize),
        ("gmail:two@example.com", 2),
        ("gmail:three@example.com", 12),
        ("gmail:four@example.com", 2),
    ];
    {
        let engine = db.engine();
        for (id, count) in shape {
            let prefix = "converted-message-";
            let processed = start_with_rows(&engine, id, rows(prefix, count));
            assert_eq!(processed, count.min(6) as u64);
        }
    }
    let plain = rusqlite::Connection::open(&db.path).expect("plain raw");
    let plain_version: i64 = plain
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("plain version");
    assert_eq!(plain_version, 1);
    drop(plain);

    let engine = Engine::open_encrypted(&db.path, &key).expect("convert to encrypted");
    let owner = engine.owner_access();
    for (id, expected) in [
        ("gmail:one@example.com", 6u64),
        ("gmail:two@example.com", 2),
        ("gmail:three@example.com", 6),
        ("gmail:four@example.com", 2),
    ] {
        let report = engine.report(&owner, id).expect("converted report");
        assert_eq!(report.processed, expected, "{id} rows kept");
        assert_eq!(report.complete, expected == 2, "{id} completion kept");
    }
    let encrypted = keyed_connection(&db.path, &key);
    let version: i64 = encrypted
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("encrypted version");
    assert_eq!(version, plain_version, "user_version copied");
    drop(encrypted);
    let needles = [SENDER, "one@example.com", "converted-message-"];
    assert_no_plaintext(&db.dir, &needles);
    assert!(!is_plain_sqlite(&fs::read(&db.path).unwrap()));
    assert!(
        file_names(&db.dir)
            .iter()
            .all(|name| !name.contains(".encrypt-tmp"))
    );
    drop(engine);
    assert_no_plaintext(&db.dir, &needles);

    let reopened = Engine::open_encrypted(&db.path, &key).expect("reopen converted");
    let owner = reopened.owner_access();
    for (id, count) in shape {
        let report = reopened.report(&owner, id).expect("report before finish");
        assert_eq!(report.processed, count.min(6) as u64);
        let mut provider = SyntheticProvider::from_rows(rows("converted-message-", count), 6);
        let finished = reopened.step(id, &mut provider, T0).expect("finish run");
        assert_eq!(finished.processed, count as u64);
        assert!(finished.complete, "{id} finishes after conversion");
    }
}

#[test]
fn conversion_cleans_leftover_temporary_files_and_resumes() {
    let db = TempDb::new();
    let key = [0x77; 32];
    let address = "gmail:resume@example.com";
    let needles = [SENDER, "resume@example.com", "resume-message-"];
    {
        let engine = db.engine();
        assert_eq!(
            start_with_rows(&engine, address, rows("resume-message-", 12)),
            6
        );
    }
    let temp = PathBuf::from(format!("{}.encrypt-tmp", db.path.display()));
    let temp_journal = PathBuf::from(format!("{}.encrypt-tmp-journal", db.path.display()));
    fs::write(
        &temp,
        b"partial encrypted file left by an interrupted conversion",
    )
    .unwrap();
    fs::write(&temp_journal, b"partial journal").unwrap();
    let engine = Engine::open_encrypted(&db.path, &key).expect("resume conversion");
    assert_eq!(
        engine
            .report(&engine.owner_access(), address)
            .expect("report")
            .processed,
        6
    );
    assert!(!temp.exists());
    assert!(!temp_journal.exists());
    assert!(!is_plain_sqlite(&fs::read(&db.path).unwrap()));
    assert_no_plaintext(&db.dir, &needles);
    drop(engine);
    assert_no_plaintext(&db.dir, &needles);
    let reopened = Engine::open_encrypted(&db.path, &key).expect("reopen");
    assert_eq!(
        reopened
            .report(&reopened.owner_access(), address)
            .expect("report again")
            .processed,
        6
    );
}

#[test]
fn conversion_checkpoints_and_removes_old_plain_wal_and_shm() {
    let source = TempDb::new();
    let address = "gmail:wal@example.com";
    let needles = [SENDER, "wal@example.com", "wal-message-"];
    let source_engine = source.engine();
    assert_eq!(
        start_with_rows(&source_engine, address, rows("wal-message-", 12)),
        6
    );
    let wal_path = PathBuf::from(format!("{}-wal", source.path.display()));
    let shm_path = PathBuf::from(format!("{}-shm", source.path.display()));
    assert!(wal_path.exists(), "plain engine writes a WAL while open");
    let wal_bytes = fs::read(&wal_path).expect("plain wal");
    assert!(
        wal_bytes
            .windows(SENDER.len())
            .any(|w| w == SENDER.as_bytes()),
        "the plain WAL carries uncheckpointed plaintext rows"
    );

    let dest = TempDb::new();
    fs::copy(&source.path, &dest.path).expect("copy db");
    fs::copy(&wal_path, format!("{}-wal", dest.path.display())).expect("copy wal");
    if shm_path.exists() {
        fs::copy(&shm_path, format!("{}-shm", dest.path.display())).expect("copy shm");
    }
    drop(source_engine);

    let key = [0x88; 32];
    let engine = Engine::open_encrypted(&dest.path, &key).expect("convert with WAL");
    assert_eq!(
        engine
            .report(&engine.owner_access(), address)
            .expect("report")
            .processed,
        6,
        "pending WAL rows are exported"
    );
    assert_no_plaintext(&dest.dir, &needles);
    assert!(!is_plain_sqlite(&fs::read(&dest.path).unwrap()));
    for suffix in ["-wal", "-shm"] {
        let path = PathBuf::from(format!("{}{}", dest.path.display(), suffix));
        if let Ok(bytes) = fs::read(&path) {
            assert!(
                !bytes.windows(SENDER.len()).any(|w| w == SENDER.as_bytes()),
                "{suffix} next to the encrypted file must not carry plaintext"
            );
        }
    }
    drop(engine);
    assert_no_plaintext(&dest.dir, &needles);
}
