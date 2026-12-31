// Account lifecycle, idempotent start, revocation, publication across a
// rebuild, deletion, schema refusal, denied reads, secret-free errors.
mod common;

use common::*;
use mailherd_engine::{Engine, EngineError, Fault, SyntheticProvider, Trigger};

#[test]
fn start_inventory_is_idempotent() {
    let db = TempDb::new();
    let engine = db.engine();
    engine
        .add_account("A", "Cuenta A", "synthetic", None)
        .expect("add");
    engine.authorize("A", None).expect("authorize");
    let first = engine.start_inventory("A", "req-1", CUTOFF).expect("start");
    assert!(first.created);
    let repeat = engine
        .start_inventory("A", "req-1", CUTOFF)
        .expect("repeat");
    assert_eq!(first.run_id, repeat.run_id);
    assert!(!repeat.created);
    // Different parameters while a run is active are a conflict.
    let err = engine.start_inventory("A", "req-2", CUTOFF).unwrap_err();
    assert_eq!(err, EngineError::Conflict);
    let err = engine
        .start_inventory("A", "req-1", CUTOFF + 1)
        .unwrap_err();
    assert_eq!(err, EngineError::Conflict);
}

#[test]
fn disconnect_rejects_stale_generation_and_authorize_renews() {
    let db = TempDb::new();
    let engine = db.engine();
    engine
        .add_account("A", "Cuenta A", "synthetic", None)
        .expect("add");
    let g1 = engine.authorize("A", None).expect("authorize 1");
    assert!(g1 >= 1);
    let err = engine.disconnect("A", g1 - 1).unwrap_err();
    assert_eq!(
        err,
        EngineError::Stale,
        "an old request cannot disconnect a later binding"
    );
    let g2 = engine.authorize("A", None).expect("authorize 2");
    assert!(g2 > g1, "fresh consent creates a new generation");
    let info = engine.disconnect("A", g2).expect("disconnect");
    assert_eq!(info.state, "disconnected");
    assert_eq!(info.generation, g2 + 1);
}

#[test]
fn authorize_cancels_old_runs() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    engine.disconnect("A", generation).expect("disconnect");
    engine.authorize("A", None).expect("re-authorize");
    // A new start works and gets a fresh run.
    let start = engine.start_inventory("A", "req-2", CUTOFF).expect("start");
    assert!(start.created);
}

#[test]
fn revocation_stops_the_run_and_marks_reauthorize() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A").with_fault(Trigger::ListCall(2), Fault::Revoked);
    let report = engine.step("A", &mut provider, T0).expect("page 1");
    assert_eq!(report.processed, 6);
    let report = engine.step("A", &mut provider, T0).expect("revoked");
    assert_eq!(report.processed, 6, "confirmed data is kept");
    assert_eq!(report.cause.as_deref(), Some("revoked"));
    // No further provider calls: the account is not authorized anymore.
    let calls = provider.list_call_count();
    engine.step("A", &mut provider, T0).expect("step");
    assert_eq!(provider.list_call_count(), calls);
    assert_eq!(engine.resume("A").unwrap_err(), EngineError::Denied);
    assert_eq!(
        engine.start_inventory("A", "req-2", CUTOFF).unwrap_err(),
        EngineError::Denied
    );
    // Re-authorization restarts cleanly and completes.
    engine.authorize("A", None).expect("authorize");
    engine.start_inventory("A", "req-2", CUTOFF).expect("start");
    let report = engine.step("A", &mut provider, T0).expect("step");
    assert_eq!(report.processed, 6);
    let report = engine.step("A", &mut provider, T0).expect("step");
    assert_eq!(report.processed, 12);
}

#[test]
fn pause_and_cancel() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    engine
        .step("A", &mut SyntheticProvider::csv("A"), T0)
        .expect("page 1");
    let report = engine.pause("A").expect("pause");
    assert_eq!(report.status, "paused");
    let mut provider = SyntheticProvider::csv("A");
    let report = engine
        .step("A", &mut provider, T0)
        .expect("step while paused");
    assert_eq!(report.processed, 6, "paused runs do not reserve");
    let report = engine.resume("A").expect("resume");
    assert_eq!(report.processed, 6);
    // Cancel the active run.
    let report = engine.cancel("A").expect("cancel");
    assert_eq!(report.status, "cancelled");
    let report = engine
        .step("A", &mut provider, T0)
        .expect("step after cancel");
    assert_eq!(report.processed, 6);
}

#[test]
fn published_stays_readable_during_rebuild_and_rows_are_removed_once_replaced() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let owner = engine.owner_access();
    let mut provider = SyntheticProvider::csv("A");
    engine.step("A", &mut provider, T0).expect("page 1");
    engine.step("A", &mut provider, T0).expect("page 2");
    let published = engine.published(&owner, "A").expect("published");
    assert!(published.is_some());
    // Start a rebuild that fails with cursor expiry: published survives.
    engine
        .start_inventory("A", "req-2", CUTOFF)
        .expect("rebuild start");
    let mut provider =
        SyntheticProvider::csv("A").with_fault(Trigger::ListCall(1), Fault::CursorExpired);
    let report = engine.step("A", &mut provider, T0).expect("expired step");
    assert_eq!(report.status, "waiting");
    assert_eq!(engine.published(&owner, "A").expect("published"), published);
    // Finish the rebuild: the new revision replaces the old one.
    engine
        .step("A", &mut provider, T0 + 2000)
        .expect("rebuild page 1");
    assert_eq!(engine.published(&owner, "A").expect("published"), published);
    let report = engine
        .step("A", &mut provider, T0 + 2000)
        .expect("finish rebuild");
    assert!(report.complete);
    assert_eq!(
        engine
            .published(&owner, "A")
            .expect("published")
            .unwrap()
            .processed,
        12
    );
    // Only one completed run remains for the account.
    let conn = rusqlite::Connection::open(&db.path).expect("raw conn");
    let complete_runs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE account = 'A' AND state = 'complete'",
            [],
            |r| r.get(0),
        )
        .expect("complete runs");
    assert_eq!(
        complete_runs, 1,
        "superseded run rows are removed once replaced"
    );
}

#[test]
fn delete_account_data_leaves_other_accounts_intact() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    setup_account(&engine, "B");
    engine
        .step("A", &mut SyntheticProvider::csv("A"), T0)
        .expect("A complete");
    engine
        .step("B", &mut SyntheticProvider::csv("B"), T0)
        .expect("B complete");
    engine.delete_account_data("A").expect("delete A");
    let owner = engine.owner_access();
    assert!(matches!(
        engine.report(&owner, "A"),
        Err(EngineError::Denied)
    ));
    assert_eq!(
        engine.published(&owner, "A").unwrap_err(),
        EngineError::Denied
    );
    let conn = rusqlite::Connection::open(&db.path).expect("raw conn");
    for table in ["runs", "messages", "receipts", "published"] {
        let accounts: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE run_id NOT IN (SELECT run_id FROM runs WHERE account = 'B')"),
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(accounts, 0, "{table} keeps nothing of A");
    }
    let b = engine.report(&owner, "B").expect("B intact");
    assert_eq!(b.processed, 2);
    assert_eq!(
        engine
            .published(&owner, "B")
            .expect("published")
            .unwrap()
            .processed,
        2
    );
}

#[test]
fn newer_schema_is_refused() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    drop(engine);
    let conn = rusqlite::Connection::open(&db.path).expect("raw conn");
    conn.pragma_update(None, "user_version", 99)
        .expect("bump schema");
    drop(conn);
    let err = Engine::open(&db.path).unwrap_err();
    assert!(matches!(err, EngineError::SchemaTooNew));
}

#[test]
fn denied_reads_do_not_reveal_existence() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let owner = engine.owner_access();
    let err = engine.report(&owner, "GHOST-ACCOUNT").unwrap_err();
    assert_eq!(err, EngineError::Denied);
    assert_eq!(err.to_string(), "access denied");
    assert!(
        !err.to_string().contains("GHOST"),
        "the error must not echo the account"
    );
    let err = engine.published(&owner, "GHOST-ACCOUNT").unwrap_err();
    assert_eq!(err, EngineError::Denied);
    let err = engine.status(&owner, "GHOST-ACCOUNT").unwrap_err();
    assert_eq!(err, EngineError::Denied);
}

#[test]
fn errors_and_debug_output_are_free_of_provider_text() {
    // SEC-02: the provider error type cannot carry text at all, so the
    // marker can never travel into diagnostics, Debug or Display output.
    let marker = "TEST-SECRET-ONLY store@example.org";
    let errors: Vec<String> = vec![
        format!("{:?}", mailherd_engine::ProviderError::Malformed),
        mailherd_engine::ProviderError::Malformed.to_string(),
        format!("{:?}", mailherd_engine::ProviderError::Interrupted),
        EngineError::Denied.to_string(),
        format!("{:?}", EngineError::Denied),
        EngineError::Stale.to_string(),
        EngineError::Conflict.to_string(),
        EngineError::Cycle.to_string(),
        EngineError::SchemaTooNew.to_string(),
    ]
    .into_iter()
    .collect();
    for text in &errors {
        assert!(!text.contains(marker), "leak: {text}");
        assert!(!text.contains("store@example.org"), "leak: {text}");
    }
    // The engine's public cause for a malformed response is categorical.
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider =
        SyntheticProvider::csv("A").with_fault(Trigger::ListCall(1), Fault::Malformed);
    let report = engine.step("A", &mut provider, T0).expect("step");
    assert_eq!(report.cause.as_deref(), Some("malformed"));
}

#[test]
fn four_fictitious_accounts_advance_independently() {
    let db = TempDb::new();
    let engine = db.engine();
    for id in ["A", "B", "C", "D"] {
        setup_account(&engine, id);
    }
    // A waits on quota; the others must keep advancing (one waiting, three moving).
    let mut provider_a = SyntheticProvider::csv("A")
        .with_fault(Trigger::ListCall(1), Fault::Quota { retry_after: None });
    let report = engine.step("A", &mut provider_a, T0).expect("A waits");
    assert_eq!(report.status, "waiting");
    let mut provider_b = SyntheticProvider::csv("B");
    let mut provider_c = SyntheticProvider::csv("C");
    let mut provider_d = SyntheticProvider::csv("D");
    let b = engine.step("B", &mut provider_b, T0).expect("B");
    assert_eq!(b.processed, 2);
    let c = engine.step("C", &mut provider_c, T0).expect("C page 1");
    assert_eq!(c.processed, 6);
    let d = engine.step("D", &mut provider_d, T0).expect("D");
    assert_eq!(d.processed, 2);
    // C mirrors A's rows with the same remote ids: isolation keeps them apart.
    let c2 = engine.step("C", &mut provider_c, T0).expect("C complete");
    assert_eq!(c2.processed, 12);
    let a = engine
        .report(&engine.owner_access(), "A")
        .expect("A untouched");
    assert_eq!(a.processed, 0);
    let a = engine
        .step("A", &mut provider_a, T0 + 2000)
        .expect("A after wait");
    assert_eq!(a.processed, 6);
    let a = engine
        .step("A", &mut provider_a, T0 + 2000)
        .expect("A complete");
    assert_eq!(a.processed, 12);
}

#[test]
fn accounts_are_listed_in_stable_order() {
    let db = TempDb::new();
    let engine = db.engine();
    let owner = engine.owner_access();
    assert_eq!(engine.accounts(&owner).expect("empty"), vec![]);
    let b = engine
        .add_account("B", "Trabajo", "synthetic", None)
        .expect("add");
    let a = engine
        .add_account("A", "Personal", "synthetic", None)
        .expect("add");
    assert_eq!(engine.accounts(&owner).expect("two"), vec![a, b]);
}

#[test]
fn request_repeated_after_a_newer_inventory_starts_nothing() {
    let db = TempDb::new();
    let engine = db.engine();
    let owner = engine.owner_access();
    setup_account(&engine, "B");
    engine
        .step("B", &mut SyntheticProvider::csv("B"), T0)
        .expect("first run");
    let first = engine
        .start_inventory("B", "req-B", CUTOFF)
        .expect("repeat");
    engine
        .start_inventory("B", "req-2", CUTOFF + 1)
        .expect("second run");
    engine
        .step("B", &mut SyntheticProvider::csv("B"), T0)
        .expect("complete");
    let published = engine.published(&owner, "B").expect("published");
    let late = engine
        .start_inventory("B", "req-B", CUTOFF)
        .expect("late repeat");
    assert_eq!((late.run_id, late.created), (first.run_id, false));
    let report = engine
        .step("B", &mut SyntheticProvider::csv("B"), T0)
        .expect("no work");
    assert_eq!(report.cutoff, CUTOFF + 1);
    assert_eq!(engine.published(&owner, "B").expect("published"), published);
}

#[cfg(unix)]
#[test]
fn store_files_are_readable_only_by_their_owner() {
    use std::os::unix::fs::PermissionsExt;
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    for suffix in ["", "-wal"] {
        let file = format!("{}{suffix}", db.path.display());
        let mode = std::fs::metadata(&file).expect("file").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{suffix}");
    }
}

#[test]
fn ensure_started_finishes_an_interrupted_setup() {
    let ensure = |engine: &Engine| engine.ensure_started("A", "Personal", "synthetic", "s", CUTOFF);
    for done in 0..=3 {
        let db = TempDb::new();
        let engine = db.engine();
        if done > 0 {
            engine
                .add_account("A", "Personal", "synthetic", None)
                .expect("add");
        }
        if done > 1 {
            engine.authorize("A", None).expect("authorize");
        }
        if done > 2 {
            engine.start_inventory("A", "s", CUTOFF).expect("start");
        }
        ensure(&engine).expect("ensure");
        ensure(&engine).expect("repeat");
        let report = engine
            .step("A", &mut SyntheticProvider::csv("A"), T0)
            .expect("step");
        assert_eq!(report.processed, 6, "interrupted after {done} steps");
    }
}

#[test]
fn ensure_started_respects_a_disconnected_account() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    let before = engine.disconnect("A", generation).expect("disconnect");
    engine
        .ensure_started("A", "Personal", "synthetic", "s", CUTOFF)
        .expect("ensure");
    assert_eq!(
        engine.accounts(&engine.owner_access()).expect("accounts"),
        vec![before]
    );
}
