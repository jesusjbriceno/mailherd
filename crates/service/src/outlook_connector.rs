//! Production Outlook connector over mailherd-outlook.

use crate::google::{RotatingTokens, SavingTokens, map_oauth_error};
use crate::{BrowserOpener, OutlookAuthorized, OutlookConnector, Secret, ServiceError};
use mailherd_engine::{MailProvider, ProviderError};
use mailherd_outlook::{
    Authorization, Client, OAuthError, OutlookProvider, OutlookTokens, TokenSource,
};
use mailherd_vault::OutlookCredential;
use std::time::Duration;

/// Application (client) id of the MailHerd registration at Microsoft. It is
/// public by design. While it is empty Outlook cannot be connected.
pub const OUTLOOK_CLIENT_ID: &str = "";

pub struct MicrosoftConnector {
    client_id: String,
}

impl MicrosoftConnector {
    pub fn new(client_id: impl Into<String>) -> MicrosoftConnector {
        MicrosoftConnector {
            client_id: client_id.into(),
        }
    }
}

impl OutlookConnector for MicrosoftConnector {
    fn available(&self) -> bool {
        !self.client_id.is_empty()
    }

    fn authorize(
        &self,
        browser: &dyn BrowserOpener,
        cancel: &(dyn Fn() -> bool + Sync),
        timeout: Duration,
    ) -> Result<OutlookAuthorized, ServiceError> {
        if !self.available() {
            return Err(ServiceError::OutlookUnavailable);
        }
        let client = Client::new(self.client_id.clone());
        let (authorization, url) = Authorization::start(client).map_err(map_oauth_error)?;
        browser.open(&url)?;
        let tokens = authorization.wait(timeout, cancel).map_err(after_consent)?;
        Ok(OutlookAuthorized {
            address: tokens.address().map_err(after_consent)?.to_string(),
            unexpected_scope: tokens.has_unexpected_scope(),
            credential: OutlookCredential {
                client_id: self.client_id.clone(),
                refresh_token: Secret::new(tokens.refresh_token().expose_secret()),
            },
        })
    }

    fn provider(
        &self,
        credential: &OutlookCredential,
        on_rotate: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        let tokens = OutlookTokens::new(
            Client::new(credential.client_id.clone()),
            mailherd_outlook::Secret::new(credential.refresh_token.expose_secret()),
        );
        Ok(Box::new(OutlookProvider::new(SavingTokens::new(
            tokens,
            &credential.refresh_token,
            on_rotate,
        ))))
    }
}

/// The listener never reports these two: they come from the exchange, when
/// the user has already accepted and the permission may stay at Microsoft.
fn after_consent(error: OAuthError) -> ServiceError {
    match error {
        OAuthError::Interrupted | OAuthError::Malformed => {
            ServiceError::GrantKept(Box::new(map_oauth_error(error)))
        }
        other => map_oauth_error(other),
    }
}

impl RotatingTokens for OutlookTokens {
    fn current(&self) -> &str {
        self.refresh_token().expose_secret()
    }
}

impl TokenSource for SavingTokens<OutlookTokens> {
    fn access_token(&mut self) -> Result<String, ProviderError> {
        self.read(|tokens| tokens.access_token())
    }

    fn refresh(&mut self) -> Result<String, ProviderError> {
        self.read(|tokens| tokens.refresh())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_after_consent_tells_that_the_permission_may_stay() {
        for error in [OAuthError::Interrupted, OAuthError::Malformed] {
            assert_eq!(after_consent(error).code(), "grant-kept");
        }
        for (error, code) in [
            (OAuthError::Denied, "authorization-denied"),
            (OAuthError::TimedOut, "timed-out"),
            (OAuthError::Cancelled, "cancelled"),
            (
                OAuthError::ScopeMismatch { revoked: false },
                "scope-mismatch-kept",
            ),
            (OAuthError::InvalidClient, "invalid-client"),
        ] {
            assert_eq!(after_consent(error).code(), code);
        }
    }

    #[test]
    fn the_saver_watches_the_refresh_token() {
        let tokens = |refresh: &str| {
            OutlookTokens::new(
                Client::new("app-id"),
                mailherd_outlook::Secret::new(refresh),
            )
        };
        assert_eq!(tokens("refresh-1").current(), "refresh-1");
        // Microsoft already replaced the token that this worker started with.
        let (tx, rx) = std::sync::mpsc::channel();
        let mut saving = SavingTokens::new(
            tokens("refresh-2"),
            &Secret::new("refresh-1"),
            Box::new(move |token| tx.send(token.clone()).is_ok()),
        );
        let access = saving.read(|_| Ok("access".to_string()));
        assert_eq!(access.as_deref(), Ok("access"));
        assert_eq!(rx.try_recv().expect("saved"), "refresh-2");
    }
}
