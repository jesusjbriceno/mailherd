//! Provider port: read-only mail access (MH-P08, ADR 0003).
//!
//! The trait exposes listing and metadata reads only. There is no write
//! operation. Errors are categorical and cannot carry provider text, so
//! diagnostics can never leak mail content (SEC-02).

/// Normalized message metadata. No message content, ever.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    /// Stable remote identity (Gmail message id for the first milestone).
    pub id: String,
    pub thread: Option<String>,
    /// Normalized sender, when the provider reports one.
    pub sender: Option<String>,
    /// UTC reception time in milliseconds since the Unix epoch.
    pub received: Option<i64>,
    /// Known read state. `None` is unknown and is never counted as read (S7).
    pub unread: Option<bool>,
    /// Estimated size in bytes. `None` means missing, never zero.
    pub estimated_bytes: Option<u64>,
}

/// One listing page: stable ids plus an opaque continuation.
/// `next == None` is an explicit end of the traversal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub ids: Vec<String>,
    pub next: Option<String>,
}

/// Errors a provider may report. Fixed strings only: the type has no field
/// that could carry provider text, subjects or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Transient quota limit. `retry_after` is a hint in milliseconds.
    #[error("quota exceeded")]
    Quota { retry_after: Option<u64> },
    #[error("access revoked")]
    Revoked,
    #[error("cursor expired")]
    CursorExpired,
    #[error("read interrupted")]
    Interrupted,
    #[error("malformed response")]
    Malformed,
    /// Gmail API disabled in the authorised project (S5).
    #[error("api disabled")]
    ApiDisabled,
    /// Message disappeared between listing and reading (S6).
    #[error("message not found")]
    NotFound,
}

/// Read-only mail provider. Implemented by real connectors (future) and the
/// synthetic provider for tests and the demo.
pub trait MailProvider: Send {
    /// List one page of message ids starting at the opaque cursor.
    fn list_page(&mut self, cursor: Option<&str>, limit: usize) -> Result<Page, ProviderError>;
    /// Read normalized metadata for one message id.
    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError>;
}
