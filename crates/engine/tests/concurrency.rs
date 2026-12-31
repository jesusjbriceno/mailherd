// Concurrency: reservation race on two connections, concurrent reader while
// a writer confirms batches (MH-P08: one writer, one active run per account).
mod common;

use common::*;
use mailherd_engine::SyntheticProvider;
use std::sync::{Arc, Barrier};

#[test]
fn two_connections_race_for_the_same_work() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let engine2 = engine.handle().expect("second handle");
    let barrier = Arc::new(Barrier::new(2));
    let barrier2 = Arc::clone(&barrier);
    let e2 = engine2.clone();
    let handle = std::thread::spawn(move || {
        barrier2.wait();
        e2.reserve("A", T0)
    });
    barrier.wait();
    let r1 = engine.reserve("A", T0).expect("reserve 1");
    let r2 = handle.join().expect("join").expect("reserve 2");
    let some = [r1, r2].into_iter().flatten().count();
    assert_eq!(some, 1, "exactly one worker wins the reservation");
    // The winner can commit; the loser's stale response is rejected by S5 checks.
    drop(engine2);
}

#[test]
fn concurrent_reader_while_writer_confirms() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let reader = engine.handle().expect("reader handle");
    let owner = reader.owner_access();
    let writer_thread = std::thread::spawn(move || {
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
        if writer_thread.is_finished() {
            break;
        }
        assert!(reads < 100_000, "reader ran away");
    }
    let final_report = writer_thread.join().expect("writer finished");
    assert_eq!(final_report.processed, 12);
    assert!(reads > 0);
    drop(reader);
}
