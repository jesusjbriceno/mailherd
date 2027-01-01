use super::*;
use mailherd_engine::{
    Engine, EngineConfig, MailProvider, Metadata, Page, ProviderError, SAMPLE_CUTOFF,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

mod inventory_detail;
mod outlook;
mod rules_simulation;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("mailherd-service-test-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).expect("temp dir");
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("mailherd.sqlite")
    }

    fn vault_dir(&self) -> PathBuf {
        self.0.join("vault")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn wait_until(label: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {label}");
        thread::sleep(Duration::from_millis(5));
    }
}

struct FakeProtector;

impl Protector for FakeProtector {
    fn protect(&self, plaintext: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        if String::from_utf8_lossy(plaintext).contains("unsaveable") {
            return Err(VaultError::Protect);
        }
        let mut out = b"FAKE1".to_vec();
        out.extend(plaintext.iter().map(|b| b ^ 0x5A));
        Ok(out)
    }

    fn unprotect(&self, protected: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        let Some(rest) = protected.strip_prefix(b"FAKE1") else {
            return Err(VaultError::Unreadable);
        };
        Ok(rest.iter().map(|b| b ^ 0x5A).collect())
    }
}

fn vault_at(dir: &Path) -> Vault {
    Vault::with_protector(dir.join("vault"), Box::new(FakeProtector))
}

fn credential(email: &str) -> Credential {
    Credential {
        client_id: "client-id".to_string(),
        client_secret: Secret::new(format!("client-secret:{email}")),
        refresh_token: Secret::new(format!("refresh:{email}")),
    }
}

struct Gate {
    used: AtomicBool,
    entered: Mutex<Option<Sender<()>>>,
    released: Arc<(Mutex<bool>, Condvar)>,
}

impl Gate {
    fn new(entered: Sender<()>) -> Arc<Gate> {
        Arc::new(Gate {
            used: AtomicBool::new(false),
            entered: Mutex::new(Some(entered)),
            released: Arc::new((Mutex::new(false), Condvar::new())),
        })
    }

    fn enter_once(&self) {
        if self.used.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(tx) = self.entered.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let (lock, cv) = &*self.released;
        let mut done = lock.lock().unwrap();
        while !*done {
            let (guard, result) = cv.wait_timeout(done, Duration::from_secs(1)).unwrap();
            done = guard;
            if result.timed_out() {
                break;
            }
        }
    }

    fn release(&self) {
        let (lock, cv) = &*self.released;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
}

struct Plan {
    pages: Vec<Vec<String>>,
    list_calls: AtomicUsize,
    get_calls: AtomicUsize,
    call_times: Mutex<Vec<Instant>>,
    quota_remaining: AtomicUsize,
    quota_retry_after: u64,
    list_gate: Option<Arc<Gate>>,
    get_gate: Option<Arc<Gate>>,
    rotate_to: Option<String>,
    rotate_gate: Option<Arc<Gate>>,
    rotate_done: AtomicBool,
    /// Set just before rotating, as a pause during a renewal does.
    pause_on_rotate: Mutex<Option<Arc<AtomicBool>>>,
    rotate_result: AtomicBool,
    provider_dropped: Option<Arc<AtomicBool>>,
}

impl Plan {
    fn new(pages: Vec<Vec<&str>>) -> Plan {
        Plan {
            pages: pages
                .into_iter()
                .map(|page| page.into_iter().map(str::to_string).collect())
                .collect(),
            list_calls: AtomicUsize::new(0),
            get_calls: AtomicUsize::new(0),
            call_times: Mutex::new(Vec::new()),
            quota_remaining: AtomicUsize::new(0),
            quota_retry_after: 0,
            list_gate: None,
            get_gate: None,
            rotate_to: None,
            rotate_gate: None,
            rotate_done: AtomicBool::new(false),
            pause_on_rotate: Mutex::new(None),
            rotate_result: AtomicBool::new(false),
            provider_dropped: None,
        }
    }

    fn quota_once(mut self, retry_after_ms: u64) -> Plan {
        self.quota_remaining = AtomicUsize::new(1);
        self.quota_retry_after = retry_after_ms;
        self
    }

    fn with_list_gate(mut self, gate: Arc<Gate>) -> Plan {
        self.list_gate = Some(gate);
        self
    }

    fn with_get_gate(mut self, gate: Arc<Gate>) -> Plan {
        self.get_gate = Some(gate);
        self
    }

    fn with_rotation(mut self, token: &str, gate: Option<Arc<Gate>>) -> Plan {
        self.rotate_to = Some(token.to_string());
        self.rotate_gate = gate;
        self
    }

    fn with_drop_flag(mut self, flag: Arc<AtomicBool>) -> Plan {
        self.provider_dropped = Some(flag);
        self
    }
}

struct FakeProvider {
    plan: Arc<Plan>,
    on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        if let Some(flag) = &self.plan.provider_dropped {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

impl MailProvider for FakeProvider {
    fn list_page(&mut self, cursor: Option<&str>, _limit: usize) -> Result<Page, ProviderError> {
        self.plan.list_calls.fetch_add(1, Ordering::SeqCst);
        self.plan.call_times.lock().unwrap().push(Instant::now());
        if self.plan.quota_remaining.load(Ordering::SeqCst) > 0 {
            self.plan.quota_remaining.fetch_sub(1, Ordering::SeqCst);
            return Err(ProviderError::Quota {
                retry_after: Some(self.plan.quota_retry_after),
            });
        }
        if let Some(gate) = &self.plan.list_gate {
            gate.enter_once();
        }
        let index = match cursor {
            None => 0,
            Some(cursor) => cursor
                .parse::<usize>()
                .map_err(|_| ProviderError::CursorExpired)?,
        };
        let Some(ids) = self.plan.pages.get(index) else {
            return Ok(Page {
                ids: Vec::new(),
                next: None,
            });
        };
        let next = if index + 1 < self.plan.pages.len() {
            Some((index + 1).to_string())
        } else {
            None
        };
        Ok(Page {
            ids: ids.clone(),
            next,
        })
    }

    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        self.plan.get_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(token) = &self.plan.rotate_to
            && !self.plan.rotate_done.swap(true, Ordering::SeqCst)
        {
            if let Some(stop) = self.plan.pause_on_rotate.lock().unwrap().as_ref() {
                stop.store(true, Ordering::SeqCst);
            }
            let secret = Secret::new(token.clone());
            let saved = (self.on_rotate)(&secret);
            self.plan.rotate_result.store(saved, Ordering::SeqCst);
            if let Some(gate) = &self.plan.rotate_gate {
                gate.enter_once();
            }
        }
        if let Some(gate) = &self.plan.get_gate {
            gate.enter_once();
        }
        Ok(Metadata {
            id: id.to_string(),
            thread: Some("t1".to_string()),
            sender: Some("sender@example.com".to_string()),
            received: Some(1_000_000),
            unread: Some(false),
            estimated_bytes: Some(100),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthMode {
    Immediate,
    WaitCancel,
    /// The exchange ends just after the user cancels.
    LateCredential,
    WrongScope,
}

struct FakeState {
    plans: HashMap<String, Arc<Plan>>,
    provider_calls: HashMap<String, usize>,
    revoke_calls: Vec<(String, String)>,
    revoke_fail: bool,
    authorize_calls: usize,
    last_timeout: Option<Duration>,
    auth_mode: AuthMode,
    auth_started: Option<Sender<()>>,
    auth_hold: Option<Receiver<()>>,
}

struct FakeConnector {
    state: Mutex<FakeState>,
}

impl FakeConnector {
    fn new() -> Arc<FakeConnector> {
        Arc::new(FakeConnector {
            state: Mutex::new(FakeState {
                plans: HashMap::new(),
                provider_calls: HashMap::new(),
                revoke_calls: Vec::new(),
                revoke_fail: false,
                authorize_calls: 0,
                last_timeout: None,
                auth_mode: AuthMode::Immediate,
                auth_started: None,
                auth_hold: None,
            }),
        })
    }

    fn set_plan(&self, email: &str, plan: Arc<Plan>) {
        self.state
            .lock()
            .unwrap()
            .plans
            .insert(email.to_string(), plan);
    }

    fn set_revoke_fail(&self, fail: bool) {
        self.state.lock().unwrap().revoke_fail = fail;
    }

    fn set_auth_mode(&self, mode: AuthMode, started: Option<Sender<()>>) {
        let mut state = self.state.lock().unwrap();
        state.auth_mode = mode;
        state.auth_started = started;
    }

    fn hold_authorization(&self, until: Receiver<()>) {
        self.state.lock().unwrap().auth_hold = Some(until);
    }

    fn authorize_calls(&self) -> usize {
        self.state.lock().unwrap().authorize_calls
    }

    fn provider_calls(&self, email: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .provider_calls
            .get(email)
            .copied()
            .unwrap_or(0)
    }

    fn revoke_calls(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().revoke_calls.clone()
    }

    fn last_timeout(&self) -> Option<Duration> {
        self.state.lock().unwrap().last_timeout
    }
}

fn parse_client_file(client_file: &[u8]) -> Result<(String, String), ServiceError> {
    let raw = std::str::from_utf8(client_file)
        .map_err(|_| ServiceError::InvalidClientFile)?
        .trim();
    let (email, suffix) = match raw.split_once('|') {
        Some((email, suffix)) => (email.trim(), Some(suffix.trim())),
        None => (raw, None),
    };
    if email.is_empty() {
        return Err(ServiceError::InvalidClientFile);
    }
    let refresh = match suffix {
        Some(suffix) if !suffix.is_empty() => format!("refresh:{email}|{suffix}"),
        _ => format!("refresh:{email}"),
    };
    Ok((email.to_string(), refresh))
}

fn email_from_credential(credential: &Credential) -> String {
    credential
        .refresh_token
        .expose_secret()
        .strip_prefix("refresh:")
        .and_then(|rest| rest.split('|').next())
        .unwrap_or_default()
        .to_string()
}

impl GmailConnector for FakeConnector {
    fn authorize(
        &self,
        client_file: &[u8],
        browser: &dyn BrowserOpener,
        cancel: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<Authorized, ServiceError> {
        let (mode, started) = {
            let mut state = self.state.lock().unwrap();
            state.authorize_calls += 1;
            state.last_timeout = Some(timeout);
            (state.auth_mode, state.auth_started.take())
        };
        browser.open("https://accounts.google.com/o/oauth2/v2/auth?fake=1")?;
        let (email, refresh) = parse_client_file(client_file)?;
        if let Some(tx) = started {
            let _ = tx.send(());
        }
        let hold = self.state.lock().unwrap().auth_hold.take();
        if let Some(hold) = hold {
            hold.recv_timeout(timeout).expect("released");
        }
        if matches!(mode, AuthMode::WaitCancel | AuthMode::LateCredential) {
            let started_at = Instant::now();
            while !cancel() {
                if started_at.elapsed() >= timeout {
                    if mode == AuthMode::LateCredential {
                        break;
                    }
                    return Err(ServiceError::TimedOut);
                }
                thread::sleep(Duration::from_millis(5));
            }
            if mode == AuthMode::WaitCancel {
                return Err(ServiceError::Cancelled);
            }
        }
        Ok(Authorized {
            unexpected_scope: mode == AuthMode::WrongScope,
            credential: Credential {
                client_id: "client-id".to_string(),
                client_secret: Secret::new(format!("client-secret:{email}")),
                refresh_token: Secret::new(refresh),
            },
        })
    }

    fn profile_email(&self, credential: &Credential) -> Result<String, ServiceError> {
        let email = email_from_credential(credential);
        if email.is_empty() {
            return Err(ServiceError::Malformed);
        }
        Ok(email)
    }

    fn provider(
        &self,
        credential: &Credential,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        let email = email_from_credential(credential);
        let plan = {
            let mut state = self.state.lock().unwrap();
            *state.provider_calls.entry(email.clone()).or_insert(0) += 1;
            state
                .plans
                .get(&email)
                .cloned()
                .unwrap_or_else(|| Arc::new(Plan::new(vec![vec!["m1"]])))
        };
        Ok(Box::new(FakeProvider { plan, on_rotate }))
    }

    fn revoke(&self, credential: &Credential) -> Result<(), ServiceError> {
        let email = email_from_credential(credential);
        let refresh = credential.refresh_token.expose_secret().to_string();
        let mut state = self.state.lock().unwrap();
        state.revoke_calls.push((email, refresh));
        if state.revoke_fail {
            Err(ServiceError::Interrupted)
        } else {
            Ok(())
        }
    }
}

struct FakeBrowser {
    urls: Mutex<Vec<String>>,
}

impl FakeBrowser {
    fn new() -> Arc<FakeBrowser> {
        Arc::new(FakeBrowser {
            urls: Mutex::new(Vec::new()),
        })
    }

    fn urls(&self) -> Vec<String> {
        self.urls.lock().unwrap().clone()
    }
}

impl BrowserOpener for FakeBrowser {
    fn open(&self, url: &str) -> Result<(), ServiceError> {
        self.urls.lock().unwrap().push(url.to_string());
        Ok(())
    }
}

fn service_with(
    engine: Engine,
    dir: &TempDir,
    connector: &Arc<FakeConnector>,
    browser: &Arc<FakeBrowser>,
) -> Service {
    Service::new(
        engine,
        vault_at(dir.path()),
        connector.clone(),
        browser.clone(),
    )
}

fn report_for(service: &Service, account: &str) -> ReportSummary {
    service
        .overview()
        .expect("overview")
        .into_iter()
        .find(|item| item.account.id == account)
        .map(|item| item.report)
        .expect("account overview")
}

#[test]
fn overview_reports_accounts_with_reports_and_published() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    service.add_samples().expect("samples");
    let items = service.overview().expect("overview");
    let ids: Vec<&str> = items.iter().map(|item| item.account.id.as_str()).collect();
    assert_eq!(ids, vec!["A", "B", "C", "D"]);
    for item in &items {
        assert_eq!(item.report.account, item.account.id);
        assert_eq!(item.account.provider, SAMPLE_PROVIDER);
        if let Some(published) = &item.published {
            assert_eq!(published.account, item.account.id);
        }
    }
}

#[test]
fn samples_and_gmail_coexist_with_sample_shape() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    connector.set_plan(
        "owner@example.com",
        Arc::new(Plan::new(vec![vec!["g1", "g2"], vec!["g3"]])),
    );
    let service = service_with(engine, &dir, &connector, &browser);
    service.set_sample_interval_for_tests(Duration::from_millis(20));
    service.add_samples().expect("samples");
    let gmail = service
        .add_gmail(b"owner@example.com", None)
        .expect("add gmail");
    assert_eq!(gmail.id, "gmail:owner@example.com");
    wait_until("sample and gmail completion", || {
        let items = service.overview().unwrap_or_default();
        let done = |id: &str, expected: u64| {
            items
                .iter()
                .find(|item| item.account.id == id)
                .is_some_and(|item| {
                    item.report.status == "complete" && item.report.processed == expected
                })
        };
        done("A", 12) && done("B", 2) && done("C", 12) && done("D", 2) && done(&gmail.id, 3)
    });
    for item in service.overview().expect("overview") {
        if item.account.provider == SAMPLE_PROVIDER {
            assert_eq!(item.report.cutoff, SAMPLE_CUTOFF);
        } else {
            assert!(item.report.cutoff > SAMPLE_CUTOFF, "gmail cutoff is now");
            assert_eq!(item.account.display_name, "owner@example.com");
        }
    }
}

#[test]
fn gmail_add_authorizes_reads_profile_saves_credential_and_starts() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    connector.set_plan("owner@example.com", Arc::new(Plan::new(vec![vec!["g1"]])));
    let service = service_with(engine, &dir, &connector, &browser);
    let before = now_ms();
    let account = service
        .add_gmail(b"Owner@Example.com", None)
        .expect("add gmail");
    assert_eq!(account.id, "gmail:owner@example.com");
    assert_eq!(account.display_name, "owner@example.com");
    assert_eq!(account.provider, GMAIL_PROVIDER);
    assert_eq!(account.state, "connected");
    assert_eq!(connector.authorize_calls(), 1);
    assert_eq!(connector.last_timeout(), Some(AUTHORIZATION_TIMEOUT));
    assert_eq!(connector.last_timeout(), Some(Duration::from_secs(300)));
    assert_eq!(browser.urls().len(), 1);
    assert!(browser.urls()[0].starts_with("https://accounts.google.com/"));
    let saved = vault_at(dir.path())
        .load(&account.id)
        .expect("load credential")
        .expect("credential saved");
    assert_eq!(saved.client_id, "client-id");
    assert_eq!(
        saved.refresh_token.expose_secret(),
        "refresh:Owner@Example.com"
    );
    wait_until("gmail first page complete", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 1
    });
    let report = report_for(&service, &account.id);
    assert!(report.cutoff >= before && report.cutoff <= now_ms());
}

#[test]
fn gmail_reconnect_with_another_address_is_rejected_and_grant_revoked() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    let owner = service
        .add_gmail(b"owner@example.com", None)
        .expect("add owner");
    let original = vault_at(dir.path())
        .load(&owner.id)
        .expect("load")
        .expect("saved");

    connector.set_revoke_fail(true);
    let error = service
        .add_gmail(b"other@example.com", Some(&owner.id))
        .expect_err("different address");
    assert_eq!(
        error,
        ServiceError::AddressMismatch { revoked: false },
        "failed revoke is reported"
    );
    assert_eq!(error.code(), "address-mismatch-kept");
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("other@example.com"));
    assert!(!rendered.contains("refresh:"));

    connector.set_revoke_fail(false);
    let error = service
        .add_gmail(b"other@example.com", Some(&owner.id))
        .expect_err("different address");
    assert_eq!(error, ServiceError::AddressMismatch { revoked: true });
    let calls = connector.revoke_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].1, "refresh:other@example.com");
    let items = service.overview().expect("overview");
    assert_eq!(
        items
            .iter()
            .filter(|item| item.account.provider == GMAIL_PROVIDER)
            .count(),
        1
    );
    assert_eq!(
        vault_at(dir.path())
            .load(&owner.id)
            .expect("load")
            .expect("saved"),
        original,
        "owner credential unchanged"
    );
}

#[test]
fn gmail_reconnect_same_address_replaces_credential_and_starts_new_run() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    connector.set_plan("owner@example.com", Arc::new(Plan::new(vec![vec!["g1"]])));
    let service = service_with(engine, &dir, &connector, &browser);
    let first = service
        .add_gmail(b"owner@example.com", None)
        .expect("first add");
    wait_until("first run complete", || {
        report_for(&service, &first.id).complete
    });
    let old = service
        .overview()
        .expect("overview")
        .into_iter()
        .find(|item| item.account.id == first.id)
        .expect("account");
    let second = service
        .add_gmail(b"owner@example.com|new", Some(&first.id))
        .expect("reconnect");
    assert_eq!(second.id, first.id);
    assert_eq!(second.state, "connected");
    assert_eq!(second.generation, first.generation + 1);
    assert_eq!(connector.authorize_calls(), 2);
    let saved = vault_at(dir.path())
        .load(&first.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        saved.refresh_token.expose_secret(),
        "refresh:owner@example.com|new"
    );
    assert_eq!(
        service
            .overview()
            .expect("overview")
            .iter()
            .filter(|item| item.account.provider == GMAIL_PROVIDER)
            .count(),
        1
    );
    wait_until("new run complete", || {
        let report = report_for(&service, &first.id);
        report.complete && report.cutoff >= old.report.cutoff
    });
    assert!(connector.revoke_calls().is_empty());
}

#[test]
fn only_one_authorization_at_a_time_and_cancel_stops_it() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = Arc::new(service_with(engine, &dir, &connector, &browser));
    let (tx, rx) = mpsc::channel();
    connector.set_auth_mode(AuthMode::WaitCancel, Some(tx));
    let worker_service = service.clone();
    let waiter = thread::spawn(move || worker_service.add_gmail(b"owner@example.com", None));
    rx.recv_timeout(Duration::from_secs(1))
        .expect("authorization started");
    let started = Instant::now();
    let error = service
        .add_gmail(b"other@example.com", None)
        .expect_err("second authorization");
    assert_eq!(error, ServiceError::AuthorizationInProgress);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(connector.authorize_calls(), 1);
    service.cancel_authorization().expect("cancel");
    let error = waiter.join().expect("waiter").expect_err("cancelled");
    assert_eq!(error, ServiceError::Cancelled);
    assert_eq!(connector.last_timeout(), Some(Duration::from_secs(300)));
    service.cancel_authorization().expect("cancel idempotent");
    assert!(
        vault_at(dir.path())
            .load("gmail:owner@example.com")
            .unwrap()
            .is_none()
    );
}

#[test]
fn disconnect_invalidates_locally_deletes_credential_and_reports_failed_revoke() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    wait_until("first run complete", || {
        report_for(&service, &account.id).complete
    });
    connector.set_revoke_fail(true);
    let result = service.disconnect(&account.id).expect("disconnect");
    assert_eq!(result.account.state, "disconnected");
    assert!(!result.revoked, "revocation failure is reported");
    assert_eq!(vault_at(dir.path()).load(&account.id).expect("load"), None);
    let item = service
        .overview()
        .expect("overview")
        .into_iter()
        .find(|item| item.account.id == account.id)
        .expect("account");
    assert_eq!(item.account.state, "disconnected");
    assert_eq!(connector.revoke_calls().len(), 1);

    connector.set_revoke_fail(false);
    let other = service
        .add_gmail(b"second@example.com", None)
        .expect("second account");
    let result = service.disconnect(&other.id).expect("disconnect second");
    assert!(result.revoked);
    assert_eq!(vault_at(dir.path()).load(&other.id).expect("load"), None);
    assert_eq!(connector.revoke_calls().len(), 2);
}

#[test]
fn disconnect_stops_reads_within_current_page() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let (tx, rx) = mpsc::channel();
    let gate = Gate::new(tx);
    let plan = Arc::new(Plan::new(vec![vec!["m1", "m2"]]).with_get_gate(gate.clone()));
    connector.set_plan("owner@example.com", plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    rx.recv_timeout(Duration::from_secs(1)).expect("first read");
    let result = service.disconnect(&account.id).expect("disconnect");
    assert!(result.revoked);
    assert_eq!(vault_at(dir.path()).load(&account.id).expect("load"), None);
    let report = report_for(&service, &account.id);
    assert_eq!(report.status, "cancelled");
    gate.release();
    drop(service);
    assert_eq!(plan.get_calls.load(Ordering::SeqCst), 1);
    assert_eq!(plan.list_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn pause_stops_reads_within_current_page_and_resume_continues() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let (tx, rx) = mpsc::channel();
    let gate = Gate::new(tx);
    let plan = Arc::new(Plan::new(vec![vec!["m1", "m2"]]).with_get_gate(gate.clone()));
    connector.set_plan("owner@example.com", plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    rx.recv_timeout(Duration::from_secs(1)).expect("first read");
    service.pause(&account.id).expect("pause");
    gate.release();
    thread::sleep(Duration::from_millis(60));
    assert_eq!(plan.get_calls.load(Ordering::SeqCst), 1);
    assert_eq!(report_for(&service, &account.id).status, "paused");
    service.resume(&account.id).expect("resume");
    wait_until("resumed run completes", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 2
    });
    assert!(plan.get_calls.load(Ordering::SeqCst) > 1);
}

#[test]
fn startup_removes_orphan_and_disconnected_credentials() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let keep = "gmail:keep@example.com";
    engine
        .add_account(keep, keep, GMAIL_PROVIDER, None)
        .expect("keep account");
    engine.authorize(keep, None).expect("keep authorize");
    engine
        .start_inventory(keep, "req-keep", now_ms())
        .expect("keep start");
    let discard = "gmail:discard@example.com";
    engine
        .add_account(discard, discard, GMAIL_PROVIDER, None)
        .expect("discard account");
    let generation = engine.authorize(discard, None).expect("discard authorize");
    engine
        .disconnect(discard, generation)
        .expect("discard disconnect");
    let ghost = "gmail:ghost@example.com";
    let vault = vault_at(dir.path());
    vault
        .save(keep, &credential("keep@example.com"))
        .expect("save keep");
    vault
        .save(discard, &credential("discard@example.com"))
        .expect("save discard");
    vault
        .save(ghost, &credential("ghost@example.com"))
        .expect("save ghost");

    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    connector.set_plan("keep@example.com", Arc::new(Plan::new(vec![vec!["k1"]])));
    let service = Service::new(
        engine,
        vault_at(dir.path()),
        connector.clone(),
        browser.clone(),
    );
    service.startup().expect("startup");
    let vault = vault_at(dir.path());
    assert!(vault.load(keep).expect("keep").is_some());
    assert_eq!(vault.load(discard).expect("discard"), None);
    assert_eq!(vault.load(ghost).expect("ghost"), None);
    let items = service.overview().expect("overview");
    assert_eq!(
        items
            .iter()
            .find(|item| item.account.id == keep)
            .expect("keep")
            .account
            .state,
        "connected"
    );
    assert_eq!(
        items
            .iter()
            .find(|item| item.account.id == discard)
            .expect("discard")
            .account
            .state,
        "disconnected"
    );
    wait_until("keep account completes", || {
        let report = report_for(&service, keep);
        report.complete && report.processed == 1
    });
}

#[test]
fn startup_marks_connected_gmail_with_missing_or_unreadable_credential_for_reconnect() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let missing = "gmail:missing@example.com";
    let corrupt = "gmail:corrupt@example.com";
    for id in [missing, corrupt] {
        engine
            .add_account(id, id, GMAIL_PROVIDER, None)
            .expect("add");
        engine.authorize(id, None).expect("authorize");
    }
    let vault = vault_at(dir.path());
    vault
        .save(corrupt, &credential("corrupt@example.com"))
        .expect("save corrupt");
    let corrupt_file = fs::read_dir(dir.vault_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .next()
        .expect("credential file");
    fs::write(&corrupt_file, b"not a protected credential").unwrap();

    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    service.startup().expect("startup");
    let items = service.overview().expect("overview");
    for id in [missing, corrupt] {
        let item = items
            .iter()
            .find(|item| item.account.id == id)
            .expect("account");
        assert_ne!(item.account.state, "connected", "needs reconnection");
        assert_eq!(item.account.state, "disconnected");
    }
    let vault = vault_at(dir.path());
    assert_eq!(vault.load(missing).expect("missing"), None);
    assert_eq!(vault.load(corrupt).expect("corrupt"), None);
    assert_eq!(connector.provider_calls("corrupt@example.com"), 0);
}

#[test]
fn startup_recovers_reservations_and_resumes_connected_accounts() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    engine
        .add_account("A", "Personal", SAMPLE_PROVIDER, None)
        .expect("add");
    engine.authorize("A", None).expect("authorize");
    engine
        .start_inventory("A", "sample", SAMPLE_CUTOFF)
        .expect("start");
    assert!(engine.reserve("A", now_ms()).expect("reserve").is_some());
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    service.startup().expect("startup");
    wait_until("sample A progresses after recovery", || {
        let report = report_for(&service, "A");
        report.processed == 6
    });
}

#[test]
fn rotated_refresh_token_is_saved_as_soon_as_seen() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let (tx, rx) = mpsc::channel();
    let gate = Gate::new(tx);
    let plan = Arc::new(
        Plan::new(vec![vec!["m1"]])
            .with_rotation("refresh:owner@example.com|rotated", Some(gate.clone())),
    );
    connector.set_plan("owner@example.com", plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    rx.recv_timeout(Duration::from_secs(1))
        .expect("rotation happened");
    assert!(plan.rotate_result.load(Ordering::SeqCst));
    let saved = vault_at(dir.path())
        .load(&account.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        saved.refresh_token.expose_secret(),
        "refresh:owner@example.com|rotated",
        "saved before the page finishes"
    );
    assert_eq!(saved.client_id, "client-id");
    gate.release();
    wait_until("run completes", || {
        report_for(&service, &account.id).complete
    });
}

#[test]
fn gmail_continues_at_once_and_keeps_one_provider_between_pages() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let plan = Arc::new(Plan::new(vec![vec!["m1", "m2"], vec!["m3"]]));
    connector.set_plan("owner@example.com", plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    let started = Instant::now();
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    wait_until("two gmail pages complete", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 3
    });
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(plan.list_calls.load(Ordering::SeqCst), 2);
    assert_eq!(plan.get_calls.load(Ordering::SeqCst), 3);
    assert_eq!(connector.provider_calls("owner@example.com"), 1);
}

#[test]
fn waiting_run_honours_retry_time_instead_of_polling_fast() {
    let dir = TempDir::new();
    let engine = Engine::open_with_config(
        dir.db_path(),
        EngineConfig {
            retry_waits_ms: vec![20],
            ..EngineConfig::default()
        },
    )
    .expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let plan = Arc::new(Plan::new(vec![vec!["m1"]]).quota_once(60));
    connector.set_plan("owner@example.com", plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    wait_until("quota retry completes", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 1
    });
    let times = plan.call_times.lock().unwrap().clone();
    assert_eq!(times.len(), 2);
    let waited = times[1].duration_since(times[0]);
    assert!(
        waited >= Duration::from_millis(50),
        "must wait for retry_at, waited {waited:?}"
    );
    assert!(waited < Duration::from_secs(1));
}

#[test]
fn storage_failure_backs_off_per_account() {
    let dir = TempDir::new();
    let engine = Engine::open_with_config(
        dir.db_path(),
        EngineConfig {
            retry_waits_ms: vec![20],
            ..EngineConfig::default()
        },
    )
    .expect("engine");
    let slow = "gmail:slow@example.com";
    let fast = "gmail:fast@example.com";
    for id in [slow, fast] {
        engine
            .add_account(id, id, GMAIL_PROVIDER, None)
            .expect("add");
        engine.authorize(id, None).expect("authorize");
        engine
            .start_inventory(id, &format!("req-{id}"), now_ms())
            .expect("start");
    }
    let vault = vault_at(dir.path());
    vault
        .save(slow, &credential("slow@example.com"))
        .expect("save slow");
    vault
        .save(fast, &credential("fast@example.com"))
        .expect("save fast");
    let conn = rusqlite::Connection::open(dir.db_path()).expect("sqlite");
    conn.execute_batch(
        "CREATE TRIGGER fail_slow_commit BEFORE UPDATE ON runs
         WHEN NEW.account = 'gmail:slow@example.com' AND NEW.version > OLD.version
         BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .expect("trigger");
    drop(conn);
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let slow_plan = Arc::new(Plan::new(vec![vec!["s1"]]));
    let fast_plan = Arc::new(Plan::new(vec![vec!["f1"]]));
    connector.set_plan("slow@example.com", slow_plan.clone());
    connector.set_plan("fast@example.com", fast_plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    service.startup().expect("startup");
    wait_until("fast account completes while slow backs off", || {
        let report = report_for(&service, fast);
        report.complete && report.processed == 1
    });
    wait_until("slow first read", || {
        slow_plan.list_calls.load(Ordering::SeqCst) == 1
    });
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        slow_plan.list_calls.load(Ordering::SeqCst),
        1,
        "storage failure uses storage_retry_delay, not retry_at 20 ms"
    );
    let started = Instant::now();
    drop(service);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn slow_account_never_delays_others() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let (tx, rx) = mpsc::channel();
    let gate = Gate::new(tx);
    let slow_plan = Arc::new(Plan::new(vec![vec!["s1"]]).with_list_gate(gate.clone()));
    let fast_plan = Arc::new(Plan::new(vec![vec!["f1"]]));
    connector.set_plan("slow@example.com", slow_plan.clone());
    connector.set_plan("fast@example.com", fast_plan.clone());
    let service = service_with(engine, &dir, &connector, &browser);
    let slow = service
        .add_gmail(b"slow@example.com", None)
        .expect("add slow");
    rx.recv_timeout(Duration::from_secs(1))
        .expect("slow account starts reading");
    let fast = service
        .add_gmail(b"fast@example.com", None)
        .expect("add fast while slow blocked");
    wait_until("fast account completes", || {
        let report = report_for(&service, &fast.id);
        report.complete && report.processed == 1
    });
    assert_eq!(slow_plan.list_calls.load(Ordering::SeqCst), 1);
    assert!(!report_for(&service, &slow.id).complete);
    gate.release();
    wait_until("slow account completes", || {
        let report = report_for(&service, &slow.id);
        report.complete && report.processed == 1
    });
}

#[test]
fn drop_stops_workers_cleanly() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    assert_eq!(SAMPLE_PAGE_INTERVAL, Duration::from_secs(4));
    service.set_sample_interval_for_tests(Duration::from_millis(800));
    service.add_sample("A").expect("add sample");
    wait_until("sample first page", || {
        report_for(&service, "A").processed == 6
    });
    let started = Instant::now();
    drop(service);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "drop woke the sleeping worker"
    );
}

#[test]
fn sample_accounts_wait_between_pages() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with(engine, &dir, &connector, &browser);
    service.set_sample_interval_for_tests(Duration::from_millis(100));
    service.add_sample("A").expect("add sample");
    wait_until("sample first page", || {
        report_for(&service, "A").processed == 6
    });
    let first_seen = Instant::now();
    wait_until("sample second page", || {
        report_for(&service, "A").processed == 12
    });
    let gap = first_seen.elapsed();
    assert!(gap >= Duration::from_millis(40), "page gap {gap:?}");
    assert!(gap < Duration::from_secs(1));
    assert_eq!(SAMPLE_PAGE_INTERVAL, Duration::from_secs(4));
}

#[test]
fn start_uses_current_cutoff_for_gmail_and_sample_cutoff_for_samples() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    connector.set_plan("owner@example.com", Arc::new(Plan::new(vec![vec!["g1"]])));
    let service = service_with(engine, &dir, &connector, &browser);
    service.add_sample("B").expect("sample B");
    wait_until("sample B complete", || report_for(&service, "B").complete);
    assert_eq!(report_for(&service, "B").cutoff, SAMPLE_CUTOFF);
    service.start("B", "sample-again").expect("restart sample");
    wait_until("sample B restarted", || {
        let report = report_for(&service, "B");
        report.status == "complete" && report.processed == 2
    });
    assert_eq!(report_for(&service, "B").cutoff, SAMPLE_CUTOFF);

    let account = service
        .add_gmail(b"owner@example.com", None)
        .expect("add gmail");
    wait_until("gmail complete", || {
        report_for(&service, &account.id).complete
    });
    let first_cutoff = report_for(&service, &account.id).cutoff;
    assert!(first_cutoff > SAMPLE_CUTOFF);
    thread::sleep(Duration::from_millis(10));
    let before = now_ms();
    service
        .start(&account.id, "gmail-again")
        .expect("restart gmail");
    wait_until("gmail restarted", || {
        report_for(&service, &account.id).cutoff >= before
    });
    assert!(report_for(&service, &account.id).cutoff >= before);
    assert!(report_for(&service, &account.id).cutoff > first_cutoff);
}

#[test]
fn delete_local_data_removes_account_worker_and_credential() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let dropped = Arc::new(AtomicBool::new(false));
    let plan = Arc::new(Plan::new(vec![vec!["g1"]]).with_drop_flag(dropped.clone()));
    connector.set_plan("owner@example.com", plan);
    let service = service_with(engine, &dir, &connector, &browser);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    wait_until("run complete", || {
        report_for(&service, &account.id).complete
    });
    service
        .delete_local_data(&account.id)
        .expect("delete local data");
    assert!(
        service
            .overview()
            .expect("overview")
            .iter()
            .all(|item| item.account.id != account.id)
    );
    assert_eq!(vault_at(dir.path()).load(&account.id).expect("load"), None);
    assert_eq!(
        service.start(&account.id, "after-delete").unwrap_err(),
        ServiceError::Denied
    );
    drop(service);
    assert!(dropped.load(Ordering::SeqCst), "worker provider dropped");
}

/// Google revokes every token of a user and client at once, so the working
/// connection must survive an accidental second attempt.
#[test]
fn adding_a_connected_account_again_keeps_its_grant() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    let error = service
        .add_gmail(b"owner@example.com|again", None)
        .expect_err("already connected");
    assert_eq!(error, ServiceError::AccountExists { kept: false });
    assert!(connector.revoke_calls().is_empty());
    let saved = vault_at(dir.path()).load(&account.id).expect("load");
    assert_eq!(
        saved.expect("saved").refresh_token,
        "refresh:owner@example.com"
    );
}

#[test]
fn adding_a_disconnected_account_reconnects_it() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let first = service.add_gmail(b"owner@example.com", None).expect("add");
    service.disconnect(&first.id).expect("disconnect");
    let again = service
        .add_gmail(b"owner@example.com", None)
        .expect("reconnect");
    assert_eq!((again.id, again.state.as_str()), (first.id, "connected"));
    assert_eq!(service.overview().expect("overview").len(), 1);
}

#[test]
fn startup_does_not_add_samples_to_real_accounts() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let service = service_with(engine, &dir, &connector, &browser);
    service.add_gmail(b"owner@example.com", None).expect("add");
    service.startup().expect("startup");
    assert_eq!(service.overview().expect("overview").len(), 1);
}

#[test]
fn a_temporary_read_error_does_not_lose_the_credential() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let id = "gmail:owner@example.com";
    engine
        .add_account(id, id, GMAIL_PROVIDER, None)
        .expect("add");
    engine.authorize(id, None).expect("authorize");
    vault_at(dir.path())
        .save(id, &credential("owner@example.com"))
        .expect("save");
    // A directory in its place makes the read fail without being "missing".
    let file = fs::read_dir(dir.vault_dir()).unwrap().next().unwrap();
    let file = file.unwrap().path();
    let aside = dir.path().join("aside");
    fs::rename(&file, &aside).unwrap();
    fs::create_dir(&file).unwrap();
    let service = service_with(engine, &dir, &FakeConnector::new(), &FakeBrowser::new());
    service.startup().expect("startup");
    assert_eq!(service.start(id, "one"), Err(ServiceError::Storage));
    assert_eq!(
        service.overview().expect("overview")[0].account.state,
        "connected"
    );
    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    service.pause(id).expect("pause");
    service.resume(id).expect("resume");
    wait_until("inventory complete", || report_for(&service, id).complete);
}

#[test]
fn deleting_a_connected_account_also_revokes_it() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    connector.set_revoke_fail(true);
    let revoked = service.delete_local_data(&account.id).expect("delete");
    assert_eq!(revoked, Some(false), "the grant is still live");
    assert_eq!(connector.revoke_calls().len(), 1);
}

fn cancel_during_exchange(
    service: &Service,
    connector: &FakeConnector,
    file: &[u8],
    reconnect: Option<&str>,
) -> ServiceError {
    let (tx, rx) = mpsc::channel();
    connector.set_auth_mode(AuthMode::LateCredential, Some(tx));
    let error = thread::scope(|scope| {
        let adding = scope.spawn(|| service.add_gmail(file, reconnect));
        rx.recv_timeout(Duration::from_secs(2)).expect("started");
        assert!(service.authorizing());
        service.cancel_authorization().expect("cancel");
        adding.join().expect("thread").expect_err("cancelled")
    });
    assert!(!service.authorizing());
    error
}

#[test]
fn cancelling_a_late_reconnection_keeps_the_working_grant() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    let error = cancel_during_exchange(
        &service,
        &connector,
        b"owner@example.com|late",
        Some(&account.id),
    );
    assert_eq!(
        error,
        ServiceError::GrantShared(Box::new(ServiceError::Cancelled))
    );
    assert!(connector.revoke_calls().is_empty());
    let saved = vault_at(dir.path()).load(&account.id).expect("load");
    assert_eq!(
        saved.expect("saved").refresh_token,
        "refresh:owner@example.com"
    );
}

#[test]
fn cancelling_a_late_first_connection_revokes_it() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let error = cancel_during_exchange(&service, &connector, b"owner@example.com|late", None);
    assert_eq!(error, ServiceError::Cancelled);
    assert_eq!(connector.revoke_calls().len(), 1);
    assert!(service.overview().expect("overview").is_empty());
}

#[test]
fn deleting_after_a_failed_revocation_does_not_claim_success() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    connector.set_revoke_fail(true);
    assert!(!service.disconnect(&account.id).expect("disconnect").revoked);
    assert_eq!(service.delete_local_data(&account.id), Ok(None));
}

#[test]
fn an_exchange_that_ends_after_the_deadline_adds_nothing() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    service.set_authorization_timeout_for_tests(Duration::from_millis(30));
    connector.set_auth_mode(AuthMode::LateCredential, None);
    let error = service
        .add_gmail(b"owner@example.com", None)
        .expect_err("late");
    assert_eq!(error, ServiceError::TimedOut);
    assert_eq!(connector.revoke_calls().len(), 1);
    assert!(service.overview().expect("overview").is_empty());

    connector.set_revoke_fail(true);
    let error = service
        .add_gmail(b"owner@example.com", None)
        .expect_err("late");
    assert_eq!(
        error,
        ServiceError::GrantKept(Box::new(ServiceError::TimedOut))
    );
    assert_eq!(error.code(), "grant-kept");
}

#[test]
fn an_unexpected_scope_is_rejected_without_breaking_the_connected_account() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    connector.set_auth_mode(AuthMode::WrongScope, None);
    let error = service.add_gmail(b"owner@example.com", None).unwrap_err();
    assert_eq!(error, ServiceError::ScopeMismatch { revoked: true });
    assert!(service.overview().expect("overview").is_empty());

    connector.set_auth_mode(AuthMode::Immediate, None);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    connector.set_auth_mode(AuthMode::WrongScope, None);
    let error = service
        .add_gmail(b"owner@example.com", Some(&account.id))
        .unwrap_err();
    assert_eq!(error, ServiceError::ScopeMismatch { revoked: false });
    assert_eq!(connector.revoke_calls().len(), 1);
}

#[test]
fn deleting_the_account_during_its_reconnection_wins() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    service.set_authorization_timeout_for_tests(Duration::from_secs(5));
    let (tx, rx) = mpsc::channel();
    let (go, wait) = mpsc::channel();
    connector.set_auth_mode(AuthMode::Immediate, Some(tx));
    connector.hold_authorization(wait);
    thread::scope(|scope| {
        let adding = scope.spawn(|| service.add_gmail(b"owner@example.com|new", Some(&account.id)));
        rx.recv_timeout(Duration::from_secs(2)).expect("started");
        service.delete_local_data(&account.id).expect("delete");
        go.send(()).expect("go");
        let error = adding.join().expect("thread").expect_err("changed");
        assert_eq!(error, ServiceError::Changed);
    });
    assert_eq!(connector.revoke_calls().len(), 2, "old and new grants");
    assert!(service.overview().expect("overview").is_empty());
    assert!(
        vault_at(dir.path())
            .load(&account.id)
            .expect("load")
            .is_none()
    );
}

#[test]
fn a_failed_reconnection_leaves_the_account_reading() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    wait_until("first inventory", || {
        report_for(&service, &account.id).complete
    });
    let error = service
        .add_gmail(b"owner@example.com|unsaveable", Some(&account.id))
        .expect_err("cannot save");
    assert_eq!(error, map_vault(VaultError::Protect));
    let info = service.overview().expect("overview")[0].account.clone();
    assert_eq!(info.state, "connected");
    assert!(service.inner.has_worker(&account.id), "it keeps reading");
    service.start(&account.id, "again").expect("start");
    wait_until("second inventory", || {
        report_for(&service, &account.id).complete
    });
}

#[test]
fn a_token_rotated_while_pausing_is_still_saved() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let id = "gmail:owner@example.com";
    let vault = vault_at(dir.path());
    let known = credential("owner@example.com");
    vault.save(id, &known).expect("save");
    let plan = Arc::new(Plan::new(vec![vec!["m1"]]).with_rotation("rotated", None));
    connector.set_plan("owner@example.com", plan.clone());
    let paused = Arc::new(AtomicBool::new(false));
    *plan.pause_on_rotate.lock().unwrap() = Some(paused.clone());
    let mut provider = service
        .inner
        .build_gmail_provider(id, &known, paused.clone())
        .expect("provider");
    provider.get_metadata("m1").expect("metadata");
    assert!(paused.load(Ordering::SeqCst));
    assert!(plan.rotate_done.load(Ordering::SeqCst));
    assert!(plan.rotate_result.load(Ordering::SeqCst));
}

#[test]
fn removing_the_samples_keeps_gmail_and_survives_a_restart() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    service.add_samples().expect("samples");
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    assert_eq!(service.overview().expect("overview").len(), 5);
    service.remove_samples().expect("remove");
    drop(service);
    let engine = Engine::open(dir.db_path()).expect("engine");
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    service.startup().expect("startup");
    let left = service.overview().expect("overview");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].account.id, account.id);
    assert!(connector.revoke_calls().is_empty());
}

#[test]
fn google_revokes_whole_projects() {
    let real = "123456-abc.apps.googleusercontent.com";
    assert!(same_project(real, real));
    assert!(same_project(real, "123456-def.apps.googleusercontent.com"));
    assert!(!same_project(real, "654321-abc.apps.googleusercontent.com"));
    assert!(!same_project("client-a", "client-b"));
}

#[test]
fn disconnecting_tells_why_google_did_not_revoke() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    connector.set_revoke_fail(true);
    let result = service.disconnect(&account.id).expect("disconnect");
    assert_eq!((result.revoked, result.cause), (false, Some("interrupted")));

    connector.set_revoke_fail(false);
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    let result = service.disconnect(&account.id).expect("disconnect");
    assert_eq!((result.revoked, result.cause), (true, None));

    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    vault_at(dir.path()).delete(&account.id).expect("delete");
    let result = service.disconnect(&account.id).expect("disconnect");
    assert_eq!((result.revoked, result.cause), (false, Some("unreadable")));
}

// ---------------------------------------------------------------------------
// T6 / S14: encrypted inventories, protected key file, conversion and reset.
// ---------------------------------------------------------------------------

fn fake_vault(dir: &TempDir) -> Vault {
    Vault::with_protector(dir.vault_dir(), Box::new(FakeProtector))
}

fn key_file(dir: &TempDir) -> PathBuf {
    dir.vault_dir().join(DATABASE_KEY_FILE)
}

fn open_fake(
    dir: &TempDir,
    connector: &Arc<FakeConnector>,
    browser: &Arc<FakeBrowser>,
) -> Result<Service, ServiceError> {
    open_service_with(
        dir.path(),
        fake_vault(dir),
        connector.clone(),
        browser.clone(),
    )
}

fn is_plain_sqlite(bytes: &[u8]) -> bool {
    bytes.starts_with(b"SQLite format 3\0")
}

fn collect_plaintext(dir: &Path, needles: &[&str], hits: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("read dir {}: {error}", dir.display()),
    };
    for entry in entries {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            collect_plaintext(&path, needles, hits);
            continue;
        }
        // Windows forbids reading the file that holds the store lock.
        if path
            .extension()
            .is_some_and(|extension| extension == "lock")
        {
            assert_eq!(entry.metadata().expect("lock metadata").len(), 0);
            continue;
        }
        let bytes = fs::read(&path).expect("read file");
        for needle in needles {
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                hits.push(format!("{} contains {needle}", path.display()));
            }
        }
    }
}

fn assert_no_plaintext(dir: &Path, needles: &[&str]) {
    let mut hits = Vec::new();
    collect_plaintext(dir, needles, &mut hits);
    assert!(hits.is_empty(), "plaintext leaked: {hits:?}");
}

fn plain_fixture_halfway(dir: &TempDir) {
    let engine = Engine::open(dir.db_path()).expect("plain engine");
    for (id, name) in SAMPLE_ACCOUNTS {
        engine
            .add_account(id, name, SAMPLE_PROVIDER, None)
            .expect("add");
        engine.authorize(id, None).expect("authorize");
        engine
            .start_inventory(id, "sample", SAMPLE_CUTOFF)
            .expect("start");
        engine
            .step(
                id,
                &mut mailherd_engine::SyntheticProvider::csv(id),
                1_000_000,
            )
            .expect("first page");
    }
    drop(engine);
}

#[test]
fn new_encrypted_database_gets_a_protected_key_and_hides_data() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let plan = Arc::new(Plan::new(vec![vec!["secret-message-id-0001"]]));
    connector.set_plan("owner@example.com", plan);
    let service = open_fake(&dir, &connector, &browser).expect("open encrypted service");
    let key_path = key_file(&dir);
    assert!(key_path.exists(), "a key is created for a new database");
    assert!(!is_plain_sqlite(
        &fs::read(dir.db_path()).expect("db bytes")
    ));
    let key = vault_at(dir.path())
        .load_database_key()
        .expect("load key")
        .expect("key saved");
    let key_bytes = fs::read(&key_path).expect("key file");
    assert!(key_bytes.starts_with(b"FAKE1"));
    assert!(
        !key_bytes.windows(32).any(|window| window == key.as_bytes()),
        "key file must not contain the raw key"
    );
    let account = service
        .add_gmail(b"owner@example.com", None)
        .expect("add gmail");
    wait_until("gmail report completes", || {
        report_for(&service, &account.id).complete
            && report_for(&service, &account.id).processed == 1
    });
    let needles = [
        "sender@example.com",
        "owner@example.com",
        "secret-message-id-0001",
    ];
    assert_no_plaintext(dir.path(), &needles);
    drop(service);
    assert_no_plaintext(dir.path(), &needles);
    let reopened = open_fake(&dir, &connector, &browser).expect("reopen encrypted");
    assert_eq!(report_for(&reopened, &account.id).processed, 1);
}

#[test]
fn existing_plain_database_is_converted_on_first_start() {
    let dir = TempDir::new();
    plain_fixture_halfway(&dir);
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_fake(&dir, &connector, &browser).expect("convert on start");
    let items = service.overview().expect("overview");
    for (id, expected) in [("A", 6u64), ("B", 2), ("C", 6), ("D", 2)] {
        let item = items
            .iter()
            .find(|item| item.account.id == id)
            .expect("account kept");
        assert_eq!(item.report.processed, expected, "{id} rows kept");
    }
    assert!(key_file(&dir).exists(), "conversion stores a key");
    assert!(!is_plain_sqlite(
        &fs::read(dir.db_path()).expect("db bytes")
    ));
    let key_bytes = fs::read(key_file(&dir)).expect("key bytes");
    drop(service);
    let reopened = open_fake(&dir, &connector, &browser).expect("reopen converted");
    assert_eq!(reopened.overview().expect("overview").len(), 4);
    assert_eq!(fs::read(key_file(&dir)).expect("key bytes"), key_bytes);
}

#[test]
fn conversion_after_stored_key_resumes_and_cleans_leftovers() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("plain engine");
    engine
        .add_account("A", "Personal", SAMPLE_PROVIDER, None)
        .expect("add");
    engine.authorize("A", None).expect("authorize");
    engine
        .start_inventory("A", "sample", SAMPLE_CUTOFF)
        .expect("start");
    engine
        .step(
            "A",
            &mut mailherd_engine::SyntheticProvider::csv("A"),
            1_000_000,
        )
        .expect("page");
    drop(engine);

    let vault = fake_vault(&dir);
    let existing_key = DatabaseKey::generate().expect("key before conversion");
    vault
        .save_database_key(&existing_key)
        .expect("store key first");
    let key_bytes = fs::read(key_file(&dir)).expect("key bytes");
    let leftover = dir.db_path().with_file_name("mailherd.sqlite.encrypt-tmp");
    let journal = dir
        .db_path()
        .with_file_name("mailherd.sqlite.encrypt-tmp-journal");
    fs::write(&leftover, b"interrupted encrypted conversion").unwrap();
    fs::write(&journal, b"interrupted conversion journal").unwrap();

    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_service_with(dir.path(), vault, connector.clone(), browser.clone())
        .expect("resume with stored key");
    assert_eq!(report_for(&service, "A").processed, 6);
    assert_eq!(fs::read(key_file(&dir)).expect("key bytes"), key_bytes);
    assert!(!leftover.exists());
    assert!(!journal.exists());
    assert!(!is_plain_sqlite(
        &fs::read(dir.db_path()).expect("db bytes")
    ));
    assert_eq!(
        vault_at(dir.path())
            .load_database_key()
            .expect("load key")
            .expect("key present")
            .as_bytes(),
        existing_key.as_bytes()
    );
}

#[test]
fn encrypted_database_without_key_is_refused_without_creating_a_key() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_fake(&dir, &connector, &browser).expect("create encrypted");
    drop(service);
    let db_bytes = fs::read(dir.db_path()).expect("db bytes");
    vault_at(dir.path())
        .delete_database_key()
        .expect("remove key");
    let error = open_fake(&dir, &connector, &browser)
        .err()
        .expect("missing key");
    assert_eq!(error, ServiceError::DatabaseKeyMissing);
    assert_eq!(error.code(), "database-key-missing");
    assert!(error.offers_database_reset());
    assert_eq!(fs::read(dir.db_path()).expect("db bytes"), db_bytes);
    assert!(!key_file(&dir).exists(), "no new key was created");
}

#[test]
fn encrypted_database_with_truncated_or_wrong_key_length_is_unreadable() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_fake(&dir, &connector, &browser).expect("create encrypted");
    drop(service);
    let db_bytes = fs::read(dir.db_path()).expect("db bytes");
    let key_path = key_file(&dir);
    let original = fs::read(&key_path).expect("key bytes");
    fs::write(&key_path, &original[..original.len() - 5]).unwrap();
    let truncated_bytes = fs::read(&key_path).expect("truncated bytes");
    let error = open_fake(&dir, &connector, &browser)
        .err()
        .expect("truncated key");
    assert_eq!(error, ServiceError::DatabaseKeyUnreadable);
    assert_eq!(error.code(), "database-key-unreadable");
    assert!(error.offers_database_reset());
    assert_eq!(fs::read(dir.db_path()).expect("db bytes"), db_bytes);
    assert_eq!(fs::read(&key_path).expect("key bytes"), truncated_bytes);

    let protected_31 = FakeProtector
        .protect(&[7u8; 31], b"entropy")
        .expect("protect 31");
    fs::write(&key_path, protected_31).unwrap();
    assert_eq!(
        open_fake(&dir, &connector, &browser)
            .err()
            .expect("31 bytes"),
        ServiceError::DatabaseKeyUnreadable
    );
    assert_eq!(fs::read(dir.db_path()).expect("db bytes"), db_bytes);

    fs::write(&key_path, original).unwrap();
    open_fake(&dir, &connector, &browser).expect("original key works again");
}

#[test]
fn encrypted_database_with_wrong_key_is_refused_and_unchanged() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_fake(&dir, &connector, &browser).expect("create encrypted");
    drop(service);
    let db_bytes = fs::read(dir.db_path()).expect("db bytes");
    let original_key = vault_at(dir.path())
        .load_database_key()
        .expect("load key")
        .expect("saved key");
    let mut wrong = DatabaseKey::generate().expect("wrong key");
    while wrong.as_bytes() == original_key.as_bytes() {
        wrong = DatabaseKey::generate().expect("another wrong key");
    }
    vault_at(dir.path())
        .save_database_key(&wrong)
        .expect("replace key with wrong one");
    let key_bytes = fs::read(key_file(&dir)).expect("wrong key bytes");
    let error = open_fake(&dir, &connector, &browser)
        .err()
        .expect("wrong key");
    assert_eq!(error, ServiceError::DatabaseKeyWrong);
    assert_eq!(error.code(), "database-key-wrong");
    assert!(error.offers_database_reset());
    assert_eq!(fs::read(dir.db_path()).expect("db bytes"), db_bytes);
    assert_eq!(fs::read(key_file(&dir)).expect("key bytes"), key_bytes);
}

#[test]
fn temporary_key_read_error_is_not_unreadable_and_does_not_offer_delete() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_fake(&dir, &connector, &browser).expect("create encrypted");
    drop(service);
    let db_bytes = fs::read(dir.db_path()).expect("db bytes");
    let key_path = key_file(&dir);
    let aside = dir.path().join("key-aside");
    fs::rename(&key_path, &aside).unwrap();
    fs::create_dir(&key_path).unwrap();
    let error = open_fake(&dir, &connector, &browser)
        .err()
        .expect("temporary read error");
    assert_eq!(error, ServiceError::DatabaseKeyTemporary);
    assert_eq!(error.code(), "database-key-temporary");
    assert!(
        !error.offers_database_reset(),
        "a temporary error must not offer delete"
    );
    assert_ne!(error.code(), ServiceError::DatabaseKeyUnreadable.code());
    assert!(key_path.is_dir(), "nothing was deleted");
    assert_eq!(fs::read(dir.db_path()).expect("db bytes"), db_bytes);
    fs::remove_dir(&key_path).unwrap();
    fs::rename(&aside, &key_path).unwrap();
    open_fake(&dir, &connector, &browser).expect("key works after temporary error");
}

#[test]
fn database_key_errors_are_distinct_and_reset_is_offered_only_for_bad_keys() {
    let cases = [
        (
            ServiceError::DatabaseKeyMissing,
            "database-key-missing",
            true,
        ),
        (
            ServiceError::DatabaseKeyUnreadable,
            "database-key-unreadable",
            true,
        ),
        (ServiceError::DatabaseKeyWrong, "database-key-wrong", true),
        (
            ServiceError::DatabaseKeyTemporary,
            "database-key-temporary",
            false,
        ),
        (ServiceError::Storage, "storage", false),
    ];
    for (error, code, reset) in cases {
        assert_eq!(error.code(), code);
        assert_eq!(error.offers_database_reset(), reset, "{code}");
    }
}

#[test]
fn reset_deletes_database_key_and_credentials_and_reports_read_again() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let plan1 = Arc::new(Plan::new(vec![vec!["reset-message-1"]]));
    connector.set_plan("owner@example.com", plan1);
    let service = open_fake(&dir, &connector, &browser).expect("create encrypted");
    let account = service
        .add_gmail(b"owner@example.com", None)
        .expect("add gmail");
    wait_until("first report completes", || {
        report_for(&service, &account.id).complete
    });
    drop(service);
    let old_key = fs::read(key_file(&dir)).expect("old key bytes");
    assert!(dir.db_path().exists());
    assert!(
        vault_at(dir.path())
            .load(&account.id)
            .expect("load")
            .is_some()
    );

    reset_data_with_vault(dir.path(), &fake_vault(&dir)).expect("reset data");
    assert!(!dir.db_path().exists(), "database deleted");
    for suffix in ["-wal", "-shm"] {
        assert!(
            !dir.db_path()
                .with_file_name(format!("mailherd.sqlite{suffix}"))
                .exists()
        );
    }
    assert!(!key_file(&dir).exists(), "key deleted");
    assert_eq!(vault_at(dir.path()).load(&account.id).expect("load"), None);
    assert!(
        fs::read_dir(dir.vault_dir())
            .map(|entries| entries.count())
            .unwrap_or(0)
            == 0,
        "credential files deleted"
    );

    let plan2 = Arc::new(Plan::new(vec![vec!["reset-message-2"]]));
    connector.set_plan("owner@example.com", plan2);
    let fresh = open_fake(&dir, &connector, &browser).expect("fresh encrypted store");
    fresh.startup().expect("startup");
    assert!(fresh.overview().expect("overview").is_empty());
    let new_key = fs::read(key_file(&dir)).expect("new key bytes");
    assert_ne!(new_key, old_key, "a new key was created");
    let account = fresh
        .add_gmail(b"owner@example.com", None)
        .expect("reconnect gmail");
    wait_until("reports can be read again", || {
        let report = report_for(&fresh, &account.id);
        report.complete && report.processed == 1
    });
}

#[test]
fn reset_data_removes_files_from_the_default_layout() {
    let dir = TempDir::new();
    let credentials = dir.path().join("credentials");
    fs::create_dir_all(&credentials).unwrap();
    fs::write(dir.db_path(), b"db").unwrap();
    fs::write(dir.db_path().with_file_name("mailherd.sqlite-wal"), b"wal").unwrap();
    fs::write(dir.db_path().with_file_name("mailherd.sqlite-shm"), b"shm").unwrap();
    fs::write(credentials.join(DATABASE_KEY_FILE), b"key").unwrap();
    fs::write(credentials.join("a".repeat(64)), b"credential").unwrap();
    fs::write(credentials.join(".tmp-leftover-1-0"), b"temp").unwrap();
    reset_data(dir.path()).expect("reset default layout");
    assert!(!dir.db_path().exists());
    assert!(!credentials.join(DATABASE_KEY_FILE).exists());
    assert!(!credentials.join("a".repeat(64)).exists());
    assert!(!credentials.join(".tmp-leftover-1-0").exists());
    assert!(!dir.db_path().with_file_name("mailherd.sqlite-wal").exists());
    assert!(!dir.db_path().with_file_name("mailherd.sqlite-shm").exists());
}

#[cfg(not(windows))]
#[test]
fn unsupported_protector_uses_a_plain_database_and_refuses_gmail() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_service_with(
        dir.path(),
        Vault::new(dir.vault_dir()),
        connector.clone(),
        browser.clone(),
    )
    .expect("plain fallback on unsupported system");
    service.set_sample_interval_for_tests(Duration::from_millis(20));
    service.add_sample("A").expect("sample works in plain");
    wait_until("sample completes in plain", || {
        let report = report_for(&service, "A");
        report.complete && report.processed == 12
    });
    assert!(is_plain_sqlite(&fs::read(dir.db_path()).expect("db bytes")));
    assert!(
        !key_file(&dir).exists(),
        "no key file where protection is unsupported"
    );
    drop(service);

    let reopened = open_service_with(
        dir.path(),
        Vault::new(dir.vault_dir()),
        connector.clone(),
        browser.clone(),
    )
    .expect("existing plain database still opens");
    assert_eq!(report_for(&reopened, "A").processed, 12);
    connector.set_plan("owner@example.com", Arc::new(Plan::new(vec![vec!["g1"]])));
    let error = reopened
        .add_gmail(b"owner@example.com", None)
        .expect_err("gmail cannot be connected here");
    assert_eq!(error, ServiceError::Unsupported);
    assert!(!key_file(&dir).exists());
}

#[cfg(not(windows))]
#[test]
fn unsupported_protector_does_not_delete_an_encrypted_database() {
    let dir = TempDir::new();
    let connector = FakeConnector::new();
    let browser = FakeBrowser::new();
    let service = open_fake(&dir, &connector, &browser).expect("create encrypted");
    drop(service);
    let db_bytes = fs::read(dir.db_path()).expect("db bytes");
    let key_bytes = fs::read(key_file(&dir)).expect("key bytes");
    let error = open_service_with(
        dir.path(),
        Vault::new(dir.vault_dir()),
        connector.clone(),
        browser.clone(),
    )
    .err()
    .expect("cannot open encrypted store without protector");
    assert_eq!(error, ServiceError::Unsupported);
    assert_eq!(fs::read(dir.db_path()).expect("db bytes"), db_bytes);
    assert_eq!(fs::read(key_file(&dir)).expect("key bytes"), key_bytes);
}

/// The UI has no runner on Linux, so this guards the literal disconnect wording.

#[test]
fn an_unreadable_key_does_not_cost_a_database_that_is_still_plain() {
    let dir = TempDir::new();
    plain_fixture_halfway(&dir);
    let before = {
        let engine = Engine::open(dir.db_path()).expect("plain");
        engine.accounts(&engine.owner_access()).expect("accounts")
    };
    fs::create_dir_all(dir.vault_dir()).unwrap();
    fs::write(key_file(&dir), b"not a protected key").unwrap();
    let connector = FakeConnector::new();
    let service = open_service_with(
        dir.path(),
        fake_vault(&dir),
        connector.clone(),
        FakeBrowser::new(),
    )
    .expect("opens");
    let after: Vec<_> = service.overview().expect("overview");
    assert_eq!(after.len(), before.len());
    drop(service);
    assert!(!is_plain_sqlite(&fs::read(dir.db_path()).unwrap()));
}

#[test]
fn a_cancelled_account_that_shares_a_project_tells_about_its_grant() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    service.add_gmail(b"one@example.com", None).expect("add");
    let error = cancel_during_exchange(&service, &connector, b"two@example.com", None);
    // It could belong to the connected account, so nothing is revoked, and said.
    assert!(connector.revoke_calls().is_empty());
    assert_eq!(error.code(), "shared-grant-kept");
}

#[test]
fn adding_a_connected_account_again_tells_when_the_new_grant_stays() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    let vault = vault_at(dir.path());
    let mut saved = vault.load(&account.id).expect("load").expect("saved");
    saved.client_id = "999-other".to_string();
    vault.save(&account.id, &saved).expect("another project");
    connector.set_revoke_fail(true);
    let error = service
        .add_gmail(b"owner@example.com|second", None)
        .expect_err("already connected");
    assert_eq!(error.code(), "account-exists-kept");
}

#[test]
fn deleting_waits_for_a_connection_being_saved_and_revokes_it() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let account = service.add_gmail(b"owner@example.com", None).expect("add");
    service.disconnect(&account.id).expect("disconnect");
    let (adding, deleting) = thread::scope(|scope| {
        // Saving stops at the vault lock, once the new grant exists.
        let vault = service.inner.vault_lock.lock().expect("vault");
        let adding = scope.spawn(|| service.add_gmail(b"owner@example.com|new", None));
        wait_until("connection being saved", || {
            service.inner.accounts_lock.try_lock().is_err()
        });
        let deleting = scope.spawn(|| service.delete_local_data(&account.id));
        thread::sleep(Duration::from_millis(100));
        drop(vault);
        (
            adding.join().expect("thread"),
            deleting.join().expect("thread"),
        )
    });
    assert_eq!(adding.expect("added first").state, "connected");
    assert_eq!(deleting, Ok(Some(true)));
    assert_eq!(connector.revoke_calls().len(), 2, "old and new grants");
    assert!(service.overview().expect("overview").is_empty());
}

#[test]
fn cancelling_while_another_change_finishes_connects_nothing() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let service = service_with(engine, &dir, &connector, &FakeBrowser::new());
    let result = thread::scope(|scope| {
        let other_change = service.inner.lock_accounts();
        let adding = scope.spawn(|| service.add_gmail(b"owner@example.com", None));
        thread::sleep(Duration::from_millis(100));
        service.cancel_authorization().expect("cancel");
        drop(other_change);
        adding.join().expect("thread")
    });
    assert_eq!(result, Err(ServiceError::Cancelled));
    assert_eq!(connector.revoke_calls().len(), 1);
    assert!(service.overview().expect("overview").is_empty());
}

// ---------------------------------------------------------------------------
// T2 / S7, S9: IMAP accounts, credentials and service operations.
// ---------------------------------------------------------------------------

struct RevokedProvider;

impl MailProvider for RevokedProvider {
    fn list_page(&mut self, _cursor: Option<&str>, _limit: usize) -> Result<Page, ProviderError> {
        Err(ProviderError::Revoked)
    }

    fn get_metadata(&mut self, _id: &str) -> Result<Metadata, ProviderError> {
        Err(ProviderError::Revoked)
    }
}

struct ImapState {
    check_calls: usize,
    check_credentials: Vec<ImapCredential>,
    check_result: Result<(), ServiceError>,
    check_started: Option<Sender<()>>,
    check_hold: Option<Receiver<()>>,
    plans: HashMap<String, Arc<Plan>>,
    revoked_passwords: std::collections::HashSet<String>,
    provider_credentials: Vec<ImapCredential>,
}

struct FakeImapConnector {
    state: Mutex<ImapState>,
}

impl FakeImapConnector {
    fn new() -> Arc<FakeImapConnector> {
        Arc::new(FakeImapConnector {
            state: Mutex::new(ImapState {
                check_calls: 0,
                check_credentials: Vec::new(),
                check_result: Ok(()),
                check_started: None,
                check_hold: None,
                plans: HashMap::new(),
                revoked_passwords: std::collections::HashSet::new(),
                provider_credentials: Vec::new(),
            }),
        })
    }

    fn set_check_result(&self, result: Result<(), ServiceError>) {
        self.state.lock().unwrap().check_result = result;
    }

    fn set_plan(&self, password: &str, plan: Arc<Plan>) {
        self.state
            .lock()
            .unwrap()
            .plans
            .insert(password.to_string(), plan);
    }

    fn revoke_password(&self, password: &str) {
        self.state
            .lock()
            .unwrap()
            .revoked_passwords
            .insert(password.to_string());
    }

    fn hold_check(&self, started: Option<Sender<()>>, until: Receiver<()>) {
        let mut state = self.state.lock().unwrap();
        state.check_started = started;
        state.check_hold = Some(until);
    }

    fn check_calls(&self) -> usize {
        self.state.lock().unwrap().check_calls
    }

    fn check_credentials(&self) -> Vec<ImapCredential> {
        self.state.lock().unwrap().check_credentials.clone()
    }

    fn provider_credentials(&self) -> Vec<ImapCredential> {
        self.state.lock().unwrap().provider_credentials.clone()
    }
}

impl ImapConnector for FakeImapConnector {
    fn check(&self, credential: &ImapCredential) -> Result<(), ServiceError> {
        let (result, started, hold) = {
            let mut state = self.state.lock().unwrap();
            state.check_calls += 1;
            state.check_credentials.push(credential.clone());
            (
                state.check_result.clone(),
                state.check_started.take(),
                state.check_hold.take(),
            )
        };
        if let Some(tx) = started {
            let _ = tx.send(());
        }
        if let Some(hold) = hold {
            hold.recv_timeout(Duration::from_secs(2))
                .expect("check released");
        }
        result
    }

    fn provider(&self, credential: &ImapCredential) -> Result<Box<dyn MailProvider>, ServiceError> {
        let mut state = self.state.lock().unwrap();
        state.provider_credentials.push(credential.clone());
        let password = credential.password.expose_secret().to_string();
        if state.revoked_passwords.contains(&password) {
            return Ok(Box::new(RevokedProvider));
        }
        let plan = state
            .plans
            .get(&password)
            .cloned()
            .unwrap_or_else(|| Arc::new(Plan::new(vec![vec!["m1"]])));
        Ok(Box::new(FakeProvider {
            plan,
            on_rotate: Box::new(|_| true),
        }))
    }
}

fn service_with_imap(
    engine: Engine,
    dir: &TempDir,
    connector: &Arc<FakeConnector>,
    imap: &Arc<FakeImapConnector>,
    browser: &Arc<FakeBrowser>,
) -> Service {
    Service::new_with_connectors(
        engine,
        vault_at(dir.path()),
        connector.clone(),
        imap.clone(),
        Arc::new(MicrosoftConnector::new("")),
        browser.clone(),
    )
}

fn imap_request(address: &str, host: &str, username: Option<&str>, password: &str) -> ImapRequest {
    ImapRequest {
        address: address.to_string(),
        host: host.to_string(),
        username: username.map(str::to_string),
        password: Secret::new(password),
    }
}

fn imap_credential_for(host: &str, username: &str, password: &str) -> ImapCredential {
    ImapCredential {
        host: host.to_string(),
        username: username.to_string(),
        password: Secret::new(password),
    }
}

#[test]
fn imap_add_normalizes_address_and_host_and_keeps_username_case() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.set_plan("pw", Arc::new(Plan::new(vec![vec!["i1"]])));
    imap.set_plan("pw2", Arc::new(Plan::new(vec![vec!["i2"]])));
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let before = now_ms();
    let account = service
        .add_imap(
            imap_request("Owner@Example.COM", "  Mail.Example.ORG.  ", None, "pw"),
            None,
        )
        .expect("add imap");
    assert_eq!(account.id, "imap:mail.example.org:owner@example.com");
    assert_eq!(account.display_name, "owner@example.com");
    assert_eq!(account.provider, IMAP_PROVIDER);
    assert_eq!(account.state, "connected");
    assert_eq!(imap.check_calls(), 1);
    let checked = imap.check_credentials();
    assert_eq!(checked[0].host, "mail.example.org");
    assert_eq!(
        checked[0].username, "Owner@Example.COM",
        "default user name is the address exactly as typed"
    );
    assert_eq!(checked[0].password, "pw");
    let saved = vault_at(dir.path())
        .load_imap(&account.id)
        .expect("load imap credential")
        .expect("saved");
    assert_eq!(saved.host, "mail.example.org");
    assert_eq!(saved.username, "Owner@Example.COM");
    assert_eq!(saved.password, "pw");
    wait_until("imap first run complete", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 1
    });
    let report = report_for(&service, &account.id);
    assert!(report.cutoff >= before && report.cutoff <= now_ms());
    assert!(report.cutoff > SAMPLE_CUTOFF, "real accounts use now");

    let second = service
        .add_imap(
            imap_request(
                "Other@Example.ORG",
                "second.example.org",
                Some("CaseSensitiveUser"),
                "pw2",
            ),
            None,
        )
        .expect("add with user name");
    assert_eq!(second.id, "imap:second.example.org:other@example.org");
    let checked = imap.check_credentials();
    assert_eq!(checked[1].username, "CaseSensitiveUser");
}

#[test]
fn imap_rejects_invalid_address_host_and_user_input_before_connecting() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let mut bad_addresses = vec![
        "".to_string(),
        "no-at.example.org".to_string(),
        "two@@example.org".to_string(),
        "one@two@example.org".to_string(),
        "@example.org".to_string(),
        "user@".to_string(),
        "with space@example.org".to_string(),
        "user@exa\tmple.org".to_string(),
        "user@example.org\n".to_string(),
        format!("{}@example.org", "a".repeat(250)),
    ];
    bad_addresses.push("user@example\u{0007}.org".to_string());
    for address in bad_addresses {
        let error = service
            .add_imap(imap_request(&address, "mail.example.org", None, "pw"), None)
            .expect_err("invalid address");
        assert_eq!(error, ServiceError::Invalid, "address {address:?}");
    }
    for host in [
        "".to_string(),
        "   ".to_string(),
        "https://mail.example.org".to_string(),
        "mail.example.org:993".to_string(),
        "mail.example.org/inbox".to_string(),
        "mail.example.org\\inbox".to_string(),
        "mail example.org".to_string(),
        "mail.example.org\n".to_string(),
        "bad..example.org".to_string(),
        "u@mail.example.org".to_string(),
        "a".repeat(254),
    ] {
        let error = service
            .add_imap(imap_request("owner@example.org", &host, None, "pw"), None)
            .expect_err("invalid host");
        assert_eq!(error, ServiceError::Invalid, "host {host:?}");
    }
    for request in [
        imap_request("owner@example.org", "mail.example.org", Some(""), "pw"),
        imap_request(
            "owner@example.org",
            "mail.example.org",
            Some("user\nname"),
            "pw",
        ),
        imap_request("owner@example.org", "mail.example.org", None, ""),
        imap_request("owner@example.org", "mail.example.org", None, "p\nw"),
    ] {
        let error = service
            .add_imap(request, None)
            .expect_err("invalid user input");
        assert_eq!(error, ServiceError::Invalid);
    }
    assert_eq!(imap.check_calls(), 0);
    assert!(service.overview().expect("overview").is_empty());
}

#[test]
fn imap_refuses_google_and_microsoft_hosts_on_label_boundaries() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let refused = [
        ("gmail.com", "use-gmail"),
        ("GMAIL.COM.", "use-gmail"),
        ("imap.gmail.com", "use-gmail"),
        ("googlemail.com", "use-gmail"),
        ("imap.googlemail.com", "use-gmail"),
        ("outlook.com", "use-outlook"),
        ("smtp.office365.com", "use-outlook"),
        ("hotmail.com", "use-outlook"),
        ("live.com", "use-outlook"),
        ("office.com", "use-outlook"),
        ("outlook.office365.com", "use-outlook"),
    ];
    for (host, code) in refused {
        let error = service
            .add_imap(imap_request("owner@example.org", host, None, "pw"), None)
            .expect_err("refused host");
        assert_eq!(error.code(), code, "host {host}");
    }
    assert_eq!(imap.check_calls(), 0, "refused hosts never try to log in");
    assert!(service.overview().expect("overview").is_empty());

    let allowed = service
        .add_imap(
            imap_request("owner@example.org", "notgmail.com", None, "pw"),
            None,
        )
        .expect("not a gmail label boundary");
    assert_eq!(allowed.id, "imap:notgmail.com:owner@example.org");
    assert_eq!(imap.check_calls(), 1);
}

#[cfg(not(windows))]
#[test]
fn unsupported_protector_refuses_imap_before_connecting_like_gmail() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = Service::new_with_connectors(
        engine,
        Vault::new(dir.vault_dir()),
        connector.clone(),
        imap.clone(),
        Arc::new(MicrosoftConnector::new("")),
        browser.clone(),
    );
    let error = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect_err("unsupported");
    assert_eq!(error, ServiceError::Unsupported);
    assert_eq!(imap.check_calls(), 0);
    let error = service
        .add_gmail(b"owner@example.com", None)
        .expect_err("gmail unsupported");
    assert_eq!(error, ServiceError::Unsupported);
    assert_eq!(connector.authorize_calls(), 0);
    assert!(service.overview().expect("overview").is_empty());
}

#[test]
fn imap_and_gmail_share_one_pending_slot() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = Arc::new(service_with_imap(engine, &dir, &connector, &imap, &browser));
    let (started_tx, started_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    imap.hold_check(Some(started_tx), go_rx);
    let adding = {
        let service = service.clone();
        thread::spawn(move || {
            service.add_imap(
                imap_request("owner@example.org", "mail.example.org", None, "pw"),
                None,
            )
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("imap check started");
    assert!(service.authorizing());
    assert_eq!(
        service.add_gmail(b"other@example.com", None),
        Err(ServiceError::AuthorizationInProgress)
    );
    assert_eq!(connector.authorize_calls(), 0);
    go_tx.send(()).expect("release check");
    let account = adding.join().expect("thread").expect("added");
    assert_eq!(account.id, "imap:mail.example.org:owner@example.org");
    assert!(!service.authorizing());

    let (auth_started_tx, auth_started_rx) = mpsc::channel();
    connector.set_auth_mode(AuthMode::WaitCancel, Some(auth_started_tx));
    let adding_gmail = {
        let service = service.clone();
        thread::spawn(move || service.add_gmail(b"gmail@example.com", None))
    };
    auth_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("gmail authorization started");
    assert_eq!(
        service.add_imap(
            imap_request("other@example.org", "second.example.org", None, "pw"),
            None
        ),
        Err(ServiceError::AuthorizationInProgress)
    );
    assert_eq!(imap.check_calls(), 1);
    service.cancel_authorization().expect("cancel");
    assert_eq!(
        adding_gmail.join().expect("thread").unwrap_err(),
        ServiceError::Cancelled
    );
}

#[test]
fn authorizing_provider_tells_gmail_from_imap_and_is_none_otherwise() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = Arc::new(service_with_imap(engine, &dir, &connector, &imap, &browser));
    assert_eq!(service.authorizing_provider(), None);

    let (started_tx, started_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    imap.hold_check(Some(started_tx), go_rx);
    let adding = {
        let service = service.clone();
        thread::spawn(move || {
            service.add_imap(
                imap_request("owner@example.org", "mail.example.org", None, "pw"),
                None,
            )
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("imap check started");
    assert!(service.authorizing());
    assert_eq!(service.authorizing_provider(), Some(IMAP_PROVIDER));
    service.cancel_authorization().expect("cancel");
    go_tx.send(()).expect("release check");
    assert_eq!(
        adding.join().expect("thread").unwrap_err(),
        ServiceError::Cancelled
    );
    assert_eq!(service.authorizing_provider(), None);

    let (auth_started_tx, auth_started_rx) = mpsc::channel();
    connector.set_auth_mode(AuthMode::WaitCancel, Some(auth_started_tx));
    let adding_gmail = {
        let service = service.clone();
        thread::spawn(move || service.add_gmail(b"gmail@example.com", None))
    };
    auth_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("gmail authorization started");
    assert!(service.authorizing());
    assert_eq!(service.authorizing_provider(), Some(GMAIL_PROVIDER));
    service.cancel_authorization().expect("cancel");
    assert_eq!(
        adding_gmail.join().expect("thread").unwrap_err(),
        ServiceError::Cancelled
    );
    assert_eq!(service.authorizing_provider(), None);
}

#[test]
fn cancelling_a_running_imap_check_discards_it_without_saving_anything() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = Arc::new(service_with_imap(engine, &dir, &connector, &imap, &browser));
    let (started_tx, started_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    imap.hold_check(Some(started_tx), go_rx);
    imap.set_plan("pw", Arc::new(Plan::new(vec![vec!["i1"]])));
    let adding = {
        let service = service.clone();
        thread::spawn(move || {
            service.add_imap(
                imap_request("owner@example.org", "mail.example.org", None, "pw"),
                None,
            )
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("check started");
    service.cancel_authorization().expect("cancel");
    go_tx.send(()).expect("release check");
    assert_eq!(
        adding.join().expect("thread").unwrap_err(),
        ServiceError::Cancelled
    );
    assert!(!service.authorizing());
    assert_eq!(imap.check_calls(), 1);
    assert!(service.overview().expect("overview").is_empty());
    assert!(
        vault_at(dir.path())
            .load_imap("imap:mail.example.org:owner@example.org")
            .expect("load")
            .is_none()
    );
    assert!(imap.provider_credentials().is_empty());
}

#[test]
fn imap_request_debug_and_errors_never_reveal_host_address_or_password() {
    let request = imap_request(
        "owner@example.org",
        "mail.example.org",
        Some("owner-user"),
        "password-sentinel",
    );
    let rendered = format!("{request:?}");
    for needle in [
        "owner@example.org",
        "mail.example.org",
        "owner-user",
        "password-sentinel",
    ] {
        assert!(!rendered.contains(needle), "debug leaked {needle}");
    }
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    imap.set_check_result(Err(ServiceError::LoginRejected));
    let error = service
        .add_imap(
            imap_request(
                "owner@example.org",
                "mail.example.org",
                None,
                "password-sentinel",
            ),
            None,
        )
        .expect_err("login rejected");
    assert_eq!(error, ServiceError::LoginRejected);
    let rendered = format!("{error:?} {error}");
    for needle in ["owner@example.org", "mail.example.org", "password-sentinel"] {
        assert!(!rendered.contains(needle), "error leaked {needle}");
    }
    assert!(service.overview().expect("overview").is_empty());
    assert!(
        vault_at(dir.path())
            .load_imap("imap:mail.example.org:owner@example.org")
            .expect("load")
            .is_none()
    );
}

#[test]
fn imap_connect_errors_map_to_categorical_codes() {
    let cases = [
        (
            mailherd_imap::ConnectError::CertificateRejected,
            "certificate",
        ),
        (mailherd_imap::ConnectError::Unreachable, "unreachable"),
        (mailherd_imap::ConnectError::LoginRejected, "login-rejected"),
        (mailherd_imap::ConnectError::NotReadOnly, "not-read-only"),
        (
            mailherd_imap::ConnectError::Unsupported,
            "unsupported-server",
        ),
        (mailherd_imap::ConnectError::InvalidInput, "invalid"),
        (mailherd_imap::ConnectError::Malformed, "malformed"),
    ];
    for (source, code) in cases {
        assert_eq!(
            crate::imap_connector::map_connect_error(source).code(),
            code
        );
    }
}

#[test]
fn imap_add_checks_saves_credential_and_starts_inventory() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.set_plan("pw", Arc::new(Plan::new(vec![vec!["i1", "i2"]])));
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect("add imap");
    assert_eq!(imap.check_calls(), 1);
    let saved = vault_at(dir.path())
        .load_imap(&account.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        saved,
        imap_credential_for("mail.example.org", "owner@example.org", "pw")
    );
    wait_until("imap inventory complete", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 2
    });
    let used = imap.provider_credentials();
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].host, "mail.example.org");
    assert_eq!(used[0].username, "owner@example.org");
    assert_eq!(used[0].password, "pw");
}

#[test]
fn imap_engine_failure_after_saving_password_on_new_account_leaves_no_credential_file() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let id = "imap:mail.example.org:owner@example.org";
    let conn = rusqlite::Connection::open(dir.db_path()).expect("sqlite");
    conn.execute_batch(&format!(
        "CREATE TRIGGER fail_imap_account BEFORE INSERT ON accounts
         WHEN NEW.id = '{id}'
         BEGIN SELECT RAISE(ABORT, 'boom'); END;"
    ))
    .expect("trigger");
    drop(conn);
    let error = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect_err("engine failure after saving");
    assert_eq!(error, ServiceError::Storage);
    assert_eq!(imap.check_calls(), 1);
    assert!(service.overview().expect("overview").is_empty());
    assert!(vault_at(dir.path()).load_imap(id).expect("load").is_none());
    assert_eq!(
        fs::read_dir(dir.vault_dir())
            .map(|entries| entries.count())
            .unwrap_or(0),
        0,
        "no credential file left"
    );
    assert!(imap.provider_credentials().is_empty());
}

#[test]
fn imap_check_runs_outside_the_accounts_lock() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = Arc::new(service_with_imap(engine, &dir, &connector, &imap, &browser));
    let (started_tx, started_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    imap.hold_check(Some(started_tx), go_rx);
    let accounts = service.inner.lock_accounts();
    let adding = {
        let service = service.clone();
        thread::spawn(move || {
            service.add_imap(
                imap_request("owner@example.org", "mail.example.org", None, "pw"),
                None,
            )
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("check must run while the accounts lock is held");
    drop(accounts);
    go_tx.send(()).expect("release check");
    let account = adding.join().expect("thread").expect("added");
    wait_until("imap run complete", || {
        report_for(&service, &account.id).complete
    });
}

#[test]
fn imap_reconnect_with_new_password_uses_it() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.set_plan("old", Arc::new(Plan::new(vec![vec!["old1"]])));
    imap.set_plan("new", Arc::new(Plan::new(vec![vec!["new1", "new2"]])));
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let first = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "old"),
            None,
        )
        .expect("first add");
    wait_until("old run complete", || {
        let report = report_for(&service, &first.id);
        report.complete && report.processed == 1
    });
    let second = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "new"),
            Some(&first.id),
        )
        .expect("reconnect");
    assert_eq!(second.id, first.id);
    assert_eq!(second.state, "connected");
    assert_eq!(second.generation, first.generation + 1);
    let saved = vault_at(dir.path())
        .load_imap(&first.id)
        .expect("load")
        .expect("saved");
    assert_eq!(saved.password, "new");
    wait_until("new password used", || {
        let report = report_for(&service, &first.id);
        report.complete && report.processed == 2
    });
    let seen = imap.provider_credentials();
    assert!(seen.iter().any(|credential| credential.password == "new"));
    assert_eq!(
        seen.last()
            .map(|credential| credential.password.expose_secret()),
        Some("new")
    );
}

#[test]
fn failed_imap_reconnect_keeps_previous_password_and_worker() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let plan = Arc::new(Plan::new(vec![vec!["old1"]]));
    imap.set_plan("old", plan.clone());
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "old"),
            None,
        )
        .expect("add");
    wait_until("first run complete", || {
        report_for(&service, &account.id).complete
    });

    imap.set_check_result(Err(ServiceError::LoginRejected));
    let error = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "wrong"),
            Some(&account.id),
        )
        .expect_err("rejected check");
    assert_eq!(error, ServiceError::LoginRejected);
    assert_eq!(
        vault_at(dir.path())
            .load_imap(&account.id)
            .expect("load")
            .expect("saved")
            .password,
        "old"
    );
    assert_eq!(
        service.overview().expect("overview")[0].account.state,
        "connected"
    );
    assert!(service.inner.has_worker(&account.id), "old worker kept");
    service
        .start(&account.id, "after-check-failure")
        .expect("start");
    wait_until("old worker reads again", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 1
    });

    imap.set_check_result(Ok(()));
    let error = service
        .add_imap(
            imap_request(
                "owner@example.org",
                "mail.example.org",
                None,
                "unsaveable-new",
            ),
            Some(&account.id),
        )
        .expect_err("cannot save");
    assert_eq!(error, map_vault(VaultError::Protect));
    let saved = vault_at(dir.path())
        .load_imap(&account.id)
        .expect("load")
        .expect("saved");
    assert_eq!(saved.password, "old");
    assert_eq!(
        service.overview().expect("overview")[0].account.state,
        "connected"
    );
    assert!(
        service.inner.has_worker(&account.id),
        "previous worker is restored"
    );
    service
        .start(&account.id, "after-save-failure")
        .expect("start with old credential");
    wait_until("restored worker reads with old credential", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 1
    });
}

#[test]
fn imap_revoked_during_inventory_matches_gmail_and_reconnect_resumes() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.revoke_password("old");
    imap.set_plan("new", Arc::new(Plan::new(vec![vec!["r1", "r2"]])));
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "old"),
            None,
        )
        .expect("add");
    wait_until("revocation recorded", || {
        let items = service.overview().unwrap_or_default();
        let item = items
            .iter()
            .find(|item| item.account.id == account.id)
            .expect("account");
        item.account.state == "reauthorize"
            && item.report.cause.as_deref() == Some("revoked")
            && item.report.status == "paused"
    });
    let item = service
        .overview()
        .expect("overview")
        .into_iter()
        .find(|item| item.account.id == account.id)
        .expect("account");
    assert_eq!(item.report.processed, 0);
    assert_eq!(
        vault_at(dir.path())
            .load_imap(&account.id)
            .expect("load")
            .expect("old credential stays until reconnect")
            .password,
        "old"
    );

    let reconnected = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "new"),
            Some(&account.id),
        )
        .expect("reconnect after revoked");
    assert_eq!(reconnected.state, "connected");
    assert!(reconnected.generation > account.generation);
    wait_until("resumed inventory complete", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 2
    });
    let report = report_for(&service, &account.id);
    assert_eq!(report.cause, None);
    assert_eq!(
        vault_at(dir.path())
            .load_imap(&account.id)
            .expect("load")
            .expect("saved")
            .password,
        "new"
    );
}

#[test]
fn unknown_provider_is_never_a_sample_and_keeps_data_and_credential() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let id = "future:someone@example.org";
    engine
        .add_account(id, "someone@example.org", "future", None)
        .expect("add future");
    engine.authorize(id, None).expect("authorize future");
    engine
        .start_inventory(id, "future-run", SAMPLE_CUTOFF)
        .expect("start future");
    vault_at(dir.path())
        .save_imap(
            id,
            &imap_credential_for("future.example.org", "someone", "pw"),
        )
        .expect("save future credential");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    service.startup().expect("startup");
    let items = service.overview().expect("overview");
    assert_eq!(items.len(), 1, "no sample accounts are added");
    assert_eq!(items[0].account.id, id);
    assert_eq!(items[0].account.provider, "future");
    assert_eq!(items[0].account.state, "connected");
    assert_eq!(items[0].report.cutoff, SAMPLE_CUTOFF);
    assert!(imap.provider_credentials().is_empty());
    assert!(connector.provider_calls("someone@example.org") == 0);

    assert_eq!(
        service.start(id, "future-again").unwrap_err().code(),
        "unknown-provider"
    );
    assert_eq!(service.resume(id).unwrap_err().code(), "unknown-provider");
    assert_eq!(
        service.disconnect(id).unwrap_err().code(),
        "unknown-provider"
    );
    assert_eq!(
        service.delete_local_data(id).unwrap_err().code(),
        "unknown-provider"
    );
    let items = service.overview().expect("overview");
    assert_eq!(items.len(), 1, "account and data kept");
    assert_eq!(items[0].account.state, "connected");
    assert_eq!(items[0].report.processed, 0);
    assert_eq!(
        vault_at(dir.path())
            .load_imap(id)
            .expect("load")
            .expect("credential kept")
            .password,
        "pw"
    );
    assert!(imap.provider_credentials().is_empty());
}

#[test]
fn imap_disconnect_and_delete_never_call_google_and_disconnect_identifies_provider() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect("add imap");
    wait_until("run complete", || {
        report_for(&service, &account.id).complete
    });
    let result = service.disconnect(&account.id).expect("disconnect");
    assert_eq!(result.account.state, "disconnected");
    assert_eq!(result.provider, IMAP_PROVIDER);
    assert!(!result.revoked);
    assert_eq!(result.cause, None);
    assert!(
        vault_at(dir.path())
            .load_imap(&account.id)
            .expect("load")
            .is_none()
    );
    assert!(connector.revoke_calls().is_empty());
    assert!(connector.provider_calls("owner@example.org") == 0);

    let second = service
        .add_imap(
            imap_request("other@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect("second imap");
    wait_until("second run complete", || {
        report_for(&service, &second.id).complete
    });
    assert_eq!(
        service.delete_local_data(&second.id).expect("delete"),
        Some(true)
    );
    assert!(
        service
            .overview()
            .expect("overview")
            .iter()
            .all(|item| item.account.id != second.id)
    );
    assert!(
        vault_at(dir.path())
            .load_imap(&second.id)
            .expect("load")
            .is_none()
    );
    assert!(connector.revoke_calls().is_empty());
    assert!(connector.provider_calls("other@example.org") == 0);
}

#[test]
fn imap_and_gmail_with_the_same_address_are_isolated() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.set_plan("pw", Arc::new(Plan::new(vec![vec!["i1"]])));
    connector.set_plan("owner@example.org", Arc::new(Plan::new(vec![vec!["g1"]])));
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let gmail = service
        .add_gmail(b"owner@example.org", None)
        .expect("add gmail");
    let imap_account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect("add imap");
    assert_ne!(gmail.id, imap_account.id);
    assert_eq!(gmail.id, "gmail:owner@example.org");
    assert_eq!(imap_account.id, "imap:mail.example.org:owner@example.org");
    wait_until("both runs complete", || {
        let g = report_for(&service, &gmail.id);
        let i = report_for(&service, &imap_account.id);
        g.complete && g.processed == 1 && i.complete && i.processed == 1
    });
    let vault = vault_at(dir.path());
    assert_eq!(
        vault
            .load_imap(&gmail.id)
            .expect_err("gmail credential is not imap"),
        VaultError::Unreadable
    );
    assert_eq!(
        vault
            .load(&imap_account.id)
            .expect_err("imap credential is not gmail"),
        VaultError::Unreadable
    );
    assert_eq!(
        vault
            .load(&gmail.id)
            .expect("load")
            .expect("gmail credential")
            .refresh_token,
        "refresh:owner@example.org"
    );
    assert_eq!(
        vault
            .load_imap(&imap_account.id)
            .expect("load")
            .expect("imap credential")
            .password,
        "pw"
    );

    service
        .disconnect(&imap_account.id)
        .expect("disconnect imap");
    service
        .delete_local_data(&imap_account.id)
        .expect("delete imap");
    assert!(connector.revoke_calls().is_empty());
    assert_eq!(connector.provider_calls("owner@example.org"), 1);
    let items = service.overview().expect("overview");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].account.id, gmail.id);
    assert_eq!(items[0].account.state, "connected");
    assert_eq!(items[0].report.processed, 1);
    assert!(vault.load(&gmail.id).expect("load").is_some());
}

#[test]
fn imap_reconnect_requires_the_same_account_id() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect("add");
    wait_until("run complete", || {
        report_for(&service, &account.id).complete
    });
    let error = service
        .add_imap(
            imap_request("other@example.org", "mail.example.org", None, "new"),
            Some(&account.id),
        )
        .expect_err("different id");
    assert_eq!(error, ServiceError::AddressMismatch { revoked: false });
    let error = service
        .add_imap(
            imap_request("owner@example.org", "second.example.org", None, "new"),
            Some(&account.id),
        )
        .expect_err("different host id");
    assert_eq!(error, ServiceError::AddressMismatch { revoked: false });
    let error = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "new"),
            Some("imap:mail.example.org:missing@example.org"),
        )
        .expect_err("unknown reconnect");
    assert_eq!(error, ServiceError::UnknownReconnect);
    assert_eq!(imap.check_calls(), 1, "mismatched reconnect never connects");
    assert_eq!(
        vault_at(dir.path())
            .load_imap(&account.id)
            .expect("load")
            .expect("saved")
            .password,
        "pw"
    );
    assert!(service.inner.has_worker(&account.id));
}

#[test]
fn adding_connected_imap_again_is_rejected_and_disconnected_reconnects() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let first = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "old"),
            None,
        )
        .expect("add");
    wait_until("first run complete", || {
        report_for(&service, &first.id).complete
    });
    let error = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "new"),
            None,
        )
        .expect_err("already connected");
    assert_eq!(error, ServiceError::AccountExists { kept: false });
    assert_eq!(
        vault_at(dir.path())
            .load_imap(&first.id)
            .expect("load")
            .expect("saved")
            .password,
        "old"
    );
    service.disconnect(&first.id).expect("disconnect");
    let again = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "new"),
            None,
        )
        .expect("disconnected account reconnects");
    assert_eq!(again.id, first.id);
    assert_eq!(again.state, "connected");
    assert_eq!(
        vault_at(dir.path())
            .load_imap(&again.id)
            .expect("load")
            .expect("saved")
            .password,
        "new"
    );
    assert_eq!(service.overview().expect("overview").len(), 1);
}

#[test]
fn startup_restarts_imap_accounts_from_the_saved_credential() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.set_plan("pw", Arc::new(Plan::new(vec![vec!["s1", "s2"]])));
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    let account = service
        .add_imap(
            imap_request("owner@example.org", "mail.example.org", None, "pw"),
            None,
        )
        .expect("add");
    wait_until("first run complete", || {
        let report = report_for(&service, &account.id);
        report.complete && report.processed == 2
    });
    drop(service);

    let engine = Engine::open(dir.db_path()).expect("reopen engine");
    let before = now_ms();
    engine
        .start_inventory(&account.id, "restart", before)
        .expect("new run");
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    imap.set_plan("pw", Arc::new(Plan::new(vec![vec!["s1", "s2"]])));
    let browser = FakeBrowser::new();
    let reopened = service_with_imap(engine, &dir, &connector, &imap, &browser);
    reopened.startup().expect("startup");
    wait_until("restarted imap run completes", || {
        let report = report_for(&reopened, &account.id);
        report.complete && report.processed == 2
    });
    assert_eq!(imap.check_calls(), 0, "startup uses the saved credential");
    let used = imap.provider_credentials();
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].host, "mail.example.org");
    assert_eq!(used[0].username, "owner@example.org");
    assert_eq!(used[0].password, "pw");
    assert!(
        report_for(&reopened, &account.id).cutoff >= before
            && report_for(&reopened, &account.id).cutoff > SAMPLE_CUTOFF
    );
}

#[test]
fn startup_marks_connected_imap_with_missing_or_unreadable_credential_for_reconnect() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let missing = "imap:mail.example.org:missing@example.org";
    let corrupt = "imap:mail.example.org:corrupt@example.org";
    for id in [missing, corrupt] {
        engine
            .add_account(id, id, IMAP_PROVIDER, None)
            .expect("add");
        engine.authorize(id, None).expect("authorize");
    }
    let vault = vault_at(dir.path());
    vault
        .save_imap(
            corrupt,
            &imap_credential_for("mail.example.org", "corrupt@example.org", "pw"),
        )
        .expect("save corrupt");
    let corrupt_file = fs::read_dir(dir.vault_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .next()
        .expect("credential file");
    fs::write(&corrupt_file, b"not a protected credential").unwrap();
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    service.startup().expect("startup");
    let items = service.overview().expect("overview");
    for id in [missing, corrupt] {
        let item = items
            .iter()
            .find(|item| item.account.id == id)
            .expect("account");
        assert_ne!(item.account.state, "connected", "needs reconnection");
        assert_eq!(item.account.state, "disconnected");
    }
    let vault = vault_at(dir.path());
    assert_eq!(vault.load_imap(missing).expect("missing"), None);
    assert_eq!(vault.load_imap(corrupt).expect("corrupt"), None);
    assert!(imap.provider_credentials().is_empty());
    assert_eq!(imap.check_calls(), 0);
}

#[test]
fn a_temporary_imap_read_error_does_not_lose_the_credential() {
    let dir = TempDir::new();
    let engine = Engine::open(dir.db_path()).expect("engine");
    let id = "imap:mail.example.org:owner@example.org";
    engine
        .add_account(id, "owner@example.org", IMAP_PROVIDER, None)
        .expect("add");
    engine.authorize(id, None).expect("authorize");
    vault_at(dir.path())
        .save_imap(
            id,
            &imap_credential_for("mail.example.org", "owner@example.org", "pw"),
        )
        .expect("save");
    let file = fs::read_dir(dir.vault_dir())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let aside = dir.path().join("aside");
    fs::rename(&file, &aside).unwrap();
    fs::create_dir(&file).unwrap();
    let connector = FakeConnector::new();
    let imap = FakeImapConnector::new();
    let browser = FakeBrowser::new();
    let service = service_with_imap(engine, &dir, &connector, &imap, &browser);
    service.startup().expect("startup");
    assert_eq!(service.start(id, "one"), Err(ServiceError::Storage));
    assert_eq!(
        service.overview().expect("overview")[0].account.state,
        "connected"
    );
    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    service.pause(id).expect("pause");
    service.resume(id).expect("resume");
    wait_until("inventory complete", || report_for(&service, id).complete);
}
