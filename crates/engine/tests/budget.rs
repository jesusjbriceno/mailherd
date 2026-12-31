// Retry budget S6: waits, retry_after, each fault kind, 1000 expiries,
// resume keeps confirmed messages.
mod common;

use common::*;
use mailherd_engine::{Fault, SyntheticProvider, Trigger};

#[test]
fn quota_budget_waits_then_pauses() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A")
        .with_fault(Trigger::ListCall(1), Fault::Quota { retry_after: None })
        .with_fault(Trigger::ListCall(2), Fault::Quota { retry_after: None })
        .with_fault(Trigger::ListCall(3), Fault::Quota { retry_after: None });
    let owner = engine.owner_access();
    let report = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!(report.status, "waiting");
    assert_eq!(report.retry_at, Some(T0 + 1000), "first wait is 1 s");
    assert_eq!(report.cause.as_deref(), Some("quota"));
    // Before retry_at nothing happens: no extra provider calls.
    let before = provider.list_call_count();
    let report = engine
        .step("A", &mut provider, T0 + 999)
        .expect("early step");
    assert_eq!(report.retry_at, Some(T0 + 1000));
    assert_eq!(provider.list_call_count(), before);
    // Retry 2 waits 2 s.
    let report = engine.step("A", &mut provider, T0 + 1000).expect("step 2");
    assert_eq!(report.status, "waiting");
    assert_eq!(report.retry_at, Some(T0 + 3000), "second wait is 2 s");
    // Budget exhausted: paused with cause, no further calls.
    let report = engine.step("A", &mut provider, T0 + 3000).expect("step 3");
    assert_eq!(report.status, "paused");
    assert_eq!(report.retry_at, None);
    let calls = provider.list_call_count();
    let report = engine
        .step("A", &mut provider, T0 + 100000)
        .expect("step 4");
    assert_eq!(report.status, "paused");
    assert_eq!(provider.list_call_count(), calls);
    assert_eq!(engine.status(&owner, "A").unwrap().unwrap().retries, 3);
}

#[test]
fn longer_provider_retry_after_is_honoured() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A").with_fault(
        Trigger::ListCall(1),
        Fault::Quota {
            retry_after: Some(9000),
        },
    );
    let report = engine.step("A", &mut provider, T0).expect("step");
    assert_eq!(
        report.retry_at,
        Some(T0 + 9000),
        "retry_after longer than the default wait wins"
    );
    // Progress is still possible after the provider hint.
    let report = engine.step("A", &mut provider, T0 + 9000).expect("step 2");
    assert_eq!(report.processed, 6);
}

#[test]
fn budget_applies_to_each_fault_kind() {
    for (name, fault, cause) in [
        ("interrupted", Fault::Interrupted, "interrupted"),
        ("malformed", Fault::Malformed, "malformed"),
        ("cursor-expired", Fault::CursorExpired, "cursor-expired"),
        (
            "revoked-quota-shape",
            Fault::Quota { retry_after: None },
            "quota",
        ),
    ] {
        let db = TempDb::new();
        let engine = db.engine();
        setup_account(&engine, "A");
        let mut provider = SyntheticProvider::csv("A")
            .with_fault(Trigger::ListCall(1), fault.clone())
            .with_fault(Trigger::ListCall(2), fault.clone())
            .with_fault(Trigger::ListCall(3), fault.clone());
        let mut now = T0;
        let mut last = None;
        for _ in 0..3 {
            last = Some(engine.step("A", &mut provider, now).expect("step"));
            now += 10_000; // beyond any wait
        }
        let report = last.unwrap();
        assert_eq!(
            report.status, "paused",
            "fault {name} must exhaust the budget"
        );
        assert_eq!(report.cause.as_deref(), Some(cause), "fault {name} cause");
    }
}

#[test]
fn cursor_expiry_repeated_1000_times_ends_paused() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let owner = engine.owner_access();
    let mut now = T0;
    let mut res = engine.reserve("A", now).expect("reserve").expect("work");
    let mut paused = false;
    for i in 0..1000 {
        let failure = mailherd_engine::Failure {
            account: "A".into(),
            run_id: res.run_id.clone(),
            generation: res.generation,
            reservation: res.reservation,
            version: res.version,
            error: mailherd_engine::ProviderError::CursorExpired,
        };
        if let Ok(report) = engine.record_failure(failure, now) {
            if report.status == "paused" {
                paused = true;
                assert_eq!(report.cause.as_deref(), Some("cursor-expired"));
                assert_eq!(report.processed, 0, "no message survives expiry");
            } else {
                // Next iteration needs a fresh reservation, after the wait.
                now = report.retry_at.expect("waiting");
                res = engine.reserve("A", now).expect("reserve").expect("work");
            }
        }
        now += 10_000 + i;
        if paused {
            // Further attempts change nothing and stay paused.
            assert_eq!(engine.report(&owner, "A").expect("report").status, "paused");
        }
    }
    assert!(paused, "budget exhausted within the 1000 expiries");
    assert_eq!(engine.report(&owner, "A").expect("report").status, "paused");
}

#[test]
fn resume_from_paused_keeps_confirmed_messages() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A")
        .with_fault(Trigger::GetInPage { page: 2, index: 3 }, Fault::Interrupted)
        .with_fault(Trigger::ListCall(3), Fault::Quota { retry_after: None })
        .with_fault(Trigger::ListCall(4), Fault::Quota { retry_after: None });
    let mut now = T0;
    let report = engine.step("A", &mut provider, now).expect("page 1");
    assert_eq!(report.processed, 6);
    now += 2000;
    let report = engine.step("A", &mut provider, now).expect("interrupted");
    assert_eq!(report.processed, 6);
    now += 2000;
    let report = engine.step("A", &mut provider, now).expect("quota 1");
    assert_eq!(report.status, "waiting");
    now += 2000;
    let report = engine.step("A", &mut provider, now).expect("quota 2");
    assert_eq!(report.status, "paused");
    assert_eq!(report.processed, 6, "paused keeps confirmed progress");
    // Resume: pending again, confirmed messages kept, run completes.
    let report = engine.resume("A").expect("resume");
    assert_eq!(report.status, "pending");
    assert_eq!(report.processed, 6);
    now += 1000;
    let report = engine.step("A", &mut provider, now).expect("finish");
    assert_eq!(report.processed, 12);
    assert!(report.complete);
}

#[test]
fn cursor_that_always_expires_on_page_two_ends_paused() {
    // Confirming page one again after each rebuild is not progress.
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A");
    for page_two in [2, 4, 6] {
        provider = provider.with_fault(Trigger::ListCall(page_two), Fault::CursorExpired);
    }
    let mut now = T0;
    for _ in 0..6 {
        engine.step("A", &mut provider, now).expect("step");
        now += 10_000;
    }
    let report = engine.report(&engine.owner_access(), "A").expect("report");
    assert_eq!(report.status, "paused");
    assert_eq!(report.cause.as_deref(), Some("cursor-expired"));
}

#[test]
fn storage_failures_share_the_budget() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    rusqlite::Connection::open(&db.path)
        .expect("raw conn")
        .execute_batch(
            "CREATE TRIGGER block_position BEFORE UPDATE OF version ON runs
             BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
        )
        .expect("trigger");
    let mut provider = SyntheticProvider::csv("A");
    let mut now = T0;
    for expected in ["waiting", "waiting", "paused"] {
        let report = engine.step("A", &mut provider, now).expect("step");
        assert_eq!((report.status.as_str(), report.processed), (expected, 0));
        assert_eq!(report.cause.as_deref(), Some("storage"));
        now += 10_000;
    }
}

#[test]
fn impossible_size_is_malformed_and_uses_the_budget() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut rows = fixture_rows("A");
    rows[0].estimated_bytes = Some(u64::MAX);
    let mut provider = SyntheticProvider::from_rows(rows, 6);
    let mut now = T0;
    for expected in ["waiting", "waiting", "paused"] {
        let report = engine.step("A", &mut provider, now).expect("step");
        assert_eq!(report.status, expected);
        assert_eq!(report.cause.as_deref(), Some("malformed"));
        now += 10_000;
    }
}
