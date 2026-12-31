// Gmail readiness (S6, S7, S8): deleted messages, clock after calls, backoff.
mod common;

use common::*;
use mailherd_engine::{Fault, SyntheticProvider, Trigger, storage_retry_delay};
use std::time::Duration;

#[test]
fn s6_metadata_not_found_is_skipped_without_spending_budget() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let owner = engine.owner_access();
    let mut provider = SyntheticProvider::csv("A")
        .with_fault(Trigger::GetInPage { page: 1, index: 3 }, Fault::NotFound);
    let report = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!(report.processed, 5, "the deleted message is not counted");
    assert_eq!(report.status, "partial");
    assert_eq!(
        report.unread, 1,
        "the skipped unread message is not counted"
    );
    assert_eq!(report.senders.get("store@example.org"), Some(&3));
    assert_eq!(provider.get_call_count(), 6, "the page was still read");
    let status = engine.status(&owner, "A").expect("status").unwrap();
    assert_eq!(
        (status.retries, status.retry_at, status.cause.as_deref()),
        (0, None, None),
        "no retry budget spent"
    );
    let report = engine.step("A", &mut provider, T0).expect("step 2");
    assert_eq!(report.processed, 11);
    assert!(report.complete);
}

#[test]
fn s6_page_with_all_messages_not_found_still_commits_and_advances() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let owner = engine.owner_access();
    let mut provider = SyntheticProvider::csv("A");
    for index in 1..=6 {
        provider = provider.with_fault(Trigger::GetInPage { page: 1, index }, Fault::NotFound);
    }
    let report = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!(report.processed, 0);
    assert_eq!(report.status, "partial");
    assert!(!report.complete);
    assert_eq!(provider.list_call_count(), 1);
    assert_eq!(provider.get_call_count(), 6);
    let status = engine.status(&owner, "A").expect("status").unwrap();
    assert_eq!((status.retries, status.retry_at), (0, None));
    let report = engine.step("A", &mut provider, T0).expect("step 2");
    assert_eq!(report.processed, 6);
    assert!(report.complete);
    assert_eq!(provider.list_call_count(), 2, "the cursor advanced");
}

#[test]
fn s6_list_not_found_is_malformed() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider =
        SyntheticProvider::csv("A").with_fault(Trigger::ListCall(1), Fault::NotFound);
    let report = engine.step("A", &mut provider, T0).expect("step");
    assert_eq!(report.status, "waiting");
    assert_eq!(report.cause.as_deref(), Some("malformed"));
    assert_eq!(report.processed, 0);
    assert_eq!(provider.get_call_count(), 0);
    assert_eq!(report.retry_at, Some(T0 + 1000));
}

#[test]
fn s7_expired_reservation_during_slow_calls_does_not_commit() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let ttl = engine.config().reservation_ttl_ms;
    let later = T0 + ttl + 1;
    let mut calls = 0;
    let clock = || {
        calls += 1;
        if calls == 1 { T0 } else { later }
    };
    let mut provider = SyntheticProvider::csv("A");
    let report = engine
        .step_with_clock("A", &mut provider, clock)
        .expect("step");
    assert_eq!(
        calls, 2,
        "clock sampled before and after the provider calls"
    );
    assert_eq!(provider.get_call_count(), 6);
    assert_eq!(report.processed, 0, "a late response must not commit");
    assert!(!report.complete);
    let owner = engine.owner_access();
    let status = engine.status(&owner, "A").expect("status").unwrap();
    // The stall is recorded: it spends budget and waits instead of looping.
    assert_eq!((status.version, status.retries), (0, 1));
    assert_eq!(report.status, "waiting");
    assert_eq!(report.cause.as_deref(), Some("interrupted"));
    assert!(engine.reserve("A", later).expect("reserve").is_none());
}

#[test]
fn s7_wait_is_scheduled_from_clock_after_the_call() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let slow = T0 + 5_000;
    let mut calls = 0;
    let clock = || {
        calls += 1;
        if calls == 1 { T0 } else { slow }
    };
    let mut provider = SyntheticProvider::csv("A")
        .with_fault(Trigger::ListCall(1), Fault::Quota { retry_after: None });
    let report = engine
        .step_with_clock("A", &mut provider, clock)
        .expect("step");
    assert_eq!(calls, 2);
    assert_eq!(report.status, "waiting");
    assert_eq!(report.cause.as_deref(), Some("quota"));
    assert_eq!(report.retry_at, Some(slow + 1000));
}

#[test]
fn s7_default_page_and_reservation_are_set_together() {
    let db = TempDb::new();
    let engine = db.engine();
    let config = engine.config();
    assert_eq!(config.page_size, 50);
    assert!(
        config.reservation_ttl_ms >= 120_000,
        "clear margin over a ~10 s page"
    );
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A");
    let first = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!((first.processed, first.unread), (6, 2));
    let second = engine.step("A", &mut provider, T0).expect("step 2");
    assert_eq!((second.processed, second.unread), (12, 4));
}

#[test]
fn s5_api_disabled_stops_without_reauthorizing_and_resumes() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    let owner = engine.owner_access();
    let res = engine.reserve("A", T0).expect("reserve").expect("work");
    let failure = mailherd_engine::Failure {
        account: "A".into(),
        run_id: res.run_id.clone(),
        generation: res.generation,
        reservation: res.reservation,
        version: res.version,
        error: mailherd_engine::ProviderError::ApiDisabled,
    };
    let report = engine.record_failure(failure, T0).expect("disabled");
    assert_eq!(report.status, "paused");
    assert_eq!(report.cause.as_deref(), Some("api-disabled"));
    let status = engine.status(&owner, "A").expect("status").unwrap();
    assert_eq!((status.retries, status.retry_at), (0, None));
    let account = &engine.accounts(&owner).expect("accounts")[0];
    assert_eq!(account.state, "connected");
    assert_eq!(account.generation, generation);
    assert_eq!(engine.resume("A").expect("resume").status, "pending");
    let mut provider = SyntheticProvider::csv("A");
    let report = engine.step("A", &mut provider, T0).expect("page 1");
    assert_eq!(report.processed, 6);
    let report = engine.step("A", &mut provider, T0).expect("page 2");
    assert_eq!(report.processed, 12);
    assert!(report.complete);
}

#[test]
fn s8_storage_retry_delay_doubles_to_a_cap() {
    assert_eq!(storage_retry_delay(0), Duration::from_secs(4));
    assert_eq!(storage_retry_delay(1), Duration::from_secs(4));
    assert_eq!(storage_retry_delay(2), Duration::from_secs(8));
    assert_eq!(storage_retry_delay(3), Duration::from_secs(16));
    assert_eq!(storage_retry_delay(6), Duration::from_secs(128));
    assert_eq!(storage_retry_delay(7), Duration::from_secs(256));
    assert_eq!(storage_retry_delay(8), Duration::from_secs(300));
    assert_eq!(storage_retry_delay(1000), Duration::from_secs(300));
    assert_eq!(storage_retry_delay(1), Duration::from_secs(4), "reset");
}

#[test]
fn s7_provider_failure_after_expiry_is_recorded() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let later = T0 + engine.config().reservation_ttl_ms + 1;
    let mut calls = 0;
    let clock = || {
        calls += 1;
        if calls == 1 { T0 } else { later }
    };
    let mut provider =
        SyntheticProvider::csv("A").with_fault(Trigger::ListCall(1), Fault::Interrupted);
    let report = engine
        .step_with_clock("A", &mut provider, clock)
        .expect("step");
    assert_eq!(
        (report.status.as_str(), report.cause.as_deref()),
        ("waiting", Some("interrupted"))
    );
    let status = engine
        .status(&engine.owner_access(), "A")
        .expect("status")
        .unwrap();
    assert_eq!(status.retries, 1);
}

#[test]
fn s7_late_worker_cannot_record_over_a_new_reservation() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let other = engine.handle().expect("handle");
    let later = T0 + engine.config().reservation_ttl_ms + 1;
    let mut calls = 0;
    let clock = || {
        calls += 1;
        if calls == 1 {
            return T0;
        }
        assert!(other.reserve("A", later).expect("reserve").is_some());
        later
    };
    let mut provider = SyntheticProvider::csv("A");
    engine
        .step_with_clock("A", &mut provider, clock)
        .expect("step");
    let status = engine
        .status(&engine.owner_access(), "A")
        .expect("status")
        .unwrap();
    assert_eq!((status.retries, status.version), (0, 0));
}
