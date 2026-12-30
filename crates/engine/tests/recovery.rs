// Stale responses, lost responses, interruption, storage failure, cycles
// (S5, ARQ-03..ARQ-05, ARQ-11, SYN-01, SYN-02).
mod common;

use common::*;
use mailherd_engine::{CommitBatch, CommitOutcome, EngineError, Metadata, SyntheticProvider};

#[test]
fn syn01_repeated_page_dedupes_by_identity() {
    // Provider re-delivers page 1 with a fresh continuation, then the rest.
    struct RepeatingProvider {
        pages: Vec<(Vec<String>, Option<String>)>,
        metas: std::collections::HashMap<String, Metadata>,
    }
    impl mailherd_engine::MailProvider for RepeatingProvider {
        fn list_page(
            &mut self,
            _cursor: Option<&str>,
            _limit: usize,
        ) -> Result<mailherd_engine::Page, mailherd_engine::ProviderError> {
            let (ids, next) = self.pages.remove(0);
            Ok(mailherd_engine::Page { ids, next })
        }
        fn get_metadata(&mut self, id: &str) -> Result<Metadata, mailherd_engine::ProviderError> {
            self.metas
                .get(id)
                .cloned()
                .ok_or(mailherd_engine::ProviderError::Malformed)
        }
    }
    let rows = fixture_rows("A");
    let metas: std::collections::HashMap<String, Metadata> =
        rows.iter().map(|m| (m.id.clone(), m.clone())).collect();
    let ids = |range: std::ops::Range<usize>| rows[range].iter().map(|m| m.id.clone()).collect();
    let provider = RepeatingProvider {
        pages: vec![
            (ids(0..6), Some("page-1".into())),
            (ids(0..6), Some("page-1b".into())),
            (ids(6..12), None),
        ],
        metas,
    };
    let mut provider = provider;
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let report = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!(report.processed, 6);
    let report = engine.step("A", &mut provider, T0).expect("step 2");
    assert_eq!(report.processed, 6, "repeated page must not duplicate");
    let report = engine.step("A", &mut provider, T0).expect("step 3");
    assert_eq!(report.processed, 12);
    assert_eq!(report.threads, 11);
}

#[test]
fn syn02_interrupted_third_read_of_page_two_keeps_six_then_finishes() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A").with_fault(
        mailherd_engine::Trigger::GetInPage { page: 2, index: 3 },
        mailherd_engine::Fault::Interrupted,
    );
    let report = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!(report.processed, 6);
    assert_eq!(
        engine
            .published(&engine.owner_access(), "A")
            .expect("published"),
        None
    );
    let report = engine.step("A", &mut provider, T0).expect("interrupted");
    assert_eq!((report.processed, report.status.as_str()), (6, "waiting"));
    // Retry after the 1 s wait: completes from the confirmed position.
    let report = engine.step("A", &mut provider, T0 + 1000).expect("step 2");
    assert_eq!(report.processed, 12);
    let lists = provider.list_call_count();
    assert_eq!(lists, 3, "list calls: page1, failed page2, retried page2");
}

#[test]
fn stale_response_after_reservation_expiry() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), Some("6".into()), messages);
    // Past the reservation TTL the response is late.
    let late = T0 + engine.config().reservation_ttl_ms;
    let err = engine.commit_batch(batch, late).unwrap_err();
    assert_eq!(err, EngineError::Stale);
    let report = engine.report(&engine.owner_access(), "A").expect("report");
    assert_eq!(report.processed, 0);
    // A fresh reservation can still be taken.
    assert!(engine.reserve("A", late).expect("reserve").is_some());
}

#[test]
fn stale_response_after_takeover_arq04() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let old = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), old.cursor.as_deref());
    let late = batch_for(&old, old.cursor.clone(), Some("6".into()), messages);
    // TTL expires; a second worker takes over with a higher reservation number.
    let now = T0 + engine.config().reservation_ttl_ms + 1;
    let fresh = engine
        .reserve("A", now)
        .expect("reserve")
        .expect("takeover");
    assert!(
        fresh.reservation > old.reservation,
        "reservation numbers never repeat"
    );
    let err = engine.commit_batch(late, now).unwrap_err();
    assert_eq!(err, EngineError::Stale);
    let outcome = engine
        .commit_batch(
            batch_for(
                &fresh,
                fresh.cursor.clone(),
                Some("6".into()),
                fetch_page(&mut SyntheticProvider::csv("A"), fresh.cursor.as_deref()),
            ),
            now,
        )
        .expect("current owner commits");
    match outcome {
        mailherd_engine::CommitOutcome::Committed { report } => assert_eq!(report.processed, 6),
        other => panic!("expected Committed, got {other:?}"),
    }
}

#[test]
fn stale_response_after_disconnect() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), Some("6".into()), messages);
    engine.disconnect("A", generation).expect("disconnect");
    let err = engine.commit_batch(batch, T0).unwrap_err();
    assert_eq!(err, EngineError::Stale);
    assert_eq!(
        engine
            .report(&engine.owner_access(), "A")
            .expect("report")
            .processed,
        0
    );
}

#[test]
fn stale_response_after_disconnect_and_authorize() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), Some("6".into()), messages);
    engine.disconnect("A", generation).expect("disconnect");
    engine.authorize("A", None).expect("re-authorize");
    let err = engine.commit_batch(batch, T0).unwrap_err();
    assert_eq!(err, EngineError::Stale);
}

#[test]
fn arq05_commit_wins_disconnect_keeps_data() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    engine
        .step("A", &mut SyntheticProvider::csv("A"), T0)
        .expect("page 1");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), None, messages);
    engine.commit_batch(batch, T0).expect("commit first");
    engine.disconnect("A", generation).expect("disconnect");
    let owner = engine.owner_access();
    assert_eq!(engine.report(&owner, "A").expect("report").processed, 12);
    assert_eq!(
        engine
            .published(&owner, "A")
            .expect("published")
            .unwrap()
            .processed,
        12
    );
}

#[test]
fn arq05_disconnect_wins_discards_in_flight() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    engine
        .step("A", &mut SyntheticProvider::csv("A"), T0)
        .expect("page 1");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), None, messages);
    engine
        .disconnect("A", generation)
        .expect("disconnect first");
    assert!(engine.commit_batch(batch, T0).is_err());
    assert_eq!(
        engine
            .report(&engine.owner_access(), "A")
            .expect("report")
            .processed,
        6
    );
    assert_eq!(
        engine
            .published(&engine.owner_access(), "A")
            .expect("published"),
        None
    );
}

#[test]
fn lost_response_then_repeated_batch_one_receipt_one_version() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), Some("6".into()), messages);
    let first = engine.commit_batch(batch.clone(), T0).expect("commit");
    let second = engine.commit_batch(batch, T0).expect("repeat");
    match (first, second) {
        (CommitOutcome::Committed { report: a }, CommitOutcome::Duplicate { report: b }) => {
            assert_eq!(a, b, "the repeat changes nothing")
        }
        other => panic!("expected Committed then Duplicate, got {other:?}"),
    }
    let report = engine.report(&engine.owner_access(), "A").expect("report");
    assert_eq!(report.processed, 6);
    assert_eq!(report.status, "partial");
    // Exactly one receipt and one version transition.
    let conn = rusqlite::Connection::open(&db.path).expect("raw conn");
    let receipts: i64 = conn
        .query_row("SELECT COUNT(*) FROM receipts", [], |r| r.get(0))
        .expect("receipts");
    assert_eq!(receipts, 1);
    let version: i64 = conn
        .query_row("SELECT version FROM runs", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, 1);
}

#[test]
fn same_identity_other_content_is_conflict() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), Some("6".into()), messages);
    let first = engine.commit_batch(batch.clone(), T0).expect("commit");
    assert!(matches!(
        first,
        mailherd_engine::CommitOutcome::Committed { .. }
    ));
    // Same identity (run, version, input cursor), different content.
    let mut altered = fetch_page(&mut SyntheticProvider::csv("A"), None);
    altered[0].estimated_bytes = Some(altered[0].estimated_bytes.unwrap_or(0) + 1);
    let replay = CommitBatch {
        messages: altered,
        ..batch
    };
    let err = engine.commit_batch(replay, T0).unwrap_err();
    assert_eq!(err, EngineError::Conflict);
}

#[test]
fn storage_failure_at_position_write_leaves_no_row_visible() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    engine
        .step("A", &mut SyntheticProvider::csv("A"), T0)
        .expect("page 1");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), res.cursor.as_deref());
    let batch = batch_for(&res, res.cursor.clone(), None, messages);
    // Storage failure at the position write: trigger raising ABORT on version update.
    let conn = rusqlite::Connection::open(&db.path).expect("raw conn");
    conn.execute_batch(
        "CREATE TRIGGER block_position BEFORE UPDATE OF version ON runs
         BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
    )
    .expect("trigger");
    let err = engine.commit_batch(batch.clone(), T0).unwrap_err();
    assert!(matches!(err, EngineError::Storage(_)));
    // Nothing from the failed batch is visible; state and version unchanged.
    let report = engine.report(&engine.owner_access(), "A").expect("report");
    assert_eq!(report.processed, 6);
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE run_id = ?1 AND remote_id = 'm07'",
            rusqlite::params![res.run_id],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(count, 0);
    conn.execute_batch("DROP TRIGGER block_position;")
        .expect("drop trigger");
    drop(conn);
    engine.commit_batch(batch, T0).expect("retry commits");
    assert_eq!(
        engine
            .report(&engine.owner_access(), "A")
            .expect("report")
            .processed,
        12
    );
}

#[test]
fn cycle_within_one_page_fails_the_run() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A");
    engine.step("A", &mut provider, T0).expect("page 1");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut provider, res.cursor.as_deref());
    // Provider loops: continuation equals the input cursor.
    let batch = batch_for(&res, res.cursor.clone(), res.cursor.clone(), messages);
    let err = engine.commit_batch(batch, T0).unwrap_err();
    assert_eq!(err, EngineError::Cycle);
    let status = engine
        .status(&engine.owner_access(), "A")
        .expect("status")
        .unwrap();
    assert_eq!(status.cause.as_deref(), Some("cursor-cycle"));
}

#[test]
fn cycle_across_pages_survives_reopen() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    struct Looping {
        metas: std::collections::HashMap<String, Metadata>,
        calls: u32,
    }
    impl mailherd_engine::MailProvider for Looping {
        fn list_page(
            &mut self,
            _cursor: Option<&str>,
            _limit: usize,
        ) -> Result<mailherd_engine::Page, mailherd_engine::ProviderError> {
            self.calls += 1;
            let next = match self.calls {
                1 => Some("x".into()),
                2 => Some("y".into()),
                _ => Some("x".into()), // cycle back to an earlier cursor
            };
            Ok(mailherd_engine::Page {
                ids: vec![format!("m{:02}", self.calls)],
                next,
            })
        }
        fn get_metadata(&mut self, id: &str) -> Result<Metadata, mailherd_engine::ProviderError> {
            Ok(self
                .metas
                .entry(id.to_string())
                .or_insert_with(|| Metadata {
                    id: id.to_string(),
                    thread: Some("t".into()),
                    sender: Some("s@example.org".into()),
                    received: Some(CUTOFF - 1_000_000),
                    unread: Some(false),
                    estimated_bytes: Some(1),
                })
                .clone())
        }
    }
    let mut provider = Looping {
        metas: Default::default(),
        calls: 0,
    };
    engine.step("A", &mut provider, T0).expect("step 1");
    engine.step("A", &mut provider, T0).expect("step 2");
    drop(engine);
    // Reopen and continue: the visited cursors persist.
    let engine = db.engine();
    engine.recover().expect("recover");
    let err = engine.step("A", &mut provider, T0).unwrap_err();
    assert_eq!(err, EngineError::Cycle);
    let status = engine
        .status(&engine.owner_access(), "A")
        .expect("status")
        .unwrap();
    assert_eq!(status.cause.as_deref(), Some("cursor-cycle"));
}

#[test]
fn every_part_of_the_claim_must_match() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), None);
    let good = batch_for(&res, None, Some("6".into()), messages);
    let wrong = [
        CommitBatch {
            generation: good.generation + 1,
            ..good.clone()
        },
        CommitBatch {
            run_id: "run-other".into(),
            ..good.clone()
        },
        CommitBatch {
            reservation: good.reservation + 1,
            ..good.clone()
        },
        CommitBatch {
            version: good.version + 1,
            ..good.clone()
        },
        CommitBatch {
            input_cursor: Some("3".into()),
            ..good.clone()
        },
    ];
    for batch in wrong {
        assert_eq!(
            engine.commit_batch(batch, T0).unwrap_err(),
            EngineError::Stale
        );
    }
    assert_eq!(
        engine
            .report(&engine.owner_access(), "A")
            .expect("report")
            .processed,
        0
    );
    engine
        .commit_batch(good, T0)
        .expect("the intact claim commits");
}

#[test]
fn lost_response_of_the_last_page_is_a_duplicate() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "B");
    let res = engine.reserve("B", T0).expect("reserve").expect("work");
    let batch = batch_for(
        &res,
        None,
        None,
        fetch_page(&mut SyntheticProvider::csv("B"), None),
    );
    engine.commit_batch(batch.clone(), T0).expect("commit");
    let again = engine.commit_batch(batch, T0).expect("repeat");
    assert!(matches!(again, CommitOutcome::Duplicate { report } if report.complete));
}

#[test]
fn confirmed_batch_repeated_after_a_new_consent_is_stale() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let messages = fetch_page(&mut SyntheticProvider::csv("A"), None);
    let batch = batch_for(&res, None, Some("6".into()), messages);
    engine.commit_batch(batch.clone(), T0).expect("commit");
    engine.authorize("A", None).expect("new consent");
    assert_eq!(
        engine.commit_batch(batch, T0).unwrap_err(),
        EngineError::Stale
    );
}
