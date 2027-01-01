//! Protected per-account credential files (T4a, S9, S12, L8) and the database
//! key file (T6, S14).
//!
//! One file per account in a directory, named after the SHA-256 of the account
//! id so addresses never appear in paths. Contents are versioned JSON protected
//! by a pluggable `Protector`; the database key is one 32-byte raw key protected
//! with its own entropy. The default is Windows DPAPI for the current user and
//! nothing else. Other systems answer `Unsupported`, never plain text.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroize;

const FILE_VERSION: u32 = 1;
const IMAP_FILE_VERSION: u32 = 1;
const IMAP_KIND: &str = "imap";
const OUTLOOK_FILE_VERSION: u32 = 1;
const OUTLOOK_KIND: &str = "outlook";
pub const DATABASE_KEY_FILE: &str = "database.key";
const DATABASE_KEY_ENTROPY: &[u8] = b"mailherd.database-key.v1";
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub trait Protector: Send + Sync {
    fn protect(&self, plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError>;
    fn unprotect(&self, protected: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError>;
    fn is_supported(&self) -> bool {
        true
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("secure store not supported on this system")]
    Unsupported,
    #[error("credential file is unreadable or invalid")]
    Unreadable,
    #[error("credential protection failed")]
    Protect,
    #[error("vault io error")]
    Io(#[from] std::io::Error),
    #[error("random generation failed")]
    Random,
}

impl PartialEq for VaultError {
    fn eq(&self, other: &VaultError) -> bool {
        use VaultError as V;
        matches!(
            (self, other),
            (V::Unsupported, V::Unsupported)
                | (V::Unreadable, V::Unreadable)
                | (V::Protect, V::Protect)
                | (V::Io(_), V::Io(_))
                | (V::Random, V::Random)
        )
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    pub fn expose(&self) -> &str {
        self.expose_secret()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<redacted>")
    }
}

impl Zeroize for Secret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl AsRef<str> for Secret {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for Secret {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Secret {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseKey([u8; 32]);

impl fmt::Debug for DatabaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<redacted>")
    }
}

impl Drop for DatabaseKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl DatabaseKey {
    pub fn generate() -> Result<DatabaseKey, VaultError> {
        let mut bytes = [0u8; 32];
        if getrandom::getrandom(&mut bytes).is_err() {
            bytes.zeroize();
            return Err(VaultError::Random);
        }
        Ok(DatabaseKey(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credential {
    pub client_id: String,
    pub client_secret: Secret,
    pub refresh_token: Secret,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("client_id", &"<redacted>")
            .field("client_secret", &self.client_secret)
            .field("refresh_token", &self.refresh_token)
            .finish()
    }
}

/// IMAP account credential (S7, S9). Its Debug never shows host, user or
/// password; the password is zeroized on drop.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ImapCredential {
    pub host: String,
    pub username: String,
    pub password: Secret,
}

impl fmt::Debug for ImapCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapCredential")
            .field("host", &"<redacted>")
            .field("username", &"<redacted>")
            .field("password", &self.password)
            .finish()
    }
}

/// Outlook account credential. The client id is public, but a token only
/// works with the registration that obtained it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutlookCredential {
    pub client_id: String,
    pub refresh_token: Secret,
}

impl fmt::Debug for OutlookCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutlookCredential")
            .field("client_id", &"<redacted>")
            .field("refresh_token", &self.refresh_token)
            .finish()
    }
}

pub struct Vault {
    dir: PathBuf,
    protector: Box<dyn Protector>,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault").finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredCredential {
    version: u32,
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

impl Drop for StoredCredential {
    fn drop(&mut self) {
        self.client_id.zeroize();
        self.client_secret.zeroize();
        self.refresh_token.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
struct StoredImapCredential {
    version: u32,
    kind: String,
    host: String,
    username: String,
    password: String,
}

impl Drop for StoredImapCredential {
    fn drop(&mut self) {
        self.kind.zeroize();
        self.host.zeroize();
        self.username.zeroize();
        self.password.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
struct StoredOutlookCredential {
    version: u32,
    kind: String,
    client_id: String,
    refresh_token: String,
}

impl Drop for StoredOutlookCredential {
    fn drop(&mut self) {
        self.kind.zeroize();
        self.client_id.zeroize();
        self.refresh_token.zeroize();
    }
}

impl Vault {
    pub fn new(dir: impl Into<PathBuf>) -> Vault {
        let dir = dir.into();
        Vault::with_protector(dir, default_protector())
    }

    pub fn with_protector(dir: impl Into<PathBuf>, protector: Box<dyn Protector>) -> Vault {
        Vault {
            dir: dir.into(),
            protector,
        }
    }

    pub fn save(&self, account_id: &str, credential: &Credential) -> Result<(), VaultError> {
        let stored = StoredCredential {
            version: FILE_VERSION,
            client_id: credential.client_id.clone(),
            client_secret: credential.client_secret.expose_secret().to_string(),
            refresh_token: credential.refresh_token.expose_secret().to_string(),
        };
        self.seal(account_id, &stored)
    }

    pub fn save_imap(
        &self,
        account_id: &str,
        credential: &ImapCredential,
    ) -> Result<(), VaultError> {
        let stored = StoredImapCredential {
            version: IMAP_FILE_VERSION,
            kind: IMAP_KIND.to_string(),
            host: credential.host.clone(),
            username: credential.username.clone(),
            password: credential.password.expose_secret().to_string(),
        };
        self.seal(account_id, &stored)
    }

    pub fn save_outlook(
        &self,
        account_id: &str,
        credential: &OutlookCredential,
    ) -> Result<(), VaultError> {
        // It could not be read back, and it would replace one that works.
        if credential.client_id.is_empty() || credential.refresh_token.expose_secret().is_empty() {
            return Err(VaultError::Protect);
        }
        let stored = StoredOutlookCredential {
            version: OUTLOOK_FILE_VERSION,
            kind: OUTLOOK_KIND.to_string(),
            client_id: credential.client_id.clone(),
            refresh_token: credential.refresh_token.expose_secret().to_string(),
        };
        self.seal(account_id, &stored)
    }

    fn seal(&self, account_id: &str, stored: &impl Serialize) -> Result<(), VaultError> {
        let mut plaintext = serde_json::to_vec(stored).map_err(|_| VaultError::Protect)?;
        let protected = self.protector.protect(&plaintext, account_id.as_bytes());
        plaintext.zeroize();
        self.write_atomic(&self.path_for(account_id), &protected?)
    }

    fn write_atomic(&self, final_path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
        fs::create_dir_all(&self.dir)?;
        let (mut file, temp_path) = create_temp_file(&self.dir, final_path)?;
        let result = (|| -> Result<(), VaultError> {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, final_path)?;
            #[cfg(unix)]
            if let Ok(dir) = File::open(&self.dir) {
                let _ = dir.sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    pub fn load(&self, account_id: &str) -> Result<Option<Credential>, VaultError> {
        self.unseal(account_id, parse_credential)
    }

    pub fn load_imap(&self, account_id: &str) -> Result<Option<ImapCredential>, VaultError> {
        self.unseal(account_id, parse_imap_credential)
    }

    pub fn load_outlook(&self, account_id: &str) -> Result<Option<OutlookCredential>, VaultError> {
        self.unseal(account_id, parse_outlook_credential)
    }

    fn unseal<T>(
        &self,
        account_id: &str,
        parse: fn(&[u8]) -> Result<T, VaultError>,
    ) -> Result<Option<T>, VaultError> {
        let protected = match fs::read(self.path_for(account_id)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut plaintext = self
            .protector
            .unprotect(&protected, account_id.as_bytes())?;
        let parsed = parse(&plaintext);
        plaintext.zeroize();
        parsed.map(Some)
    }

    pub fn delete(&self, account_id: &str) -> Result<(), VaultError> {
        match fs::remove_file(self.path_for(account_id)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn retain<I, S>(&self, ids: I) -> Result<(), VaultError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let keep: HashSet<String> = ids
            .into_iter()
            .map(|id| file_name_for(id.as_ref()))
            .collect();
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            // Temporary files only survive a process killed while saving.
            let orphan = is_vault_file_name(name) && !keep.contains(name);
            if !orphan && !name.starts_with(".tmp-") {
                continue;
            }
            match fs::remove_file(entry.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub fn credentials_supported(&self) -> bool {
        self.protector.is_supported()
    }

    pub fn database_keys_supported(&self) -> bool {
        self.protector.is_supported()
    }

    pub fn save_database_key(&self, key: &DatabaseKey) -> Result<(), VaultError> {
        let protected = self
            .protector
            .protect(key.as_bytes(), DATABASE_KEY_ENTROPY)?;
        self.write_atomic(&self.key_path(), &protected)
    }

    pub fn load_database_key(&self) -> Result<Option<DatabaseKey>, VaultError> {
        let protected = match fs::read(self.key_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut plaintext = self.protector.unprotect(&protected, DATABASE_KEY_ENTROPY)?;
        if plaintext.len() != 32 {
            plaintext.zeroize();
            return Err(VaultError::Unreadable);
        }
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&plaintext);
        plaintext.zeroize();
        Ok(Some(DatabaseKey(bytes)))
    }

    pub fn delete_database_key(&self) -> Result<(), VaultError> {
        match fs::remove_file(self.key_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn key_path(&self) -> PathBuf {
        self.dir.join(DATABASE_KEY_FILE)
    }

    fn path_for(&self, account_id: &str) -> PathBuf {
        self.dir.join(file_name_for(account_id))
    }
}

fn parse_credential(plaintext: &[u8]) -> Result<Credential, VaultError> {
    let mut stored: StoredCredential =
        serde_json::from_slice(plaintext).map_err(|_| VaultError::Unreadable)?;
    if stored.version != FILE_VERSION
        || stored.client_id.is_empty()
        || stored.client_secret.is_empty()
        || stored.refresh_token.is_empty()
    {
        return Err(VaultError::Unreadable);
    }
    Ok(Credential {
        client_id: std::mem::take(&mut stored.client_id),
        client_secret: Secret::new(std::mem::take(&mut stored.client_secret)),
        refresh_token: Secret::new(std::mem::take(&mut stored.refresh_token)),
    })
}

fn parse_imap_credential(plaintext: &[u8]) -> Result<ImapCredential, VaultError> {
    let mut stored: StoredImapCredential =
        serde_json::from_slice(plaintext).map_err(|_| VaultError::Unreadable)?;
    if stored.version != IMAP_FILE_VERSION
        || stored.kind != IMAP_KIND
        || stored.host.is_empty()
        || stored.username.is_empty()
        || stored.password.is_empty()
    {
        return Err(VaultError::Unreadable);
    }
    Ok(ImapCredential {
        host: std::mem::take(&mut stored.host),
        username: std::mem::take(&mut stored.username),
        password: Secret::new(std::mem::take(&mut stored.password)),
    })
}

fn parse_outlook_credential(plaintext: &[u8]) -> Result<OutlookCredential, VaultError> {
    let mut stored: StoredOutlookCredential =
        serde_json::from_slice(plaintext).map_err(|_| VaultError::Unreadable)?;
    if stored.version != OUTLOOK_FILE_VERSION
        || stored.kind != OUTLOOK_KIND
        || stored.client_id.is_empty()
        || stored.refresh_token.is_empty()
    {
        return Err(VaultError::Unreadable);
    }
    Ok(OutlookCredential {
        client_id: std::mem::take(&mut stored.client_id),
        refresh_token: Secret::new(std::mem::take(&mut stored.refresh_token)),
    })
}

fn file_name_for(account_id: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(account_id.as_bytes());
    let mut name = String::with_capacity(64);
    for byte in digest {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 0x0f) as usize] as char);
    }
    name
}

fn is_vault_file_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn create_temp_file(dir: &Path, final_path: &Path) -> Result<(File, PathBuf), VaultError> {
    let base = final_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("credential");
    for _ in 0..32 {
        let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp_path = dir.join(format!(".tmp-{base}-{}-{seq}", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temp_path) {
            Ok(file) => return Ok((file, temp_path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(VaultError::Protect)
}

fn default_protector() -> Box<dyn Protector> {
    #[cfg(windows)]
    {
        Box::new(windows::WindowsProtector)
    }
    #[cfg(not(windows))]
    {
        Box::new(UnsupportedProtector)
    }
}

#[cfg(not(windows))]
struct UnsupportedProtector;

#[cfg(not(windows))]
impl Protector for UnsupportedProtector {
    fn protect(&self, _plaintext: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        Err(VaultError::Unsupported)
    }

    fn unprotect(&self, _protected: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        Err(VaultError::Unsupported)
    }

    fn is_supported(&self) -> bool {
        false
    }
}

#[cfg(windows)]
mod windows;

#[cfg(test)]
mod tests;
