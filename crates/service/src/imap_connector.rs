//! Production IMAP connector over mailherd-imap.

use crate::{ImapConnector, ImapCredential, ServiceError};
use mailherd_engine::MailProvider;
use mailherd_imap::{ConnectError, ImapAccount, ImapProvider};

pub struct ImapServerConnector;

pub(crate) fn map_connect_error(error: ConnectError) -> ServiceError {
    match error {
        ConnectError::InvalidInput => ServiceError::Invalid,
        ConnectError::CertificateRejected => ServiceError::Certificate,
        ConnectError::Unreachable => ServiceError::Unreachable,
        ConnectError::LoginRejected => ServiceError::LoginRejected,
        ConnectError::NotReadOnly => ServiceError::NotReadOnly,
        ConnectError::Unsupported => ServiceError::UnsupportedServer,
        ConnectError::Malformed => ServiceError::Malformed,
    }
}

fn account_from(credential: &ImapCredential) -> Result<ImapAccount, ServiceError> {
    ImapAccount::new(
        credential.host.clone(),
        credential.username.clone(),
        credential.password.expose_secret(),
    )
    .map_err(map_connect_error)
}

impl ImapConnector for ImapServerConnector {
    fn check(&self, credential: &ImapCredential) -> Result<(), ServiceError> {
        let account = account_from(credential)?;
        mailherd_imap::check(&account).map_err(map_connect_error)
    }

    fn provider(&self, credential: &ImapCredential) -> Result<Box<dyn MailProvider>, ServiceError> {
        let account = account_from(credential)?;
        Ok(Box::new(ImapProvider::new(account)))
    }
}
