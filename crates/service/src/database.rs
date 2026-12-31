//! Encrypted inventory database opening and reset (T6, S14).

use crate::{
    BrowserOpener, GmailConnector, GoogleConnector, Service, ServiceError, SystemBrowser, Vault,
};
use mailherd_engine::{DatabaseKind, Engine, EngineError, database_kind};
use mailherd_vault::{DatabaseKey, VaultError};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const DATABASE_FILE: &str = "mailherd.sqlite";

fn map_key_vault(error: VaultError) -> ServiceError {
    match error {
        VaultError::Unreadable => ServiceError::DatabaseKeyUnreadable,
        VaultError::Io(_) => ServiceError::DatabaseKeyTemporary,
        VaultError::Unsupported => ServiceError::Unsupported,
        VaultError::Protect | VaultError::Random => ServiceError::Storage,
    }
}

fn new_key(vault: &Vault) -> Result<DatabaseKey, ServiceError> {
    let key = DatabaseKey::generate().map_err(map_key_vault)?;
    vault.save_database_key(&key).map_err(map_key_vault)?;
    Ok(key)
}

fn open_database(data_dir: &Path, vault: &Vault) -> Result<Engine, ServiceError> {
    let path = data_dir.join(DATABASE_FILE);
    let kind = database_kind(&path).map_err(crate::map_engine)?;
    if !vault.database_keys_supported() {
        return match kind {
            DatabaseKind::Encrypted => Err(ServiceError::Unsupported),
            DatabaseKind::Missing | DatabaseKind::Plain => {
                Engine::open(&path).map_err(crate::map_engine)
            }
        };
    }
    let key = match vault.load_database_key() {
        Ok(Some(key)) => key,
        Ok(None) if kind == DatabaseKind::Encrypted => {
            return Err(ServiceError::DatabaseKeyMissing);
        }
        // Nothing is encrypted yet, so a useless key can be replaced.
        Ok(None) => new_key(vault)?,
        Err(VaultError::Unreadable) if kind != DatabaseKind::Encrypted => new_key(vault)?,
        Err(error) => return Err(map_key_vault(error)),
    };
    Engine::open_encrypted(&path, key.as_bytes()).map_err(|error| match error {
        EngineError::WrongKey => ServiceError::DatabaseKeyWrong,
        other => crate::map_engine(other),
    })
}

pub fn open_service(data_dir: impl AsRef<Path>) -> Result<Service, ServiceError> {
    let data_dir = data_dir.as_ref();
    let vault = Vault::new(data_dir.join("credentials"));
    open_service_with(
        data_dir,
        vault,
        Arc::new(GoogleConnector),
        Arc::new(SystemBrowser),
    )
}

pub fn open_service_with(
    data_dir: impl AsRef<Path>,
    vault: Vault,
    connector: Arc<dyn GmailConnector>,
    browser: Arc<dyn BrowserOpener>,
) -> Result<Service, ServiceError> {
    let engine = open_database(data_dir.as_ref(), &vault)?;
    Ok(Service::new(engine, vault, connector, browser))
}

pub fn reset_data(data_dir: impl AsRef<Path>) -> Result<(), ServiceError> {
    let data_dir = data_dir.as_ref();
    let vault = Vault::new(data_dir.join("credentials"));
    reset_data_with_vault(data_dir, &vault)
}

pub fn reset_data_with_vault(data_dir: &Path, vault: &Vault) -> Result<(), ServiceError> {
    let database = data_dir.join(DATABASE_FILE);
    for suffix in [
        "",
        "-wal",
        "-shm",
        "-journal",
        ".lock",
        ".encrypt-tmp",
        ".encrypt-tmp-wal",
        ".encrypt-tmp-shm",
        ".encrypt-tmp-journal",
    ] {
        remove_if_exists(&PathBuf::from(format!("{}{}", database.display(), suffix)))?;
    }
    vault
        .delete_database_key()
        .map_err(|_| ServiceError::Storage)?;
    vault
        .retain(std::iter::empty::<&str>())
        .map_err(|_| ServiceError::Storage)?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<(), ServiceError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ServiceError::Storage),
    }
}
