//! Crash-test helper for MH-P14 / SYN-02 style interruption tests.
//!
//! Modes:
//! - `crash <db> <point>`: open the store, release stale reservations, run
//!   inventory steps for fictitious account A and abort the process at the
//!   injected point (after reserve, inside the commit transaction after the
//!   message rows, or after commit before returning).
//! - `hold <db> <ms>`: open the store and hold the OS file lock for ms.

use mailherd_engine::{AbortPoint, Engine, SyntheticProvider};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("hold") => {
            let engine = Engine::open(&args[2]).expect("open for hold");
            println!("ready");
            let ms: u64 = args[3].parse().expect("ms");
            std::thread::sleep(std::time::Duration::from_millis(ms));
            drop(engine);
        }
        Some("crash") => {
            let point = match args[3].as_str() {
                "after-reserve" => AbortPoint::AfterReserve,
                "inside-commit" => AbortPoint::InsideCommitAfterRows,
                "after-commit" => AbortPoint::AfterCommit,
                other => panic!("unknown abort point: {other}"),
            };
            let engine = Engine::open(&args[2]).expect("open for crash");
            engine.recover().expect("recover");
            engine.set_abort_point(Some(point));
            let mut provider = SyntheticProvider::csv("A");
            for _ in 0..6 {
                let _ = engine.step("A", &mut provider, 1_000_000);
            }
        }
        _ => panic!("usage: crash_engine hold <db> <ms> | crash <db> <point>"),
    }
}
