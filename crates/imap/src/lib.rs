//! Read-only IMAP metadata provider for MailHerd (S1-S6, S10).
//!
//! # Scope and guarantees
//!
//! - **Read-only by construction (S1).** The only commands that can be encoded
//!   are `CAPABILITY`, `LOGIN`, `AUTHENTICATE PLAIN`, `LIST`, `EXAMINE`,
//!   `UID FETCH`, `UID SEARCH`, and `LOGOUT`. Folders are opened with
//!   `EXAMINE` and the connector stops unless the server answers `[READ-ONLY]`.
//!   The metadata request is always
//!   `BODY.PEEK[HEADER.FIELDS (FROM)]`; no body, subject, or write command is
//!   ever requested.
//! - **Transport (S2).** Implicit TLS on port 993 only in production. The
//!   certificate chain is verified against `webpki-roots` with the rustls
//!   `ring` provider, including the account host name, before any credential
//!   is written. Plain text, `STARTTLS`, and "accept anyway" do not exist.
//!   Connect, read, and write timeouts are set; production uses a 30 s I/O
//!   timeout, a 30 s overall connect + handshake + greeting deadline, a 90 s
//!   whole-command deadline, and a 5 s logout deadline (shorter in tests).
//!   Exceeding a deadline reports `Interrupted` from the provider and
//!   `Unreachable` from `check`.
//!   Every server line, literal, folder count, and folder name has a fixed
//!   bound. CR, LF, and NUL in account input are rejected before any write.
//!   A TLS alert during the handshake is reported as unsupported, not as a
//!   certificate rejection on our side.
//! - **Metadata only (S3).** `Metadata` carries normalized `From`, UTC
//!   reception time from `INTERNALDATE` (milliseconds), `unread` from the
//!   absence of `\Seen`, and `RFC822.SIZE`. An unreadable or absent
//!   `INTERNALDATE` yields `received = None` for that message instead of
//!   failing the mailbox; the engine stores it as NULL, keeps the message
//!   counted, and reports its period as `unknown` (it is not excluded by the
//!   cutoff). Errors are categorical fixed strings and never contain server
//!   text. The password is zeroized on drop and redacted from `Debug`; command
//!   and `AUTHENTICATE PLAIN` buffers that contain it are preallocated
//!   zeroizing buffers.
//! - **Identity and cursor (S4).** A message id is
//!   `mh-imap-v1:<folder-base64url>:<uidvalidity>:<uid>`, never a sequence
//!   number. The opaque cursor is
//!   `mh-imap-v1:<folder-base64url>:<uidvalidity>:<upper>:<last>` and survives
//!   a process restart because all needed state is in the cursor. `UIDVALIDITY`
//!   changes or a malformed cursor yield `CursorExpired`. UID gaps are normal;
//!   `UID SEARCH` uses a bounded UID window that grows geometrically across
//!   empty gaps, so a folder with UID 1 and UID 4,000,000,000 finishes in a few
//!   round trips. A SEARCH answer is bounded by line size and result count;
//!   200,000 legitimate UIDs fit comfortably. If a grown window larger than
//!   200,000 UIDs fails with `Malformed`, the provider opens a new session,
//!   re-runs `EXAMINE` and checks `UIDVALIDITY`, then continues from the same
//!   position with search windows capped at 200,000 UIDs.
//! - **Folder selection and order (S5).** `LIST` results are sorted
//!   deterministically: `INBOX` first, then the remaining raw mailbox bytes in
//!   ascending order, independent of the server's `LIST` order or reconnects.
//!   `LIST` is issued at most once per `list_page` call, even when many
//!   folders are empty. Names are kept as opaque bytes (modified UTF-7 is not
//!   decoded) and are always quoted/escaped when sent; quoted and literal
//!   `LIST` names and optional extended `LIST` data after the mailbox name are
//!   accepted. `CAPABILITY` is asked again after login (unless the greeting
//!   was preauthenticated), and when both `LIST-EXTENDED` and `SPECIAL-USE`
//!   are advertised the request is `LIST "" "*" RETURN (SPECIAL-USE)`.
//!   Folders with `\Noselect`, `\NonExistent`, `\All`, `\Flagged`, `\Junk`,
//!   or `\Trash` are skipped, matching Gmail's omission of spam and trash.
//!   `INBOX` always counts, regardless of flags. If `INBOX` cannot be opened
//!   the operation fails; another listed folder that the server refuses to
//!   open (for example a shared folder without permission) is left out of the
//!   inventory. `EXAMINE` `NO [INUSE]` is treated as `Interrupted`, not as a
//!   missing folder. **Without SPECIAL-USE flags those folders cannot be
//!   identified reliably: folders not carrying those flags are counted and no
//!   name-based guessing is performed.** A message copied to two folders
//!   appears once per folder and therefore counts twice. IMAP has no thread
//!   identity, so `thread` is always `None`; the engine/window must not present
//!   that as a real zero-thread measurement.
//! - **Folder removal.** If a folder in the cursor disappears during a run, it
//!   is skipped to the next deterministic folder name without `CursorExpired`.
//!   This preserves confirmed progress and cannot loop: only folders whose
//!   deterministic key is strictly greater than the removed folder are
//!   considered, and the refreshed `LIST` no longer contains the removed name.
//!   New folders or messages arriving during the run are not revisited; the
//!   folder's upper UID bound is fixed from `UIDNEXT` when the folder starts.
//! - **Session and errors (S6).** The server must advertise `IMAP4rev1`;
//!   IMAP4rev2-only (`ESEARCH`) servers are unsupported. One session is reused
//!   per account; metadata for a page is fetched in the same single
//!   `UID FETCH` and served from a cache bounded to the current page. If a
//!   requested UID receives only an incomplete `FETCH` answer the result is
//!   `Malformed` (never a silent undercount); a requested UID with no answer
//!   at all is omitted as deleted, repeated complete answers keep at most one
//!   record per requested UID, and a complete answer plus an extra unsolicited
//!   `FETCH (UID n FLAGS (...))` remains valid. Uncached ids are
//!   fetched individually by re-opening the folder with `EXAMINE` and
//!   re-checking `UIDVALIDITY`. A stale/dropped session reconnects on the next
//!   call; an untagged `BYE` on a session that existed before the call is
//!   retried once transparently like a closed connection (a `BYE` on a fresh
//!   connection stays `Interrupted`), and any protocol or transport error
//!   except `CursorExpired` and `FolderMissing`/`NotFound` drops the session
//!   so stale response bytes cannot poison the next command. Error mapping:
//!   rejected login or authentication failure -> `Revoked`; network, `BYE`, and timeouts/lapsed
//!   command deadlines -> `Interrupted`; `LIMIT`, `UNAVAILABLE`, "try later",
//!   and login text containing "temporar" or "simultaneous" -> `Quota`;
//!   deleted message -> `NotFound`; anything else -> `Malformed`. "Too many"
//!   is deliberately not treated as retryable at login because it can mean
//!   too many failed attempts. Non-ASCII credentials require `AUTH=PLAIN`
//!   (otherwise unsupported); `LOGINDISABLED` also requires `AUTH=PLAIN`.
//!   `AUTHENTICATE PLAIN` waits for the server continuation before sending the
//!   payload.
//!
//! The crate uses a small bounded response tokenizer instead of the
//! `imap-proto` parser. `imap-proto` is maintained and MIT/Apache-2.0, but it
//! expects a fully assembled logical response, decodes mailbox names via lossy
//! UTF-8 (corrupting opaque modified UTF-7 bytes), and has panic paths on
//! untrusted input such as `INTERNALDATE NIL`. The tokenizer here preserves raw
//! mailbox bytes, enforces all bounds during framing, and cannot panic on any
//! server input. The `From` header normalization is a minimal copy of the rules
//! in `crates/gmail` because that function is private and this task does not
//! edit the Gmail crate.
//!
//! No real account is used for development or tests: all tests run against a
//! local simulated TLS IMAP server on 127.0.0.1 (S10).

#![forbid(unsafe_code)]

mod from;
mod parse;
mod wire;

use base64::Engine as _;
use mailherd_engine::{MailProvider, Metadata, Page, ProviderError};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
#[cfg(test)]
use std::net::SocketAddr;
#[cfg(test)]
use std::time::Duration;
use wire::{ExamineOutcome, Session, connect_and_login};
use zeroize::Zeroize;

/// Fixed production port: implicit TLS IMAP only (S2).
pub const PRODUCTION_PORT: u16 = 993;

pub(crate) const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_LITERAL_BYTES: usize = 256 * 1024;
pub(crate) const MAX_FOLDERS: usize = 10_000;
pub(crate) const MAX_FOLDER_NAME_BYTES: usize = 1024;
pub(crate) const MAX_SEARCH_RESULTS: usize = 250_000;
const SEARCH_WINDOW_CAP: u64 = 200_000;
const MAX_PAGE_SIZE: usize = 500;
const CURSOR_VERSION: &str = "mh-imap-v1";
const ID_VERSION: &str = "mh-imap-v1";

/// Fixed, text-free connection errors for [`check`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConnectError {
    #[error("invalid account input")]
    InvalidInput,
    #[error("server not found or unreachable")]
    Unreachable,
    #[error("server certificate rejected")]
    CertificateRejected,
    #[error("login rejected")]
    LoginRejected,
    #[error("server did not open the folder read-only")]
    NotReadOnly,
    #[error("server does not support a required capability")]
    Unsupported,
    #[error("malformed server response")]
    Malformed,
}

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
    Bye,
    Interrupted,
    CursorExpired,
    FolderMissing,
}

fn map_provider_error(error: WireError) -> ProviderError {
    match error {
        WireError::Quota => ProviderError::Quota { retry_after: None },
        WireError::LoginRejected => ProviderError::Revoked,
        WireError::ConnectionClosed
        | WireError::Bye
        | WireError::Interrupted
        | WireError::Unreachable => ProviderError::Interrupted,
        WireError::CursorExpired => ProviderError::CursorExpired,
        _ => ProviderError::Malformed,
    }
}

fn map_connect_error(error: WireError) -> ConnectError {
    match error {
        WireError::InvalidInput => ConnectError::InvalidInput,
        WireError::CertificateRejected => ConnectError::CertificateRejected,
        WireError::LoginRejected => ConnectError::LoginRejected,
        WireError::NotReadOnly => ConnectError::NotReadOnly,
        WireError::Unsupported => ConnectError::Unsupported,
        WireError::Malformed | WireError::CursorExpired | WireError::FolderMissing => {
            ConnectError::Malformed
        }
        WireError::Unreachable
        | WireError::Quota
        | WireError::ConnectionClosed
        | WireError::Bye
        | WireError::Interrupted => ConnectError::Unreachable,
    }
}

#[derive(Clone)]
enum Endpoint {
    Production,
    #[cfg(test)]
    Test {
        addr: SocketAddr,
        roots: Vec<Vec<u8>>,
        timeout: Duration,
    },
}

struct Secret(String);

impl Secret {
    fn new(value: String) -> Self {
        Secret(value)
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// One IMAP account. Construct with [`ImapAccount::new`] so CR, LF, and NUL
/// are rejected before any network write. The password is zeroized on drop and
/// redacted from `Debug`.
pub struct ImapAccount {
    host: String,
    username: String,
    password: Secret,
}

impl fmt::Debug for ImapAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapAccount")
            .field("host", &self.host)
            .field("username", &self.username)
            .field("password", &self.password)
            .finish()
    }
}

impl ImapAccount {
    pub fn new(
        host: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<ImapAccount, ConnectError> {
        let host = host.into();
        let username = username.into();
        let password = password.into();
        if host.is_empty()
            || username.is_empty()
            || host.len() > 253
            || username.len() > 1024
            || password.len() > 4096
            || !safe_input(&host)
            || !safe_input(&username)
            || !safe_input(&password)
        {
            return Err(ConnectError::InvalidInput);
        }
        if host
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control() || byte == b'/')
            || rustls::pki_types::ServerName::try_from(host.clone()).is_err()
        {
            return Err(ConnectError::InvalidInput);
        }
        Ok(ImapAccount {
            host,
            username,
            password: Secret::new(password),
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn username(&self) -> &str {
        &self.username
    }
}

fn safe_input(value: &str) -> bool {
    !value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
}

/// Checks that the account can authenticate and open `INBOX` read-only, then
/// logs out. Intended for validation when adding an account.
pub fn check(account: &ImapAccount) -> Result<(), ConnectError> {
    check_with_endpoint(account, &Endpoint::Production)
}

fn check_with_endpoint(account: &ImapAccount, endpoint: &Endpoint) -> Result<(), ConnectError> {
    let result = (|| -> Result<(), WireError> {
        let mut session = connect_and_login(account, endpoint)?;
        let result = match session.examine(b"INBOX")? {
            ExamineOutcome::ReadOnly(_) => Ok(()),
            ExamineOutcome::ReadWrite => Err(WireError::NotReadOnly),
            ExamineOutcome::Missing => Err(WireError::Malformed),
        };
        session.logout();
        result
    })();
    result.map_err(map_connect_error)
}

#[cfg(test)]
fn check_with_test_endpoint(
    account: &ImapAccount,
    addr: SocketAddr,
    roots: Vec<Vec<u8>>,
    timeout: Duration,
) -> Result<(), ConnectError> {
    assert_eq!(
        addr.ip(),
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        "test endpoint must be 127.0.0.1"
    );
    let endpoint = Endpoint::Test {
        addr,
        roots,
        timeout,
    };
    check_with_endpoint(account, &endpoint)
}

#[derive(Clone)]
struct Folder {
    name: Vec<u8>,
}

#[derive(Clone)]
struct ActiveFolder {
    folder: Vec<u8>,
    uidvalidity: u32,
    upper: u32,
    last: u32,
}

struct Selection {
    uids: Vec<u32>,
    exhausted: bool,
}

enum OpenFolder {
    Active(ActiveFolder),
    Missing,
}

enum ResumeFolder {
    Active(ActiveFolder),
    Removed,
}

#[derive(Clone)]
struct CursorData {
    folder: Vec<u8>,
    uidvalidity: u32,
    upper: u32,
    last: u32,
}

struct IdData {
    folder: Vec<u8>,
    uidvalidity: u32,
    uid: u32,
}

/// Stateful read-only IMAP provider. One session per account; reconnects when
/// the previous one was dropped.
pub struct ImapProvider {
    account: ImapAccount,
    endpoint: Endpoint,
    session: Option<Session>,
    cache: HashMap<String, Metadata>,
    folders: Option<Vec<Folder>>,
}

impl fmt::Debug for ImapProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapProvider").finish_non_exhaustive()
    }
}

impl ImapProvider {
    pub fn new(account: ImapAccount) -> ImapProvider {
        ImapProvider {
            account,
            endpoint: Endpoint::Production,
            session: None,
            cache: HashMap::new(),
            folders: None,
        }
    }

    #[cfg(test)]
    fn with_test_endpoint(
        account: ImapAccount,
        addr: SocketAddr,
        roots: Vec<Vec<u8>>,
        timeout: Duration,
    ) -> ImapProvider {
        assert_eq!(
            addr.ip(),
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "test endpoint must be 127.0.0.1"
        );
        ImapProvider {
            account,
            endpoint: Endpoint::Test {
                addr,
                roots,
                timeout,
            },
            session: None,
            cache: HashMap::new(),
            folders: None,
        }
    }

    fn ensure_session(&mut self) -> Result<(), WireError> {
        if self.session.is_none() {
            self.session = Some(connect_and_login(&self.account, &self.endpoint)?);
        }
        Ok(())
    }

    fn session_mut(&mut self) -> Result<&mut Session, WireError> {
        self.session.as_mut().ok_or(WireError::Malformed)
    }

    fn folders_for_call(&mut self) -> Result<Vec<Folder>, WireError> {
        if let Some(folders) = &self.folders {
            return Ok(folders.clone());
        }
        self.ensure_session()?;
        let listings = self.session_mut()?.list()?;
        let mut selected: BTreeMap<Vec<u8>, bool> = BTreeMap::new();
        for listing in listings {
            let is_inbox = listing.name.eq_ignore_ascii_case(b"INBOX");
            let name = if is_inbox {
                b"INBOX".to_vec()
            } else {
                listing.name
            };
            let skip = !is_inbox && listing.attrs.iter().any(|attr| is_skipped_attribute(attr));
            selected
                .entry(name)
                .and_modify(|included| *included |= !skip)
                .or_insert(!skip);
        }
        // INBOX always counts, even if a server omitted it from LIST.
        selected
            .entry(b"INBOX".to_vec())
            .and_modify(|included| *included = true)
            .or_insert(true);
        let mut folders: Vec<Folder> = selected
            .into_iter()
            .filter(|(_, included)| *included)
            .map(|(name, _)| Folder { name })
            .collect();
        folders.sort_by(|left, right| compare_folder(&left.name, &right.name));
        self.folders = Some(folders.clone());
        Ok(folders)
    }

    fn next_folder_after(&mut self, after: Option<&[u8]>) -> Result<Option<Folder>, WireError> {
        let folders = self.folders_for_call()?;
        match after {
            None => Ok(folders.into_iter().next()),
            Some(current) => Ok(folders
                .into_iter()
                .find(|folder| compare_folder(&folder.name, current) == Ordering::Greater)),
        }
    }

    fn examine_folder(&mut self, folder: &[u8]) -> Result<ExamineOutcome, WireError> {
        self.ensure_session()?;
        self.session_mut()?.examine(folder)
    }

    fn open_new_folder(&mut self, folder: &[u8]) -> Result<OpenFolder, WireError> {
        match self.examine_folder(folder)? {
            ExamineOutcome::ReadOnly(info) => {
                if info.uidvalidity == 0 {
                    return Err(WireError::Malformed);
                }
                Ok(OpenFolder::Active(ActiveFolder {
                    folder: folder.to_vec(),
                    uidvalidity: info.uidvalidity,
                    upper: info.uidnext.saturating_sub(1),
                    last: 0,
                }))
            }
            ExamineOutcome::ReadWrite => Err(WireError::NotReadOnly),
            ExamineOutcome::Missing => {
                if folder.eq_ignore_ascii_case(b"INBOX") {
                    Err(WireError::Malformed)
                } else {
                    Ok(OpenFolder::Missing)
                }
            }
        }
    }

    fn resume_folder(&mut self, data: &CursorData) -> Result<ResumeFolder, WireError> {
        match self.examine_folder(&data.folder)? {
            ExamineOutcome::ReadOnly(info) => {
                if info.uidvalidity != data.uidvalidity {
                    return Err(WireError::CursorExpired);
                }
                Ok(ResumeFolder::Active(ActiveFolder {
                    folder: data.folder.clone(),
                    uidvalidity: data.uidvalidity,
                    upper: data.upper,
                    last: data.last,
                }))
            }
            ExamineOutcome::ReadWrite => Err(WireError::NotReadOnly),
            ExamineOutcome::Missing => {
                // Skip a folder that disappeared, but do not mask a folder that is
                // still listed and failed to open for another reason.
                let still_listed = self
                    .folders_for_call()?
                    .iter()
                    .any(|folder| folder.name == data.folder);
                if still_listed {
                    Err(WireError::Malformed)
                } else {
                    Ok(ResumeFolder::Removed)
                }
            }
        }
    }

    fn next_open_folder_after(&mut self, after: &[u8]) -> Result<Option<ActiveFolder>, WireError> {
        let mut current_after = after.to_vec();
        let mut guard = 0usize;
        loop {
            guard += 1;
            if guard > MAX_FOLDERS + 1 {
                return Err(WireError::Malformed);
            }
            let Some(next) = self.next_folder_after(Some(&current_after))? else {
                return Ok(None);
            };
            current_after = next.name.clone();
            match self.open_new_folder(&next.name)? {
                OpenFolder::Active(folder) => return Ok(Some(folder)),
                OpenFolder::Missing => continue,
            }
        }
    }

    fn first_open_folder(&mut self) -> Result<Option<ActiveFolder>, WireError> {
        let mut after: Option<Vec<u8>> = None;
        let mut guard = 0usize;
        loop {
            guard += 1;
            if guard > MAX_FOLDERS + 1 {
                return Err(WireError::Malformed);
            }
            let Some(next) = self.next_folder_after(after.as_deref())? else {
                return Ok(None);
            };
            after = Some(next.name.clone());
            match self.open_new_folder(&next.name)? {
                OpenFolder::Active(folder) => return Ok(Some(folder)),
                OpenFolder::Missing => continue,
            }
        }
    }

    fn reopen_after_search_failure(&mut self, current: &ActiveFolder) -> Result<(), WireError> {
        self.session = None;
        match self.examine_folder(&current.folder)? {
            ExamineOutcome::ReadOnly(info) => {
                if info.uidvalidity != current.uidvalidity {
                    Err(WireError::CursorExpired)
                } else {
                    Ok(())
                }
            }
            ExamineOutcome::ReadWrite => Err(WireError::NotReadOnly),
            ExamineOutcome::Missing => Err(WireError::FolderMissing),
        }
    }

    fn select_uids(
        &mut self,
        current: &ActiveFolder,
        capacity: usize,
    ) -> Result<Selection, WireError> {
        let mut uids = Vec::new();
        let upper = u64::from(current.upper);
        let mut lo = u64::from(current.last).saturating_add(1);
        let initial = (capacity as u64).saturating_mul(8).clamp(256, 4096);
        let mut window = initial;
        let mut search_capped = false;
        while lo <= upper && uids.len() < capacity {
            let hi = lo.saturating_add(window.saturating_sub(1)).min(upper);
            let window_width = hi.saturating_sub(lo).saturating_add(1);
            let found = match self.session_mut()?.uid_search(lo as u32, hi as u32) {
                Ok(found) => found,
                Err(WireError::Malformed) if window_width > SEARCH_WINDOW_CAP => {
                    self.reopen_after_search_failure(current)?;
                    search_capped = true;
                    window = SEARCH_WINDOW_CAP;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if found.is_empty() {
                if hi == upper {
                    lo = upper.saturating_add(1);
                    break;
                }
                lo = hi.saturating_add(1);
                if search_capped {
                    window = SEARCH_WINDOW_CAP;
                } else {
                    window = window.saturating_mul(16).min(u64::from(u32::MAX));
                }
            } else {
                for uid in found {
                    if uids.len() == capacity {
                        break;
                    }
                    if u64::from(uid) >= lo && u64::from(uid) <= hi {
                        uids.push(uid);
                    }
                }
                if uids.len() >= capacity {
                    break;
                }
                if hi == upper {
                    lo = upper.saturating_add(1);
                    break;
                }
                lo = hi.saturating_add(1);
                window = if search_capped {
                    SEARCH_WINDOW_CAP
                } else {
                    initial
                };
            }
        }
        uids.sort_unstable();
        uids.dedup();
        Ok(Selection {
            uids,
            exhausted: lo > upper,
        })
    }

    fn fetch_records(&mut self, uids: &[u32]) -> Result<Vec<parse::Fetched>, WireError> {
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        self.session_mut()?.uid_fetch(&set, uids)
    }

    fn list_page_attempt(
        &mut self,
        cursor: Option<CursorData>,
        limit: usize,
    ) -> Result<Page, WireError> {
        let limit = limit.clamp(1, MAX_PAGE_SIZE);
        let mut ids: Vec<String> = Vec::new();
        let active = match cursor {
            Some(data) => match self.resume_folder(&data)? {
                ResumeFolder::Active(active) => active,
                ResumeFolder::Removed => match self.next_open_folder_after(&data.folder)? {
                    Some(active) => active,
                    None => {
                        return Ok(Page {
                            ids: Vec::new(),
                            next: None,
                        });
                    }
                },
            },
            None => match self.first_open_folder()? {
                Some(active) => active,
                None => {
                    return Ok(Page {
                        ids: Vec::new(),
                        next: None,
                    });
                }
            },
        };
        let mut current = active;
        loop {
            if current.last >= current.upper {
                match self.next_open_folder_after(&current.folder)? {
                    Some(next) => {
                        current = next;
                    }
                    None => {
                        if ids.is_empty() {
                            return Ok(Page {
                                ids: Vec::new(),
                                next: None,
                            });
                        }
                        return Ok(Page {
                            ids,
                            next: Some(encode_cursor(
                                &current.folder,
                                current.uidvalidity,
                                current.upper,
                                current.last,
                            )),
                        });
                    }
                }
            }
            let capacity = limit.saturating_sub(ids.len());
            if capacity == 0 {
                return Ok(Page {
                    ids,
                    next: Some(encode_cursor(
                        &current.folder,
                        current.uidvalidity,
                        current.upper,
                        current.last,
                    )),
                });
            }
            let selection = self.select_uids(&current, capacity)?;
            let new_last = if selection.exhausted {
                current.upper
            } else {
                selection.uids.last().copied().unwrap_or(current.last)
            };
            if selection.uids.is_empty() {
                current.last = new_last;
                if selection.exhausted {
                    continue;
                }
            }
            let records = self.fetch_records(&selection.uids)?;
            let mut by_uid: HashMap<u32, parse::Fetched> = HashMap::new();
            for record in records {
                by_uid.insert(record.uid, record);
            }
            for uid in &selection.uids {
                if let Some(record) = by_uid.get(uid) {
                    let id = encode_id(&current.folder, current.uidvalidity, *uid);
                    let metadata = Metadata {
                        id: id.clone(),
                        thread: None,
                        sender: record
                            .header
                            .as_deref()
                            .and_then(from::parse_from_header_block),
                        received: record.received,
                        unread: Some(!record.seen),
                        estimated_bytes: Some(record.size),
                    };
                    self.cache.insert(id.clone(), metadata);
                    ids.push(id);
                }
            }
            current.last = new_last;
            if !ids.is_empty() {
                return Ok(Page {
                    ids,
                    next: Some(encode_cursor(
                        &current.folder,
                        current.uidvalidity,
                        current.upper,
                        current.last,
                    )),
                });
            }
            if !selection.exhausted {
                return Ok(Page {
                    ids: Vec::new(),
                    next: Some(encode_cursor(
                        &current.folder,
                        current.uidvalidity,
                        current.upper,
                        current.last,
                    )),
                });
            }
        }
    }

    fn with_provider_retry<T>(
        &mut self,
        mut attempt: impl FnMut(&mut Self) -> Result<T, WireError>,
    ) -> Result<T, WireError> {
        let had_session = self.session.is_some();
        let mut retried = false;
        loop {
            match attempt(self) {
                Err(WireError::ConnectionClosed | WireError::Bye) if had_session && !retried => {
                    self.session = None;
                    retried = true;
                }
                Err(error) => {
                    // Keep only semantically harmless errors that do not desynchronise
                    // the selected folder/session. Any other error drops it.
                    if !matches!(error, WireError::CursorExpired | WireError::FolderMissing) {
                        self.session = None;
                    }
                    return Err(error);
                }
                Ok(value) => return Ok(value),
            }
        }
    }

    fn get_metadata_attempt(&mut self, data: &IdData) -> Result<Metadata, WireError> {
        let outcome = self.examine_folder(&data.folder)?;
        match outcome {
            ExamineOutcome::ReadOnly(info) => {
                if info.uidvalidity != data.uidvalidity {
                    return Err(WireError::CursorExpired);
                }
            }
            ExamineOutcome::ReadWrite => return Err(WireError::NotReadOnly),
            ExamineOutcome::Missing => return Err(WireError::FolderMissing),
        }
        let records = self
            .session_mut()?
            .uid_fetch(&data.uid.to_string(), &[data.uid])?;
        let record = records
            .into_iter()
            .find(|record| record.uid == data.uid)
            .ok_or(WireError::FolderMissing)?;
        Ok(Metadata {
            id: encode_id(&data.folder, data.uidvalidity, data.uid),
            thread: None,
            sender: record
                .header
                .as_deref()
                .and_then(from::parse_from_header_block),
            received: record.received,
            unread: Some(!record.seen),
            estimated_bytes: Some(record.size),
        })
    }
}

fn is_skipped_attribute(attr: &[u8]) -> bool {
    [
        b"\\Noselect".as_slice(),
        b"\\NonExistent",
        b"\\All",
        b"\\Flagged",
        b"\\Junk",
        b"\\Trash",
    ]
    .iter()
    .any(|skipped| attr.eq_ignore_ascii_case(skipped))
}

fn folder_rank(name: &[u8]) -> u8 {
    if name.eq_ignore_ascii_case(b"INBOX") {
        0
    } else {
        1
    }
}

fn compare_folder(left: &[u8], right: &[u8]) -> Ordering {
    folder_rank(left)
        .cmp(&folder_rank(right))
        .then_with(|| left.cmp(right))
}

fn valid_folder_bytes(folder: &[u8]) -> bool {
    !folder.is_empty()
        && folder.len() <= MAX_FOLDER_NAME_BYTES
        && !folder.iter().any(|byte| matches!(byte, 0 | b'\r' | b'\n'))
}

fn parse_u32_field(field: &str) -> Option<u32> {
    if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}

fn encode_cursor(folder: &[u8], uidvalidity: u32, upper: u32, last: u32) -> String {
    format!(
        "{CURSOR_VERSION}:{}:{uidvalidity}:{upper}:{last}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(folder)
    )
}

fn encode_id(folder: &[u8], uidvalidity: u32, uid: u32) -> String {
    format!(
        "{ID_VERSION}:{}:{uidvalidity}:{uid}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(folder)
    )
}

fn decode_cursor(cursor: &str) -> Option<CursorData> {
    let parts: Vec<&str> = cursor.split(':').collect();
    if parts.len() != 5 || parts[0] != CURSOR_VERSION {
        return None;
    }
    let folder = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[1])
        .ok()?;
    if !valid_folder_bytes(&folder) {
        return None;
    }
    let uidvalidity = parse_u32_field(parts[2])?;
    let upper = parse_u32_field(parts[3])?;
    let last = parse_u32_field(parts[4])?;
    if uidvalidity == 0 || last > upper {
        return None;
    }
    Some(CursorData {
        folder,
        uidvalidity,
        upper,
        last,
    })
}

fn decode_id(id: &str) -> Option<IdData> {
    let parts: Vec<&str> = id.split(':').collect();
    if parts.len() != 4 || parts[0] != ID_VERSION {
        return None;
    }
    let folder = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[1])
        .ok()?;
    if !valid_folder_bytes(&folder) {
        return None;
    }
    let uidvalidity = parse_u32_field(parts[2])?;
    let uid = parse_u32_field(parts[3])?;
    if uidvalidity == 0 || uid == 0 {
        return None;
    }
    Some(IdData {
        folder,
        uidvalidity,
        uid,
    })
}

impl MailProvider for ImapProvider {
    fn list_page(&mut self, cursor: Option<&str>, limit: usize) -> Result<Page, ProviderError> {
        self.cache.clear();
        self.folders = None;
        let decoded = match cursor {
            Some(cursor) => Some(decode_cursor(cursor).ok_or(ProviderError::CursorExpired)?),
            None => None,
        };
        let result =
            self.with_provider_retry(|provider| provider.list_page_attempt(decoded.clone(), limit));
        self.folders = None;
        result.map_err(map_provider_error)
    }

    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        if let Some(metadata) = self.cache.get(id) {
            if metadata.id == id {
                return Ok(metadata.clone());
            }
            return Err(ProviderError::Malformed);
        }
        let data = decode_id(id).ok_or(ProviderError::Malformed)?;
        self.with_provider_retry(|provider| provider.get_metadata_attempt(&data))
            .map_err(|error| match error {
                WireError::FolderMissing => ProviderError::NotFound,
                other => map_provider_error(other),
            })
    }
}

#[cfg(test)]
mod tests;
