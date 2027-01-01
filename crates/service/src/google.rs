//! Production Google connector over mailherd-gmail.

use crate::{Authorized, BrowserOpener, Credential, GmailConnector, Secret, ServiceError};
use mailherd_engine::{MailProvider, ProviderError};
use mailherd_gmail::{
    Authorization, ClientConfig, GmailProvider, OAuthError, OAuthTokens, TokenSource, oauth,
};
use std::process::{Command, Stdio};
use std::time::Duration;

pub struct GoogleConnector;

pub struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&self, url: &str) -> Result<(), ServiceError> {
        let spawned = if cfg!(target_os = "windows") {
            Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", url])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        } else if cfg!(target_os = "macos") {
            Command::new("open")
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        } else {
            Command::new("xdg-open")
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        spawned.map(drop).map_err(|_| ServiceError::Browser)
    }
}

fn client_from_credential(credential: &Credential) -> ClientConfig {
    ClientConfig::from_parts(
        credential.client_id.clone(),
        credential.client_secret.expose_secret(),
    )
}

fn gmail_secret(secret: &Secret) -> mailherd_gmail::Secret {
    mailherd_gmail::Secret::new(secret.expose_secret())
}

impl GmailConnector for GoogleConnector {
    fn authorize(
        &self,
        client_file: &[u8],
        browser: &dyn BrowserOpener,
        cancel: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<Authorized, ServiceError> {
        let client = ClientConfig::from_json(client_file).map_err(map_oauth_error)?;
        let (authorization, url) = Authorization::start(client.clone()).map_err(map_oauth_error)?;
        browser.open(&url)?;
        let tokens = authorization
            .wait(timeout, cancel)
            .map_err(map_oauth_error)?;
        Ok(Authorized {
            unexpected_scope: tokens.has_unexpected_scope(),
            credential: Credential {
                client_id: client.client_id().to_string(),
                client_secret: Secret::new(client.client_secret().expose_secret()),
                refresh_token: Secret::new(tokens.refresh_token().expose_secret()),
            },
        })
    }

    fn profile_email(&self, credential: &Credential) -> Result<String, ServiceError> {
        let client = client_from_credential(credential);
        let tokens = OAuthTokens::new(client, gmail_secret(&credential.refresh_token));
        let mut provider = GmailProvider::new(tokens);
        provider.profile_email().map_err(ServiceError::from)
    }

    fn provider(
        &self,
        credential: &Credential,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        let client = client_from_credential(credential);
        let tokens = OAuthTokens::new(client, gmail_secret(&credential.refresh_token));
        let saving = SavingTokens::new(tokens, &credential.refresh_token, on_rotate);
        Ok(Box::new(GmailProvider::new(saving)))
    }

    fn revoke(&self, credential: &Credential) -> Result<(), ServiceError> {
        let client = client_from_credential(credential);
        oauth::revoke(&client, credential.refresh_token.expose_secret()).map_err(map_oauth_error)
    }
}

/// Tokens whose refresh token the server may replace at any time.
pub(crate) trait RotatingTokens {
    fn current(&self) -> &str;
}

impl RotatingTokens for OAuthTokens {
    fn current(&self) -> &str {
        self.refresh_token().expose_secret()
    }
}

/// Saves a replaced refresh token before its access token is used.
pub(crate) struct SavingTokens<T> {
    inner: T,
    last: Secret,
    on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
}

impl<T: RotatingTokens> SavingTokens<T> {
    pub(crate) fn new(
        inner: T,
        refresh_token: &Secret,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> SavingTokens<T> {
        SavingTokens {
            inner,
            last: refresh_token.clone(),
            on_rotate,
        }
    }

    fn check_rotation(&mut self) -> Result<(), ProviderError> {
        let current = self.inner.current();
        if current != self.last.expose_secret() {
            let rotated = Secret::new(current);
            if (self.on_rotate)(&rotated) {
                self.last = rotated;
            } else {
                return Err(ProviderError::Interrupted);
            }
        }
        Ok(())
    }

    pub(crate) fn read(
        &mut self,
        read: impl FnOnce(&mut T) -> Result<String, ProviderError>,
    ) -> Result<String, ProviderError> {
        let token = read(&mut self.inner);
        let saved = self.check_rotation();
        match token {
            Ok(token) => {
                saved?;
                Ok(token)
            }
            Err(error) => Err(error),
        }
    }
}

impl TokenSource for SavingTokens<OAuthTokens> {
    fn access_token(&mut self) -> Result<String, ProviderError> {
        self.read(|tokens| tokens.access_token())
    }

    fn refresh(&mut self) -> Result<String, ProviderError> {
        self.read(|tokens| tokens.refresh())
    }
}

pub(crate) fn map_oauth_error(error: OAuthError) -> ServiceError {
    match error {
        OAuthError::WebClient => ServiceError::WebClient,
        OAuthError::InvalidFile => ServiceError::InvalidClientFile,
        OAuthError::Denied => ServiceError::AuthorizationDenied,
        OAuthError::TimedOut => ServiceError::TimedOut,
        OAuthError::Cancelled => ServiceError::Cancelled,
        OAuthError::ScopeMismatch { revoked } => ServiceError::ScopeMismatch { revoked },
        OAuthError::Revoked => ServiceError::Revoked,
        OAuthError::InvalidClient => ServiceError::InvalidClient,
        OAuthError::Interrupted => ServiceError::Interrupted,
        OAuthError::Malformed => ServiceError::Malformed,
        OAuthError::Listener => ServiceError::Listener,
        OAuthError::Random => ServiceError::Random,
    }
}
