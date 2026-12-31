//! Read-only IMAP metadata provider for MailHerd.
//!
//! This step holds the bounded response parser and the `From` rules. The
//! transport and the provider that use them come next.

#![forbid(unsafe_code)]
#![allow(dead_code)]

mod from;
mod parse;

pub(crate) const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_LITERAL_BYTES: usize = 256 * 1024;
pub(crate) const MAX_FOLDERS: usize = 10_000;
pub(crate) const MAX_FOLDER_NAME_BYTES: usize = 1024;
pub(crate) const MAX_SEARCH_RESULTS: usize = 250_000;

pub(crate) enum WireError {
    InvalidInput,
    Unreachable,
    CertificateRejected,
    LoginRejected,
    Quota,
    NotReadOnly,
    Unsupported,
    Malformed,
    ConnectionClosed,
    Interrupted,
    CursorExpired,
    FolderMissing,
}
