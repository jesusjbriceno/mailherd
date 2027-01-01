//! Pure, read-only rule validation, and evaluation (MH-P23).
//!
//! No SQL, no clock and no execution path. Mail text and rule texts are
//! untrusted inputs; validation errors are fixed strings only.

use crate::engine::EngineError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_RULES: usize = 100;
pub const MAX_CONDITIONS: usize = 20;
pub const MAX_RULE_TEXT_CHARS: usize = 160;
pub const MS_PER_DAY: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleAction {
    Protect,
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Condition {
    Sender(String),
    Domain(String),
    MinAgeDays(u32),
    Unread(bool),
    MinBytes(u64),
    MaxBytesExclusive(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub when: Vec<Condition>,
    #[serde(default)]
    pub except: Vec<Condition>,
    pub action: RuleAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleOutcome {
    Protected,
    ProtectionUnknown,
    Archive,
    ReviewNeeded,
    Incomplete,
    NoMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    True,
    False,
    Unknown,
}

impl Tri {
    fn from_bool(value: bool) -> Self {
        if value { Tri::True } else { Tri::False }
    }

    fn invert(self) -> Self {
        match self {
            Tri::True => Tri::False,
            Tri::False => Tri::True,
            Tri::Unknown => Tri::Unknown,
        }
    }
}

/// Message facts used by the pure rule evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageFact<'a> {
    pub sender: Option<&'a str>,
    pub received: Option<i64>,
    pub unread: Option<bool>,
    pub estimated_bytes: Option<u64>,
    /// Stored inventories do not record stars yet; pass `None` (S7).
    pub starred: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingFields {
    pub sender: bool,
    pub domain: bool,
    pub received: bool,
    pub unread: bool,
    pub estimated_bytes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleTrace {
    pub id: String,
    pub action: RuleAction,
    pub matched: Tri,
    pub excepted: Tri,
    pub applies: Tri,
    pub missing: MissingFields,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageEval {
    pub outcome: RuleOutcome,
    pub trace: Vec<RuleTrace>,
}

enum CompiledCondition {
    Sender(String),
    Domain(String),
    MinAgeDays(i64),
    Unread(bool),
    MinBytes(u64),
    MaxBytesExclusive(u64),
}

impl CompiledCondition {
    fn compile(cond: &Condition) -> Result<Self, EngineError> {
        Ok(match cond {
            Condition::Sender(text) => {
                check_text(text)?;
                CompiledCondition::Sender(fold_case(text))
            }
            Condition::Domain(text) => {
                check_text(text)?;
                CompiledCondition::Domain(fold_case(text))
            }
            Condition::MinAgeDays(days) => CompiledCondition::MinAgeDays(i64::from(*days)),
            Condition::Unread(v) => CompiledCondition::Unread(*v),
            Condition::MinBytes(v) => CompiledCondition::MinBytes(*v),
            Condition::MaxBytesExclusive(v) => CompiledCondition::MaxBytesExclusive(*v),
        })
    }

    fn eval(
        &self,
        msg: &MessageFact<'_>,
        domain: Option<&str>,
        cutoff: i64,
        missing: &mut MissingFields,
    ) -> Tri {
        match self {
            CompiledCondition::Sender(folded) => match msg.sender {
                Some(s) if !s.trim().is_empty() => Tri::from_bool(eq_ignore_case(s, folded)),
                _ => {
                    missing.sender = true;
                    Tri::Unknown
                }
            },
            CompiledCondition::Domain(folded) => match domain {
                Some(d) => Tri::from_bool(eq_ignore_case(d, folded)),
                None => {
                    missing.domain = true;
                    Tri::Unknown
                }
            },
            CompiledCondition::MinAgeDays(days) => match msg.received.and_then(|at| {
                if at > cutoff {
                    None
                } else {
                    cutoff.checked_sub(at)
                }
            }) {
                Some(delta_ms) => Tri::from_bool(delta_ms / MS_PER_DAY >= *days),
                None => {
                    missing.received = true;
                    Tri::Unknown
                }
            },
            CompiledCondition::Unread(expected) => match msg.unread {
                Some(actual) => Tri::from_bool(actual == *expected),
                None => {
                    missing.unread = true;
                    Tri::Unknown
                }
            },
            CompiledCondition::MinBytes(min) => match msg.estimated_bytes {
                Some(bytes) => Tri::from_bool(bytes >= *min),
                None => {
                    missing.estimated_bytes = true;
                    Tri::Unknown
                }
            },
            CompiledCondition::MaxBytesExclusive(max) => match msg.estimated_bytes {
                Some(bytes) => Tri::from_bool(bytes < *max),
                None => {
                    missing.estimated_bytes = true;
                    Tri::Unknown
                }
            },
        }
    }
}

pub(crate) struct CompiledRule {
    pub(crate) id: String,
    when: Vec<CompiledCondition>,
    except: Vec<CompiledCondition>,
    pub(crate) action: RuleAction,
}

impl CompiledRule {
    pub(crate) fn eval(
        &self,
        msg: &MessageFact<'_>,
        domain: Option<&str>,
        cutoff: i64,
    ) -> (Tri, Tri, Tri, MissingFields) {
        let mut missing = MissingFields::default();
        let matched = eval_all(&self.when, msg, domain, cutoff, &mut missing);
        let excepted = eval_any(&self.except, msg, domain, cutoff, &mut missing);
        let applies = combine_all(matched, excepted.invert());
        (matched, excepted, applies, missing)
    }
}

fn eval_all(
    conds: &[CompiledCondition],
    msg: &MessageFact<'_>,
    domain: Option<&str>,
    cutoff: i64,
    missing: &mut MissingFields,
) -> Tri {
    let mut has_unknown = false;
    let mut has_false = false;
    for cond in conds {
        match cond.eval(msg, domain, cutoff, missing) {
            Tri::True => {}
            Tri::False => has_false = true,
            Tri::Unknown => has_unknown = true,
        }
    }
    if has_false {
        Tri::False
    } else if has_unknown {
        Tri::Unknown
    } else {
        Tri::True
    }
}

fn eval_any(
    conds: &[CompiledCondition],
    msg: &MessageFact<'_>,
    domain: Option<&str>,
    cutoff: i64,
    missing: &mut MissingFields,
) -> Tri {
    let mut has_unknown = false;
    let mut has_true = false;
    for cond in conds {
        match cond.eval(msg, domain, cutoff, missing) {
            Tri::True => has_true = true,
            Tri::False => {}
            Tri::Unknown => has_unknown = true,
        }
    }
    if has_true {
        Tri::True
    } else if has_unknown {
        Tri::Unknown
    } else {
        Tri::False
    }
}

fn combine_all(a: Tri, b: Tri) -> Tri {
    match (a, b) {
        (Tri::False, _) | (_, Tri::False) => Tri::False,
        (Tri::Unknown, _) | (_, Tri::Unknown) => Tri::Unknown,
        (Tri::True, Tri::True) => Tri::True,
    }
}

/// Compares with a text already folded. Plain ASCII needs no copy of the text:
/// it folds to ASCII, so it never equals a folded text that has other letters.
fn eq_ignore_case(actual: &str, folded: &str) -> bool {
    if actual.is_ascii() {
        actual.eq_ignore_ascii_case(folded)
    } else {
        fold_case(actual) == folded
    }
}

/// Unicode case folding, letter by letter: lower, upper and lower again joins
/// the forms of sigma and turns a sharp s into "ss". `str::to_lowercase` looks
/// at the neighbours, so a substring could stop matching. The dotless i is the
/// one letter that folding keeps apart from its capital.
pub fn fold_case(text: &str) -> String {
    let fold = |c: char| {
        c.to_lowercase()
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
    };
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        if c == 'ı' {
            folded.push(c);
        } else {
            folded.extend(fold(c));
        }
    }
    folded
}

pub(crate) fn extract_domain(sender: Option<&str>) -> Option<&str> {
    let (_, domain) = sender?.rsplit_once('@')?;
    if domain.trim().is_empty() {
        None
    } else {
        Some(domain)
    }
}

fn check_id(id: &str) -> Result<(), EngineError> {
    let valid = !id.is_empty()
        && id.len() <= MAX_RULE_TEXT_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if valid {
        Ok(())
    } else {
        Err(EngineError::Invalid("invalid rule id"))
    }
}

fn check_text(text: &str) -> Result<(), EngineError> {
    if text.trim().is_empty() || text.chars().count() > MAX_RULE_TEXT_CHARS {
        Err(EngineError::Invalid("invalid condition text"))
    } else {
        Ok(())
    }
}

pub(crate) fn compile_rules(rules: &[Rule]) -> Result<Vec<CompiledRule>, EngineError> {
    if rules.is_empty() {
        return Err(EngineError::Invalid("rules list is empty"));
    }
    if rules.len() > MAX_RULES {
        return Err(EngineError::Invalid("too many rules"));
    }
    let mut seen = HashSet::with_capacity(rules.len());
    let mut compiled = Vec::with_capacity(rules.len());
    for rule in rules {
        check_id(&rule.id)?;
        if !seen.insert(rule.id.as_str()) {
            return Err(EngineError::Invalid("duplicate rule id"));
        }
        if rule.when.is_empty() {
            return Err(EngineError::Invalid("rule has no conditions"));
        }
        if rule.when.len() > MAX_CONDITIONS || rule.except.len() > MAX_CONDITIONS {
            return Err(EngineError::Invalid("too many conditions"));
        }
        let when = rule
            .when
            .iter()
            .map(CompiledCondition::compile)
            .collect::<Result<Vec<_>, _>>()?;
        let except = rule
            .except
            .iter()
            .map(CompiledCondition::compile)
            .collect::<Result<Vec<_>, _>>()?;
        compiled.push(CompiledRule {
            id: rule.id.clone(),
            when,
            except,
            action: rule.action,
        });
    }
    Ok(compiled)
}

/// Validates a rule set without echoing any user-provided text in errors.
pub fn validate_rules(rules: &[Rule]) -> Result<(), EngineError> {
    compile_rules(rules).map(drop)
}

/// Evaluates all rules against one message at `cutoff` (UTC milliseconds).
pub fn evaluate_message(
    rules: &[Rule],
    message: &MessageFact<'_>,
    cutoff: i64,
) -> Result<MessageEval, EngineError> {
    let compiled = compile_rules(rules)?;
    let domain = extract_domain(message.sender);
    let mut trace = Vec::with_capacity(compiled.len());
    let mut flags = OutcomeFlags::new(message.starred == Some(true));
    for rule in &compiled {
        let (matched, excepted, applies, missing) = rule.eval(message, domain, cutoff);
        flags.record(rule.action, applies);
        trace.push(RuleTrace {
            id: rule.id.clone(),
            action: rule.action,
            matched,
            excepted,
            applies,
            missing,
        });
    }
    Ok(MessageEval {
        outcome: flags.outcome(),
        trace,
    })
}

pub(crate) struct OutcomeFlags {
    protect_true: bool,
    protect_unknown: bool,
    archive_true: bool,
    archive_unknown: bool,
}

impl OutcomeFlags {
    pub(crate) fn new(starred_true: bool) -> Self {
        Self {
            protect_true: starred_true,
            protect_unknown: false,
            archive_true: false,
            archive_unknown: false,
        }
    }

    pub(crate) fn record(&mut self, action: RuleAction, applies: Tri) {
        match (action, applies) {
            (RuleAction::Protect, Tri::True) => self.protect_true = true,
            (RuleAction::Protect, Tri::Unknown) => self.protect_unknown = true,
            (RuleAction::Archive, Tri::True) => self.archive_true = true,
            (RuleAction::Archive, Tri::Unknown) => self.archive_unknown = true,
            (_, Tri::False) => {}
        }
    }

    /// Precedence from rule-core.js except unknown star does not stop simulation (S7).
    pub(crate) fn outcome(&self) -> RuleOutcome {
        if self.protect_true {
            RuleOutcome::Protected
        } else if self.protect_unknown {
            RuleOutcome::ProtectionUnknown
        } else if self.archive_true {
            if self.archive_unknown {
                RuleOutcome::ReviewNeeded
            } else {
                RuleOutcome::Archive
            }
        } else if self.archive_unknown {
            RuleOutcome::Incomplete
        } else {
            RuleOutcome::NoMatch
        }
    }
}
