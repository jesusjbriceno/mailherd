// Integration tests for Engine::simulate_rules (MH-P23, T2).
mod common;

use common::*;
use mailherd_engine::{
    Condition, EngineError, MS_PER_DAY, Metadata, RULE_EXAMPLES_LIMIT, Rule, RuleAction,
    SyntheticProvider,
};

fn rule(id: &str, action: RuleAction, when: Vec<Condition>) -> Rule {
    Rule {
        id: id.to_string(),
        when,
        except: Vec::new(),
        action,
    }
}

fn fill_account(engine: &mailherd_engine::Engine, account: &str, rows: Vec<Metadata>) {
    let mut provider = SyntheticProvider::from_rows(rows, 50);
    while !engine.step(account, &mut provider, T0).unwrap().complete {}
}

#[test]
fn counts_add_up_to_total_and_warns_about_unknown_stars() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A");
    while !engine.step("A", &mut provider, T0).unwrap().complete {}

    let rules = vec![
        rule(
            "protect-build",
            RuleAction::Protect,
            vec![Condition::Sender("build@example.org".into())],
        ),
        rule(
            "archive-store",
            RuleAction::Archive,
            vec![
                Condition::Domain("example.org".into()),
                Condition::MinAgeDays(10),
            ],
        ),
    ];
    let sim = engine
        .simulate_rules(&engine.owner_access(), "A", &rules)
        .expect("simulate");

    assert_eq!(sim.account, "A");
    assert_eq!(sim.status, "complete");
    assert!(sim.complete);
    assert!(!sim.from_published);
    assert!(!sim.starred_known);
    assert_eq!(sim.cutoff, CUTOFF);
    assert_eq!(sim.total, 12);
    assert_eq!(sim.outcomes.total(), sim.total);
    assert_eq!(sim.outcomes.protected, 4);
    assert_eq!(sim.rules.len(), 2);
    assert_eq!(sim.rules[0].applied, 4);
}

#[test]
fn accounts_are_isolated_and_unknown_account_is_denied() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    setup_account(&engine, "B");
    let mut pa = SyntheticProvider::csv("A");
    let mut pb = SyntheticProvider::csv("B");
    while !engine.step("A", &mut pa, T0).unwrap().complete {}
    while !engine.step("B", &mut pb, T0).unwrap().complete {}

    let rules = vec![rule(
        "archive-store",
        RuleAction::Archive,
        vec![Condition::Sender("store@example.org".into())],
    )];
    let owner = engine.owner_access();
    let sim_a = engine.simulate_rules(&owner, "A", &rules).unwrap();
    let sim_b = engine.simulate_rules(&owner, "B", &rules).unwrap();
    assert_eq!(sim_a.total, 12);
    assert_eq!(sim_b.total, 2);
    assert_eq!(sim_a.outcomes.total(), sim_a.total);
    assert_eq!(sim_b.outcomes.total(), sim_b.total);

    assert_eq!(
        engine.simulate_rules(&owner, "missing", &rules),
        Err(EngineError::Denied)
    );
}

#[test]
fn chooses_published_when_disconnected_and_current_when_connected() {
    let db = TempDb::new();
    let engine = db.engine();
    let generation = setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A");
    while !engine.step("A", &mut provider, T0).unwrap().complete {}

    let rules = vec![rule(
        "archive-all",
        RuleAction::Archive,
        vec![Condition::Domain("example.org".into())],
    )];
    let owner = engine.owner_access();

    // Connected: uses current run.
    let connected = engine.simulate_rules(&owner, "A", &rules).unwrap();
    assert!(!connected.from_published);
    assert_eq!(connected.total, 12);

    // A rebuild with a later cutoff, started while connected: uses the current, empty run.
    let later = CUTOFF + 365 * MS_PER_DAY;
    engine.start_inventory("A", "rebuild", later).unwrap();
    let rebuilding = engine.simulate_rules(&owner, "A", &rules).unwrap();
    assert!(!rebuilding.from_published);
    assert_eq!(rebuilding.total, 0);
    assert_eq!(rebuilding.cutoff, later);

    // Disconnect: falls back to published run like account_detail.
    engine.disconnect("A", generation).unwrap();
    let disconnected = engine.simulate_rules(&owner, "A", &rules).unwrap();
    assert!(disconnected.from_published);
    assert_eq!(disconnected.total, 12);
    assert_eq!(disconnected.status, "complete");
    assert!(disconnected.complete);

    // Ages count up to the cutoff of the run shown, not of the newer one.
    assert_eq!(disconnected.cutoff, CUTOFF);
    let old = vec![rule(
        "archive-old",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(365)],
    )];
    let aged = engine.simulate_rules(&owner, "A", &old).unwrap();
    assert_eq!(aged.outcomes.archive, 0);
}

#[test]
fn account_without_run_returns_pending_zeros() {
    let db = TempDb::new();
    let engine = db.engine();
    engine
        .add_account("empty", "Empty", "synthetic", None)
        .unwrap();
    let rules = vec![rule(
        "r1",
        RuleAction::Archive,
        vec![Condition::Unread(true)],
    )];
    let sim = engine
        .simulate_rules(&engine.owner_access(), "empty", &rules)
        .unwrap();
    assert_eq!(sim.account, "empty");
    assert_eq!(sim.status, "pending");
    assert!(!sim.complete);
    assert!(!sim.from_published);
    assert!(!sim.starred_known);
    assert_eq!(sim.total, 0);
    assert_eq!(sim.outcomes.total(), 0);
    assert_eq!(sim.rules.len(), 1);
    assert_eq!(sim.rules[0].applied, 0);
    assert!(sim.examples.archive.is_empty());
}

#[test]
fn examples_are_capped_and_ordered_newest_first_unknown_last() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");

    let mut rows = Vec::new();
    for i in 0..30 {
        rows.push(Metadata {
            id: format!("m-{i:02}"),
            thread: Some(format!("t-{i:02}")),
            sender: Some(format!("s{i:02}@example.org")),
            received: if i < 5 {
                None
            } else {
                Some(CUTOFF - i64::from(i) * MS_PER_DAY)
            },
            unread: Some(true),
            estimated_bytes: Some(100),
        });
    }
    fill_account(&engine, "A", rows);

    let rules = vec![rule(
        "archive-unread",
        RuleAction::Archive,
        vec![Condition::Unread(true)],
    )];
    let sim = engine
        .simulate_rules(&engine.owner_access(), "A", &rules)
        .unwrap();
    assert_eq!(sim.outcomes.archive, 30);
    assert_eq!(sim.examples.archive.len(), RULE_EXAMPLES_LIMIT);

    // Newest first (i = 5 is newest: CUTOFF - 5 days, i = 24 is 20th).
    let first = &sim.examples.archive[0];
    let last = &sim.examples.archive[RULE_EXAMPLES_LIMIT - 1];
    assert_eq!(first.received, Some(CUTOFF - 5 * MS_PER_DAY));
    assert_eq!(last.received, Some(CUTOFF - 24 * MS_PER_DAY));
    assert_eq!(first.applied_rules, vec!["archive-unread"]);

    // Verify unknown dates go last when fewer than limit match.
    let small_rows = vec![
        Metadata {
            id: "unknown-date".into(),
            thread: Some("t1".into()),
            sender: Some("a@example.org".into()),
            received: None,
            unread: Some(false),
            estimated_bytes: Some(10),
        },
        Metadata {
            id: "known-date".into(),
            thread: Some("t2".into()),
            sender: Some("b@example.org".into()),
            received: Some(CUTOFF - 10 * MS_PER_DAY),
            unread: Some(false),
            estimated_bytes: Some(10),
        },
    ];
    setup_account(&engine, "B");
    fill_account(&engine, "B", small_rows);
    let read_rule = vec![rule(
        "archive-read",
        RuleAction::Archive,
        vec![Condition::Unread(false)],
    )];
    let sim_b = engine
        .simulate_rules(&engine.owner_access(), "B", &read_rule)
        .unwrap();
    assert_eq!(sim_b.examples.archive.len(), 2);
    assert!(sim_b.examples.archive[0].received.is_some());
    assert!(sim_b.examples.archive[1].received.is_none());
}

#[test]
fn unknown_values_report_missing_counts_and_outcomes() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    fill_account(
        &engine,
        "A",
        vec![Metadata {
            id: "missing-all".into(),
            thread: Some("t1".into()),
            sender: None,
            received: None,
            unread: None,
            estimated_bytes: None,
        }],
    );

    let rules = vec![
        rule(
            "archive-old",
            RuleAction::Archive,
            vec![
                Condition::Domain("example.org".into()),
                Condition::MinAgeDays(10),
                Condition::Unread(false),
                Condition::MinBytes(1),
            ],
        ),
        rule(
            "archive-sender",
            RuleAction::Archive,
            vec![Condition::Sender("a@example.org".into())],
        ),
    ];
    let sim = engine
        .simulate_rules(&engine.owner_access(), "A", &rules)
        .unwrap();
    assert_eq!(sim.outcomes.incomplete, 1);
    assert_eq!(sim.outcomes.total(), 1);
    assert_eq!(sim.rules[0].unknown, 1);
    assert_eq!(sim.rules[0].missing.domain, 1);
    assert_eq!(sim.rules[0].missing.received, 1);
    assert_eq!(sim.rules[0].missing.unread, 1);
    assert_eq!(sim.rules[0].missing.estimated_bytes, 1);
    assert_eq!(sim.rules[1].missing.sender, 1);
}

#[test]
fn simulation_leaves_stored_database_unchanged() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let mut provider = SyntheticProvider::csv("A");
    while !engine.step("A", &mut provider, T0).unwrap().complete {}
    drop(engine);

    let before = std::fs::read(&db.path).expect("read db before");
    let engine = db.engine();
    let rules = vec![rule(
        "archive-all",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(1)],
    )];
    let _ = engine
        .simulate_rules(&engine.owner_access(), "A", &rules)
        .expect("simulate");
    drop(engine);
    let after = std::fs::read(&db.path).expect("read db after");
    assert_eq!(before, after);
}

#[test]
fn rule_figures_tell_matches_exceptions_and_unknowns_apart() {
    let db = TempDb::new();
    let engine = db.engine();
    setup_account(&engine, "A");
    let row = |id: &str, sender: &str, bytes: Option<u64>| Metadata {
        id: id.into(),
        thread: None,
        sender: Some(sender.into()),
        received: Some(CUTOFF),
        unread: Some(false),
        estimated_bytes: bytes,
    };
    fill_account(
        &engine,
        "A",
        vec![
            row("m1", "a@example.org", Some(10)),
            row("m2", "keep@example.org", Some(10)),
            row("m3", "b@example.org", None),
            row("m4", "a@example.net", None),
        ],
    );
    let mut archive = rule(
        "archive-domain",
        RuleAction::Archive,
        vec![Condition::Domain("example.org".into())],
    );
    archive.except = vec![
        Condition::Sender("keep@example.org".into()),
        Condition::MinBytes(100),
    ];
    let sim = engine
        .simulate_rules(&engine.owner_access(), "A", &[archive])
        .unwrap();
    let stats = &sim.rules[0];
    assert_eq!(
        (stats.matched, stats.exempted, stats.applied, stats.unknown),
        (3, 1, 1, 1)
    );
    assert_eq!(
        (
            sim.outcomes.archive,
            sim.outcomes.incomplete,
            sim.outcomes.no_match
        ),
        (1, 1, 2)
    );
    assert_eq!(
        sim.examples.incomplete[0].unknown_rules,
        vec!["archive-domain"]
    );
}
