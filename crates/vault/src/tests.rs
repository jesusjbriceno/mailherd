use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("mailherd-vault-test-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).expect("temp dir");
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FakeProtector {
    captured: Option<Arc<Mutex<Vec<u8>>>>,
}

impl FakeProtector {
    fn new() -> Self {
        FakeProtector { captured: None }
    }

    fn capturing() -> (Self, Arc<Mutex<Vec<u8>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        (
            FakeProtector {
                captured: Some(captured.clone()),
            },
            captured,
        )
    }
}

impl Protector for FakeProtector {
    fn protect(&self, plaintext: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        if let Some(captured) = &self.captured {
            *captured.lock().unwrap() = plaintext.to_vec();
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

fn credential(label: &str) -> Credential {
    Credential {
        client_id: format!("client-{label}"),
        client_secret: Secret::new(format!("secret-{label}")),
        refresh_token: Secret::new(format!("refresh-{label}")),
    }
}

fn sha_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn file_name_is_sha256_of_account_id_and_never_the_address() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:Owner@Example.com";
    vault.save(account, &credential("one")).expect("save");
    let entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![sha_hex(account)]);
    assert!(!entries[0].contains("Owner"));
    assert!(!entries[0].contains("example"));
    let bytes = fs::read(dir.path().join(&entries[0])).unwrap();
    let rendered = String::from_utf8_lossy(&bytes);
    for needle in [
        "Owner",
        "example",
        "client-one",
        "secret-one",
        "refresh-one",
    ] {
        assert!(!rendered.contains(needle), "file leaked {needle}");
    }
}

#[test]
fn save_writes_versioned_json_through_the_protector() {
    let dir = TempDir::new();
    let (protector, captured) = FakeProtector::capturing();
    let vault = Vault::with_protector(dir.path(), Box::new(protector));
    let account = "gmail:owner@example.com";
    let expected = credential("one");
    vault.save(account, &expected).expect("save");
    let plaintext = String::from_utf8(captured.lock().unwrap().clone()).unwrap();
    let value: serde_json::Value = serde_json::from_str(&plaintext).expect("json");
    assert_eq!(value["version"], 1);
    assert_eq!(value["client_id"], "client-one");
    assert_eq!(value["client_secret"], "secret-one");
    assert_eq!(value["refresh_token"], "refresh-one");
    let on_disk = fs::read(dir.path().join(sha_hex(account))).unwrap();
    assert!(!on_disk.starts_with(b"{"), "file is protected");
    assert_eq!(vault.load(account).expect("load"), Some(expected));
}

#[test]
fn save_replaces_atomically_and_leaves_no_temporary_files() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:owner@example.com";
    vault.save(account, &credential("old")).expect("first");
    vault.save(account, &credential("new")).expect("replace");
    assert_eq!(vault.load(account).expect("load"), Some(credential("new")));
    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![sha_hex(account)]);
    assert!(entries.iter().all(|name| !name.contains("tmp")));
}

#[test]
fn failed_save_keeps_previous_credential_and_leaves_no_temp_file() {
    struct Failing;
    impl Protector for Failing {
        fn protect(&self, _: &[u8], _: &[u8]) -> Result<Vec<u8>, VaultError> {
            Err(VaultError::Protect)
        }
        fn unprotect(&self, _: &[u8], _: &[u8]) -> Result<Vec<u8>, VaultError> {
            Err(VaultError::Unreadable)
        }
    }
    let dir = TempDir::new();
    let good = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:owner@example.com";
    good.save(account, &credential("old")).expect("first");
    let failing = Vault::with_protector(dir.path(), Box::new(Failing));
    assert_eq!(
        failing.save(account, &credential("new")),
        Err(VaultError::Protect)
    );
    assert_eq!(good.load(account).expect("load"), Some(credential("old")));
    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![sha_hex(account)]);
}

#[test]
fn load_missing_is_none_and_delete_is_idempotent() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:owner@example.com";
    assert_eq!(vault.load(account).expect("missing"), None);
    vault.delete(account).expect("delete missing");
    vault.save(account, &credential("one")).expect("save");
    vault.delete(account).expect("delete");
    vault.delete(account).expect("delete again");
    assert_eq!(vault.load(account).expect("after delete"), None);
}

#[test]
fn retain_removes_only_orphan_credentials() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    vault
        .save("gmail:keep@example.com", &credential("keep"))
        .expect("save keep");
    vault
        .save("gmail:orphan@example.com", &credential("orphan"))
        .expect("save orphan");
    vault
        .save("gmail:drop@example.com", &credential("drop"))
        .expect("save drop");
    fs::write(dir.path().join("unrelated.txt"), b"keep me").unwrap();
    let interrupted = dir.path().join(".tmp-interrupted-1-0");
    fs::write(&interrupted, b"left by a killed process").unwrap();
    vault
        .retain(["gmail:keep@example.com", "gmail:other@example.com"])
        .expect("retain");
    assert!(
        vault
            .load("gmail:keep@example.com")
            .expect("keep")
            .is_some()
    );
    assert_eq!(
        vault.load("gmail:orphan@example.com").expect("orphan"),
        None
    );
    assert_eq!(vault.load("gmail:drop@example.com").expect("drop"), None);
    assert!(dir.path().join("unrelated.txt").exists());
    assert!(!interrupted.exists());
    assert!(
        !dir.path()
            .join(sha_hex("gmail:orphan@example.com"))
            .exists()
    );
    assert!(!dir.path().join(sha_hex("gmail:drop@example.com")).exists());
}

#[test]
fn unreadable_or_tampered_files_give_a_typed_error() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:owner@example.com";
    vault.save(account, &credential("one")).expect("save");
    let path = dir.path().join(sha_hex(account));
    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&path, bytes).unwrap();
    assert_eq!(vault.load(account), Err(VaultError::Unreadable));

    let wrong_version = br#"{"version":2,"client_id":"a","client_secret":"b","refresh_token":"c"}"#;
    let protected = FakeProtector::new()
        .protect(wrong_version, account.as_bytes())
        .unwrap();
    fs::write(&path, protected).unwrap();
    assert_eq!(vault.load(account), Err(VaultError::Unreadable));
}

#[test]
fn debug_output_is_redacted() {
    let secret = Secret::new("debug-secret-sentinel");
    assert_eq!(format!("{secret:?}"), "<redacted>");
    let cred = Credential {
        client_id: "client-sentinel".into(),
        client_secret: Secret::new("secret-sentinel"),
        refresh_token: Secret::new("refresh-sentinel"),
    };
    let rendered = format!("{cred:?}");
    for needle in ["client-sentinel", "secret-sentinel", "refresh-sentinel"] {
        assert!(!rendered.contains(needle));
    }
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    assert!(!format!("{vault:?}").contains(&dir.path().display().to_string()));
}

#[test]
fn secret_zeroize_clears_it() {
    use zeroize::Zeroize;
    let mut secret = Secret::new("zeroize-secret-sentinel");
    secret.zeroize();
    assert_eq!(secret.expose_secret(), "");
}

#[cfg(not(windows))]
#[test]
fn default_protector_is_unsupported_and_never_plain_text() {
    let dir = TempDir::new();
    let account = "gmail:owner@example.com";
    let vault = Vault::new(dir.path());
    assert_eq!(
        vault.save(account, &credential("one")),
        Err(VaultError::Unsupported)
    );
    assert!(!dir.path().join(sha_hex(account)).exists());
    let fake = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    fake.save(account, &credential("one")).expect("fake save");
    assert_eq!(vault.load(account), Err(VaultError::Unsupported));
}

#[cfg(windows)]
#[test]
fn windows_dpapi_round_trip() {
    let dir = TempDir::new();
    let vault = Vault::new(dir.path());
    let account = "gmail:owner@example.com";
    let expected = credential("dpapi");
    vault.save(account, &expected).expect("save");
    assert_eq!(vault.load(account).expect("load"), Some(expected));
    let path = dir.path().join(sha_hex(account));
    let mut bytes = fs::read(&path).expect("read");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&path, bytes).expect("tamper");
    assert!(matches!(vault.load(account), Err(VaultError::Unreadable)));
    vault.delete(account).expect("delete");
    assert_eq!(vault.load(account).expect("after delete"), None);
}
