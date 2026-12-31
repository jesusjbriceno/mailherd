//! Production Outlook connector over mailherd-outlook.

use crate::google::{RotatingTokens, SavingTokens, map_oauth_error};
use crate::{BrowserOpener, OutlookAuthorized, OutlookConnector, Secret, ServiceError};
use mailherd_engine::{MailProvider, ProviderError};
use mailherd_outlook::{Authorization, Client, OutlookProvider, OutlookTokens, TokenSource};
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
        let tokens = authorization
            .wait(timeout, cancel)
            .map_err(map_oauth_error)?;
        Ok(OutlookAuthorized {
            address: tokens.address().map_err(map_oauth_error)?.to_string(),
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
