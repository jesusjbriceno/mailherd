// Tests for inventory summary, cached figures, step status, and cache safety (MH-P22, T2).
mod common;

use common::*;
use mailherd_engine::{
    CommitBatch, Engine, EngineConfig, EngineError, Fault, Metadata, ReportSummary, SenderCount,
    StepStatus, SyntheticProvider, Trigger,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::thread;

fn meta(id: &str, sender: Option<&str>, received: Option<i64>) -> Metadata {
    Metadata {
        id: id.into(),
        thread: Some(format!("t-{id}")),
        sender: sender.map(str::to_string),
        received,
        unread: Some(true),
        estimated_bytes: Some(100),
    }
}

fn commit(engine: &Engine, account: &str, messages: Vec<Metadata>, next: Option<&str>) {
    let work = engine
        .reserve(account, T0)
        .expect("reserve")
        .expect("work available");
    engine
        .commit_batch(
            CommitBatch {
                account: work.account,
                run_id: work.run_id,
                generation: work.generation,
                reservation: work.reservation,
                version: work.version,
                input_cursor: work.cursor,
                next_cursor: next.map(str::to_string),
                messages,
            },
            T0,
        )
        .expect("commit");
}

#[test]
fn report_summary_keeps_top_five_and_separates_null_from_literal_unknown() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "S");
    let owner = engine.owner_access();

    let mut rows = Vec::new();
    // 4 real "unknown" messages, 3 null-sender messages, and 5 other senders
    for i in 0..4 {
        rows.push(meta(
            &format!("lit-{i}"),
            Some("unknown"),
            Some(CUTOFF - 10),
        ));
    }
    for i in 0..3 {
        rows.push(meta(&format!("nul-{i}"), None, None));
    }
    for i in 0..6 {
        rows.push(meta(
            &format!("a-{i}"),
            Some("alpha@example.test"),
            Some(CUTOFF - 20),
        ));
    }
    for i in 0..5 {
        rows.push(meta(
            &format!("b-{i}"),
            Some("beta@example.test"),
            Some(CUTOFF - 20),
        ));
    }
    // Tie at 3 between gamma and null: named sender must precede null
    for i in 0..3 {
        rows.push(meta(
            &format!("g-{i}"),
            Some("gamma@example.test"),
            Some(CUTOFF - 20),
        ));
    }
    rows.push(meta("z-1", Some("zeta@example.test"), Some(CUTOFF - 20)));
    rows.push(meta(
        "after-1",
        Some("after@example.test"),
        Some(CUTOFF + 10),
    ));

    commit(&engine, "S", rows, None);

    let summary: ReportSummary = engine.report_summary(&owner, "S").expect("summary");
    assert_eq!(summary.account, "S");
    assert_eq!(summary.status, "complete");
    assert!(summary.complete);
    assert_eq!(summary.processed, 22);
    assert_eq!(summary.excluded_after_cutoff, 1);
    assert_eq!(
        summary.top_senders,
        vec![
            SenderCount {
                sender: Some("alpha@example.test".into()),
                count: 6
            },
            SenderCount {
                sender: Some("beta@example.test".into()),
                count: 5
            },
            SenderCount {
                sender: Some("unknown".into()),
                count: 4
            },
            SenderCount {
                sender: Some("gamma@example.test".into()),
                count: 3
            },
            SenderCount {
                sender: None,
                count: 3
            },
        ]
    );

    // Legacy Report keeps collapsing null and literal "unknown" into "unknown" (7).
    let report = engine.report(&owner, "S").expect("report");
    assert_eq!(report.senders.get("unknown"), Some(&7));
    assert_eq!(report.periods.get("unknown"), Some(&3));
    assert_eq!(report.processed, 22);

    // Serialized JSON has camelCase names and no senders/periods maps.
    let json = serde_json::to_value(&summary).expect("json");
    assert!(json.get("topSenders").is_some());
    assert!(json.get("senders").is_none());
    assert!(json.get("periods").is_none());
    assert!(json["topSenders"][4]["sender"].is_null());
    assert_eq!(json["topSenders"][2]["sender"], "unknown");
}

#[test]
fn running_summary_reuses_cache_within_threshold_while_report_stays_exact() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "R");
    let owner = engine.owner_access();

    // Seed 5,000 messages so max_age = 5000 / 5000 = 1 version.
    let seed: Vec<Metadata> = (0..5_000)
        .map(|i| meta(&format!("m-{i}"), Some("s@example.test"), Some(CUTOFF - 10)))
        .collect();
    commit(&engine, "R", seed, Some("c1"));

    // Populate cache at version 1 (5,000 processed).
    let first = engine.report_summary(&owner, "R").expect("summary 1");
    assert_eq!(first.processed, 5_000);
    assert_eq!(first.status, "partial");

    // Advance one version (5,050 messages): running summary may reuse version 1.
    let page: Vec<Metadata> = (5_000..5_050)
        .map(|i| meta(&format!("m-{i}"), Some("s@example.test"), Some(CUTOFF - 10)))
        .collect();
    commit(&engine, "R", page, Some("c2"));

    let reused = engine.report_summary(&owner, "R").expect("summary 2");
    assert_eq!(reused.processed, 5_000);
    assert_eq!(reused.status, "partial");

    // Exact report() must ALWAYS return 5,050.
    let exact = engine.report(&owner, "R").expect("report");
    assert_eq!(exact.processed, 5_050);

    // Paused state must ALWAYS be exact even when within threshold.
    engine.pause("R").expect("pause");
    let paused = engine.report_summary(&owner, "R").expect("paused summary");
    assert_eq!(paused.status, "paused");
    assert_eq!(paused.processed, 5_050);
}

#[test]
fn small_running_mailbox_is_always_exact() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "SM");
    let owner = engine.owner_access();

    commit(
        &engine,
        "SM",
        vec![meta("m1", Some("a@example.test"), Some(CUTOFF - 10))],
        Some("c1"),
    );
    assert_eq!(engine.report_summary(&owner, "SM").unwrap().processed, 1);

    commit(
        &engine,
        "SM",
        vec![meta("m2", Some("a@example.test"), Some(CUTOFF - 10))],
        Some("c2"),
    );
    // processed = 1 < 5000 -> max_age = 0 -> must recompute immediately.
    assert_eq!(engine.report_summary(&owner, "SM").unwrap().processed, 2);
}

#[test]
fn step_status_with_clock_matches_step_with_clock_behavior() {
    let db = TempDb::new();
    let config = EngineConfig {
        page_size: 6,
        max_retries: 1,
        retry_waits_ms: vec![1_000],
        reservation_ttl_ms: 10_000,
    };
    let engine = Engine::open_with_config(&db.path, config).expect("open");
    setup_account(&engine, "A");
    setup_account(&engine, "B");

    let mut provider_a = SyntheticProvider::csv("A");
    let mut provider_b = SyntheticProvider::csv("B");

    let status_a: StepStatus = engine
        .step_status_with_clock("A", &mut provider_a, || T0)
        .expect("step_status");
    let report_b = engine
        .step_with_clock("B", &mut provider_b, || T0)
        .expect("step");

    assert_eq!(status_a.status, "partial");
    assert_eq!(status_a.retry_at, None);
    assert_eq!(status_a.cause, None);
    assert_eq!(report_b.status, "complete");

    // Second step finishes A.
    let status_a2 = engine
        .step_status_with_clock("A", &mut provider_a, || T0)
        .expect("step_status 2");
    assert_eq!(status_a2.status, "complete");

    // Retry / waiting behavior on error matches step_with_clock.
    setup_account(&engine, "ERR");
    let mut failing = SyntheticProvider::from_rows(vec![], 6).with_fault(
        Trigger::ListCall(1),
        Fault::Quota {
            retry_after: Some(5_000),
        },
    );
    let st = engine
        .step_status_with_clock("ERR", &mut failing, || T0)
        .expect("waiting status");
    assert_eq!(st.status, "waiting");
    assert_eq!(st.cause.as_deref(), Some("quota"));
    assert_eq!(st.retry_at, Some(T0 + 5_000));

    // Unknown account returns Denied.
    let mut empty = SyntheticProvider::from_rows(vec![], 6);
    assert_eq!(
        engine.step_status_with_clock("MISSING", &mut empty, || T0),
        Err(EngineError::Denied)
    );
}

#[test]
fn cursor_expired_invalidates_cached_figures() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "C");
    let owner = engine.owner_access();

    commit(
        &engine,
        "C",
        vec![meta("m1", Some("old@example.test"), Some(CUTOFF - 10))],
        Some("c1"),
    );
    assert_eq!(engine.report_summary(&owner, "C").unwrap().processed, 1);

    let mut provider = SyntheticProvider::from_rows(vec![], 6)
        .with_fault(Trigger::ListCall(1), Fault::CursorExpired);
    let after = engine
        .step_status_with_clock("C", &mut provider, || T0)
        .expect("cursor expired");
    assert_eq!(after.cause.as_deref(), Some("cursor-expired"));

    let summary = engine.report_summary(&owner, "C").expect("summary after");
    assert_eq!(summary.processed, 0);
    assert!(summary.top_senders.is_empty());
}

#[test]
fn delete_account_data_drops_cache_even_with_concurrent_readers() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "DEL");
    setup_account(&engine, "KEEP");

    commit(
        &engine,
        "DEL",
        vec![meta("d1", Some("secret@example.test"), Some(CUTOFF - 10))],
        None,
    );
    commit(
        &engine,
        "KEEP",
        vec![meta("k1", Some("keep@example.test"), Some(CUTOFF - 10))],
        None,
    );

    let owner = engine.owner_access();
    assert_eq!(engine.report_summary(&owner, "DEL").unwrap().processed, 1);
    assert_eq!(engine.report_summary(&owner, "KEEP").unwrap().processed, 1);

    let handle_r = engine.handle().expect("handle r");
    let handle_d = engine.handle().expect("handle d");
    let barrier = Arc::new(Barrier::new(2));
    let b1 = barrier.clone();
    let reader = thread::spawn(move || {
        let owner = handle_r.owner_access();
        b1.wait();
        for _ in 0..50 {
            let _ = handle_r.report_summary(&owner, "DEL");
            let _ = handle_r.account_detail(&owner, "DEL");
        }
    });
    barrier.wait();
    handle_d.delete_account_data("DEL").expect("delete");
    reader.join().expect("reader join");

    // Deleted account stays denied on both handles.
    assert_eq!(
        engine.report_summary(&owner, "DEL"),
        Err(EngineError::Denied)
    );
    assert_eq!(
        engine.account_detail(&owner, "DEL"),
        Err(EngineError::Denied)
    );

    // Re-adding the same account id starts from zero, never old figures.
    setup_account(&engine, "DEL");
    assert_eq!(engine.report_summary(&owner, "DEL").unwrap().processed, 0);
    assert_eq!(engine.report_summary(&owner, "KEEP").unwrap().processed, 1);
}

#[test]
fn cache_is_shared_across_handles() {
    let db = TempDb::new();
    let e1 = db.engine();
    let e2 = e1.handle().expect("handle");
    setup_account(&e1, "H");
    commit(
        &e1,
        "H",
        vec![meta("m1", Some("a@example.test"), Some(CUTOFF - 10))],
        Some("c1"),
    );

    let o1 = e1.owner_access();
    let o2 = e2.owner_access();
    // Seed via e1, verify e2 sees consistent state and delete via e2 drops e1's cache.
    assert_eq!(e1.report_summary(&o1, "H").unwrap().processed, 1);
    assert_eq!(e2.report_summary(&o2, "H").unwrap().processed, 1);
    e2.delete_account_data("H").expect("delete via e2");
    assert_eq!(e1.report_summary(&o1, "H"), Err(EngineError::Denied));
}

#[test]
fn account_detail_uses_published_when_disconnected() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = {
        engine
            .add_account("D", "Disconnected", "synthetic", None)
            .expect("add");
        engine.authorize("D", None).expect("auth")
    };
    engine.start_inventory("D", "r1", CUTOFF).expect("start 1");
    commit(
        &engine,
        "D",
        vec![meta("m1", Some("pub@example.test"), Some(CUTOFF - 10))],
        None,
    );
    engine.start_inventory("D", "r2", CUTOFF).expect("start 2");
    engine.disconnect("D", generation).expect("disconnect");

    let owner = engine.owner_access();
    let detail = engine.account_detail(&owner, "D").expect("detail");
    assert!(detail.from_published);
    assert!(detail.complete);
    assert_eq!(detail.processed, 1);
    assert_eq!(
        detail.senders,
        BTreeMap::from([(Some("pub@example.test".to_string()), 1)])
    );
}

#[test]
fn account_detail_never_mixes_two_moments() {
    let db = TempDb::new();
    let engine = db.engine();
    let other = engine.handle().expect("handle");
    let owner = engine.owner_access();
    for n in 0..150 {
        let id = format!("M{n}");
        engine
            .add_account(&id, "M", "synthetic", None)
            .expect("add");
        let generation = engine.authorize(&id, None).expect("auth");
        engine.start_inventory(&id, "r1", CUTOFF).expect("start 1");
        commit(&engine, &id, vec![meta("m1", None, None)], None);
        engine.start_inventory(&id, "r2", CUTOFF).expect("start 2");
        commit(
            &engine,
            &id,
            vec![meta("m1", None, None), meta("m2", None, None)],
            Some("c"),
        );
        let detail = thread::scope(|scope| {
            scope.spawn(|| other.disconnect(&id, generation).expect("disconnect"));
            engine.account_detail(&owner, &id).expect("detail")
        });
        let seen = (
            detail.account.state.as_str(),
            detail.status.as_str(),
            detail.processed,
        );
        assert!(
            matches!(
                seen,
                ("connected", "partial", 2) | ("disconnected", "complete", 1)
            ),
            "{seen:?}"
        );
    }
}

fn bulk(from: usize, n: usize) -> Vec<Metadata> {
    (from..from + n)
        .map(|i| meta(&format!("m-{i}"), Some("s@example.test"), Some(CUTOFF - 10)))
        .collect()
}

#[test]
fn a_rebuild_after_cursor_expiry_never_shows_the_dropped_figures() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "X");
    let owner = engine.owner_access();
    commit(&engine, "X", bulk(0, 10_000), Some("c1"));
    engine.report_summary(&owner, "X").unwrap();
    let mut provider = SyntheticProvider::from_rows(vec![], 6)
        .with_fault(Trigger::ListCall(1), Fault::CursorExpired);
    engine
        .step_status_with_clock("X", &mut provider, || T0)
        .unwrap();
    let later = T0 + 60_000;
    let work = engine.reserve("X", later).unwrap().unwrap();
    let batch = batch_for(&work, work.cursor.clone(), Some("c2".into()), bulk(0, 50));
    engine.commit_batch(batch, later).unwrap();
    assert_eq!(engine.report_summary(&owner, "X").unwrap().processed, 50);
}

#[test]
fn running_reuse_ends_past_the_bound_and_never_applies_when_paused() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "Y");
    let owner = engine.owner_access();
    let shown = || engine.report_summary(&owner, "Y").unwrap().processed;
    commit(&engine, "Y", bulk(0, 5_000), Some("c1"));
    assert_eq!(shown(), 5_000);
    commit(&engine, "Y", bulk(5_000, 50), Some("c2"));
    engine.pause("Y").unwrap();
    assert_eq!(shown(), 5_050);
    engine.resume("Y").unwrap();
    commit(&engine, "Y", bulk(5_050, 50), Some("c3"));
    commit(&engine, "Y", bulk(5_100, 50), Some("c4"));
    assert_eq!(shown(), 5_150);
}

#[test]
fn account_detail_chooses_like_the_card_and_is_exact() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "Z");
    let owner = engine.owner_access();
    commit(&engine, "Z", bulk(0, 1), None);
    engine.start_inventory("Z", "r2", CUTOFF).unwrap();
    commit(&engine, "Z", bulk(0, 5_000), Some("c1"));
    engine.report_summary(&owner, "Z").unwrap();
    commit(&engine, "Z", bulk(5_000, 50), Some("c2"));
    let connected = engine.account_detail(&owner, "Z").unwrap();
    assert!(!connected.from_published);
    assert_eq!(connected.processed, 5_050);
    let mut provider =
        SyntheticProvider::from_rows(vec![], 6).with_fault(Trigger::ListCall(1), Fault::Revoked);
    engine
        .step_status_with_clock("Z", &mut provider, || T0)
        .unwrap();
    let detail = engine.account_detail(&owner, "Z").unwrap();
    assert!(detail.from_published);
    assert_eq!(detail.processed, 1);
}
