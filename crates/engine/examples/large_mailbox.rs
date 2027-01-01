//! Measures the engine with large synthetic mailboxes (MH-P22, T1).
//!
//! `cargo run --release -p mailherd-engine --example large_mailbox -- \
//!    [messages] [senders] [accounts]` (default: 200000 20000 3)
//!
//! Everything is generated: no provider, network or real address is involved.
//! The database is encrypted, as on Windows, and deleted at the end.

use mailherd_engine::{
    CommitBatch, Condition, Engine, MailProvider, Metadata, Page, ProviderError, Rule, RuleAction,
    SAMPLE_CUTOFF,
};
use rusqlite::Connection;
use std::path::Path;
use std::time::{Duration, Instant};

const KEY: [u8; 32] = [7; 32];
const PAGE: usize = 50;
const SEED_BATCH: usize = 5_000;
const ROUNDS: usize = 7;
const TEN_YEARS_MS: u64 = 3_652 * 86_400_000;

/// SplitMix64: the same mailbox on every run.
fn mix(n: u64) -> u64 {
    let z = n.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Every sender writes at least once; the rest follow a skewed distribution.
fn message(account: usize, index: usize, senders: usize) -> Metadata {
    let random = mix(((account as u64) << 40) | index as u64);
    let sender = if index < senders {
        index
    } else {
        let u = (random >> 11) as f64 / (1u64 << 53) as f64;
        ((senders as f64 * u.powi(4)) as usize).min(senders - 1)
    };
    let known = !random.is_multiple_of(500);
    Metadata {
        id: format!("{random:016x}"),
        thread: Some(format!("{:016x}", mix(random % (index as u64 / 2 + 1)))),
        sender: known.then(|| format!("sender{sender:05}@list{:03}.example.test", sender % 400)),
        received: known.then(|| SAMPLE_CUTOFF - (mix(random) % TEN_YEARS_MS) as i64),
        unread: Some(random.is_multiple_of(3)),
        estimated_bytes: Some(2_000 + random % 90_000),
    }
}

/// One-page provider so `step_status_with_clock` can be measured with zero I/O.
struct OnePageProvider {
    rows: Vec<Metadata>,
    next: Option<String>,
}

impl MailProvider for OnePageProvider {
    fn list_page(&mut self, _cursor: Option<&str>, _limit: usize) -> Result<Page, ProviderError> {
        Ok(Page {
            ids: self.rows.iter().map(|m| m.id.clone()).collect(),
            next: self.next.clone(),
        })
    }

    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        self.rows
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .ok_or(ProviderError::NotFound)
    }
}

/// Confirms one batch through `step_status_with_clock` (the worker path) and
/// returns how long it took.
fn step_status(
    engine: &Engine,
    account: &str,
    rows: Vec<Metadata>,
    next: Option<String>,
) -> Duration {
    let mut provider = OnePageProvider { rows, next };
    let start = Instant::now();
    engine
        .step_status_with_clock(account, &mut provider, || 0)
        .expect("step_status");
    start.elapsed()
}

/// Confirms one batch through `commit_batch` (full report path) and returns how
/// long the commit took.
fn commit(engine: &Engine, account: &str, rows: Vec<Metadata>, next: Option<String>) -> Duration {
    let work = engine.reserve(account, 0).expect("reserve").expect("work");
    let batch = CommitBatch {
        account: work.account,
        run_id: work.run_id,
        generation: work.generation,
        reservation: work.reservation,
        version: work.version,
        input_cursor: work.cursor,
        next_cursor: next,
        messages: rows,
    };
    let start = Instant::now();
    engine.commit_batch(batch, 0).expect("commit");
    start.elapsed()
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

fn time(mut work: impl FnMut()) -> f64 {
    median(
        (0..ROUNDS)
            .map(|_| {
                let start = Instant::now();
                work();
                start.elapsed()
            })
            .collect(),
    )
}

/// Fills one run, sampling the cost of real 50-message pages on the way.
/// `finish` leaves the run complete; otherwise it stays active.
fn fill(engine: &Engine, account: usize, messages: usize, senders: usize, finish: bool) {
    let id = format!("account-{account}");
    let checkpoints = [0, messages / 4, messages / 2, messages * 3 / 4];
    let mut done = 0;
    while done < messages {
        let sampled = checkpoints
            .iter()
            .any(|at| (*at..*at + ROUNDS * PAGE).contains(&done));
        let next_checkpoint = checkpoints.iter().find(|at| **at > done).copied();
        let size = if sampled { PAGE } else { SEED_BATCH };
        let end = (done + size)
            .min(messages)
            .min(next_checkpoint.unwrap_or(messages));
        let rows = (done..end).map(|i| message(account, i, senders)).collect();
        let next = (end < messages || !finish).then(|| format!("after-{end}"));
        let took = if sampled && account == 0 && finish {
            step_status(engine, &id, rows, next)
        } else {
            commit(engine, &id, rows, next)
        };
        if sampled && account == 0 && finish {
            println!(
                "  worker step page of {} at {done:>7} messages: {:8.1} ms",
                end - done,
                took.as_secs_f64() * 1000.0
            );
        }
        done = end;
    }
}

/// Light summary overview (what `Service::overview` now calls).
fn overview_light(engine: &Engine) -> usize {
    let owner = engine.owner_access();
    let items: Vec<_> = engine
        .accounts(&owner)
        .expect("accounts")
        .iter()
        .map(|a| {
            (
                engine.report_summary(&owner, &a.id).expect("summary"),
                engine
                    .published_summary(&owner, &a.id)
                    .expect("published_summary"),
            )
        })
        .collect();
    serde_json::to_vec(&items).expect("json").len()
}

/// Full reports for every account. They now reuse the cached figures, so this
/// compares answers, not the cost of the scans the overview used to repeat.
fn overview_full(engine: &Engine) -> usize {
    let owner = engine.owner_access();
    let items: Vec<_> = engine
        .accounts(&owner)
        .expect("accounts")
        .iter()
        .map(|a| {
            (
                engine.report(&owner, &a.id).expect("report"),
                engine.published(&owner, &a.id).expect("published"),
            )
        })
        .collect();
    serde_json::to_vec(&items).expect("json").len()
}

fn measure_overview(engine: &Engine, label: &str) {
    let mut light_bytes = 0;
    let light_ms = time(|| light_bytes = overview_light(engine));
    println!(
        "light overview, {label}: {light_ms:8.3} ms, {:7.1} KiB of JSON",
        light_bytes as f64 / 1024.0
    );
    let mut full_bytes = 0;
    let full_ms = time(|| full_bytes = overview_full(engine));
    println!(
        "overview, {label}: {full_ms:8.3} ms, {:7.1} KiB of JSON",
        full_bytes as f64 / 1024.0
    );
}

/// Cost of each query on its own, over one complete run.
fn measure_queries(path: &Path) {
    let conn = Connection::open(path).expect("open");
    let hex: String = KEY.iter().map(|b| format!("{b:02x}")).collect();
    conn.execute_batch(&format!(
        "PRAGMA key = \"x'{hex}'\"; PRAGMA temp_store = MEMORY;"
    ))
    .expect("key");
    let run: String = conn
        .query_row(
            "SELECT run_id FROM published WHERE account = 'account-0'",
            [],
            |r| r.get(0),
        )
        .expect("run");
    let queries = [
        (
            "count only",
            "SELECT COUNT(*) FROM messages WHERE run_id = ?1",
        ),
        (
            "totals without threads",
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE unread = 1), SUM(estimated_bytes)
             FROM messages WHERE run_id = ?1",
        ),
        (
            "distinct threads",
            "SELECT COUNT(DISTINCT thread) FROM messages WHERE run_id = ?1",
        ),
        (
            "all senders",
            "SELECT COALESCE(sender, 'unknown'), COUNT(*) FROM messages WHERE run_id = ?1 GROUP BY 1",
        ),
        (
            "top 5 senders",
            "SELECT COALESCE(sender, 'unknown'), COUNT(*) AS n FROM messages WHERE run_id = ?1
             GROUP BY 1 ORDER BY n DESC, 1 LIMIT 5",
        ),
        (
            "search, first 100",
            "SELECT sender, COUNT(*) AS n FROM messages WHERE run_id = ?1
             AND instr(sender, 'list042') > 0 GROUP BY 1 ORDER BY n DESC, 1 LIMIT 100",
        ),
        (
            "months",
            "SELECT COALESCE(strftime('%Y-%m', received / 1000, 'unixepoch'), 'unknown'), COUNT(*)
             FROM messages WHERE run_id = ?1 GROUP BY 1",
        ),
    ];
    for (name, sql) in queries {
        let mut statement = conn.prepare(sql).expect("prepare");
        let ms = time(|| {
            let mut rows = statement.query([&run]).expect("query");
            while rows.next().expect("row").is_some() {}
        });
        println!("  {name:<24} {ms:8.1} ms");
    }
}

fn measure_rule_simulation(engine: &Engine, account: &str) {
    let owner = engine.owner_access();
    let rules = vec![
        Rule {
            id: "protect-small-unread".to_string(),
            when: vec![Condition::Unread(true), Condition::MaxBytesExclusive(8_000)],
            except: Vec::new(),
            action: RuleAction::Protect,
        },
        Rule {
            id: "archive-old-large".to_string(),
            when: vec![Condition::MinAgeDays(365), Condition::MinBytes(20_000)],
            except: vec![Condition::Domain("list000.example.test".to_string())],
            action: RuleAction::Archive,
        },
        Rule {
            id: "archive-list042".to_string(),
            when: vec![
                Condition::Domain("list042.example.test".to_string()),
                Condition::MinAgeDays(90),
            ],
            except: vec![Condition::Unread(true)],
            action: RuleAction::Archive,
        },
        Rule {
            id: "archive-sender0".to_string(),
            when: vec![Condition::Sender(
                "sender00000@list000.example.test".to_string(),
            )],
            except: Vec::new(),
            action: RuleAction::Archive,
        },
    ];
    let mut sim = None;
    let ms = time(|| {
        sim = Some(
            engine
                .simulate_rules(&owner, account, &rules)
                .expect("simulate_rules"),
        );
    });
    let sim = sim.expect("simulation");
    println!(
        "rule simulation ({} rules, {} messages): {ms:8.1} ms \
         (protected={}, protection_unknown={}, archive={}, review={}, incomplete={}, no_match={})",
        rules.len(),
        sim.total,
        sim.outcomes.protected,
        sim.outcomes.protection_unknown,
        sim.outcomes.archive,
        sim.outcomes.review_needed,
        sim.outcomes.incomplete,
        sim.outcomes.no_match,
    );
}

fn main() {
    let args: Vec<usize> = std::env::args()
        .skip(1)
        .map(|a| {
            a.parse()
                .expect("usage: large_mailbox [messages] [senders] [accounts]")
        })
        .collect();
    let arg = |i: usize, default: usize| args.get(i).copied().unwrap_or(default).max(1);
    let (messages, senders, accounts) = (arg(0, 200_000), arg(1, 20_000), arg(2, 3));
    println!("{messages} messages, {senders} senders, {accounts} accounts, encrypted");

    let dir = std::env::temp_dir().join(format!("mailherd-large-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("temporary directory");
    let path = dir.join("large.sqlite");
    {
        let engine = Engine::open_encrypted(&path, &KEY).expect("open");
        for account in 0..accounts {
            let id = format!("account-{account}");
            engine
                .ensure_started(&id, &id, "sample", "first", SAMPLE_CUTOFF)
                .expect("start");
            fill(&engine, account, messages, senders, true);
            if account == 0 {
                measure_overview(&engine, "1 complete account");
            }
        }
        measure_overview(&engine, &format!("{accounts} complete accounts"));
        let owner = engine.owner_access();
        let ms = time(|| drop(engine.report(&owner, "account-0").expect("report")));
        println!("one report: {ms:8.1} ms, made of:");
        measure_queries(&path);
        measure_rule_simulation(&engine, "account-0");
        engine
            .start_inventory("account-0", "again", SAMPLE_CUTOFF)
            .expect("restart");
        fill(&engine, 0, messages, senders, false);
        measure_overview(
            &engine,
            &format!("{accounts} accounts, one being read again"),
        );
        let size = std::fs::metadata(&path).expect("size").len();
        println!("database file: {:.1} MiB", size as f64 / 1_048_576.0);
    }
    std::fs::remove_dir_all(&dir).expect("clean up");
}
