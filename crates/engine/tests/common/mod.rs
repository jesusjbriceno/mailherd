// Shared helpers for engine integration tests.
#![allow(dead_code)]

use mailherd_engine::{CommitBatch, Engine, MailProvider, Metadata, SyntheticProvider};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// 2026-03-01T00:00:00Z in UTC milliseconds (fixed cutoff of MH-P02).
pub const CUTOFF: i64 = 1_772_323_200_000;

static SEQ: AtomicU32 = AtomicU32::new(0);

pub struct TempDb {
    pub dir: PathBuf,
    pub path: PathBuf,
}

impl TempDb {
    pub fn new() -> TempDb {
        let dir = std::env::temp_dir().join(format!(
            "mailherd-engine-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("engine.sqlite");
        TempDb { dir, path }
    }

    pub fn engine(&self) -> Engine {
        Engine::open(&self.path).expect("open engine")
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Default for TempDb {
    fn default() -> Self {
        Self::new()
    }
}

/// Deterministic test clock base.
pub const T0: i64 = 1_000_000;

/// Registers and authorizes an account, starts a run and returns the access generation.
pub fn setup_account(engine: &Engine, id: &str) -> u64 {
    engine
        .add_account(id, &format!("Cuenta {id}"), "synthetic", None)
        .expect("add account");
    let generation = engine.authorize(id, None).expect("authorize");
    engine
        .start_inventory(id, &format!("req-{id}"), CUTOFF)
        .expect("start");
    generation
}

/// Reads the fixture metadata rows for one account (A or B).
pub fn fixture_rows(account: &str) -> Vec<Metadata> {
    let mut provider = SyntheticProvider::csv(account);
    let mut out = Vec::new();
    let mut cursor = None;
    loop {
        let page = provider.list_page(cursor.as_deref(), 6).expect("list");
        for id in &page.ids {
            out.push(provider.get_metadata(id).expect("meta"));
        }
        match page.next {
            Some(n) => cursor = Some(n),
            None => break,
        }
    }
    out
}

/// Fetches one page of metadata from the synthetic provider for a cursor.
pub fn fetch_page(provider: &mut SyntheticProvider, cursor: Option<&str>) -> Vec<Metadata> {
    let page = provider.list_page(cursor, 6).expect("list page");
    page.ids
        .iter()
        .map(|id| provider.get_metadata(id).expect("metadata"))
        .collect()
}

/// Builds a commit batch for the current reservation using fetched metadata.
pub fn batch_for(
    res: &mailherd_engine::Reservation,
    input_cursor: Option<String>,
    next_cursor: Option<String>,
    messages: Vec<Metadata>,
) -> CommitBatch {
    CommitBatch {
        account: res.account.clone(),
        run_id: res.run_id.clone(),
        generation: res.generation,
        reservation: res.reservation,
        version: res.version,
        input_cursor,
        next_cursor,
        messages,
    }
}

/// Builds the crash helper, so a stale binary is never used, and returns its path.
pub fn crash_helper() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest.join("../../target"));
    let status = Command::new(env!("CARGO"))
        .args(["build", "--example", "crash_engine", "-q"])
        .current_dir(manifest)
        .status()
        .expect("build crash helper");
    assert!(status.success(), "crash helper failed to build");
    target.join(format!(
        "debug/examples/crash_engine{}",
        std::env::consts::EXE_SUFFIX
    ))
}
