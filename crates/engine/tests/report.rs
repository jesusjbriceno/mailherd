// Reference reports (MH-P02 / MH-P14), S7 edge cases.
mod common;

use common::*;
use mailherd_engine::{Metadata, Report, SyntheticProvider};
use std::collections::BTreeMap;

fn expected_a() -> Report {
    let mut senders = BTreeMap::new();
    senders.insert("store@example.org".to_string(), 4);
    senders.insert("build@example.org".to_string(), 4);
    senders.insert("news@example.org".to_string(), 4);
    let mut periods = BTreeMap::new();
    periods.insert("2026-01".to_string(), 6);
    periods.insert("2026-02".to_string(), 6);
    Report {
        account: "A".into(),
        cutoff: CUTOFF,
        status: "complete".into(),
        complete: true,
        processed: 12,
        excluded_after_cutoff: 0,
        threads: 11,
        unread: 4,
        read: 8,
        unknown_read: 0,
        senders,
        periods,
        estimated_bytes: 11264,
        known: 11,
        missing: 1,
        retry_at: None,
        cause: None,
    }
}

#[test]
fn reference_report_a_complete() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let owner = engine.owner_access();
    let mut provider = SyntheticProvider::csv("A");
    let first = engine.step("A", &mut provider, T0).expect("step 1");
    assert_eq!(first.processed, 6);
    assert_eq!(first.unread, 2);
    assert!(!first.complete);
    let report = engine.step("A", &mut provider, T0).expect("step 2");
    assert_eq!(report, expected_a());
    assert_eq!(engine.report(&owner, "A").expect("report"), expected_a());
    assert_eq!(
        engine.published(&owner, "A").expect("published"),
        Some(expected_a())
    );
}

#[test]
fn reference_report_b_two_messages() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "B");
    let mut provider = SyntheticProvider::csv("B");
    let report = engine.step("B", &mut provider, T0).expect("step");
    let mut senders = BTreeMap::new();
    senders.insert("store@example.org".to_string(), 2);
    let mut periods = BTreeMap::new();
    periods.insert("2026-01".to_string(), 2);
    assert_eq!(
        report,
        Report {
            account: "B".into(),
            cutoff: CUTOFF,
            status: "complete".into(),
            complete: true,
            processed: 2,
            excluded_after_cutoff: 0,
            threads: 1,
            unread: 0,
            read: 2,
            unknown_read: 0,
            senders,
            periods,
            estimated_bytes: 2048,
            known: 2,
            missing: 0,
            retry_at: None,
            cause: None,
        }
    );
}

#[test]
fn empty_account_completes_with_zero() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "E");
    let mut provider = SyntheticProvider::from_rows(Vec::new(), 6);
    let report = engine.step("E", &mut provider, T0).expect("step");
    assert!(report.complete);
    assert_eq!(report.processed, 0);
    assert_eq!(
        engine
            .published(&engine.owner_access(), "E")
            .expect("published")
            .unwrap()
            .processed,
        0
    );
}

#[test]
fn unknown_read_state_counted_as_unknown() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "U");
    let rows = vec![Metadata {
        id: "u1".into(),
        thread: Some("t1".into()),
        sender: Some("s@example.org".into()),
        received: Some(CUTOFF - 1_000_000),
        unread: None,
        estimated_bytes: Some(10),
    }];
    let mut provider = SyntheticProvider::from_rows(rows, 6);
    let report = engine.step("U", &mut provider, T0).expect("step");
    assert_eq!(report.unknown_read, 1);
    assert_eq!(report.read, 0);
    assert_eq!(report.unread, 0);
    assert_eq!(report.processed, 1);
}

#[test]
fn message_after_cutoff_excluded_and_counted() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "X");
    let mut rows = fixture_rows("A");
    rows.truncate(2);
    rows.push(Metadata {
        id: "late".into(),
        thread: Some("t9".into()),
        sender: Some("s@example.org".into()),
        received: Some(CUTOFF + 1),
        unread: Some(true),
        estimated_bytes: Some(10),
    });
    let mut provider = SyntheticProvider::from_rows(rows, 6);
    let report = engine.step("X", &mut provider, T0).expect("step");
    assert_eq!(report.processed, 2);
    assert_eq!(report.excluded_after_cutoff, 1);
    assert_eq!(
        engine
            .published(&engine.owner_access(), "X")
            .expect("published")
            .unwrap()
            .excluded_after_cutoff,
        1
    );
}

#[test]
fn message_without_date_kept_in_unknown_period() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "Y");
    let rows = vec![Metadata {
        id: "n1".into(),
        thread: Some("t1".into()),
        sender: Some("s@example.org".into()),
        received: None,
        unread: Some(false),
        estimated_bytes: Some(10),
    }];
    let mut provider = SyntheticProvider::from_rows(rows, 6);
    let report = engine.step("Y", &mut provider, T0).expect("step");
    assert_eq!(report.periods.get("unknown"), Some(&1));
    assert_eq!(report.periods.len(), 1);
}

#[test]
fn late_message_delivered_twice_is_excluded_once() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut late = fixture_rows("A").remove(0);
    late.received = Some(CUTOFF + 1);
    let one = engine.reserve("A", T0).expect("reserve").expect("work");
    engine
        .commit_batch(
            batch_for(&one, None, Some("x".into()), vec![late.clone()]),
            T0,
        )
        .expect("1");
    let two = engine.reserve("A", T0).expect("reserve").expect("work");
    engine
        .commit_batch(batch_for(&two, Some("x".into()), None, vec![late]), T0)
        .expect("2");
    let report = engine.report(&engine.owner_access(), "A").expect("report");
    assert_eq!((report.processed, report.excluded_after_cutoff), (0, 1));
}
