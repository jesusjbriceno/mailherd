//! Protected per-account credential files (T4a, S9, S12, L8).
//!
//! One file per account in a directory, named after the SHA-256 of the account
//! id so addresses never appear in paths. Contents are versioned JSON protected
//! by a pluggable `Protector`; the default is Windows DPAPI for the current
//! user and nothing else. Other systems answer `Unsupported`, never plain text.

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
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub trait Protector: Send + Sync {
    fn protect(&self, plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError>;
    fn unprotect(&self, protected: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError>;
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
        let mut plaintext = serde_json::to_vec(&stored).map_err(|_| VaultError::Protect)?;
        let protected = self.protector.protect(&plaintext, account_id.as_bytes());
        plaintext.zeroize();
        drop(stored);
        let protected = protected?;

        fs::create_dir_all(&self.dir)?;
        let final_path = self.path_for(account_id);
        let (mut file, temp_path) = create_temp_file(&self.dir, &final_path)?;
        let result = (|| -> Result<(), VaultError> {
            file.write_all(&protected)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, &final_path)?;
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
        let path = self.path_for(account_id);
        let protected = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut plaintext = self
            .protector
            .unprotect(&protected, account_id.as_bytes())?;
        let parsed = parse_credential(&plaintext);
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
}

#[cfg(windows)]
mod windows;

#[cfg(test)]
mod tests;
