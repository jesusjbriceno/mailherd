//! mailherd-engine: UI-independent, read-only mail inventory engine.
//!
//! The engine inventories mail accounts through a read-only provider port,
//! persists confirmed progress in SQLite and resumes after a crash or lost
//! response. A Tauri desktop app consumes it; it never touches UI, network
//! runtimes or credentials (only opaque `client_config_ref` values).
//!
//! Time is always passed in by the caller: the engine owns no clock.

mod backoff;
mod engine;
mod provider;
mod report;
mod store;
mod synthetic;

pub use backoff::storage_retry_delay;
pub use engine::{
    AbortPoint, AccountInfo, CommitBatch, CommitOutcome, Engine, EngineConfig, EngineError,
    Failure, OwnerAccess, Reservation, RunStart, Status,
};
pub use provider::{MailProvider, Metadata, Page, ProviderError};
pub use report::{
    AccountDetailData, PeriodCount, Report, ReportSummary, SenderCount, StepStatus,
    TOP_SENDERS_LIMIT, cmp_sender_name,
};
pub use store::{DatabaseKind, database_kind};
pub use synthetic::{Fault, SAMPLE_CUTOFF, SyntheticProvider, Trigger};
