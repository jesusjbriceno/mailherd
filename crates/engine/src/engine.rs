//! Engine operations (MH-P08, ADR 0002, ADR 0003): accounts, runs, batch
//! confirmation, retry budget, reports. UI-independent; time always passed in.

use crate::provider::{MailProvider, Metadata, ProviderError};
use crate::report::{
    AccountDetailData, Report, ReportSummary, RunFigures, StepStatus, collapse_unknown,
};
use crate::rules::{MessageFact, Rule, compile_rules};
use crate::simulation::{RuleSimulation, SimulationAccumulator};
use crate::store::{SCHEMA_VERSION, Store};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Injection points for the real process-kill tests (see examples/crash_engine).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortPoint {
    /// Right after the reserve transaction committed.
    AfterReserve,
    /// Inside the commit transaction, after the message rows, before the run position.
    InsideCommitAfterRows,
    /// After the commit transaction committed, before returning.
    AfterCommit,
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Page size requested from providers.
    pub page_size: usize,
    /// Retry budget per run (S6): failures before the run pauses.
    pub max_retries: u32,
    /// Progressive waits for retry 1, 2, ... (ms); the last one repeats.
    pub retry_waits_ms: Vec<u64>,
    /// Reservation time-to-live (ms).
    pub reservation_ttl_ms: i64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        // Gmail allows about 300 metadata reads per minute, so a page of 50
        // costs about 10 s of quota. The 120 s reservation still fits at 2 s per
        // read: a shorter one would discard every page on a slow network.
        EngineConfig {
            page_size: 50,
            max_retries: 2,
            retry_waits_ms: vec![1000, 2000],
            reservation_ttl_ms: 120_000,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// Generic denial. It must not reveal whether an account exists.
    #[error("access denied")]
    Denied,
    /// Late, expired or superseded request: nothing changed.
    #[error("stale request")]
    Stale,
    /// Conflicting request (same identity, other content or parameters).
    #[error("conflict")]
    Conflict,
    /// Provider continuation loop detected.
    #[error("cursor cycle")]
    Cycle,
    /// Invalid input; only fixed texts, never user data.
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    /// Another process holds the store file lock.
    #[error("store already in use by another process")]
    StoreLocked,
    /// Database schema is newer than this build supports.
    #[error("schema is newer than supported ({SCHEMA_VERSION})")]
    SchemaTooNew,
    /// The key does not open the encrypted database.
    #[error("database key rejected")]
    WrongKey,
    #[error("storage error")]
    Storage(#[from] rusqlite::Error),
    #[error("file system error")]
    Io(#[from] std::io::Error),
}

// Variant-wise equality; storage internals are opaque but their variant identity
// is all tests and callers distinguish.
impl PartialEq for EngineError {
    fn eq(&self, other: &EngineError) -> bool {
        use EngineError as E;
        match (self, other) {
            (E::Denied, E::Denied)
            | (E::Stale, E::Stale)
            | (E::Conflict, E::Conflict)
            | (E::Cycle, E::Cycle)
            | (E::StoreLocked, E::StoreLocked)
            | (E::SchemaTooNew, E::SchemaTooNew)
            | (E::WrongKey, E::WrongKey)
            | (E::Storage(_), E::Storage(_))
            | (E::Io(_), E::Io(_)) => true,
            (E::Invalid(a), E::Invalid(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub id: String,
    pub display_name: String,
    pub provider: String,
    pub client_config_ref: Option<String>,
    pub generation: u64,
    pub state: String,
}

/// Opaque proof of local-owner access used by every read operation
/// (MH-P08: only the owner reads reports, even after disconnecting).
#[derive(Debug, Clone, Copy)]
pub struct OwnerAccess {
    _priv: (),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reservation {
    pub account: String,
    pub run_id: String,
    /// Access generation this reservation belongs to.
    pub generation: u64,
    /// Reservation number; never repeats within the run.
    pub reservation: u64,
    /// Run version expected at commit time.
    pub version: u64,
    pub cursor: Option<String>,
    /// UTC ms instant when the reservation expires.
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommitBatch {
    pub account: String,
    pub run_id: String,
    pub generation: u64,
    pub reservation: u64,
    pub version: u64,
    /// Input cursor expected by this batch.
    pub input_cursor: Option<String>,
    /// Continuation returned by the provider (None = end).
    pub next_cursor: Option<String>,
    pub messages: Vec<Metadata>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommitOutcome {
    /// Batch confirmed; report reflects the new state.
    Committed { report: Report },
    /// Same batch identity and content already confirmed (lost response).
    /// Nothing changed; the existing receipt is returned.
    Duplicate { report: Report },
}

/// Reference for a conditional failure record or storage failure.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub account: String,
    pub run_id: String,
    pub generation: u64,
    pub reservation: u64,
    pub version: u64,
    /// Provider fault (ignored by `record_storage_failure`).
    pub error: ProviderError,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunStart {
    pub run_id: String,
    /// False when an idempotent repeat returned the existing run.
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub run_id: String,
    pub state: String,
    pub version: u64,
    pub reservation: Option<u64>,
    pub retries: u32,
    pub retry_at: Option<i64>,
    pub cause: Option<String>,
    pub excluded_after_cutoff: u64,
}

struct RunRow {
    run_id: String,
    generation: u64,
    state: String,
    cursor: Option<String>,
    version: u64,
    reservation: Option<u64>,
    reservation_expires_at: Option<i64>,
    reservation_seq: u64,
    retries: u32,
    retry_at: Option<i64>,
    cause: Option<String>,
    high_water: u64,
    cutoff: i64,
}

impl RunRow {
    fn active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "pending" | "running" | "waiting" | "paused"
        )
    }
}

/// Identity a worker must still hold to change a run.
struct Claim<'a> {
    account: &'a str,
    run_id: &'a str,
    generation: u64,
    reservation: u64,
    version: u64,
}

/// The inventory engine. All operations take the caller's time; the engine
/// owns no clock, no logging sink and no credentials.
#[derive(Clone)]
pub struct Engine {
    store: Store,
    config: EngineConfig,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Engine {
    /// Opens (or creates) the store. Fails with `StoreLocked` when another
    /// process owns the file. The exclusive OS lock is held for the lifetime
    /// of every handle returned by this engine (including `handle`).
    pub fn open(path: impl AsRef<Path>) -> Result<Engine, EngineError> {
        Self::open_with_config(path, EngineConfig::default())
    }

    pub fn open_with_config(
        path: impl AsRef<Path>,
        config: EngineConfig,
    ) -> Result<Engine, EngineError> {
        let store = Store::open(path.as_ref())?;
        Ok(Engine { store, config })
    }

    /// Opens (or creates) an encrypted store with a 32-byte key. An existing
    /// plain store is converted under the same OS lock; handles keep the key.
    pub fn open_encrypted(path: impl AsRef<Path>, key: &[u8; 32]) -> Result<Engine, EngineError> {
        let store = Store::open_encrypted(path.as_ref(), key)?;
        Ok(Engine {
            store,
            config: EngineConfig::default(),
        })
    }

    /// A second engine handle on its own connection (same process, same lock).
    pub fn handle(&self) -> Result<Engine, EngineError> {
        Ok(Engine {
            store: self.store.handle()?,
            config: self.config.clone(),
        })
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Startup recovery for the sole owning process: releases reservations
    /// left behind by a previous life of this process. Expired reservations
    /// are additionally taken over by `reserve` on its own. Call it once, before
    /// any worker starts: it also drops reservations of live handles.
    pub fn recover(&self) -> Result<(), EngineError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE runs SET reservation = NULL, reservation_expires_at = NULL",
                [],
            )?;
            Ok(())
        })
    }

    /// Opaque local-owner access value for read operations.
    pub fn owner_access(&self) -> OwnerAccess {
        OwnerAccess { _priv: () }
    }

    pub fn add_account(
        &self,
        id: &str,
        display_name: &str,
        provider: &str,
        client_config_ref: Option<&str>,
    ) -> Result<AccountInfo, EngineError> {
        if id.trim().is_empty() {
            return Err(EngineError::Invalid("account id is empty"));
        }
        self.write(|tx| {
            let added = tx.execute(
                "INSERT INTO accounts (id, display_name, provider, client_config_ref, generation, state)
                 VALUES (?1, ?2, ?3, ?4, 0, 'reauthorize') ON CONFLICT (id) DO NOTHING",
                params![id, display_name, provider, client_config_ref],
            )?;
            if added == 0 {
                return Err(EngineError::Conflict);
            }
            load_account(tx, id)
        })
    }

    /// Adds, connects and starts an account, finishing whatever an interrupted
    /// earlier call left undone. An account that already started is not touched.
    pub fn ensure_started(
        &self,
        id: &str,
        display_name: &str,
        provider: &str,
        request_id: &str,
        cutoff: i64,
    ) -> Result<(), EngineError> {
        match self.add_account(id, display_name, provider, None) {
            Ok(_) | Err(EngineError::Conflict) => {}
            Err(error) => return Err(error),
        }
        let (account, run) = self.read(|tx| Ok((load_account(tx, id)?, latest_run(tx, id)?)))?;
        if run.is_some() {
            return Ok(());
        }
        // Generation zero: consent was never recorded. Later states are kept.
        if account.generation == 0 {
            self.authorize(id, None)?;
        } else if account.state != "connected" {
            return Ok(());
        }
        self.start_inventory(id, request_id, cutoff).map(drop)
    }

    /// Fresh consent: new access generation, account connected, old runs cancelled.
    pub fn authorize(
        &self,
        account: &str,
        client_config_ref: Option<&str>,
    ) -> Result<u64, EngineError> {
        self.write(|tx| {
            let info = load_account(tx, account)?;
            cancel_active(tx, account, "reauthorized")?;
            tx.execute(
                "UPDATE accounts SET generation = generation + 1, state = 'connected',
                 client_config_ref = COALESCE(?2, client_config_ref) WHERE id = ?1",
                params![account, client_config_ref],
            )?;
            Ok(info.generation + 1)
        })
    }

    /// Local disconnect with expected generation. An old request cannot
    /// disconnect a later binding. Confirmed data stays readable by the owner.
    pub fn disconnect(
        &self,
        account: &str,
        expected_generation: u64,
    ) -> Result<AccountInfo, EngineError> {
        self.write(|tx| {
            if load_account(tx, account)?.generation != expected_generation {
                return Err(EngineError::Stale);
            }
            cancel_active(tx, account, "disconnected")?;
            set_access(tx, account, "disconnected")?;
            load_account(tx, account)
        })
    }

    /// Idempotent start: repeating a request under the same access generation
    /// returns its run, even if finished. Other parameters are a conflict.
    pub fn start_inventory(
        &self,
        account: &str,
        request_id: &str,
        cutoff: i64,
    ) -> Result<RunStart, EngineError> {
        self.write(|tx| {
            let info = load_account(tx, account)?;
            if info.state != "connected" {
                return Err(EngineError::Denied);
            }
            let earlier: Option<(String, i64)> = tx
                .query_row(
                    "SELECT run_id, cutoff FROM requests
                     WHERE account = ?1 AND request_id = ?2 AND generation = ?3",
                    params![account, request_id, info.generation as i64],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((run_id, same)) = earlier {
                if same != cutoff {
                    return Err(EngineError::Conflict);
                }
                return Ok(RunStart {
                    run_id,
                    created: false,
                });
            }
            if latest_run(tx, account)?.is_some_and(|run| run.active()) {
                return Err(EngineError::Conflict);
            }
            let number: i64 = tx.query_row(
                "INSERT INTO counters (name, value) VALUES ('run', 1)
                 ON CONFLICT (name) DO UPDATE SET value = value + 1 RETURNING value",
                [],
                |r| r.get(0),
            )?;
            let run_id = format!("run-{number}");
            tx.execute(
                "INSERT INTO runs (id, run_id, account, generation, state, cutoff)
                 VALUES (?1, ?2, ?3, ?4, 'pending', ?5)",
                params![number, run_id, account, info.generation as i64, cutoff],
            )?;
            // Kept apart from runs, which are deleted once superseded.
            tx.execute(
                "INSERT INTO requests (account, generation, request_id, cutoff, run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![account, info.generation as i64, request_id, cutoff, run_id],
            )?;
            Ok(RunStart {
                run_id,
                created: true,
            })
        })
    }

    /// Short transaction: assigns or takes over the single active run's
    /// reservation. Returns None when no work is eligible right now.
    pub fn reserve(&self, account: &str, now: i64) -> Result<Option<Reservation>, EngineError> {
        let reserved = self.write(|tx| {
            let info = load_account(tx, account)?;
            let Some(run) = latest_run(tx, account)? else {
                return Ok(None);
            };
            if info.state != "connected"
                || run.generation != info.generation
                || !matches!(run.state.as_str(), "pending" | "running" | "waiting")
                || run.retry_at.is_some_and(|at| at > now)
                || run.reservation_expires_at.is_some_and(|at| at > now)
            {
                return Ok(None);
            }
            let reservation = run.reservation_seq + 1;
            let expires_at = now.saturating_add(self.config.reservation_ttl_ms);
            tx.execute(
                "UPDATE runs SET state = 'running', reservation = ?2, reservation_seq = ?2,
                 reservation_expires_at = ?3, retry_at = NULL WHERE run_id = ?1",
                params![run.run_id, reservation as i64, expires_at],
            )?;
            Ok(Some(Reservation {
                account: account.to_string(),
                run_id: run.run_id,
                generation: run.generation,
                reservation,
                version: run.version,
                cursor: run.cursor,
                expires_at,
            }))
        })?;
        self.maybe_abort(AbortPoint::AfterReserve);
        Ok(reserved)
    }

    /// Conditional batch confirmation (S5): generation, run state, reservation,
    /// version and input cursor are all checked in one BEGIN IMMEDIATE
    /// transaction. Repeating the same batch returns the existing receipt.
    pub fn commit_batch(&self, batch: CommitBatch, now: i64) -> Result<CommitOutcome, EngineError> {
        let (duplicate, report) = self.commit_batch_inner(batch, now, build_report)?;
        Ok(if duplicate {
            CommitOutcome::Duplicate { report }
        } else {
            CommitOutcome::Committed { report }
        })
    }

    fn commit_batch_inner<T>(
        &self,
        batch: CommitBatch,
        now: i64,
        build: impl FnOnce(&Connection, &str, &RunRow) -> Result<T, EngineError>,
    ) -> Result<(bool, T), EngineError> {
        let digest = digest_of(&batch);
        // A cycle is recorded and committed before it is reported.
        let outcome = self.write(|tx| {
            let claim = Claim {
                account: &batch.account,
                run_id: &batch.run_id,
                generation: batch.generation,
                reservation: batch.reservation,
                version: batch.version,
            };
            let run = claimed_run(tx, &claim)?;
            let receipt: Option<String> = tx
                .query_row(
                    "SELECT digest FROM receipts WHERE run_id = ?1 AND input_version = ?2",
                    params![run.run_id, batch.version as i64],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(known) = receipt {
                if known != digest {
                    return Err(EngineError::Conflict);
                }
                let value = build(tx, &batch.account, &run)?;
                return Ok(Some((true, value)));
            }
            check_current(&run, &claim, now)?;
            if run.cursor != batch.input_cursor {
                return Err(EngineError::Stale);
            }
            if let Some(cursor) = &run.cursor {
                tx.execute(
                    "INSERT OR IGNORE INTO visited (run_id, cursor) VALUES (?1, ?2)",
                    params![run.run_id, cursor],
                )?;
            }
            if let Some(next) = &batch.next_cursor {
                let seen: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM visited WHERE run_id = ?1 AND cursor = ?2)",
                    params![run.run_id, next],
                    |r| r.get(0),
                )?;
                if seen {
                    stop_run(tx, &run.run_id, "failed", "cursor-cycle", None)?;
                    return Ok(None);
                }
            }
            for message in &batch.messages {
                insert_message(tx, &run, message)?;
            }
            self.maybe_abort(AbortPoint::InsideCommitAfterRows);
            // Only messages never confirmed before refill the retry budget. The
            // high-water mark survives a rebuild after a cursor expiry.
            let confirmed = confirmed_count(tx, &run.run_id)?;
            let retries = if confirmed > run.high_water {
                0
            } else {
                run.retries
            };
            let complete = batch.next_cursor.is_none();
            tx.execute(
                "UPDATE runs SET version = version + 1, cursor = ?2, state = ?3, retries = ?4,
                 high_water = MAX(high_water, ?5), reservation = NULL,
                 reservation_expires_at = NULL, retry_at = NULL, cause = NULL WHERE run_id = ?1",
                params![
                    run.run_id,
                    batch.next_cursor,
                    if complete { "complete" } else { "running" },
                    retries,
                    confirmed as i64
                ],
            )?;
            tx.execute(
                "INSERT INTO receipts (run_id, input_version, digest) VALUES (?1, ?2, ?3)",
                params![run.run_id, batch.version as i64, digest],
            )?;
            if complete {
                tx.execute(
                    "INSERT INTO published (account, run_id) VALUES (?1, ?2)
                     ON CONFLICT (account) DO UPDATE SET run_id = excluded.run_id",
                    params![batch.account, run.run_id],
                )?;
                tx.execute(
                    "DELETE FROM runs WHERE account = ?1 AND run_id <> ?2",
                    params![batch.account, run.run_id],
                )?;
            }
            let run = latest_run(tx, &batch.account)?.ok_or(EngineError::Stale)?;
            let value = build(tx, &batch.account, &run)?;
            Ok(Some((false, value)))
        })?;
        self.maybe_abort(AbortPoint::AfterCommit);
        outcome.ok_or(EngineError::Cycle)
    }

    /// Conditional failure record (S6): keeps the position, advances the
    /// retry budget, honours provider retry_after, pauses when exhausted.
    pub fn record_failure(&self, failure: Failure, now: i64) -> Result<Report, EngineError> {
        self.fail(&failure, cause_code(&failure.error), now, now)
    }

    /// Same budget accounting for storage errors (the batch was reverted).
    pub fn record_storage_failure(
        &self,
        failure: Failure,
        now: i64,
    ) -> Result<Report, EngineError> {
        self.fail(&failure, "storage", now, now)
    }

    pub fn pause(&self, account: &str) -> Result<Report, EngineError> {
        self.write(|tx| {
            let run = active_run(tx, account)?;
            if run.state != "paused" {
                stop_run(tx, &run.run_id, "paused", "user", None)?;
            }
            current_report(tx, account)
        })
    }

    /// Resume from paused keeps confirmed messages (S6).
    pub fn resume(&self, account: &str) -> Result<Report, EngineError> {
        self.write(|tx| {
            let info = load_account(tx, account)?;
            let run = active_run(tx, account)?;
            if info.state != "connected" || run.generation != info.generation {
                return Err(EngineError::Denied);
            }
            if run.state != "paused" {
                return Err(EngineError::Stale);
            }
            tx.execute(
                "UPDATE runs SET state = 'pending', retries = 0, cause = NULL WHERE run_id = ?1",
                [&run.run_id],
            )?;
            current_report(tx, account)
        })
    }

    pub fn cancel(&self, account: &str) -> Result<Report, EngineError> {
        self.write(|tx| {
            let run = active_run(tx, account)?;
            stop_run(tx, &run.run_id, "cancelled", "user", None)?;
            current_report(tx, account)
        })
    }

    /// Local accounts in stable order.
    pub fn accounts(&self, _owner: &OwnerAccess) -> Result<Vec<AccountInfo>, EngineError> {
        self.read(|tx| {
            let ids = tx
                .prepare("SELECT id FROM accounts ORDER BY id")?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            ids.iter().map(|id| load_account(tx, id)).collect()
        })
    }

    /// Current report of one account. Denied generically for unknown accounts.
    pub fn report(&self, _owner: &OwnerAccess, account: &str) -> Result<Report, EngineError> {
        let (_, Some((run, figures))) =
            self.load_figures(account, false, |_, current, _| current)?
        else {
            return Ok(Report::empty(account));
        };
        Ok(report_from_figures(account, &run, &figures))
    }

    /// Light summary of the current run for the overview. May reuse cached
    /// figures slightly behind when the run is `running` (D3).
    pub fn report_summary(
        &self,
        _owner: &OwnerAccess,
        account: &str,
    ) -> Result<ReportSummary, EngineError> {
        let (_, Some((run, figures))) =
            self.load_figures(account, true, |_, current, _| current)?
        else {
            return Ok(ReportSummary::empty(account));
        };
        Ok(summary_from_figures(account, &run, &figures))
    }

    /// Report of the last published revision, if any. Stays readable during
    /// a rebuild.
    pub fn published(
        &self,
        _owner: &OwnerAccess,
        account: &str,
    ) -> Result<Option<Report>, EngineError> {
        Ok(self
            .load_figures(account, false, |_, _, published| published)?
            .1
            .map(|(run, figures)| report_from_figures(account, &run, &figures)))
    }

    /// Light summary of the last published revision, if any. Always exact.
    pub fn published_summary(
        &self,
        _owner: &OwnerAccess,
        account: &str,
    ) -> Result<Option<ReportSummary>, EngineError> {
        Ok(self
            .load_figures(account, false, |_, _, published| published)?
            .1
            .map(|(run, figures)| summary_from_figures(account, &run, &figures)))
    }

    /// Full figures for one account using the same report choice as the card:
    /// published when not connected and available, otherwise current. Exact.
    pub fn account_detail(
        &self,
        _owner: &OwnerAccess,
        account: &str,
    ) -> Result<AccountDetailData, EngineError> {
        let mut from_published = false;
        let (info, chosen) = self.load_figures(account, false, |info, current, published| {
            from_published = info.state != "connected" && published.is_some();
            if from_published { published } else { current }
        })?;
        let Some((run, figures)) = chosen else {
            return Ok(AccountDetailData {
                account: info,
                from_published: false,
                status: "pending".to_string(),
                complete: false,
                cutoff: 0,
                processed: 0,
                excluded_after_cutoff: 0,
                threads: 0,
                unread: 0,
                read: 0,
                unknown_read: 0,
                estimated_bytes: 0,
                known: 0,
                missing: 0,
                retry_at: None,
                cause: None,
                senders: BTreeMap::new(),
                periods: BTreeMap::new(),
            });
        };
        Ok(AccountDetailData {
            account: info,
            from_published,
            status: run_status(&run.state).to_string(),
            complete: run.state == "complete",
            cutoff: run.cutoff,
            processed: figures.processed,
            excluded_after_cutoff: figures.excluded_after_cutoff,
            threads: figures.threads,
            unread: figures.unread,
            read: figures.read,
            unknown_read: figures.unknown_read,
            estimated_bytes: figures.estimated_bytes,
            known: figures.known,
            missing: figures.missing,
            retry_at: run.retry_at,
            cause: run.cause,
            senders: figures.senders.clone(),
            periods: figures.periods.clone(),
        })
    }

    /// Evaluates `rules` over one account's chosen run (published when not
    /// connected and available, otherwise current) in a single read snapshot.
    /// Rows are streamed and never stored or mutated.
    pub fn simulate_rules(
        &self,
        _owner: &OwnerAccess,
        account: &str,
        rules: &[Rule],
    ) -> Result<RuleSimulation, EngineError> {
        let compiled = compile_rules(rules)?;
        self.read(|tx| {
            let info = load_account(tx, account)?;
            let current = latest_run(tx, account)?;
            let published = published_run(tx, account)?;
            let from_published = info.state != "connected" && published.is_some();
            let chosen = if from_published { published } else { current };
            let Some(run) = chosen else {
                return Ok(RuleSimulation::empty(account, &compiled));
            };
            let mut stmt = tx.prepare(
                "SELECT sender, received, unread, estimated_bytes FROM messages WHERE run_id = ?1",
            )?;
            let mut rows = stmt.query([&run.run_id])?;
            let mut acc = SimulationAccumulator::new(&compiled, run.cutoff);
            while let Some(row) = rows.next()? {
                let col_err = |i: usize, t: rusqlite::types::Type| {
                    move |e: rusqlite::types::FromSqlError| {
                        rusqlite::Error::FromSqlConversionFailure(i, t, Box::new(e))
                    }
                };
                let sender = row
                    .get_ref(0)?
                    .as_str_or_null()
                    .map_err(col_err(0, rusqlite::types::Type::Text))?;
                let received = row
                    .get_ref(1)?
                    .as_i64_or_null()
                    .map_err(col_err(1, rusqlite::types::Type::Integer))?;
                let unread = row
                    .get_ref(2)?
                    .as_i64_or_null()
                    .map_err(col_err(2, rusqlite::types::Type::Integer))?
                    .map(|v| v != 0);
                let estimated_bytes = row
                    .get_ref(3)?
                    .as_i64_or_null()
                    .map_err(col_err(3, rusqlite::types::Type::Integer))?
                    .map(|v| v as u64);
                acc.observe(&MessageFact {
                    sender,
                    received,
                    unread,
                    estimated_bytes,
                    starred: None,
                });
            }
            Ok(acc.finish(
                account,
                run_status(&run.state),
                run.state == "complete",
                from_published,
            ))
        })
    }

    /// Chooses one run of the account and gets its figures, cached or computed.
    /// Everything comes from one snapshot, so the account, the run and the
    /// figures always agree. The cache lock is never held while running SQL.
    fn load_figures(
        &self,
        account: &str,
        reuse_while_running: bool,
        choose: impl FnOnce(&AccountInfo, Option<RunRow>, Option<RunRow>) -> Option<RunRow>,
    ) -> Result<(AccountInfo, Option<RunWithFigures>), EngineError> {
        let cache = self.store.cache();
        // Taken before the snapshot: a later deletion or rebuild rejects it.
        let epoch = cache.epoch();
        let (info, chosen, computed) = self.read(|tx| {
            let info = load_account(tx, account)?;
            let current = latest_run(tx, account)?;
            let published = published_run(tx, account)?;
            let keep: Vec<String> = [&current, &published]
                .into_iter()
                .flatten()
                .map(|run| run.run_id.clone())
                .collect();
            let Some(run) = choose(&info, current, published) else {
                return Ok((info, None, None));
            };
            let reuse = reuse_while_running && run.state == "running";
            if let Some(figures) = cache.get(&run.run_id, run.version, reuse) {
                return Ok((info, Some((run, figures)), None));
            }
            let figures = Arc::new(compute_figures(tx, &run.run_id)?);
            Ok((info, Some((run, figures)), Some(keep)))
        })?;
        if let (Some((run, figures)), Some(keep)) = (&chosen, computed) {
            cache.insert(
                epoch,
                account,
                &run.run_id,
                run.version,
                figures.clone(),
                &keep,
            );
        }
        Ok((info, chosen))
    }

    pub fn status(
        &self,
        _owner: &OwnerAccess,
        account: &str,
    ) -> Result<Option<Status>, EngineError> {
        self.read(|tx| {
            load_account(tx, account)?;
            let Some(run) = latest_run(tx, account)? else {
                return Ok(None);
            };
            let excluded_after_cutoff = excluded_count(tx, &run.run_id)?;
            Ok(Some(Status {
                run_id: run.run_id,
                state: run.state,
                version: run.version,
                reservation: run.reservation,
                retries: run.retries,
                retry_at: run.retry_at,
                cause: run.cause,
                excluded_after_cutoff,
            }))
        })
    }

    /// Deletes all local data of one account. Other accounts stay intact.
    pub fn delete_account_data(&self, account: &str) -> Result<(), EngineError> {
        self.write(|tx| {
            load_account(tx, account)?;
            tx.execute("DELETE FROM accounts WHERE id = ?1", [account])?;
            Ok(())
        })?;
        // Invalidate after commit so concurrent readers computing before the
        // delete cannot store stale figures afterwards (D7).
        self.store.cache().invalidate_account(account);
        // Best effort: also drop the deleted pages from the write-ahead log. With
        // a concurrent reader they stay there until SQLite reuses or closes it.
        let _ = self
            .store
            .conn()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(())
    }

    /// One work cycle: reserve in a short transaction, network calls outside
    /// any transaction, then a conditional commit (or a conditional failure
    /// record). The clock is sampled again after the provider calls, so time
    /// spent on the network counts for expiry and waits (S7).
    pub fn step_with_clock<F: FnMut() -> i64>(
        &self,
        account: &str,
        provider: &mut dyn MailProvider,
        clock: F,
    ) -> Result<Report, EngineError> {
        self.step_inner(
            account,
            provider,
            clock,
            |engine, account| engine.report(&engine.owner_access(), account),
            build_report,
            current_report,
        )
    }

    /// Same work cycle as `step_with_clock`, returning only the light status
    /// without scanning `messages` or `excluded` after every page (D4).
    pub fn step_status_with_clock<F: FnMut() -> i64>(
        &self,
        account: &str,
        provider: &mut dyn MailProvider,
        clock: F,
    ) -> Result<StepStatus, EngineError> {
        self.step_inner(
            account,
            provider,
            clock,
            |engine, account| engine.read(|tx| current_step_status(tx, account)),
            |_, _, run| Ok(step_status_from_run(run)),
            current_step_status,
        )
    }

    fn step_inner<T>(
        &self,
        account: &str,
        provider: &mut dyn MailProvider,
        mut clock: impl FnMut() -> i64,
        fallback: impl Fn(&Engine, &str) -> Result<T, EngineError>,
        build_run: impl FnOnce(&Connection, &str, &RunRow) -> Result<T, EngineError>,
        build_current: impl FnOnce(&Connection, &str) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let now = clock();
        let Some(work) = self.reserve(account, now)? else {
            return fallback(self, account);
        };
        let failure = |error| Failure {
            account: work.account.clone(),
            run_id: work.run_id.clone(),
            generation: work.generation,
            reservation: work.reservation,
            version: work.version,
            error,
        };
        let fetched = fetch(provider, work.cursor.as_deref(), self.config.page_size);
        let after = clock();
        // The reads may outlast the reservation. The page is then dropped, but
        // the stall counts as a failure while nobody else has taken the work.
        let record =
            |error, cause, build| self.fail_inner(&failure(error), cause, now, after, build);
        let result = match fetched {
            Err(error) => {
                let cause = cause_code(&error);
                record(error, cause, build_current)
            }
            Ok((messages, next_cursor)) => {
                let batch = CommitBatch {
                    account: work.account.clone(),
                    run_id: work.run_id.clone(),
                    generation: work.generation,
                    reservation: work.reservation,
                    version: work.version,
                    input_cursor: work.cursor.clone(),
                    next_cursor,
                    messages,
                };
                match self.commit_batch_inner(batch, after, build_run) {
                    Ok((_, value)) => Ok(value),
                    Err(EngineError::Storage(_)) => {
                        record(ProviderError::Interrupted, "storage", build_current)
                    }
                    Err(EngineError::Stale) => {
                        record(ProviderError::Interrupted, "interrupted", build_current)
                    }
                    Err(error) => Err(error),
                }
            }
        };
        match result {
            // Access or ownership changed while reading: the response is dropped.
            Err(EngineError::Stale) => fallback(self, account),
            other => other,
        }
    }

    /// One work cycle with a fixed clock, for deterministic callers.
    pub fn step(
        &self,
        account: &str,
        provider: &mut dyn MailProvider,
        now: i64,
    ) -> Result<Report, EngineError> {
        self.step_with_clock(account, provider, || now)
    }

    /// Test support for real process-kill tests. Aborts the process at the
    /// injected point. Production code must leave this unset.
    pub fn set_abort_point(&self, point: Option<AbortPoint>) {
        self.store.set_abort_point(point);
    }

    /// Runs one BEGIN IMMEDIATE transaction; any error rolls everything back.
    fn write<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        self.transaction(TransactionBehavior::Immediate, work)
    }

    /// Runs several queries over one consistent snapshot.
    fn read<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        self.transaction(TransactionBehavior::Deferred, work)
    }

    fn transaction<T>(
        &self,
        behavior: TransactionBehavior,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let mut conn = self.store.conn();
        let tx = conn.transaction_with_behavior(behavior)?;
        let value = work(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// `held_at` is when the caller must have held the reservation; waits are
    /// scheduled from `now`.
    fn fail(
        &self,
        failure: &Failure,
        cause: &str,
        held_at: i64,
        now: i64,
    ) -> Result<Report, EngineError> {
        self.fail_inner(failure, cause, held_at, now, current_report)
    }

    fn fail_inner<T>(
        &self,
        failure: &Failure,
        cause: &str,
        held_at: i64,
        now: i64,
        build: impl FnOnce(&Connection, &str) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let value = self.write(|tx| {
            let claim = Claim {
                account: &failure.account,
                run_id: &failure.run_id,
                generation: failure.generation,
                reservation: failure.reservation,
                version: failure.version,
            };
            let run = claimed_run(tx, &claim)?;
            check_current(&run, &claim, held_at)?;
            if cause == "revoked" {
                stop_run(tx, &run.run_id, "paused", cause, None)?;
                set_access(tx, &failure.account, "reauthorize")?;
                return build(tx, &failure.account);
            }
            if cause == "api-disabled" {
                // The consent is still valid: stop without counting a retry or
                // forcing re-authorisation; enabling the API and resuming works.
                stop_run(tx, &run.run_id, "paused", cause, None)?;
                return build(tx, &failure.account);
            }
            if cause == "cursor-expired" {
                // Rebuild from the start. Retries and high-water mark are kept.
                for table in ["messages", "excluded", "visited", "receipts"] {
                    tx.execute(
                        &format!("DELETE FROM {table} WHERE run_id = ?1"),
                        [&run.run_id],
                    )?;
                }
                tx.execute(
                    "UPDATE runs SET cursor = NULL, version = version + 1 WHERE run_id = ?1",
                    [&run.run_id],
                )?;
            }
            let retries = run.retries + 1;
            tx.execute(
                "UPDATE runs SET retries = ?2 WHERE run_id = ?1",
                params![run.run_id, retries],
            )?;
            if retries > self.config.max_retries {
                stop_run(tx, &run.run_id, "paused", cause, None)?;
            } else {
                let waits = &self.config.retry_waits_ms;
                let wait = waits
                    .get(retries as usize - 1)
                    .or(waits.last())
                    .copied()
                    .unwrap_or(0);
                let hint = match failure.error {
                    ProviderError::Quota { retry_after } if cause == "quota" => {
                        retry_after.unwrap_or(0)
                    }
                    _ => 0,
                };
                let wait = i64::try_from(wait.max(hint)).unwrap_or(i64::MAX);
                stop_run(
                    tx,
                    &run.run_id,
                    "waiting",
                    cause,
                    Some(now.saturating_add(wait)),
                )?;
            }
            build(tx, &failure.account)
        })?;
        if cause == "cursor-expired" {
            // The rows are gone: their figures are not "slightly behind" (D3).
            self.store.cache().invalidate_account(&failure.account);
        }
        Ok(value)
    }

    /// Test support hook used by the crash helper.
    fn maybe_abort(&self, point: AbortPoint) {
        if self.store.abort_point() == Some(point) {
            std::process::abort();
        }
    }
}

/// Reads one page and its metadata. No transaction is open here.
fn fetch(
    provider: &mut dyn MailProvider,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(Vec<Metadata>, Option<String>), ProviderError> {
    let page = provider
        .list_page(cursor, limit)
        .map_err(|error| match error {
            // Only a metadata read can legitimately find a deleted message (S6).
            ProviderError::NotFound => ProviderError::Malformed,
            other => other,
        })?;
    let mut messages = Vec::with_capacity(page.ids.len());
    for id in &page.ids {
        let message = match provider.get_metadata(id) {
            Ok(message) => message,
            // Deleted between listing and reading: explicitly skipped, not counted.
            Err(ProviderError::NotFound) => continue,
            Err(error) => return Err(error),
        };
        // SQLite stores signed integers; a larger size cannot be genuine.
        let oversized = message
            .estimated_bytes
            .is_some_and(|n| i64::try_from(n).is_err());
        if message.id != *id || oversized {
            return Err(ProviderError::Malformed);
        }
        messages.push(message);
    }
    Ok((messages, page.next))
}

// ---------------------------------------------------------------------------
// SQL helpers. Counters are stored as SQLite integers and never go negative.
// ---------------------------------------------------------------------------

const RUN_COLUMNS: &str = "run_id, generation, state, cursor, version, reservation, \
    reservation_expires_at, reservation_seq, retries, retry_at, cause, high_water, cutoff";

type RunWithFigures = (RunRow, Arc<RunFigures>);

fn run_row(r: &Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        run_id: r.get(0)?,
        generation: r.get::<_, i64>(1)? as u64,
        state: r.get(2)?,
        cursor: r.get(3)?,
        version: r.get::<_, i64>(4)? as u64,
        reservation: r.get::<_, Option<i64>>(5)?.map(|n| n as u64),
        reservation_expires_at: r.get(6)?,
        reservation_seq: r.get::<_, i64>(7)? as u64,
        retries: r.get(8)?,
        retry_at: r.get(9)?,
        cause: r.get(10)?,
        high_water: r.get::<_, i64>(11)? as u64,
        cutoff: r.get(12)?,
    })
}

/// Unknown accounts get the same generic denial everywhere.
fn load_account(conn: &Connection, account: &str) -> Result<AccountInfo, EngineError> {
    conn.query_row(
        "SELECT id, display_name, provider, client_config_ref, generation, state
         FROM accounts WHERE id = ?1",
        [account],
        |r| {
            Ok(AccountInfo {
                id: r.get(0)?,
                display_name: r.get(1)?,
                provider: r.get(2)?,
                client_config_ref: r.get(3)?,
                generation: r.get::<_, i64>(4)? as u64,
                state: r.get(5)?,
            })
        },
    )
    .optional()?
    .ok_or(EngineError::Denied)
}

fn latest_run(conn: &Connection, account: &str) -> rusqlite::Result<Option<RunRow>> {
    conn.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM runs WHERE account = ?1 ORDER BY id DESC LIMIT 1"),
        [account],
        run_row,
    )
    .optional()
}

fn active_run(conn: &Connection, account: &str) -> Result<RunRow, EngineError> {
    load_account(conn, account)?;
    latest_run(conn, account)?
        .filter(RunRow::active)
        .ok_or(EngineError::Stale)
}

/// The run a worker refers to, only while the access generation is unchanged.
fn claimed_run(conn: &Connection, claim: &Claim<'_>) -> Result<RunRow, EngineError> {
    let info = load_account(conn, claim.account)?;
    let run = latest_run(conn, claim.account)?.ok_or(EngineError::Stale)?;
    if info.state != "connected"
        || info.generation != claim.generation
        || run.run_id != claim.run_id
    {
        return Err(EngineError::Stale);
    }
    Ok(run)
}

fn check_current(run: &RunRow, claim: &Claim<'_>, now: i64) -> Result<(), EngineError> {
    let held = run.state == "running"
        && run.reservation == Some(claim.reservation)
        && run.version == claim.version
        && run.reservation_expires_at.is_some_and(|at| at > now);
    if held {
        Ok(())
    } else {
        Err(EngineError::Stale)
    }
}

/// Leaves the running state and releases the reservation.
fn stop_run(
    conn: &Connection,
    run_id: &str,
    state: &str,
    cause: &str,
    retry_at: Option<i64>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE runs SET state = ?2, cause = ?3, retry_at = ?4, reservation = NULL,
         reservation_expires_at = NULL WHERE run_id = ?1",
        params![run_id, state, cause, retry_at],
    )?;
    Ok(())
}

fn cancel_active(conn: &Connection, account: &str, cause: &str) -> rusqlite::Result<()> {
    match latest_run(conn, account)?.filter(RunRow::active) {
        Some(run) => stop_run(conn, &run.run_id, "cancelled", cause, None),
        None => Ok(()),
    }
}

fn set_access(conn: &Connection, account: &str, state: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE accounts SET generation = generation + 1, state = ?2 WHERE id = ?1",
        params![account, state],
    )?;
    Ok(())
}

fn insert_message(conn: &Connection, run: &RunRow, m: &Metadata) -> Result<(), EngineError> {
    if m.received.is_some_and(|at| at > run.cutoff) {
        conn.execute(
            "INSERT OR IGNORE INTO excluded (run_id, remote_id) VALUES (?1, ?2)",
            params![run.run_id, m.id],
        )?;
        return Ok(());
    }
    let size = m
        .estimated_bytes
        .map(i64::try_from)
        .transpose()
        .map_err(|_| EngineError::Invalid("message size out of range"))?;
    conn.execute(
        "INSERT OR REPLACE INTO messages
         (run_id, remote_id, thread, sender, received, unread, estimated_bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run.run_id, m.id, m.thread, m.sender, m.received, m.unread, size
        ],
    )?;
    Ok(())
}

fn excluded_count(conn: &Connection, run_id: &str) -> rusqlite::Result<u64> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM excluded WHERE run_id = ?1",
        [run_id],
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

fn confirmed_count(conn: &Connection, run_id: &str) -> rusqlite::Result<u64> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM messages WHERE run_id = ?1",
        [run_id],
        |r| r.get(0),
    )?;
    Ok(n as u64 + excluded_count(conn, run_id)?)
}

/// FNV-1a 64-bit digest of the batch content, stable across releases. It only
/// tells a repeated local delivery from a different one; it is not a signature.
fn digest_of(batch: &CommitBatch) -> String {
    fn feed(hash: &mut u64, field: Option<&[u8]>) {
        let length = field.map_or(u64::MAX, |f| f.len() as u64);
        for byte in length.to_le_bytes().iter().chain(field.unwrap_or_default()) {
            *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut hash = 0xcbf2_9ce4_8422_2325;
    feed(&mut hash, batch.input_cursor.as_deref().map(str::as_bytes));
    feed(&mut hash, batch.next_cursor.as_deref().map(str::as_bytes));
    for m in &batch.messages {
        feed(&mut hash, Some(m.id.as_bytes()));
        feed(&mut hash, m.thread.as_deref().map(str::as_bytes));
        feed(&mut hash, m.sender.as_deref().map(str::as_bytes));
        feed(
            &mut hash,
            m.received
                .map(i64::to_le_bytes)
                .as_ref()
                .map(<[u8; 8]>::as_slice),
        );
        feed(
            &mut hash,
            m.unread
                .map(|u| [u8::from(u)])
                .as_ref()
                .map(<[u8; 1]>::as_slice),
        );
        feed(
            &mut hash,
            m.estimated_bytes
                .map(u64::to_le_bytes)
                .as_ref()
                .map(<[u8; 8]>::as_slice),
        );
    }
    format!("{hash:016x}")
}

fn current_report(conn: &Connection, account: &str) -> Result<Report, EngineError> {
    load_account(conn, account)?;
    match latest_run(conn, account)? {
        Some(run) => build_report(conn, account, &run),
        None => Ok(Report::empty(account)),
    }
}

fn current_step_status(conn: &Connection, account: &str) -> Result<StepStatus, EngineError> {
    load_account(conn, account)?;
    Ok(match latest_run(conn, account)? {
        Some(run) => step_status_from_run(&run),
        None => StepStatus {
            status: "pending".to_string(),
            retry_at: None,
            cause: None,
        },
    })
}

fn step_status_from_run(run: &RunRow) -> StepStatus {
    StepStatus {
        status: run_status(&run.state).to_string(),
        retry_at: run.retry_at,
        cause: run.cause.clone(),
    }
}

fn run_status(state: &str) -> &str {
    if state == "running" { "partial" } else { state }
}

fn published_run(conn: &Connection, account: &str) -> rusqlite::Result<Option<RunRow>> {
    conn.query_row(
        &format!(
            "SELECT {RUN_COLUMNS} FROM runs
             WHERE run_id = (SELECT run_id FROM published WHERE account = ?1)"
        ),
        [account],
        run_row,
    )
    .optional()
}

fn compute_figures(conn: &Connection, run_id: &str) -> Result<RunFigures, EngineError> {
    let excluded_after_cutoff = excluded_count(conn, run_id)?;
    let (processed, threads, unread, read, unknown_read, estimated_bytes, known) = conn.query_row(
        "SELECT COUNT(*), COUNT(DISTINCT thread), COUNT(*) FILTER (WHERE unread = 1),
         COUNT(*) FILTER (WHERE unread = 0), COUNT(*) FILTER (WHERE unread IS NULL),
         COALESCE(SUM(estimated_bytes), 0), COUNT(estimated_bytes)
         FROM messages WHERE run_id = ?1",
        [run_id],
        |r| {
            let n = |i| r.get::<_, i64>(i).map(|v| v as u64);
            Ok((n(0)?, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?, n(6)?))
        },
    )?;
    // Keep SQL NULL distinct from a literal "unknown" sender or period string.
    let senders = group_opt(
        conn,
        "SELECT sender, COUNT(*) FROM messages WHERE run_id = ?1 GROUP BY 1",
        run_id,
    )?;
    let periods = group_opt(
        conn,
        "SELECT strftime('%Y-%m', received / 1000, 'unixepoch'), COUNT(*)
         FROM messages WHERE run_id = ?1 GROUP BY 1",
        run_id,
    )?;
    let top_senders = RunFigures::compute_top_senders(&senders);
    Ok(RunFigures {
        processed,
        excluded_after_cutoff,
        threads,
        unread,
        read,
        unknown_read,
        senders,
        periods,
        top_senders,
        estimated_bytes,
        known,
        missing: processed - known,
    })
}

fn report_from_figures(account: &str, run: &RunRow, figures: &RunFigures) -> Report {
    Report {
        account: account.to_string(),
        cutoff: run.cutoff,
        status: run_status(&run.state).to_string(),
        complete: run.state == "complete",
        processed: figures.processed,
        excluded_after_cutoff: figures.excluded_after_cutoff,
        threads: figures.threads,
        unread: figures.unread,
        read: figures.read,
        unknown_read: figures.unknown_read,
        senders: collapse_unknown(&figures.senders),
        periods: collapse_unknown(&figures.periods),
        estimated_bytes: figures.estimated_bytes,
        known: figures.known,
        missing: figures.missing,
        retry_at: run.retry_at,
        cause: run.cause.clone(),
    }
}

fn summary_from_figures(account: &str, run: &RunRow, figures: &RunFigures) -> ReportSummary {
    ReportSummary {
        account: account.to_string(),
        cutoff: run.cutoff,
        status: run_status(&run.state).to_string(),
        complete: run.state == "complete",
        processed: figures.processed,
        excluded_after_cutoff: figures.excluded_after_cutoff,
        threads: figures.threads,
        unread: figures.unread,
        read: figures.read,
        unknown_read: figures.unknown_read,
        top_senders: figures.top_senders.clone(),
        estimated_bytes: figures.estimated_bytes,
        known: figures.known,
        missing: figures.missing,
        retry_at: run.retry_at,
        cause: run.cause.clone(),
    }
}

/// Builds the report of one run from confirmed rows (S7 aggregation).
fn build_report(conn: &Connection, account: &str, run: &RunRow) -> Result<Report, EngineError> {
    let figures = compute_figures(conn, &run.run_id)?;
    Ok(report_from_figures(account, run, &figures))
}

fn group_opt(
    conn: &Connection,
    sql: &str,
    run_id: &str,
) -> rusqlite::Result<BTreeMap<Option<String>, u64>> {
    conn.prepare(sql)?
        .query_map([run_id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?
        .collect()
}

fn cause_code(error: &ProviderError) -> &'static str {
    match error {
        ProviderError::Quota { .. } => "quota",
        ProviderError::Revoked => "revoked",
        ProviderError::CursorExpired => "cursor-expired",
        ProviderError::Interrupted => "interrupted",
        ProviderError::Malformed | ProviderError::NotFound => "malformed",
        ProviderError::ApiDisabled => "api-disabled",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_an_account_empties_the_cache_of_every_handle() {
        let dir = std::env::temp_dir().join(format!("mailherd-cache-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("temporary directory");
        {
            let engine = Engine::open(dir.join("db.sqlite")).expect("open");
            let other = engine.handle().expect("handle");
            engine
                .ensure_started("A", "A", "synthetic", "r", 0)
                .expect("start");
            engine.report(&engine.owner_access(), "A").expect("report");
            assert!(other.store.cache().get("run-1", 0, false).is_some());
            other.delete_account_data("A").expect("delete");
            assert!(engine.store.cache().get("run-1", 0, false).is_none());
        }
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
