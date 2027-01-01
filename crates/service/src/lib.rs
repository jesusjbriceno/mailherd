//! Headless MailHerd service (T4a, S2, S3, S9, S10, S12, S13).

use mailherd_engine::{
    AccountDetailData, Condition, Engine, EngineError, MailProvider, ProviderError,
    SyntheticProvider, cmp_sender_name, storage_retry_delay,
};
use serde::{Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use mailherd_engine::{
    AccountInfo, PeriodCount, Report, ReportSummary, Rule, RuleSimulation, SAMPLE_CUTOFF,
    SenderCount,
};
pub use mailherd_vault::{
    Credential, DATABASE_KEY_FILE, DatabaseKey, ImapCredential, OutlookCredential, Protector,
    Secret, Vault, VaultError,
};

mod database;
pub mod google;
mod imap_connector;
mod outlook_connector;
pub use database::{open_service, open_service_with, reset_data, reset_data_with_vault};
pub use google::{GoogleConnector, SystemBrowser};
pub use imap_connector::ImapServerConnector;
pub use outlook_connector::{MicrosoftConnector, OUTLOOK_CLIENT_ID};

pub const SAMPLE_PROVIDER: &str = "synthetic";
pub const GMAIL_PROVIDER: &str = "gmail";
pub const IMAP_PROVIDER: &str = "imap";
pub const OUTLOOK_PROVIDER: &str = "outlook";
pub const SAMPLE_ACCOUNTS: [(&str, &str); 4] = [
    ("A", "Personal"),
    ("B", "Trabajo"),
    ("C", "Compras"),
    ("D", "Boletines"),
];
pub const SAMPLE_PAGE_INTERVAL: Duration = Duration::from_secs(4);
pub const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    #[error("access denied")]
    Denied,
    #[error("request changed")]
    Changed,
    #[error("storage error")]
    Storage,
    #[error("invalid input")]
    Invalid,
    #[error("unsupported on this system")]
    Unsupported,
    #[error("credential unreadable")]
    CredentialUnreadable,
    #[error("browser could not be opened")]
    Browser,
    #[error("authorization already in progress")]
    AuthorizationInProgress,
    #[error("authorization cancelled")]
    Cancelled,
    #[error("authorization timed out")]
    TimedOut,
    #[error("authorization denied")]
    AuthorizationDenied,
    #[error("scope mismatch")]
    ScopeMismatch { revoked: bool },
    #[error("reconnect address mismatch")]
    AddressMismatch { revoked: bool },
    #[error("unknown reconnect account")]
    UnknownReconnect,
    #[error("account already exists")]
    AccountExists { kept: bool },
    #[error("web client is not supported")]
    WebClient,
    #[error("invalid client file")]
    InvalidClientFile,
    #[error("oauth client rejected")]
    InvalidClient,
    #[error("access revoked")]
    Revoked,
    #[error("oauth interrupted")]
    Interrupted,
    #[error("invalid oauth response")]
    Malformed,
    #[error("loopback listener failed")]
    Listener,
    #[error("random generation failed")]
    Random,
    #[error("server certificate rejected")]
    Certificate,
    #[error("server not reachable")]
    Unreachable,
    #[error("login rejected")]
    LoginRejected,
    #[error("server did not open the folder read-only")]
    NotReadOnly,
    #[error("server not supported")]
    UnsupportedServer,
    #[error("use the Gmail connection instead")]
    UseGmail,
    #[error("use the Outlook connection instead")]
    UseOutlook,
    /// This build has no Microsoft registration.
    #[error("the Outlook connection is not available yet")]
    OutlookUnavailable,
    #[error("unknown provider")]
    UnknownProvider,
    #[error("provider error")]
    Provider(#[from] ProviderError),
    /// The attempt failed and the new grant stays at Google or Microsoft.
    #[error("{0}; the new grant is still live")]
    GrantKept(Box<ServiceError>),
    /// Nothing was revoked: the new grant may be the one of a connected account.
    #[error("not connected and its grant may be shared: {0}")]
    GrantShared(Box<ServiceError>),
    #[error("worker unavailable")]
    Worker,
    #[error("database key is missing")]
    DatabaseKeyMissing,
    #[error("database key is unreadable")]
    DatabaseKeyUnreadable,
    #[error("database key does not open the database")]
    DatabaseKeyWrong,
    #[error("database key could not be read")]
    DatabaseKeyTemporary,
}

impl ServiceError {
    pub fn code(&self) -> &'static str {
        match self {
            ServiceError::Denied => "denied",
            ServiceError::Changed => "changed",
            ServiceError::Storage => "storage",
            ServiceError::Invalid => "invalid",
            ServiceError::Unsupported => "unsupported",
            ServiceError::CredentialUnreadable => "unreadable",
            ServiceError::Browser => "browser",
            ServiceError::AuthorizationInProgress => "authorization-in-progress",
            ServiceError::Cancelled => "cancelled",
            ServiceError::TimedOut => "timed-out",
            ServiceError::AuthorizationDenied => "authorization-denied",
            // "kept": the new grant is still live at Google and the user must remove it.
            ServiceError::ScopeMismatch { revoked: true } => "scope-mismatch",
            ServiceError::ScopeMismatch { revoked: false } => "scope-mismatch-kept",
            ServiceError::AddressMismatch { revoked: true } => "address-mismatch",
            ServiceError::AddressMismatch { revoked: false } => "address-mismatch-kept",
            ServiceError::UnknownReconnect => "unknown-account",
            ServiceError::AccountExists { kept: false } => "account-exists",
            ServiceError::AccountExists { kept: true } => "account-exists-kept",
            ServiceError::WebClient => "web-client",
            ServiceError::InvalidClientFile => "invalid-client-file",
            ServiceError::InvalidClient => "invalid-client",
            ServiceError::Revoked => "revoked",
            ServiceError::Interrupted => "interrupted",
            ServiceError::Malformed => "malformed",
            ServiceError::Listener => "listener",
            ServiceError::Random => "random",
            ServiceError::Certificate => "certificate",
            ServiceError::Unreachable => "unreachable",
            ServiceError::LoginRejected => "login-rejected",
            ServiceError::NotReadOnly => "not-read-only",
            ServiceError::UnsupportedServer => "unsupported-server",
            ServiceError::UseGmail => "use-gmail",
            ServiceError::UseOutlook => "use-outlook",
            ServiceError::OutlookUnavailable => "outlook-unavailable",
            ServiceError::UnknownProvider => "unknown-provider",
            ServiceError::Provider(error) => match error {
                ProviderError::Quota { .. } => "quota",
                ProviderError::Revoked => "revoked",
                ProviderError::CursorExpired => "cursor-expired",
                ProviderError::Interrupted => "interrupted",
                ProviderError::Malformed | ProviderError::NotFound => "malformed",
                ProviderError::ApiDisabled => "api-disabled",
            },
            ServiceError::GrantKept(_) => "grant-kept",
            ServiceError::GrantShared(_) => "shared-grant-kept",
            ServiceError::Worker => "worker",
            ServiceError::DatabaseKeyMissing => "database-key-missing",
            ServiceError::DatabaseKeyUnreadable => "database-key-unreadable",
            ServiceError::DatabaseKeyWrong => "database-key-wrong",
            ServiceError::DatabaseKeyTemporary => "database-key-temporary",
        }
    }

    /// Only a missing, unreadable or wrong key makes starting again the way out.
    pub fn offers_database_reset(&self) -> bool {
        matches!(
            self,
            ServiceError::DatabaseKeyMissing
                | ServiceError::DatabaseKeyUnreadable
                | ServiceError::DatabaseKeyWrong
        )
    }
}

impl Serialize for ServiceError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.code())
    }
}

/// Maximum number of senders returned by `Service::detail`.
pub const DETAIL_SENDERS_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverviewItem {
    pub account: AccountInfo,
    pub report: ReportSummary,
    pub published: Option<ReportSummary>,
}

/// One account included in an inventory detail response.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailAccount {
    pub account: AccountInfo,
    pub from_published: bool,
    pub status: String,
    pub complete: bool,
    /// Reference cutoff in UTC milliseconds; zero before the first inventory.
    pub cutoff: i64,
    pub processed: u64,
}

/// Read-only detail of one account or of all accounts combined.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryDetail {
    pub account: Option<String>,
    pub combined: bool,
    pub accounts: Vec<DetailAccount>,
    pub processed: u64,
    pub excluded_after_cutoff: u64,
    pub threads: u64,
    pub unread: u64,
    pub read: u64,
    pub unknown_read: u64,
    pub estimated_bytes: u64,
    pub known: u64,
    pub missing: u64,
    /// Messages whose sender is unknown, even when the list is cut (S6).
    pub unknown_senders: u64,
    /// Known senders only.
    pub distinct_senders: usize,
    pub matched_senders: usize,
    pub senders: Vec<SenderCount>,
    pub periods: Vec<PeriodCount>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectResult {
    pub account: AccountInfo,
    /// Provider of the account, so the window can tell a local deletion from
    /// a Google revocation result.
    pub provider: String,
    /// Google accepted the request. It may take a while to apply it.
    pub revoked: bool,
    /// Categorical code of the failure otherwise.
    pub cause: Option<&'static str>,
}

pub trait BrowserOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), ServiceError>;
}

pub struct Authorized {
    pub credential: Credential,
    /// Google granted something else than asked, so it cannot be used.
    pub unexpected_scope: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Discarded {
    Revoked,
    /// Kept on purpose: a connected account may depend on it.
    Shared,
    Failed,
}

pub trait GmailConnector: Send + Sync {
    /// Returns every grant obtained, even if cancelled or late: the service
    /// decides whether it can be revoked.
    fn authorize(
        &self,
        client_file: &[u8],
        browser: &dyn BrowserOpener,
        cancel: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<Authorized, ServiceError>;
    fn profile_email(&self, credential: &Credential) -> Result<String, ServiceError>;
    fn provider(
        &self,
        credential: &Credential,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError>;
    fn revoke(&self, credential: &Credential) -> Result<(), ServiceError>;
}

#[derive(Clone, PartialEq, Eq)]
pub struct ImapRequest {
    pub address: String,
    pub host: String,
    pub username: Option<String>,
    pub password: Secret,
}

impl fmt::Debug for ImapRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapRequest")
            .field("address", &"<redacted>")
            .field("host", &"<redacted>")
            .field("username", &"<redacted>")
            .field("password", &self.password)
            .finish()
    }
}

pub trait ImapConnector: Send + Sync {
    /// Connects, authenticates and opens INBOX read-only, then logs out.
    fn check(&self, credential: &ImapCredential) -> Result<(), ServiceError>;
    fn provider(&self, credential: &ImapCredential) -> Result<Box<dyn MailProvider>, ServiceError>;
}

pub struct OutlookAuthorized {
    pub credential: OutlookCredential,
    /// Lowercase address that Microsoft states for the account.
    pub address: String,
    /// Microsoft granted something else than asked, so it cannot be used.
    pub unexpected_scope: bool,
}

/// There is no revoke operation: Microsoft offers none for a single app, so
/// the user removes the permission in their account page.
pub trait OutlookConnector: Send + Sync {
    /// False while this build has no Microsoft registration.
    fn available(&self) -> bool;
    /// Returns every grant obtained, even if cancelled or late.
    fn authorize(
        &self,
        browser: &dyn BrowserOpener,
        cancel: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<OutlookAuthorized, ServiceError>;
    fn provider(
        &self,
        credential: &OutlookCredential,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError>;
}

struct PendingAuth {
    cancel: Arc<AtomicBool>,
    provider: &'static str,
}

struct WorkerHandle {
    stop_reads: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
    wake: Sender<()>,
    join: Option<JoinHandle<()>>,
}

struct Inner {
    engine: Engine,
    vault: Arc<Vault>,
    connector: Arc<dyn GmailConnector>,
    imap_connector: Arc<dyn ImapConnector>,
    outlook_connector: Arc<dyn OutlookConnector>,
    browser: Arc<dyn BrowserOpener>,
    workers: Mutex<HashMap<String, WorkerHandle>>,
    zombies: Mutex<Vec<JoinHandle<()>>>,
    pending: Mutex<Option<PendingAuth>>,
    vault_lock: Mutex<()>,
    /// Connecting, disconnecting and deleting never overlap.
    accounts_lock: Mutex<()>,
    authorization_timeout_ms: AtomicU64,
    request_counter: AtomicU64,
    shutdown: AtomicBool,
    sample_interval_ms: AtomicU64,
}

pub struct Service {
    inner: Arc<Inner>,
}

struct PendingGuard {
    inner: Arc<Inner>,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        *self.inner.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Service {
    pub fn new(
        engine: Engine,
        vault: Vault,
        connector: Arc<dyn GmailConnector>,
        browser: Arc<dyn BrowserOpener>,
    ) -> Service {
        Service::new_with_connectors(
            engine,
            vault,
            connector,
            Arc::new(ImapServerConnector),
            Arc::new(MicrosoftConnector::new(OUTLOOK_CLIENT_ID)),
            browser,
        )
    }

    pub fn new_with_connectors(
        engine: Engine,
        vault: Vault,
        connector: Arc<dyn GmailConnector>,
        imap_connector: Arc<dyn ImapConnector>,
        outlook_connector: Arc<dyn OutlookConnector>,
        browser: Arc<dyn BrowserOpener>,
    ) -> Service {
        Service {
            inner: Arc::new(Inner {
                engine,
                vault: Arc::new(vault),
                connector,
                imap_connector,
                outlook_connector,
                browser,
                workers: Mutex::new(HashMap::new()),
                zombies: Mutex::new(Vec::new()),
                pending: Mutex::new(None),
                vault_lock: Mutex::new(()),
                accounts_lock: Mutex::new(()),
                authorization_timeout_ms: AtomicU64::new(
                    u64::try_from(AUTHORIZATION_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                ),
                request_counter: AtomicU64::new(1),
                shutdown: AtomicBool::new(false),
                sample_interval_ms: AtomicU64::new(
                    u64::try_from(SAMPLE_PAGE_INTERVAL.as_millis()).unwrap_or(u64::MAX),
                ),
            }),
        }
    }

    pub fn production(engine: Engine, vault_dir: impl Into<PathBuf>) -> Service {
        Service::production_with_vault(engine, Vault::new(vault_dir))
    }

    pub fn production_with_vault(engine: Engine, vault: Vault) -> Service {
        Service::new(
            engine,
            vault,
            Arc::new(GoogleConnector),
            Arc::new(SystemBrowser),
        )
    }

    pub fn overview(&self) -> Result<Vec<OverviewItem>, ServiceError> {
        let engine = &self.inner.engine;
        let owner = engine.owner_access();
        let accounts = engine.accounts(&owner).map_err(map_engine)?;
        accounts
            .into_iter()
            .map(|account| {
                let report = engine
                    .report_summary(&owner, &account.id)
                    .map_err(map_engine)?;
                let published = engine
                    .published_summary(&owner, &account.id)
                    .map_err(map_engine)?;
                Ok(OverviewItem {
                    account,
                    report,
                    published,
                })
            })
            .collect()
    }

    /// Read-only detail of one account (`Some(id)`) or all accounts summed (`None`).
    pub fn detail(
        &self,
        account: Option<&str>,
        query: Option<&str>,
    ) -> Result<InventoryDetail, ServiceError> {
        let engine = &self.inner.engine;
        let owner = engine.owner_access();
        let details: Vec<AccountDetailData> = match account {
            Some(id) => vec![engine.account_detail(&owner, id).map_err(map_engine)?],
            None => engine
                .accounts(&owner)
                .map_err(map_engine)?
                .into_iter()
                .filter_map(|a| match engine.account_detail(&owner, &a.id) {
                    // Deleted since it was listed: the rest still counts.
                    Err(EngineError::Denied) => None,
                    other => Some(other.map_err(map_engine)),
                })
                .collect::<Result<Vec<_>, _>>()?,
        };
        let mut accounts = Vec::with_capacity(details.len());
        let mut processed = 0u64;
        let mut excluded_after_cutoff = 0u64;
        let mut threads = 0u64;
        let mut unread = 0u64;
        let mut read = 0u64;
        let mut unknown_read = 0u64;
        let mut estimated_bytes = 0u64;
        let mut known = 0u64;
        let mut missing = 0u64;
        let mut senders_map: BTreeMap<Option<String>, u64> = BTreeMap::new();
        let mut periods_map: BTreeMap<Option<String>, u64> = BTreeMap::new();
        for d in details {
            processed += d.processed;
            excluded_after_cutoff += d.excluded_after_cutoff;
            threads += d.threads;
            unread += d.unread;
            read += d.read;
            unknown_read += d.unknown_read;
            estimated_bytes += d.estimated_bytes;
            known += d.known;
            missing += d.missing;
            for (sender, count) in d.senders {
                *senders_map.entry(sender).or_insert(0) += count;
            }
            for (period, count) in d.periods {
                *periods_map.entry(period).or_insert(0) += count;
            }
            accounts.push(DetailAccount {
                account: d.account,
                from_published: d.from_published,
                status: d.status,
                complete: d.complete,
                cutoff: d.cutoff,
                processed: d.processed,
            });
        }
        let needle = fold_case(query.unwrap_or("").trim());
        let unknown_senders = senders_map.get(&None).copied().unwrap_or(0);
        let distinct_senders = senders_map.keys().flatten().count();
        let mut senders: Vec<SenderCount> = senders_map
            .into_iter()
            .filter(|(sender, _)| {
                if needle.is_empty() {
                    true
                } else {
                    sender
                        .as_deref()
                        .is_some_and(|s| fold_case(s).contains(&needle))
                }
            })
            .map(|(sender, count)| SenderCount { sender, count })
            .collect();
        let matched_senders = senders.len();
        senders.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| cmp_sender_name(&a.sender, &b.sender))
        });
        senders.truncate(DETAIL_SENDERS_LIMIT);

        let mut periods: Vec<PeriodCount> = periods_map
            .into_iter()
            .map(|(period, count)| PeriodCount { period, count })
            .collect();
        periods.sort_by(|a, b| cmp_sender_name(&a.period, &b.period));

        Ok(InventoryDetail {
            account: account.map(str::to_string),
            combined: account.is_none(),
            accounts,
            processed,
            excluded_after_cutoff,
            threads,
            unread,
            read,
            unknown_read,
            estimated_bytes,
            known,
            missing,
            unknown_senders,
            distinct_senders,
            matched_senders,
            senders,
            periods,
        })
    }

    /// Read-only: what a set of rules would propose over one inventory. The
    /// rules are not stored and there is no way to carry out a proposal.
    pub fn simulate_rules(
        &self,
        account: &str,
        mut rules: Vec<Rule>,
    ) -> Result<RuleSimulation, ServiceError> {
        for rule in &mut rules {
            for condition in rule.when.iter_mut().chain(&mut rule.except) {
                match condition {
                    Condition::Sender(text) => *text = text.trim().to_string(),
                    Condition::Domain(text) => {
                        let name = text.trim();
                        *text = name.strip_prefix('@').unwrap_or(name).to_string();
                    }
                    _ => {}
                }
            }
        }
        let engine = &self.inner.engine;
        engine
            .simulate_rules(&engine.owner_access(), account, &rules)
            .map_err(map_engine)
    }

    pub fn add_sample(&self, account: &str) -> Result<(), ServiceError> {
        let (_, name) = SAMPLE_ACCOUNTS
            .iter()
            .find(|(id, _)| *id == account)
            .ok_or(ServiceError::Invalid)?;
        self.ensure_sample(account, name)
    }

    pub fn add_samples(&self) -> Result<(), ServiceError> {
        let mut first_error = None;
        for (id, name) in SAMPLE_ACCOUNTS {
            if let Err(error) = self.ensure_sample(id, name)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// All at once: start-up completes a sample that is only partly there.
    pub fn remove_samples(&self) -> Result<(), ServiceError> {
        let owner = self.inner.engine.owner_access();
        let accounts = self.inner.engine.accounts(&owner).map_err(map_engine)?;
        for account in accounts {
            if account.provider == SAMPLE_PROVIDER {
                self.delete_local_data(&account.id)?;
            }
        }
        Ok(())
    }

    fn ensure_sample(&self, id: &str, name: &str) -> Result<(), ServiceError> {
        let result = self
            .inner
            .engine
            .ensure_started(id, name, SAMPLE_PROVIDER, "sample", SAMPLE_CUTOFF)
            .map_err(map_engine);
        if self.inner.has_worker(id) {
            self.inner.wake(id);
            return result;
        }
        result?;
        let stop = Arc::new(AtomicBool::new(false));
        let provider = sample_provider(id, stop.clone());
        self.inner.spawn_worker(id, provider, stop, true)
    }

    pub fn add_gmail(
        &self,
        client_file: &[u8],
        reconnect: Option<&str>,
    ) -> Result<AccountInfo, ServiceError> {
        if !self.inner.vault.credentials_supported() {
            return Err(ServiceError::Unsupported);
        }
        let (cancel, _guard) = self.claim_pending(GMAIL_PROVIDER)?;
        let reconnect_account = self.reconnect_target(GMAIL_PROVIDER, reconnect)?;

        let timeout =
            Duration::from_millis(self.inner.authorization_timeout_ms.load(Ordering::SeqCst));
        let started = Instant::now();
        let Authorized {
            credential,
            unexpected_scope,
        } = {
            let cancel_flag = cancel.clone();
            let is_cancelled = move || cancel_flag.load(Ordering::SeqCst);
            self.inner.connector.authorize(
                client_file,
                self.inner.browser.as_ref(),
                &is_cancelled,
                timeout,
            )?
        };
        if unexpected_scope {
            let revoked = self.inner.discard_grant(&credential, None) == Discarded::Revoked;
            return Err(ServiceError::ScopeMismatch { revoked });
        }
        let interrupted = || {
            if cancel.load(Ordering::SeqCst) {
                Err(ServiceError::Cancelled)
            } else if started.elapsed() >= timeout {
                Err(ServiceError::TimedOut)
            } else {
                Ok(())
            }
        };
        let profile = interrupted()
            .and_then(|()| self.inner.connector.profile_email(&credential))
            .and_then(|profile| interrupted().map(|()| profile));
        let address = match profile {
            Ok(profile) => profile.to_ascii_lowercase(),
            Err(error) => {
                return Err(match self.inner.discard_grant(&credential, None) {
                    Discarded::Revoked => error,
                    Discarded::Shared => ServiceError::GrantShared(Box::new(error)),
                    Discarded::Failed => ServiceError::GrantKept(Box::new(error)),
                });
            }
        };
        let account_id = format!("gmail:{address}");
        if reconnect_account
            .as_ref()
            .is_some_and(|expected| expected.id != account_id)
        {
            let revoked =
                self.inner.discard_grant(&credential, Some(&account_id)) == Discarded::Revoked;
            return Err(ServiceError::AddressMismatch { revoked });
        }
        // The browser step takes minutes: the account may have changed meanwhile.
        self.finish_connect(
            &account_id,
            reconnect_account.as_ref(),
            &cancel,
            |error| ServiceError::GrantKept(Box::new(map_engine(error))),
            || {
                let kept =
                    self.inner.discard_grant(&credential, Some(&account_id)) == Discarded::Failed;
                Err(ServiceError::AccountExists { kept })
            },
            |exists| {
                self.connect(&account_id, &address, GMAIL_PROVIDER, exists, |vault| {
                    vault.save(&account_id, &credential)
                })
            },
            |error| match self.inner.discard_grant(&credential, Some(&account_id)) {
                Discarded::Failed => ServiceError::GrantKept(Box::new(error)),
                Discarded::Revoked | Discarded::Shared => error,
            },
        )
    }

    pub fn add_imap(
        &self,
        request: ImapRequest,
        reconnect: Option<&str>,
    ) -> Result<AccountInfo, ServiceError> {
        if !self.inner.vault.credentials_supported() {
            return Err(ServiceError::Unsupported);
        }
        let raw_address = request.address;
        let address = validate_imap_address(&raw_address)?;
        let host = normalize_imap_host(&request.host)?;
        if is_google_imap_host(&host) {
            return Err(ServiceError::UseGmail);
        }
        if is_outlook_imap_host(&host) {
            return Err(ServiceError::UseOutlook);
        }
        let username = match request.username {
            Some(username) => username,
            None => raw_address,
        };
        if !valid_imap_field(&username, 1024)
            || !valid_imap_field(request.password.expose_secret(), 4096)
        {
            return Err(ServiceError::Invalid);
        }
        let credential = ImapCredential {
            host: host.clone(),
            username,
            password: request.password,
        };
        let account_id = format!("imap:{host}:{address}");

        let (cancel, _guard) = self.claim_pending(IMAP_PROVIDER)?;
        let reconnect_account = self.reconnect_target(IMAP_PROVIDER, reconnect)?;
        if reconnect_account
            .as_ref()
            .is_some_and(|expected| expected.id != account_id)
        {
            return Err(ServiceError::AddressMismatch { revoked: false });
        }

        let checked = self.inner.imap_connector.check(&credential);
        if cancel.load(Ordering::SeqCst) {
            return Err(ServiceError::Cancelled);
        }
        checked?;

        self.finish_connect(
            &account_id,
            reconnect_account.as_ref(),
            &cancel,
            map_engine,
            || Err(ServiceError::AccountExists { kept: false }),
            |exists| {
                self.connect(&account_id, &address, IMAP_PROVIDER, exists, |vault| {
                    vault.save_imap(&account_id, &credential)
                })
            },
            |error| error,
        )
    }

    /// True when this build can connect Outlook accounts.
    pub fn outlook_available(&self) -> bool {
        self.inner.outlook_connector.available()
    }

    pub fn add_outlook(&self, reconnect: Option<&str>) -> Result<AccountInfo, ServiceError> {
        if !self.outlook_available() {
            return Err(ServiceError::OutlookUnavailable);
        }
        if !self.inner.vault.credentials_supported() {
            return Err(ServiceError::Unsupported);
        }
        let (cancel, _guard) = self.claim_pending(OUTLOOK_PROVIDER)?;
        let reconnect_account = self.reconnect_target(OUTLOOK_PROVIDER, reconnect)?;
        let timeout =
            Duration::from_millis(self.inner.authorization_timeout_ms.load(Ordering::SeqCst));
        let started = Instant::now();
        let OutlookAuthorized {
            credential,
            address,
            unexpected_scope,
        } = {
            let cancel_flag = cancel.clone();
            let is_cancelled = move || cancel_flag.load(Ordering::SeqCst);
            self.inner.outlook_connector.authorize(
                self.inner.browser.as_ref(),
                &is_cancelled,
                timeout,
            )?
        };
        let account_id = format!("{OUTLOOK_PROVIDER}:{address}");
        // The permission is one per person and app: a connected account that
        // uses it explains why it stays, any other case must be told.
        let in_use = || {
            self.account_info(&account_id)
                .is_ok_and(|account| account.state == "connected")
        };
        let kept = |error: ServiceError| {
            if in_use() {
                error
            } else {
                ServiceError::GrantKept(Box::new(error))
            }
        };
        if unexpected_scope {
            return Err(ServiceError::ScopeMismatch { revoked: false });
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(kept(ServiceError::Cancelled));
        }
        if started.elapsed() >= timeout {
            return Err(kept(ServiceError::TimedOut));
        }
        if reconnect_account
            .as_ref()
            .is_some_and(|expected| expected.id != account_id)
        {
            return Err(ServiceError::AddressMismatch { revoked: in_use() });
        }
        self.finish_connect(
            &account_id,
            reconnect_account.as_ref(),
            &cancel,
            |error| ServiceError::GrantKept(Box::new(map_engine(error))),
            || Err(ServiceError::AccountExists { kept: false }),
            |exists| {
                self.connect(&account_id, &address, OUTLOOK_PROVIDER, exists, |vault| {
                    vault.save_outlook(&account_id, &credential)
                })
            },
            kept,
        )
    }

    /// Takes the only connection slot until the guard is dropped.
    fn claim_pending(
        &self,
        provider: &'static str,
    ) -> Result<(Arc<AtomicBool>, PendingGuard), ServiceError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut pending = self.inner.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.is_some() {
            return Err(ServiceError::AuthorizationInProgress);
        }
        *pending = Some(PendingAuth {
            cancel: cancel.clone(),
            provider,
        });
        Ok((
            cancel,
            PendingGuard {
                inner: self.inner.clone(),
            },
        ))
    }

    /// The account to reconnect, which must exist and be of this provider.
    fn reconnect_target(
        &self,
        provider: &str,
        reconnect: Option<&str>,
    ) -> Result<Option<AccountInfo>, ServiceError> {
        let Some(id) = reconnect else {
            return Ok(None);
        };
        let owner = self.inner.engine.owner_access();
        self.inner
            .engine
            .accounts(&owner)
            .map_err(map_engine)?
            .into_iter()
            .find(|account| account.id == id && account.provider == provider)
            .map(Some)
            .ok_or(ServiceError::UnknownReconnect)
    }

    /// Shared S12 order for every provider after the network or browser step:
    /// lock, re-read, generation check, connect, and undo on failure.
    #[allow(clippy::too_many_arguments)]
    fn finish_connect(
        &self,
        account_id: &str,
        reconnect_account: Option<&AccountInfo>,
        cancel: &AtomicBool,
        accounts_error: impl FnOnce(EngineError) -> ServiceError,
        on_exists: impl FnOnce() -> Result<AccountInfo, ServiceError>,
        save_and_connect: impl FnOnce(bool) -> Result<(), ServiceError>,
        on_failure: impl FnOnce(ServiceError) -> ServiceError,
    ) -> Result<AccountInfo, ServiceError> {
        let _accounts = self.inner.lock_accounts();
        let owner = self.inner.engine.owner_access();
        let accounts = match self.inner.engine.accounts(&owner) {
            Ok(accounts) => accounts,
            Err(error) => return Err(accounts_error(error)),
        };
        let existing = accounts
            .into_iter()
            .find(|account| account.id == account_id);
        let connected = existing
            .as_ref()
            .is_some_and(|account| account.state == "connected");
        if cancel.load(Ordering::SeqCst) {
            return Err(on_failure(ServiceError::Cancelled));
        }
        if reconnect_account.is_some_and(|before| {
            existing.as_ref().map(|now| now.generation) != Some(before.generation)
                || existing.as_ref().map(|now| &now.state) != Some(&before.state)
        }) {
            return Err(on_failure(ServiceError::Changed));
        }
        if connected && reconnect_account.is_none() {
            return on_exists();
        }
        save_and_connect(existing.is_some())
            .inspect_err(|_| self.undo_connect(account_id, connected))
            .map_err(on_failure)?;
        self.account_info(account_id)
    }

    /// After a failed attempt a connected account goes on with whichever
    /// credential is saved; any other one stays disconnected without one.
    fn undo_connect(&self, id: &str, was_connected: bool) {
        let info = match self.account_info(id) {
            Ok(info) => info,
            // Only a new account can be missing. On a read error the start-up
            // cleanup decides, so that a connected account keeps its credential.
            Err(error) => {
                if error == ServiceError::Denied {
                    let _ = self.inner.delete_credential(id);
                }
                return;
            }
        };
        if was_connected {
            let _ = self.spawn_worker_for(&info);
        } else {
            let _ = self.inner.engine.disconnect(id, info.generation);
            let _ = self.inner.delete_credential(id);
        }
    }

    /// Saves the credential before the account can use it.
    fn connect(
        &self,
        id: &str,
        address: &str,
        provider: &'static str,
        exists: bool,
        save: impl FnOnce(&Vault) -> Result<(), VaultError>,
    ) -> Result<(), ServiceError> {
        let inner = &self.inner;
        inner.retire_worker(id);
        inner.with_vault(save).map_err(map_vault)?;
        if !exists {
            inner
                .engine
                .add_account(id, address, provider, None)
                .map_err(map_engine)?;
        }
        inner.engine.authorize(id, None).map_err(map_engine)?;
        inner
            .engine
            .start_inventory(id, &inner.next_request_id(provider), now_ms())
            .map_err(map_engine)?;
        self.spawn_worker_for(&self.account_info(id)?)
    }

    /// True while the user is authorising an account in the browser.
    pub fn authorizing(&self) -> bool {
        self.authorizing_provider().is_some()
    }

    /// Provider of the connection in progress, if any.
    pub fn authorizing_provider(&self) -> Option<&'static str> {
        let pending = self.inner.pending.lock();
        pending
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|pending| pending.provider)
    }

    pub fn cancel_authorization(&self) -> Result<(), ServiceError> {
        if let Some(pending) = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            pending.cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    pub fn start(&self, account: &str, request_id: &str) -> Result<(), ServiceError> {
        // A worker created during a reconnection would keep the old credential.
        let _accounts = self.inner.lock_accounts();
        let info = self.account_info(account)?;
        ensure_known_provider(&info.provider)?;
        let cutoff = match info.provider.as_str() {
            SAMPLE_PROVIDER => SAMPLE_CUTOFF,
            GMAIL_PROVIDER | IMAP_PROVIDER | OUTLOOK_PROVIDER => now_ms(),
            _ => return Err(ServiceError::UnknownProvider),
        };
        self.inner
            .engine
            .start_inventory(account, request_id, cutoff)
            .map_err(map_engine)?;
        if !self.inner.has_worker(account) {
            self.spawn_worker_for(&info)?;
        } else {
            self.inner.wake(account);
        }
        Ok(())
    }

    pub fn pause(&self, account: &str) -> Result<(), ServiceError> {
        let info = self.account_info(account)?;
        ensure_known_provider(&info.provider)?;
        let previous = self.inner.set_stop_reads(account, true);
        match self.inner.engine.pause(account) {
            Ok(_) => Ok(()),
            Err(error) => {
                if previous == Some(false) {
                    self.inner.set_stop_reads(account, false);
                }
                Err(map_engine(error))
            }
        }
    }

    pub fn resume(&self, account: &str) -> Result<(), ServiceError> {
        let _accounts = self.inner.lock_accounts();
        let info = self.account_info(account)?;
        ensure_known_provider(&info.provider)?;
        self.inner.engine.resume(account).map_err(map_engine)?;
        if self.inner.set_stop_reads(account, false).is_none() {
            self.spawn_worker_for(&info)?;
        } else {
            self.inner.wake(account);
        }
        Ok(())
    }

    pub fn disconnect(&self, account: &str) -> Result<DisconnectResult, ServiceError> {
        let _accounts = self.inner.lock_accounts();
        self.disconnect_locked(account)
    }

    /// The caller holds the accounts lock, also while revoking: Google would
    /// also revoke a connection made meanwhile.
    fn disconnect_locked(&self, account: &str) -> Result<DisconnectResult, ServiceError> {
        let info = self.account_info(account)?;
        ensure_known_provider(&info.provider)?;
        let provider = info.provider.clone();
        let updated = self
            .inner
            .engine
            .disconnect(account, info.generation)
            .map_err(map_engine)?;
        self.inner.retire_worker(account);
        match provider.as_str() {
            GMAIL_PROVIDER => {
                let (credential, deleted) = {
                    let _guard = self
                        .inner
                        .vault_lock
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let loaded = self.inner.vault.load(account);
                    (loaded.ok().flatten(), self.inner.vault.delete(account))
                };
                let revoked = match credential {
                    Some(credential) => self.inner.connector.revoke(&credential),
                    None => Err(ServiceError::CredentialUnreadable),
                };
                deleted.map_err(map_vault)?;
                Ok(DisconnectResult {
                    account: updated,
                    provider,
                    revoked: revoked.is_ok(),
                    cause: revoked.err().map(|error| error.code()),
                })
            }
            IMAP_PROVIDER | OUTLOOK_PROVIDER | SAMPLE_PROVIDER => {
                let _guard = self
                    .inner
                    .vault_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                self.inner.vault.delete(account).map_err(map_vault)?;
                Ok(DisconnectResult {
                    account: updated,
                    provider,
                    revoked: false,
                    cause: None,
                })
            }
            _ => Err(ServiceError::UnknownProvider),
        }
    }

    /// Disconnects first when needed and tells whether Google revoked the grant.
    /// `None`: it was already disconnected, so the grant may still be live.
    /// Outlook never answers true: only the user can remove that permission.
    pub fn delete_local_data(&self, account: &str) -> Result<Option<bool>, ServiceError> {
        let _accounts = self.inner.lock_accounts();
        let info = self.account_info(account)?;
        ensure_known_provider(&info.provider)?;
        let revoked = match info.provider.as_str() {
            GMAIL_PROVIDER => {
                if info.state == "disconnected" {
                    None
                } else {
                    Some(self.disconnect_locked(account)?.revoked)
                }
            }
            OUTLOOK_PROVIDER => {
                if info.state == "disconnected" {
                    None
                } else {
                    Some(self.disconnect_locked(account)?.revoked)
                }
            }
            IMAP_PROVIDER => {
                // Late reads are rejected before anything is deleted.
                if info.state != "disconnected" {
                    self.disconnect_locked(account)?;
                }
                Some(true)
            }
            SAMPLE_PROVIDER => Some(true),
            _ => return Err(ServiceError::UnknownProvider),
        };
        self.inner.retire_worker(account);
        self.inner
            .engine
            .delete_account_data(account)
            .map_err(map_engine)?;
        self.inner.delete_credential(account).map_err(map_vault)?;
        Ok(revoked)
    }

    pub fn startup(&self) -> Result<(), ServiceError> {
        let engine = &self.inner.engine;
        engine.recover().map_err(map_engine)?;
        let owner = engine.owner_access();
        let accounts = engine.accounts(&owner).map_err(map_engine)?;
        {
            let keep: Vec<&str> = accounts
                .iter()
                .filter(|account| account.state != "disconnected")
                .map(|account| account.id.as_str())
                .collect();
            let _guard = self
                .inner
                .vault_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // Best effort: it is tried again on every start.
            let _ = self.inner.vault.retain(keep);
        }
        if accounts.iter().any(|a| a.provider == SAMPLE_PROVIDER) {
            // Completes a setup that a closed process left halfway.
            for (id, name) in SAMPLE_ACCOUNTS {
                engine
                    .ensure_started(id, name, SAMPLE_PROVIDER, "sample", SAMPLE_CUTOFF)
                    .map_err(map_engine)?;
            }
        }
        let accounts = engine.accounts(&owner).map_err(map_engine)?;
        for account in accounts.iter().filter(|a| a.state == "connected") {
            if self.inner.has_worker(&account.id) {
                self.inner.wake(&account.id);
                continue;
            }
            // One account that cannot start must not stop the others. The reason
            // is kept in its state, or comes back when the user resumes it.
            let _ = self.spawn_worker_for(account);
        }
        Ok(())
    }

    fn mark_needs_reconnect(&self, account: &AccountInfo) -> Result<(), ServiceError> {
        self.inner.retire_worker(&account.id);
        self.inner
            .engine
            .disconnect(&account.id, account.generation)
            .map_err(map_engine)?;
        let _ = self.inner.delete_credential(&account.id);
        Ok(())
    }

    fn spawn_worker_for(&self, info: &AccountInfo) -> Result<(), ServiceError> {
        match info.provider.as_str() {
            SAMPLE_PROVIDER => {
                let stop = Arc::new(AtomicBool::new(false));
                let provider = sample_provider(&info.id, stop.clone());
                self.inner.spawn_worker(&info.id, provider, stop, true)
            }
            GMAIL_PROVIDER => {
                let credential =
                    self.load_saved_credential(info, |inner| inner.load_credential(&info.id))?;
                let stop = Arc::new(AtomicBool::new(false));
                let provider =
                    self.inner
                        .build_gmail_provider(&info.id, &credential, stop.clone())?;
                self.inner.spawn_worker(&info.id, provider, stop, false)
            }
            IMAP_PROVIDER => {
                let credential = self.load_saved_credential(info, |inner| {
                    inner.with_vault(|vault| vault.load_imap(&info.id))
                })?;
                let stop = Arc::new(AtomicBool::new(false));
                let provider = self.inner.build_imap_provider(&credential, stop.clone())?;
                self.inner.spawn_worker(&info.id, provider, stop, false)
            }
            OUTLOOK_PROVIDER => {
                let credential = self.load_saved_credential(info, |inner| {
                    inner.with_vault(|vault| vault.load_outlook(&info.id))
                })?;
                let stop = Arc::new(AtomicBool::new(false));
                let provider =
                    self.inner
                        .build_outlook_provider(&info.id, &credential, stop.clone())?;
                self.inner.spawn_worker(&info.id, provider, stop, false)
            }
            _ => Err(ServiceError::UnknownProvider),
        }
    }

    /// Missing or unreadable credentials need reconnection, while a temporary
    /// read error keeps the credential and the connected state.
    fn load_saved_credential<T>(
        &self,
        info: &AccountInfo,
        load: impl FnOnce(&Inner) -> Result<Option<T>, VaultError>,
    ) -> Result<T, ServiceError> {
        match load(&self.inner) {
            Ok(Some(value)) => Ok(value),
            // A read error may be temporary: the credential stays.
            Err(error @ VaultError::Io(_)) => Err(map_vault(error)),
            missing => {
                self.mark_needs_reconnect(info)?;
                Err(missing
                    .err()
                    .map_or(ServiceError::CredentialUnreadable, map_vault))
            }
        }
    }

    fn account_info(&self, account: &str) -> Result<AccountInfo, ServiceError> {
        let owner = self.inner.engine.owner_access();
        self.inner
            .engine
            .accounts(&owner)
            .map_err(map_engine)?
            .into_iter()
            .find(|info| info.id == account)
            .ok_or(ServiceError::Denied)
    }

    #[cfg(test)]
    pub(crate) fn set_authorization_timeout_for_tests(&self, duration: Duration) {
        self.inner.authorization_timeout_ms.store(
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    }

    #[cfg(test)]
    pub(crate) fn set_sample_interval_for_tests(&self, duration: Duration) {
        self.inner.sample_interval_ms.store(
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        let mut handles = Vec::new();
        {
            let mut workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
            for (_, mut worker) in workers.drain() {
                worker.stop_reads.store(true, Ordering::SeqCst);
                worker.terminate.store(true, Ordering::SeqCst);
                let _ = worker.wake.send(());
                if let Some(join) = worker.join.take() {
                    handles.push(join);
                }
            }
        }
        {
            let mut zombies = self.inner.zombies.lock().unwrap_or_else(|e| e.into_inner());
            handles.extend(zombies.drain(..));
        }
        if let Some(pending) = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            pending.cancel.store(true, Ordering::SeqCst);
        }
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Inner {
    fn lock_accounts(&self) -> std::sync::MutexGuard<'_, ()> {
        self.accounts_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Gives up a grant that will not be used. Google revokes all tokens of a
    /// user and project together, so a connected account that may share the grant
    /// keeps it. `None`: address unknown.
    fn discard_grant(&self, credential: &Credential, account: Option<&str>) -> Discarded {
        let owner = self.engine.owner_access();
        let Ok(accounts) = self.engine.accounts(&owner) else {
            return Discarded::Failed;
        };
        let shared = accounts
            .iter()
            .filter(|a| a.provider == GMAIL_PROVIDER && a.state == "connected")
            .filter(|a| account.is_none_or(|id| id == a.id))
            .any(|a| match self.load_credential(&a.id) {
                Ok(Some(saved)) => same_project(&saved.client_id, &credential.client_id),
                Ok(None) => false,
                Err(_) => true,
            });
        if shared {
            Discarded::Shared
        } else if self.connector.revoke(credential).is_ok() {
            Discarded::Revoked
        } else {
            Discarded::Failed
        }
    }

    fn with_vault<T>(
        &self,
        work: impl FnOnce(&Vault) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        work(&self.vault)
    }

    fn load_credential(&self, account: &str) -> Result<Option<Credential>, VaultError> {
        self.with_vault(|vault| vault.load(account))
    }

    fn delete_credential(&self, account: &str) -> Result<(), VaultError> {
        self.with_vault(|vault| vault.delete(account))
    }

    /// Saves a replaced refresh token, even while paused, but only over the
    /// credential this worker knows: after disconnecting or reconnecting there
    /// is another one, or none.
    fn rotation_saver<C: Clone + PartialEq + Send + 'static>(
        self: &Arc<Self>,
        account: &str,
        credential: &C,
        load: fn(&Vault, &str) -> Result<Option<C>, VaultError>,
        save: fn(&Vault, &str, &C) -> Result<(), VaultError>,
        with_refresh: fn(&C, &Secret) -> C,
    ) -> Box<dyn Fn(&Secret) -> bool + Send> {
        let last = Mutex::new(credential.clone());
        let inner = self.clone();
        let account = account.to_string();
        Box::new(move |new_refresh: &Secret| -> bool {
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            let updated = with_refresh(&last, new_refresh);
            let saved = inner
                .with_vault(|vault| {
                    let known = load(vault, &account)?.is_some_and(|saved| saved == *last);
                    if known {
                        save(vault, &account, &updated)?;
                    }
                    Ok(known)
                })
                .unwrap_or(false);
            if saved {
                *last = updated;
            }
            saved
        })
    }

    fn build_gmail_provider(
        self: &Arc<Self>,
        account: &str,
        credential: &Credential,
        stop: Arc<AtomicBool>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        let on_rotate = self.rotation_saver(
            account,
            credential,
            Vault::load,
            Vault::save,
            |last, refresh_token| Credential {
                refresh_token: refresh_token.clone(),
                ..last.clone()
            },
        );
        let provider = self.connector.provider(credential, on_rotate)?;
        Ok(Box::new(ControlledProvider {
            inner: provider,
            stop,
        }))
    }

    fn build_outlook_provider(
        self: &Arc<Self>,
        account: &str,
        credential: &OutlookCredential,
        stop: Arc<AtomicBool>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        let on_rotate = self.rotation_saver(
            account,
            credential,
            Vault::load_outlook,
            Vault::save_outlook,
            |last, refresh_token| OutlookCredential {
                refresh_token: refresh_token.clone(),
                ..last.clone()
            },
        );
        let provider = self.outlook_connector.provider(credential, on_rotate)?;
        Ok(Box::new(ControlledProvider {
            inner: provider,
            stop,
        }))
    }

    fn build_imap_provider(
        &self,
        credential: &ImapCredential,
        stop: Arc<AtomicBool>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        let provider = self.imap_connector.provider(credential)?;
        Ok(Box::new(ControlledProvider {
            inner: provider,
            stop,
        }))
    }

    fn next_request_id(&self, provider: &str) -> String {
        let n = self.request_counter.fetch_add(1, Ordering::SeqCst);
        format!("{provider}-connect-{}-{n}", now_ms())
    }

    fn has_worker(&self, account: &str) -> bool {
        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(account)
    }

    fn wake(&self, account: &str) {
        if let Some(worker) = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(account)
        {
            let _ = worker.wake.send(());
        }
    }

    fn set_stop_reads(&self, account: &str, value: bool) -> Option<bool> {
        let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers.get(account).map(|worker| {
            let previous = worker.stop_reads.swap(value, Ordering::SeqCst);
            let _ = worker.wake.send(());
            previous
        })
    }

    fn retire_worker(&self, account: &str) {
        let handle = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(account);
        if let Some(mut worker) = handle {
            worker.stop_reads.store(true, Ordering::SeqCst);
            worker.terminate.store(true, Ordering::SeqCst);
            let _ = worker.wake.send(());
            if let Some(join) = worker.join.take() {
                self.zombies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(join);
            }
        }
        self.reap_zombies();
    }

    fn reap_zombies(&self) {
        let mut zombies = self.zombies.lock().unwrap_or_else(|e| e.into_inner());
        let pending = std::mem::take(&mut *zombies);
        let mut keep = Vec::new();
        for join in pending {
            if join.is_finished() {
                let _ = join.join();
            } else {
                keep.push(join);
            }
        }
        *zombies = keep;
    }

    fn spawn_worker(
        self: &Arc<Self>,
        account: &str,
        provider: Box<dyn MailProvider>,
        stop_reads: Arc<AtomicBool>,
        is_sample: bool,
    ) -> Result<(), ServiceError> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(ServiceError::Worker);
        }
        self.reap_zombies();
        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        if workers.contains_key(account) {
            if let Some(worker) = workers.get(account) {
                let _ = worker.wake.send(());
            }
            return Ok(());
        }
        let terminate = Arc::new(AtomicBool::new(false));
        let (wake_tx, wake_rx) = mpsc::channel();
        let inner = self.clone();
        let account_owned = account.to_string();
        let loop_stop = stop_reads.clone();
        let loop_terminate = terminate.clone();
        let builder = thread::Builder::new().name("mailherd-worker".to_string());
        let join = builder
            .spawn(move || {
                let mut provider = provider;
                worker_loop(
                    inner,
                    account_owned,
                    provider.as_mut(),
                    loop_stop,
                    loop_terminate,
                    wake_rx,
                    is_sample,
                );
            })
            .map_err(|_| ServiceError::Worker)?;
        workers.insert(
            account.to_string(),
            WorkerHandle {
                stop_reads,
                terminate,
                wake: wake_tx,
                join: Some(join),
            },
        );
        Ok(())
    }
}

struct ControlledProvider {
    inner: Box<dyn MailProvider>,
    stop: Arc<AtomicBool>,
}

impl ControlledProvider {
    fn check(&self) -> Result<(), ProviderError> {
        if self.stop.load(Ordering::SeqCst) {
            Err(ProviderError::Interrupted)
        } else {
            Ok(())
        }
    }
}

impl MailProvider for ControlledProvider {
    fn list_page(
        &mut self,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<mailherd_engine::Page, ProviderError> {
        self.check()?;
        self.inner.list_page(cursor, limit)
    }

    fn get_metadata(&mut self, id: &str) -> Result<mailherd_engine::Metadata, ProviderError> {
        self.check()?;
        self.inner.get_metadata(id)
    }
}

fn sample_provider(account: &str, stop: Arc<AtomicBool>) -> Box<dyn MailProvider> {
    Box::new(ControlledProvider {
        inner: Box::new(SyntheticProvider::csv(account)),
        stop,
    })
}

/// Google client ids start with the project number.
fn same_project(one: &str, other: &str) -> bool {
    let project = |id: &str| {
        id.split_once('-')
            .map(|(number, _)| number.to_string())
            .filter(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    };
    one == other || project(one).is_some_and(|number| project(other) == Some(number))
}

/// What a worker does after one round.
enum Next {
    Now,
    After(Duration),
    /// Nothing left until the user acts.
    Idle,
}

fn worker_loop(
    inner: Arc<Inner>,
    account: String,
    provider: &mut dyn MailProvider,
    stop_reads: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
    wake: Receiver<()>,
    is_sample: bool,
) {
    let mut failures = 0;
    while !terminate.load(Ordering::SeqCst) && !inner.shutdown.load(Ordering::SeqCst) {
        let next = if stop_reads.load(Ordering::SeqCst) {
            Next::Idle
        } else {
            round(&inner, &account, provider, is_sample, &mut failures)
        };
        // Any wake-up starts a new round, which checks the state again.
        let woken = match next {
            Next::Now => Ok(()),
            Next::After(delay) => wake.recv_timeout(delay),
            Next::Idle => wake.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if woken == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

/// Reads one page of the account, if it has work.
fn round(
    inner: &Inner,
    account: &str,
    provider: &mut dyn MailProvider,
    is_sample: bool,
    failures: &mut u32,
) -> Next {
    let owner = inner.engine.owner_access();
    let until = |at: i64| Duration::from_millis(u64::try_from(at - now_ms()).unwrap_or(0));
    let mut back_off = || {
        *failures = failures.saturating_add(1);
        Next::After(storage_retry_delay(*failures))
    };
    let before = match inner.engine.status(&owner, account) {
        Ok(Some(status)) => status,
        Ok(None) => return Next::Idle,
        Err(_) => return back_off(),
    };
    match (before.state.as_str(), before.retry_at) {
        ("waiting", Some(at)) if at > now_ms() => return Next::After(until(at)),
        ("pending" | "running" | "waiting", _) => {}
        _ => return Next::Idle,
    }
    let Ok(step) = inner
        .engine
        .step_status_with_clock(account, provider, now_ms)
    else {
        return back_off();
    };
    let next = match step.status.as_str() {
        "waiting" if step.cause.as_deref() == Some("storage") => return back_off(),
        "waiting" => Next::After(step.retry_at.map_or(Duration::ZERO, until)),
        "pending" | "partial" => {
            let after = inner.engine.status(&owner, account);
            // Without progress a write failed and could not even be recorded.
            if !matches!(after, Ok(Some(after)) if after.version != before.version) {
                return back_off();
            }
            if is_sample {
                Next::After(Duration::from_millis(
                    inner.sample_interval_ms.load(Ordering::SeqCst),
                ))
            } else {
                Next::Now
            }
        }
        _ => Next::Idle,
    };
    *failures = 0;
    next
}

/// Unicode case folding, letter by letter: lower, upper and lower again joins
/// the forms of sigma and turns a sharp s into "ss". `str::to_lowercase` looks
/// at the neighbours, so a substring could stop matching. The dotless i is the
/// one letter that folding keeps apart from its capital.
fn fold_case(text: &str) -> String {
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

fn ensure_known_provider(provider: &str) -> Result<(), ServiceError> {
    match provider {
        SAMPLE_PROVIDER | GMAIL_PROVIDER | IMAP_PROVIDER | OUTLOOK_PROVIDER => Ok(()),
        _ => Err(ServiceError::UnknownProvider),
    }
}

fn validate_imap_address(raw: &str) -> Result<String, ServiceError> {
    if raw.is_empty() || raw.len() > 254 || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ServiceError::Invalid);
    }
    let mut parts = raw.split('@');
    let local = parts.next().unwrap_or("");
    let domain = parts.next().unwrap_or("");
    if local.is_empty() || domain.is_empty() || parts.next().is_some() {
        return Err(ServiceError::Invalid);
    }
    Ok(raw.to_lowercase())
}

fn normalize_imap_host(raw: &str) -> Result<String, ServiceError> {
    if raw.chars().any(char::is_control) {
        return Err(ServiceError::Invalid);
    }
    let trimmed = raw.trim();
    let mut host = trimmed.to_lowercase();
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.is_empty()
        || host.len() > 253
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
        || host.contains("://")
        || host.contains('/')
        || host.contains('\\')
        || host.contains(':')
        || host.contains('@')
    {
        return Err(ServiceError::Invalid);
    }
    let valid_labels = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    if !valid_labels {
        return Err(ServiceError::Invalid);
    }
    Ok(host)
}

fn valid_imap_field(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && !value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
}

fn matches_host_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn is_google_imap_host(host: &str) -> bool {
    ["gmail.com", "googlemail.com"]
        .iter()
        .any(|domain| matches_host_domain(host, domain))
}

fn is_outlook_imap_host(host: &str) -> bool {
    [
        "outlook.com",
        "office365.com",
        "hotmail.com",
        "live.com",
        "office.com",
    ]
    .iter()
    .any(|domain| matches_host_domain(host, domain))
}

pub(crate) fn map_engine(error: EngineError) -> ServiceError {
    match error {
        EngineError::Denied => ServiceError::Denied,
        EngineError::Stale | EngineError::Conflict | EngineError::Cycle => ServiceError::Changed,
        EngineError::Invalid(_) => ServiceError::Invalid,
        EngineError::WrongKey => ServiceError::DatabaseKeyWrong,
        EngineError::Storage(_)
        | EngineError::Io(_)
        | EngineError::StoreLocked
        | EngineError::SchemaTooNew => ServiceError::Storage,
    }
}

fn map_vault(error: VaultError) -> ServiceError {
    match error {
        VaultError::Unsupported => ServiceError::Unsupported,
        VaultError::Unreadable => ServiceError::CredentialUnreadable,
        VaultError::Protect | VaultError::Io(_) | VaultError::Random => ServiceError::Storage,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}

#[cfg(test)]
mod tests;
