// Real process kills: the helper binary aborts at injected points, then the
// store is reopened and the run finishes with 12 unique messages.
mod common;

use common::*;
use mailherd_engine::{Engine, SyntheticProvider};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

enum Point {
    AfterReserve,
    InsideCommit,
    AfterCommit,
}

impl Point {
    fn arg(&self) -> &'static str {
        match self {
            Point::AfterReserve => "after-reserve",
            Point::InsideCommit => "inside-commit",
            Point::AfterCommit => "after-commit",
        }
    }
    fn expected_before(&self) -> usize {
        match self {
            Point::AfterCommit => 12,
            _ => 6,
        }
    }
}

fn run_crash_scenario(point: Point) {
    let db = TempDb::new();
    // First life: account A, six confirmed messages.
    let engine = db.engine();
    setup_account(&engine, "A");
    let report = engine
        .step("A", &mut SyntheticProvider::csv("A"), T0)
        .expect("page 1");
    assert_eq!(report.processed, 6);
    drop(engine); // release the OS file lock so the helper can open the store

    let helper = crash_helper();
    let output = Command::new(&helper)
        .args(["crash", &db.path.to_string_lossy(), point.arg()])
        .output()
        .expect("spawn helper");
    assert!(
        !output.status.success(),
        "helper must abort, exit: {output:?}"
    );

    // Second life: reopen and finish; nothing lost, nothing duplicated.
    let engine = Engine::open(&db.path).expect("reopen");
    engine.recover().expect("recover reservations");
    let owner = engine.owner_access();
    let report = engine.report(&owner, "A").expect("report");
    assert_eq!(
        report.processed,
        point.expected_before() as u64,
        "{}: confirmed state survives the kill",
        point.arg()
    );
    let mut provider = SyntheticProvider::csv("A");
    let mut now = T0;
    let report = loop {
        let r = engine.step("A", &mut provider, now).expect("resume step");
        if r.complete {
            break r;
        }
        now += 1000;
        assert!(now < T0 + 1_000_000, "run did not complete");
    };
    assert_eq!(report.processed, 12);
    assert_eq!(report.threads, 11);
    let published = engine.published(&owner, "A").expect("published").unwrap();
    assert_eq!(published.processed, 12);
}

#[test]
fn crash_after_reserve() {
    run_crash_scenario(Point::AfterReserve);
}

#[test]
fn crash_inside_commit_after_rows_before_position() {
    run_crash_scenario(Point::InsideCommit);
}

#[test]
fn crash_after_commit_before_return() {
    run_crash_scenario(Point::AfterCommit);
}

#[test]
fn second_process_cannot_open_a_locked_store() {
    let db = TempDb::new();
    let helper = crash_helper();
    let mut child = Command::new(&helper)
        .args(["hold", &db.path.to_string_lossy(), "1500"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn holder");
    let mut ready = String::new();
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut ready)
        .expect("ready");
    let err = Engine::open(&db.path).unwrap_err();
    assert!(matches!(err, mailherd_engine::EngineError::StoreLocked));
    child.wait().expect("holder exits");
    // Once the other process is gone, the store opens again.
    Engine::open(&db.path).expect("open after holder exits");
}
