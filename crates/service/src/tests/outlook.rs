//! Outlook accounts in the service (S4, S12, S13).

use super::*;

const ADDRESS: &str = "owner@example.com";
const ID: &str = "outlook:owner@example.com";

struct FakeOutlook {
    address: Mutex<String>,
    refresh: Mutex<String>,
    mode: Mutex<AuthMode>,
    plan: Mutex<Arc<Plan>>,
    providers: Mutex<Vec<OutlookCredential>>,
}

impl FakeOutlook {
    fn new() -> Arc<FakeOutlook> {
        Arc::new(FakeOutlook {
            address: Mutex::new(ADDRESS.to_string()),
            refresh: Mutex::new("refresh-1".to_string()),
            mode: Mutex::new(AuthMode::Immediate),
            plan: Mutex::new(Arc::new(Plan::new(vec![vec!["m1", "m2"]]))),
            providers: Mutex::new(Vec::new()),
        })
    }

    fn next(&self, address: &str, refresh: &str, mode: AuthMode) {
        *self.address.lock().unwrap() = address.to_string();
        *self.refresh.lock().unwrap() = refresh.to_string();
        *self.mode.lock().unwrap() = mode;
    }

    /// Refresh tokens of every provider built, in order.
    fn used(&self) -> Vec<String> {
        self.providers
            .lock()
            .unwrap()
            .iter()
            .map(|credential| credential.refresh_token.expose_secret().to_string())
            .collect()
    }
}

impl OutlookConnector for FakeOutlook {
    fn available(&self) -> bool {
        true
    }

    fn authorize(
        &self,
        browser: &dyn BrowserOpener,
        cancel: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<OutlookAuthorized, ServiceError> {
        browser.open("https://login.example/")?;
        let mode = *self.mode.lock().unwrap();
        if matches!(mode, AuthMode::WaitCancel | AuthMode::LateCredential) {
            let deadline = Instant::now() + timeout;
            while !cancel() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
        }
        if mode == AuthMode::WaitCancel {
            return Err(ServiceError::Cancelled);
        }
        Ok(OutlookAuthorized {
            credential: OutlookCredential {
                client_id: "app-id".to_string(),
                refresh_token: Secret::new(self.refresh.lock().unwrap().clone()),
            },
            address: self.address.lock().unwrap().clone(),
            unexpected_scope: mode == AuthMode::WrongScope,
        })
    }

    fn provider(
        &self,
        credential: &OutlookCredential,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        self.providers.lock().unwrap().push(credential.clone());
        Ok(Box::new(FakeProvider {
            plan: self.plan.lock().unwrap().clone(),
            on_rotate,
        }))
    }
}

struct Setup {
    dir: TempDir,
    google: Arc<FakeConnector>,
    outlook: Arc<FakeOutlook>,
    browser: Arc<FakeBrowser>,
}

impl Setup {
    fn new() -> Setup {
        Setup {
            dir: TempDir::new(),
            google: FakeConnector::new(),
            outlook: FakeOutlook::new(),
            browser: FakeBrowser::new(),
        }
    }

    fn service(&self) -> Service {
        Service::new_with_connectors(
            Engine::open(self.dir.db_path()).expect("engine"),
            vault_at(self.dir.path()),
            self.google.clone(),
            FakeImapConnector::new(),
            self.outlook.clone(),
            self.browser.clone(),
        )
    }

    fn saved(&self) -> Option<OutlookCredential> {
        vault_at(self.dir.path()).load_outlook(ID).expect("load")
    }

    fn saved_refresh(&self) -> Option<String> {
        self.saved()
            .map(|saved| saved.refresh_token.expose_secret().to_string())
    }
}

fn state_of(service: &Service, id: &str) -> Option<String> {
    let items = service.overview().expect("overview");
    items
        .into_iter()
        .find(|item| item.account.id == id)
        .map(|item| item.account.state)
}

fn add_and_finish(service: &Service) {
    service.add_outlook(None).expect("add");
    wait_until("run completes", || report_for(service, ID).complete);
}

/// Runs a connection in another thread and cancels it while it waits.
fn cancel_while_connecting(service: &Service, reconnect: Option<&str>) -> ServiceError {
    thread::scope(|scope| {
        let running = scope.spawn(|| service.add_outlook(reconnect));
        wait_until("authorizing", || {
            service.authorizing_provider() == Some(OUTLOOK_PROVIDER)
        });
        assert_eq!(
            service.add_gmail(b"other@example.com", None),
            Err(ServiceError::AuthorizationInProgress),
            "one connection at a time for every provider"
        );
        service.cancel_authorization().expect("cancel");
        running.join().expect("thread").expect_err("cancelled")
    })
}

#[test]
fn without_a_registration_nothing_is_opened_or_saved() {
    let dir = TempDir::new();
    let browser = FakeBrowser::new();
    let service = Service::new(
        Engine::open(dir.db_path()).expect("engine"),
        vault_at(dir.path()),
        FakeConnector::new(),
        browser.clone(),
    );
    assert_eq!(service.outlook_available(), !OUTLOOK_CLIENT_ID.is_empty());
    let service = Service::new_with_connectors(
        Engine::open(dir.path().join("other.db")).expect("engine"),
        vault_at(dir.path()),
        FakeConnector::new(),
        FakeImapConnector::new(),
        Arc::new(MicrosoftConnector::new("")),
        browser.clone(),
    );
    assert!(!service.outlook_available());
    let error = service.add_outlook(None).expect_err("unavailable");
    assert_eq!(error.code(), "outlook-unavailable");
    assert!(browser.urls().is_empty(), "no browser");
    assert!(!service.authorizing());
    assert!(service.overview().expect("overview").is_empty());
}

#[test]
fn adding_saves_the_credential_and_reads_the_account() {
    let setup = Setup::new();
    let service = setup.service();
    let account = service.add_outlook(None).expect("add");
    assert_eq!(account.id, ID);
    assert_eq!(account.provider, OUTLOOK_PROVIDER);
    assert_eq!(account.state, "connected");
    wait_until("run completes", || report_for(&service, ID).complete);
    assert_eq!(report_for(&service, ID).processed, 2);
    let saved = setup.saved().expect("saved");
    assert_eq!(saved.client_id, "app-id");
    assert_eq!(saved.refresh_token, "refresh-1");
    assert!(!service.authorizing());
    service.start(ID, "again").expect("a new run");
    wait_until("second run", || {
        report_for(&service, ID).complete && setup.outlook.used().len() == 1
    });

    assert_eq!(
        service.add_outlook(None).unwrap_err().code(),
        "account-exists",
        "its own permission is in use, so nothing is left over"
    );
    assert_eq!(setup.saved_refresh().as_deref(), Some("refresh-1"));
}

#[test]
fn a_replaced_refresh_token_is_saved_and_used_after_a_restart() {
    let setup = Setup::new();
    let plan = Arc::new(Plan::new(vec![vec!["m1"]]).with_rotation("refresh-2", None));
    *setup.outlook.plan.lock().unwrap() = plan.clone();
    let service = setup.service();
    add_and_finish(&service);
    assert!(plan.rotate_result.load(Ordering::SeqCst));
    let saved = setup.saved().expect("saved");
    assert_eq!(saved.refresh_token, "refresh-2");
    assert_eq!(saved.client_id, "app-id");
    drop(service);

    let service = setup.service();
    service.startup().expect("startup");
    assert_eq!(setup.outlook.used(), ["refresh-1", "refresh-2"]);
    assert_eq!(state_of(&service, ID).as_deref(), Some("connected"));
}

#[test]
fn a_late_replacement_never_brings_back_a_deleted_credential() {
    let setup = Setup::new();
    let (tx, rx) = mpsc::channel();
    let gate = Gate::new(tx);
    let plan = Arc::new(
        Plan::new(vec![vec!["m1"]])
            .with_list_gate(gate.clone())
            .with_rotation("refresh-2", None),
    );
    *setup.outlook.plan.lock().unwrap() = plan.clone();
    let service = setup.service();
    service.add_outlook(None).expect("add");
    rx.recv_timeout(Duration::from_secs(1)).expect("reading");
    // The worker is inside a page: its own check runs before each read, so the
    // saver is called directly as a renewal already on its way would do.
    let saver = service.inner.rotation_saver(
        ID,
        &setup.saved().expect("saved"),
        Vault::load_outlook,
        Vault::save_outlook,
        |last, refresh_token| OutlookCredential {
            refresh_token: refresh_token.clone(),
            ..last.clone()
        },
    );
    service.disconnect(ID).expect("disconnect");
    assert!(!saver(&Secret::new("refresh-2")));
    gate.release();
    assert_eq!(setup.saved(), None);
}

#[test]
fn reconnecting_needs_the_same_account() {
    let setup = Setup::new();
    let service = setup.service();
    assert_eq!(
        service.add_outlook(Some(ID)).unwrap_err().code(),
        "unknown-account"
    );
    assert!(setup.browser.urls().is_empty(), "checked before asking");
    add_and_finish(&service);

    setup
        .outlook
        .next("other@example.com", "refresh-other", AuthMode::Immediate);
    assert_eq!(
        service.add_outlook(Some(ID)).unwrap_err().code(),
        "address-mismatch-kept"
    );
    assert_eq!(setup.saved_refresh().as_deref(), Some("refresh-1"));
    assert_eq!(state_of(&service, "outlook:other@example.com"), None);

    setup
        .outlook
        .next(ADDRESS, "refresh-new", AuthMode::Immediate);
    service.add_outlook(Some(ID)).expect("reconnect");
    assert_eq!(setup.saved_refresh().as_deref(), Some("refresh-new"));
    wait_until("new credential used", || {
        setup.outlook.used().last().map(String::as_str) == Some("refresh-new")
    });
    assert_eq!(service.overview().expect("overview").len(), 1);
}

#[test]
fn cancelling_tells_when_the_permission_stays_at_microsoft() {
    let setup = Setup::new();
    let service = setup.service();
    setup
        .outlook
        .next(ADDRESS, "refresh-1", AuthMode::WaitCancel);
    assert_eq!(cancel_while_connecting(&service, None).code(), "cancelled");
    setup
        .outlook
        .next(ADDRESS, "refresh-1", AuthMode::LateCredential);
    assert_eq!(cancel_while_connecting(&service, None).code(), "grant-kept");
    assert_eq!(setup.saved(), None);
    assert!(service.overview().expect("overview").is_empty());

    setup
        .outlook
        .next(ADDRESS, "refresh-1", AuthMode::Immediate);
    add_and_finish(&service);
    setup
        .outlook
        .next(ADDRESS, "refresh-2", AuthMode::LateCredential);
    assert_eq!(
        cancel_while_connecting(&service, Some(ID)).code(),
        "cancelled",
        "the connected account uses that permission"
    );
    assert_eq!(setup.saved_refresh().as_deref(), Some("refresh-1"));
    assert_eq!(state_of(&service, ID).as_deref(), Some("connected"));
}

#[test]
fn a_late_or_different_permission_adds_nothing() {
    let setup = Setup::new();
    let service = setup.service();
    setup
        .outlook
        .next(ADDRESS, "refresh-1", AuthMode::WrongScope);
    assert_eq!(
        service.add_outlook(None).unwrap_err().code(),
        "scope-mismatch-kept"
    );
    service.set_authorization_timeout_for_tests(Duration::from_millis(20));
    setup
        .outlook
        .next(ADDRESS, "refresh-1", AuthMode::LateCredential);
    assert_eq!(
        service.add_outlook(None).unwrap_err(),
        ServiceError::GrantKept(Box::new(ServiceError::TimedOut))
    );
    assert_eq!(setup.saved(), None);
    assert!(service.overview().expect("overview").is_empty());
}

#[test]
fn disconnecting_and_deleting_never_claim_a_revocation() {
    let setup = Setup::new();
    let service = setup.service();
    // Same address at Google: another account that must not notice anything.
    service
        .add_gmail(ADDRESS.as_bytes(), None)
        .expect("gmail with the same address");
    add_and_finish(&service);

    let result = service.disconnect(ID).expect("disconnect");
    assert_eq!(result.account.state, "disconnected");
    assert_eq!(result.provider, OUTLOOK_PROVIDER);
    assert!(!result.revoked);
    assert_eq!(result.cause, None);
    assert_eq!(setup.saved(), None);
    assert_eq!(report_for(&service, ID).processed, 2, "the data stays");
    assert_eq!(service.delete_local_data(ID), Ok(None));
    assert_eq!(state_of(&service, ID), None);

    add_and_finish(&service);
    assert_eq!(service.delete_local_data(ID), Ok(Some(false)));
    assert_eq!(state_of(&service, ID), None);
    assert_eq!(setup.saved(), None);

    let gmail = "gmail:owner@example.com";
    assert_eq!(state_of(&service, gmail).as_deref(), Some("connected"));
    assert!(vault_at(setup.dir.path()).load(gmail).unwrap().is_some());
    assert!(setup.google.revoke_calls().is_empty());
}

#[test]
fn start_up_asks_to_reconnect_when_the_credential_is_missing() {
    let setup = Setup::new();
    let service = setup.service();
    add_and_finish(&service);
    drop(service);
    vault_at(setup.dir.path()).delete(ID).expect("delete");
    let service = setup.service();
    service.startup().expect("startup");
    assert_eq!(state_of(&service, ID).as_deref(), Some("disconnected"));
    assert_eq!(report_for(&service, ID).processed, 2);
    assert_eq!(setup.outlook.used().len(), 1);
}
