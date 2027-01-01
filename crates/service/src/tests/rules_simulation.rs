// Tests for the rule simulation as the window asks for it (MH-P23, T3).
use super::inventory_detail::{commit, meta, test_service};
use super::*;
use serde_json::json;

fn rules(value: serde_json::Value) -> Vec<Rule> {
    serde_json::from_value(value).expect("rules")
}

fn service_with_mail(dir: &TempDir) -> Service {
    let (service, engine) = test_service(dir);
    engine
        .add_account("A", "Personal", SAMPLE_PROVIDER, None)
        .expect("add");
    engine.authorize("A", None).expect("auth");
    engine
        .start_inventory("A", "r1", SAMPLE_CUTOFF)
        .expect("start");
    let at = Some(SAMPLE_CUTOFF);
    let messages = vec![
        meta("1", Some("store@example.org"), at),
        meta("2", Some("build@example.org"), at),
        meta("3", Some("store@example.net"), at),
    ];
    commit(&engine, "A", messages, None);
    service
}

#[test]
fn window_rules_are_simulated_and_reported_with_stable_names() {
    let dir = TempDir::new();
    let service = service_with_mail(&dir);
    let result = service
        .simulate_rules(
            "A",
            rules(json!([
                {"id": "regla-1", "action": "archive",
                 "when": [{"domain": " @Example.ORG "}, {"minAgeDays": 0}],
                 "except": [{"sender": " BUILD@example.org "}, {"unread": true}]},
                {"id": "regla-2", "action": "protect",
                 "when": [{"minBytes": 1}, {"maxBytesExclusive": 2}]}
            ])),
        )
        .expect("simulate");
    // Spaces, capitals and the @ of a domain do not change what the user meant.
    let stats = &result.rules[0];
    assert_eq!((stats.matched, stats.exempted, stats.applied), (2, 1, 1));

    let value = serde_json::to_value(&result).expect("json");
    assert_eq!(value["starredKnown"], json!(false));
    assert_eq!(value["fromPublished"], json!(false));
    for name in [
        "protected",
        "protectionUnknown",
        "archive",
        "reviewNeeded",
        "incomplete",
        "noMatch",
    ] {
        assert!(value["outcomes"][name].is_u64(), "{name}");
        assert!(value["examples"][name].is_array(), "{name}");
    }
    assert!(value["rules"][0]["missing"]["estimatedBytes"].is_u64());
    let example = &value["examples"]["archive"][0];
    assert_eq!(example["appliedRules"], json!(["regla-1"]));
    assert!(example.get("estimatedBytes").is_some());
    assert!(example.get("id").is_none());
}

#[test]
fn invalid_rules_and_unknown_accounts_are_refused() {
    let dir = TempDir::new();
    let service = service_with_mail(&dir);
    let simulate = |account: &str, value| service.simulate_rules(account, rules(value));
    let code = |result: Result<RuleSimulation, ServiceError>| result.expect_err("refused").code();
    assert_eq!(code(simulate("A", json!([]))), "invalid");
    for text in ["  ", "@"] {
        let value = json!([{"id": "r", "action": "archive", "when": [{"domain": text}]}]);
        assert_eq!(code(simulate("A", value)), "invalid");
    }
    let valid = json!([{"id": "r", "action": "archive", "when": [{"unread": false}]}]);
    assert_eq!(code(simulate("missing", valid)), "denied");
}

#[test]
fn rules_reject_unknown_actions_conditions_and_fields() {
    for value in [
        json!([{"id": "r", "action": "delete", "when": [{"unread": false}]}]),
        json!([{"id": "r", "action": "archive", "when": [{"subject": "x"}]}]),
        json!([{"id": "r", "action": "archive", "when": [{"unread": false}], "execute": true}]),
    ] {
        assert!(serde_json::from_value::<Vec<Rule>>(value).is_err());
    }
}
