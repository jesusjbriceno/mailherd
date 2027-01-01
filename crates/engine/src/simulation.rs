//! Read-only simulation of a rule set over one inventory (MH-P23).
//!
//! Only counts and a few examples are kept, so memory does not grow with the
//! mailbox. Nothing here can execute a proposal.

use crate::rules::{
    CompiledRule, MessageFact, MissingFields, OutcomeFlags, RuleAction, RuleOutcome, Tri,
    extract_domain,
};
use serde::Serialize;
use std::cmp::Reverse;

pub const RULE_EXAMPLES_LIMIT: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingFieldCounts {
    pub sender: u64,
    pub domain: u64,
    pub received: u64,
    pub unread: u64,
    pub estimated_bytes: u64,
}

impl MissingFieldCounts {
    fn add(&mut self, fields: MissingFields) {
        self.sender += u64::from(fields.sender);
        self.domain += u64::from(fields.domain);
        self.received += u64::from(fields.received);
        self.unread += u64::from(fields.unread);
        self.estimated_bytes += u64::from(fields.estimated_bytes);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeCounts {
    pub protected: u64,
    pub protection_unknown: u64,
    pub archive: u64,
    pub review_needed: u64,
    pub incomplete: u64,
    pub no_match: u64,
}

impl OutcomeCounts {
    pub fn total(&self) -> u64 {
        self.protected
            + self.protection_unknown
            + self.archive
            + self.review_needed
            + self.incomplete
            + self.no_match
    }

    fn inc(&mut self, outcome: RuleOutcome) {
        match outcome {
            RuleOutcome::Protected => self.protected += 1,
            RuleOutcome::ProtectionUnknown => self.protection_unknown += 1,
            RuleOutcome::Archive => self.archive += 1,
            RuleOutcome::ReviewNeeded => self.review_needed += 1,
            RuleOutcome::Incomplete => self.incomplete += 1,
            RuleOutcome::NoMatch => self.no_match += 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleStats {
    pub id: String,
    pub action: RuleAction,
    pub matched: u64,
    pub exempted: u64,
    pub applied: u64,
    pub unknown: u64,
    pub missing: MissingFieldCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleExample {
    pub sender: Option<String>,
    pub received: Option<i64>,
    pub unread: Option<bool>,
    pub estimated_bytes: Option<u64>,
    pub applied_rules: Vec<String>,
    pub unknown_rules: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeExamples {
    pub protected: Vec<RuleExample>,
    pub protection_unknown: Vec<RuleExample>,
    pub archive: Vec<RuleExample>,
    pub review_needed: Vec<RuleExample>,
    pub incomplete: Vec<RuleExample>,
    pub no_match: Vec<RuleExample>,
}

impl OutcomeExamples {
    fn bucket_mut(&mut self, outcome: RuleOutcome) -> &mut Vec<RuleExample> {
        match outcome {
            RuleOutcome::Protected => &mut self.protected,
            RuleOutcome::ProtectionUnknown => &mut self.protection_unknown,
            RuleOutcome::Archive => &mut self.archive,
            RuleOutcome::ReviewNeeded => &mut self.review_needed,
            RuleOutcome::Incomplete => &mut self.incomplete,
            RuleOutcome::NoMatch => &mut self.no_match,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleSimulation {
    pub account: String,
    pub status: String,
    pub complete: bool,
    pub cutoff: i64,
    pub from_published: bool,
    /// Always `false` until starred state is stored (S7, D6).
    pub starred_known: bool,
    pub total: u64,
    pub outcomes: OutcomeCounts,
    pub rules: Vec<RuleStats>,
    pub examples: OutcomeExamples,
}

impl RuleSimulation {
    pub(crate) fn empty(account: &str, rules: &[CompiledRule]) -> Self {
        Self {
            account: account.to_string(),
            status: "pending".to_string(),
            complete: false,
            cutoff: 0,
            from_published: false,
            starred_known: false,
            total: 0,
            outcomes: OutcomeCounts::default(),
            rules: empty_rule_stats(rules),
            examples: OutcomeExamples::default(),
        }
    }
}

fn empty_rule_stats(rules: &[CompiledRule]) -> Vec<RuleStats> {
    rules
        .iter()
        .map(|r| RuleStats {
            id: r.id.clone(),
            action: r.action,
            matched: 0,
            exempted: 0,
            applied: 0,
            unknown: 0,
            missing: MissingFieldCounts::default(),
        })
        .collect()
}

/// Deterministic order for examples: newest first, unknown dates last, then
/// by sender, read state and size.
type OrderKey<'a> = (
    Reverse<Option<i64>>,
    bool,
    Option<&'a str>,
    Reverse<Option<bool>>,
    Reverse<Option<u64>>,
);

fn order_key<'a>(msg: &MessageFact<'a>) -> OrderKey<'a> {
    (
        Reverse(msg.received),
        msg.sender.is_none(),
        msg.sender,
        Reverse(msg.unread),
        Reverse(msg.estimated_bytes),
    )
}

impl RuleExample {
    fn order_key(&self) -> OrderKey<'_> {
        order_key(&MessageFact {
            sender: self.sender.as_deref(),
            received: self.received,
            unread: self.unread,
            estimated_bytes: self.estimated_bytes,
            starred: None,
        })
    }
}

/// Streaming accumulator used by `Engine::simulate_rules` to keep memory bounded.
pub(crate) struct SimulationAccumulator<'a> {
    rules: &'a [CompiledRule],
    cutoff: i64,
    total: u64,
    outcomes: OutcomeCounts,
    stats: Vec<RuleStats>,
    examples: OutcomeExamples,
    /// Scratch buffer reused across rows to avoid per-message allocations.
    scratch_applies: Vec<Tri>,
}

impl<'a> SimulationAccumulator<'a> {
    pub(crate) fn new(rules: &'a [CompiledRule], cutoff: i64) -> Self {
        Self {
            rules,
            cutoff,
            total: 0,
            outcomes: OutcomeCounts::default(),
            stats: empty_rule_stats(rules),
            examples: OutcomeExamples::default(),
            scratch_applies: Vec::with_capacity(rules.len()),
        }
    }

    pub(crate) fn observe(&mut self, msg: &MessageFact<'_>) {
        self.total += 1;
        let domain = extract_domain(msg.sender);
        let mut flags = OutcomeFlags::new(msg.starred == Some(true));
        self.scratch_applies.clear();
        for (rule, stat) in self.rules.iter().zip(&mut self.stats) {
            let (matched, excepted, applies, missing) = rule.eval(msg, domain, self.cutoff);
            if matched == Tri::True {
                stat.matched += 1;
                if excepted == Tri::True {
                    stat.exempted += 1;
                }
            }
            match applies {
                Tri::True => stat.applied += 1,
                Tri::Unknown => stat.unknown += 1,
                Tri::False => {}
            }
            stat.missing.add(missing);
            flags.record(rule.action, applies);
            self.scratch_applies.push(applies);
        }
        let outcome = flags.outcome();
        self.outcomes.inc(outcome);
        self.maybe_keep_example(outcome, msg);
    }

    fn maybe_keep_example(&mut self, outcome: RuleOutcome, msg: &MessageFact<'_>) {
        let bucket = self.examples.bucket_mut(outcome);
        if bucket.len() == RULE_EXAMPLES_LIMIT {
            let last = &bucket[RULE_EXAMPLES_LIMIT - 1];
            if order_key(msg) >= last.order_key() {
                return;
            }
        }
        let mut applied_rules = Vec::new();
        let mut unknown_rules = Vec::new();
        for (rule, applies) in self.rules.iter().zip(&self.scratch_applies) {
            match applies {
                Tri::True => applied_rules.push(rule.id.clone()),
                Tri::Unknown => unknown_rules.push(rule.id.clone()),
                Tri::False => {}
            }
        }
        let example = RuleExample {
            sender: msg.sender.map(str::to_string),
            received: msg.received,
            unread: msg.unread,
            estimated_bytes: msg.estimated_bytes,
            applied_rules,
            unknown_rules,
        };
        let pos = bucket.partition_point(|item| item.order_key() < example.order_key());
        bucket.insert(pos, example);
        bucket.truncate(RULE_EXAMPLES_LIMIT);
    }

    pub(crate) fn finish(
        self,
        account: &str,
        status: &str,
        complete: bool,
        from_published: bool,
    ) -> RuleSimulation {
        RuleSimulation {
            account: account.to_string(),
            status: status.to_string(),
            complete,
            cutoff: self.cutoff,
            from_published,
            starred_known: false,
            total: self.total,
            outcomes: self.outcomes,
            rules: self.stats,
            examples: self.examples,
        }
    }
}
