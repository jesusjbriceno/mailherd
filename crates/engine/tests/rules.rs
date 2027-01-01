// Pure rule validation and evaluation tests (MH-P23, T1).
// Ports every applicable case from tools/bench/rules.test.mjs.

use mailherd_engine::{
    Condition, EngineError, MAX_CONDITIONS, MAX_RULE_TEXT_CHARS, MAX_RULES, MS_PER_DAY,
    MessageFact, Rule, RuleAction, RuleOutcome, Tri, evaluate_message, validate_rules,
};

const CUTOFF: i64 = 1_772_323_200_000; // 2026-03-01T00:00:00Z

fn rule(id: &str, action: RuleAction, when: Vec<Condition>) -> Rule {
    Rule {
        id: id.to_string(),
        when,
        except: Vec::new(),
        action,
    }
}

fn offer() -> MessageFact<'static> {
    MessageFact {
        sender: Some("store@example.org"),
        received: Some(CUTOFF - 40 * MS_PER_DAY),
        unread: Some(false),
        estimated_bytes: Some(500),
        starred: None,
    }
}

#[test]
fn protection_wins_in_either_order_and_all_rules_evaluated() {
    let protect = rule(
        "protect-old",
        RuleAction::Protect,
        vec![Condition::MinAgeDays(30)],
    );
    let archive = rule(
        "archive-old",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(30)],
    );
    for rules in [
        vec![protect.clone(), archive.clone()],
        vec![archive, protect],
    ] {
        let eval = evaluate_message(&rules, &offer(), CUTOFF).expect("eval");
        assert_eq!(eval.outcome, RuleOutcome::Protected);
        assert_eq!(eval.trace.len(), 2);
        assert!(eval.trace.iter().all(|t| t.applies == Tri::True));
    }
}

#[test]
fn inclusive_utc_boundary_at_29_and_30_days() {
    let rules = vec![rule(
        "archive-30",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(30)],
    )];
    let d29 = MessageFact {
        received: Some(CUTOFF - 29 * MS_PER_DAY),
        ..offer()
    };
    let d30 = MessageFact {
        received: Some(CUTOFF - 30 * MS_PER_DAY),
        ..offer()
    };
    let d30_minus_1ms = MessageFact {
        received: Some(CUTOFF - 30 * MS_PER_DAY + 1),
        ..offer()
    };
    assert_eq!(
        evaluate_message(&rules, &d29, CUTOFF).unwrap().outcome,
        RuleOutcome::NoMatch
    );
    assert_eq!(
        evaluate_message(&rules, &d30_minus_1ms, CUTOFF)
            .unwrap()
            .outcome,
        RuleOutcome::NoMatch
    );
    assert_eq!(
        evaluate_message(&rules, &d30, CUTOFF).unwrap().outcome,
        RuleOutcome::Archive
    );
}

#[test]
fn missing_or_future_date_is_unknown() {
    let rules = vec![rule(
        "archive-30",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(30)],
    )];
    for received in [None, Some(CUTOFF + 1)] {
        let msg = MessageFact {
            received,
            ..offer()
        };
        let eval = evaluate_message(&rules, &msg, CUTOFF).unwrap();
        assert_eq!(eval.outcome, RuleOutcome::Incomplete);
        assert_eq!(eval.trace[0].applies, Tri::Unknown);
        assert!(eval.trace[0].missing.received);
    }
}

#[test]
fn unknown_size_never_matches_and_zero_is_known() {
    let rules = vec![rule(
        "small-archive",
        RuleAction::Archive,
        vec![Condition::MaxBytesExclusive(100)],
    )];
    let missing = MessageFact {
        estimated_bytes: None,
        ..offer()
    };
    let eval = evaluate_message(&rules, &missing, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::Incomplete);
    assert!(eval.trace[0].missing.estimated_bytes);

    let zero = MessageFact {
        estimated_bytes: Some(0),
        ..offer()
    };
    let eval = evaluate_message(&rules, &zero, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::Archive);
    assert!(!eval.trace[0].missing.estimated_bytes);

    let min_zero = vec![rule(
        "min-zero",
        RuleAction::Archive,
        vec![Condition::MinBytes(0)],
    )];
    assert_eq!(
        evaluate_message(&min_zero, &missing, CUTOFF)
            .unwrap()
            .outcome,
        RuleOutcome::Incomplete
    );
    assert_eq!(
        evaluate_message(&min_zero, &zero, CUTOFF).unwrap().outcome,
        RuleOutcome::Archive
    );
}

#[test]
fn known_star_protects_and_unknown_star_does_not_block() {
    let rules = vec![rule(
        "archive-old",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(30)],
    )];
    let starred = MessageFact {
        starred: Some(true),
        ..offer()
    };
    assert_eq!(
        evaluate_message(&rules, &starred, CUTOFF).unwrap().outcome,
        RuleOutcome::Protected
    );
    let unknown = MessageFact {
        starred: None,
        ..offer()
    };
    assert_eq!(
        evaluate_message(&rules, &unknown, CUTOFF).unwrap().outcome,
        RuleOutcome::Archive
    );
}

#[test]
fn unknown_protection_blocks_matching_archive() {
    let rules = vec![
        rule(
            "protect-small",
            RuleAction::Protect,
            vec![Condition::MaxBytesExclusive(100)],
        ),
        rule(
            "archive-old",
            RuleAction::Archive,
            vec![Condition::MinAgeDays(30)],
        ),
    ];
    let msg = MessageFact {
        estimated_bytes: None,
        ..offer()
    };
    let eval = evaluate_message(&rules, &msg, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::ProtectionUnknown);
    assert_eq!(eval.trace[0].applies, Tri::Unknown);
    assert_eq!(eval.trace[1].applies, Tri::True);
}

#[test]
fn exceptions_are_local_and_unknown_exception_blocks_own_rule() {
    let mut first = rule(
        "archive-a",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(30)],
    );
    first.except = vec![Condition::Unread(true)];
    let second = rule(
        "archive-b",
        RuleAction::Archive,
        vec![Condition::MinBytes(100)],
    );

    // Exempts only the first rule; the second still applies.
    let unread = MessageFact {
        unread: Some(true),
        ..offer()
    };
    let eval = evaluate_message(&[first.clone(), second], &unread, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::Archive);
    assert_eq!(eval.trace[0].matched, Tri::True);
    assert_eq!(eval.trace[0].excepted, Tri::True);
    assert_eq!(eval.trace[0].applies, Tri::False);
    assert_eq!(eval.trace[1].applies, Tri::True);

    // Unknown exception blocks its own rule.
    let unknown_unread = MessageFact {
        unread: None,
        ..offer()
    };
    let eval = evaluate_message(&[first], &unknown_unread, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::Incomplete);
    assert_eq!(eval.trace[0].matched, Tri::True);
    assert_eq!(eval.trace[0].excepted, Tri::Unknown);
    assert_eq!(eval.trace[0].applies, Tri::Unknown);
    assert!(eval.trace[0].missing.unread);
}

#[test]
fn unknown_and_false_short_circuits_and_or_exception_true_wins() {
    let rules = vec![
        rule(
            "protect-never",
            RuleAction::Protect,
            vec![
                Condition::MaxBytesExclusive(100),
                Condition::MinAgeDays(999),
            ],
        ),
        Rule {
            id: "archive-except".to_string(),
            when: vec![Condition::MinAgeDays(30)],
            except: vec![Condition::MaxBytesExclusive(100), Condition::Unread(false)],
            action: RuleAction::Archive,
        },
    ];
    let msg = MessageFact {
        estimated_bytes: None,
        unread: Some(false),
        ..offer()
    };
    let eval = evaluate_message(&rules, &msg, CUTOFF).unwrap();
    // false AND unknown = false (does not trigger protection-unknown)
    assert_eq!(eval.trace[0].applies, Tri::False);
    // unknown OR true = true (exception exempts rule)
    assert_eq!(eval.trace[1].excepted, Tri::True);
    assert_eq!(eval.trace[1].applies, Tri::False);
    assert_eq!(eval.outcome, RuleOutcome::NoMatch);
}

#[test]
fn one_archive_applied_plus_another_unknown_needs_review() {
    let rules = vec![
        rule(
            "archive-old",
            RuleAction::Archive,
            vec![Condition::MinAgeDays(30)],
        ),
        rule(
            "archive-small",
            RuleAction::Archive,
            vec![Condition::MaxBytesExclusive(100)],
        ),
    ];
    let msg = MessageFact {
        estimated_bytes: None,
        ..offer()
    };
    let eval = evaluate_message(&rules, &msg, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::ReviewNeeded);
    assert_eq!(eval.trace[0].applies, Tri::True);
    assert_eq!(eval.trace[1].applies, Tri::Unknown);
}

#[test]
fn multiple_archive_rules_all_applying_produce_archive() {
    let rules = vec![
        rule(
            "archive-old",
            RuleAction::Archive,
            vec![Condition::MinAgeDays(30)],
        ),
        rule(
            "archive-sender",
            RuleAction::Archive,
            vec![Condition::Sender("store@example.org".into())],
        ),
    ];
    let eval = evaluate_message(&rules, &offer(), CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::Archive);
    assert_eq!(eval.trace.len(), 2);
    assert!(eval.trace.iter().all(|t| t.applies == Tri::True));
}

#[test]
fn sender_and_domain_ignore_case_unicode_and_require_at_sign() {
    let sender_rule = rule(
        "unicode-sender",
        RuleAction::Archive,
        vec![Condition::Sender("Ångström@Éxample.ORG".into())],
    );
    let domain_rule = rule(
        "unicode-domain",
        RuleAction::Archive,
        vec![Condition::Domain("ÉXAMPLE.ORG".into())],
    );
    let matching = MessageFact {
        sender: Some("ångström@éxample.org"),
        ..offer()
    };
    let eval = evaluate_message(&[sender_rule, domain_rule.clone()], &matching, CUTOFF).unwrap();
    assert_eq!(eval.outcome, RuleOutcome::Archive);
    assert!(eval.trace.iter().all(|t| t.applies == Tri::True));

    // Last '@' wins; no subdomains.
    let multi_at = MessageFact {
        sender: Some("a@b@éxample.org"),
        ..offer()
    };
    assert_eq!(
        evaluate_message(std::slice::from_ref(&domain_rule), &multi_at, CUTOFF)
            .unwrap()
            .outcome,
        RuleOutcome::Archive
    );
    let sub = MessageFact {
        sender: Some("user@sub.éxample.org"),
        ..offer()
    };
    assert_eq!(
        evaluate_message(std::slice::from_ref(&domain_rule), &sub, CUTOFF)
            .unwrap()
            .outcome,
        RuleOutcome::NoMatch
    );

    // Missing '@' or empty domain is unknown.
    for bad in ["no-at-sign", "trailing@", "space@   ", ""] {
        let msg = MessageFact {
            sender: Some(bad),
            ..offer()
        };
        let eval = evaluate_message(std::slice::from_ref(&domain_rule), &msg, CUTOFF).unwrap();
        assert_eq!(eval.outcome, RuleOutcome::Incomplete, "sender={bad:?}");
        assert!(eval.trace[0].missing.domain);
    }
}

#[test]
fn deterministic_evaluation_does_not_mutate_input() {
    let rules = vec![rule(
        "archive-old",
        RuleAction::Archive,
        vec![Condition::MinAgeDays(30)],
    )];
    let msg = offer();
    let first = evaluate_message(&rules, &msg, CUTOFF).unwrap();
    let second = evaluate_message(&rules, &msg, CUTOFF).unwrap();
    assert_eq!(first, second);
}

#[test]
fn validation_rejects_invalid_sets_without_echoing_user_text() {
    let secret = "SECRET-USER-TEXT-123";
    let base = rule("ok-1", RuleAction::Archive, vec![Condition::MinAgeDays(30)]);
    let too_long: String = "a".repeat(MAX_RULE_TEXT_CHARS + 1);
    let too_many_rules: Vec<Rule> = (0..=MAX_RULES)
        .map(|i| {
            rule(
                &format!("r-{i}"),
                RuleAction::Archive,
                vec![Condition::Unread(true)],
            )
        })
        .collect();
    let too_many_when = rule(
        "many-when",
        RuleAction::Archive,
        vec![Condition::Unread(true); MAX_CONDITIONS + 1],
    );
    let mut too_many_except = base.clone();
    too_many_except.except = vec![Condition::Unread(false); MAX_CONDITIONS + 1];

    let cases = [
        ("empty rules", vec![]),
        ("too many rules", too_many_rules),
        ("duplicate id", vec![base.clone(), base.clone()]),
        (
            "bad id chars",
            vec![rule(
                secret,
                RuleAction::Archive,
                vec![Condition::Unread(true)],
            )],
        ),
        (
            "empty id",
            vec![rule("", RuleAction::Archive, vec![Condition::Unread(true)])],
        ),
        (
            "long id",
            vec![rule(
                &too_long,
                RuleAction::Archive,
                vec![Condition::Unread(true)],
            )],
        ),
        (
            "empty when",
            vec![rule("empty", RuleAction::Protect, vec![])],
        ),
        ("too many when", vec![too_many_when]),
        ("too many except", vec![too_many_except]),
        (
            "blank sender",
            vec![rule(
                "b1",
                RuleAction::Archive,
                vec![Condition::Sender("   ".into())],
            )],
        ),
        (
            "long sender",
            vec![rule(
                "b2",
                RuleAction::Archive,
                vec![Condition::Sender(format!("{secret}{too_long}"))],
            )],
        ),
        (
            "blank domain",
            vec![rule(
                "b3",
                RuleAction::Archive,
                vec![Condition::Domain("".into())],
            )],
        ),
        (
            "long domain",
            vec![rule(
                "b4",
                RuleAction::Archive,
                vec![Condition::Domain(format!("{secret}{too_long}"))],
            )],
        ),
    ];

    for (name, invalid) in cases {
        let err = validate_rules(&invalid).expect_err(name);
        assert!(matches!(err, EngineError::Invalid(_)), "{name}: {err}");
        let msg = err.to_string();
        assert!(!msg.contains(secret), "{name} leaked secret text: {msg}");
        assert!(!msg.contains(&too_long), "{name} leaked long text");
    }
}

#[test]
fn protection_uses_unicode_case_folding_not_only_lowercase() {
    for (rule_text, mail_text) in [
        ("Σ@example.org", "ς@example.org"),
        ("ς@example.org", "σ@example.org"),
        ("straße@example.org", "STRASSE@EXAMPLE.ORG"),
        // A letter outside ASCII can fold to one inside it, on either side.
        ("\u{212a}ate@example.org", "kate@example.org"),
        ("kate@example.org", "\u{212a}ATE@example.org"),
    ] {
        let sender = |text: &str| vec![Condition::Sender(text.into())];
        let domain = |text: &str| vec![Condition::Domain(text.replace("@example.org", ""))];
        let host = format!("a@{}", mail_text.split('@').next().unwrap());
        for (when, from) in [
            (sender(rule_text), mail_text),
            (domain(rule_text), host.as_str()),
        ] {
            let rules = [
                rule("protect", RuleAction::Protect, when),
                rule(
                    "archive",
                    RuleAction::Archive,
                    vec![Condition::MinAgeDays(1)],
                ),
            ];
            let message = MessageFact {
                sender: Some(from),
                ..offer()
            };
            assert_eq!(
                evaluate_message(&rules, &message, CUTOFF).unwrap().outcome,
                RuleOutcome::Protected,
                "{rule_text} against {from}"
            );
        }
    }
    let other = [rule(
        "archive",
        RuleAction::Archive,
        vec![Condition::Sender("ı@example.org".into())],
    )];
    for from in ["i@example.org", "I@example.org"] {
        let message = MessageFact {
            sender: Some(from),
            ..offer()
        };
        assert_eq!(
            evaluate_message(&other, &message, CUTOFF).unwrap().outcome,
            RuleOutcome::NoMatch
        );
    }
}
