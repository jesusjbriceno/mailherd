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

struct EntropyProtector {
    entropies: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Protector for EntropyProtector {
    fn protect(&self, plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        self.entropies.lock().unwrap().push(entropy.to_vec());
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

#[test]
fn database_key_debug_is_redacted_and_generation_is_random() {
    let key = DatabaseKey::generate().expect("generate key");
    assert_eq!(key.as_bytes().len(), 32);
    assert_ne!(key.as_bytes(), &[0u8; 32]);
    let hex: String = key.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let rendered = format!("{key:?}");
    assert_eq!(rendered, "<redacted>");
    assert!(!rendered.contains(&hex));
    assert!(!rendered.contains("database-key-sentinel"));
    let other = DatabaseKey::generate().expect("second key");
    assert_ne!(key.as_bytes(), other.as_bytes());
}

#[test]
fn database_key_file_uses_its_own_entropy_and_atomic_replace() {
    let dir = TempDir::new();
    let entropies = Arc::new(Mutex::new(Vec::new()));
    let vault = Vault::with_protector(
        dir.path(),
        Box::new(EntropyProtector {
            entropies: entropies.clone(),
        }),
    );
    let account = "gmail:owner@example.com";
    vault
        .save(account, &credential("one"))
        .expect("save credential");
    let key = DatabaseKey::generate().expect("key");
    vault.save_database_key(&key).expect("save key");
    let recorded = entropies.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0], account.as_bytes());
    assert!(!recorded[1].is_empty());
    assert_ne!(recorded[1], recorded[0], "key entropy is distinct");
    assert_eq!(
        vault.load_database_key().expect("load key").as_ref(),
        Some(&key)
    );
    let key_path = dir.path().join(DATABASE_KEY_FILE);
    let bytes = fs::read(&key_path).expect("key bytes");
    assert!(bytes.starts_with(b"FAKE1"));
    let raw = key.as_bytes();
    assert!(
        !bytes.windows(32).any(|window| window == raw),
        "protected key file must not contain the raw key"
    );
    let new_key = DatabaseKey::generate().expect("new key");
    vault.save_database_key(&new_key).expect("replace key");
    assert_eq!(
        vault.load_database_key().expect("load new key").as_ref(),
        Some(&new_key)
    );
    let names: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|name| !name.starts_with(".tmp-")));
}

#[test]
fn database_key_missing_is_none_and_bad_lengths_are_unreadable() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    assert_eq!(vault.load_database_key().expect("missing"), None);
    let key = DatabaseKey::generate().expect("key");
    vault.save_database_key(&key).expect("save key");
    let key_path = dir.path().join(DATABASE_KEY_FILE);
    let original = fs::read(&key_path).expect("read key");
    // Truncated protected file: unprotect yields fewer than 32 bytes.
    fs::write(&key_path, &original[..original.len() - 5]).unwrap();
    assert_eq!(vault.load_database_key(), Err(VaultError::Unreadable));
    // Correctly protected but wrong plaintext length.
    let protected_31 = FakeProtector::new()
        .protect(&[7u8; 31], b"entropy")
        .unwrap();
    fs::write(&key_path, protected_31).unwrap();
    assert_eq!(vault.load_database_key(), Err(VaultError::Unreadable));
    let protected_33 = FakeProtector::new()
        .protect(&[7u8; 33], b"entropy")
        .unwrap();
    fs::write(&key_path, protected_33).unwrap();
    assert_eq!(vault.load_database_key(), Err(VaultError::Unreadable));
    // Garbage is unreadable too, and nothing was removed.
    fs::write(&key_path, b"not protected").unwrap();
    assert_eq!(vault.load_database_key(), Err(VaultError::Unreadable));
    assert!(key_path.exists());
    fs::write(&key_path, original).unwrap();
    assert_eq!(
        vault.load_database_key().expect("restored").as_ref(),
        Some(&key)
    );
}

#[test]
fn database_key_delete_is_idempotent_and_retain_keeps_the_key() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:owner@example.com";
    vault
        .save(account, &credential("one"))
        .expect("save credential");
    let key = DatabaseKey::generate().expect("key");
    vault.save_database_key(&key).expect("save key");
    vault
        .retain(std::iter::empty::<&str>())
        .expect("retain none");
    assert_eq!(vault.load(account).expect("credential gone"), None);
    assert_eq!(
        vault.load_database_key().expect("key kept").as_ref(),
        Some(&key)
    );
    vault.delete_database_key().expect("delete key");
    vault.delete_database_key().expect("delete key again");
    assert_eq!(vault.load_database_key().expect("gone"), None);
}

#[test]
fn protector_support_is_reported() {
    let dir = TempDir::new();
    let fake = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    assert!(fake.database_keys_supported());
    #[cfg(not(windows))]
    {
        let default = Vault::new(dir.path());
        assert!(!default.database_keys_supported());
    }
    #[cfg(windows)]
    {
        let default = Vault::new(dir.path());
        assert!(default.database_keys_supported());
    }
}

// ---------------------------------------------------------------------------
// T2 / S7, S9: IMAP credentials next to the 0.1.x Gmail ones.
// ---------------------------------------------------------------------------

fn imap_credential(label: &str) -> ImapCredential {
    ImapCredential {
        host: format!("{label}.example.org"),
        username: format!("User-{label}"),
        password: Secret::new(format!("password-{label}")),
    }
}

#[test]
fn gmail_version_1_plaintext_saved_by_0_1_x_still_loads() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let account = "gmail:owner@example.com";
    // Literal version-1 plaintext as written by 0.1.x, not produced by save().
    let plaintext = br#"{"version":1,"client_id":"legacy-client-id","client_secret":"legacy-client-secret","refresh_token":"legacy-refresh-token"}"#;
    let protected = FakeProtector::new()
        .protect(plaintext, account.as_bytes())
        .expect("protect legacy plaintext");
    fs::create_dir_all(dir.path()).expect("vault dir");
    fs::write(dir.path().join(sha_hex(account)), protected).expect("write legacy file");
    let loaded = vault.load(account).expect("load").expect("present");
    assert_eq!(loaded.client_id, "legacy-client-id");
    assert_eq!(loaded.client_secret, "legacy-client-secret");
    assert_eq!(loaded.refresh_token, "legacy-refresh-token");
}

#[test]
fn imap_credential_round_trip_uses_own_version_kind_and_redacted_debug() {
    let dir = TempDir::new();
    let (protector, captured) = FakeProtector::capturing();
    let vault = Vault::with_protector(dir.path(), Box::new(protector));
    let account = "imap:example.org:owner@example.org";
    let expected = ImapCredential {
        host: "example.org".to_string(),
        username: "Owner@Example.org".to_string(),
        password: Secret::new("imap-secret-sentinel"),
    };
    vault.save_imap(account, &expected).expect("save imap");
    let plaintext = String::from_utf8(captured.lock().unwrap().clone()).unwrap();
    let value: serde_json::Value = serde_json::from_str(&plaintext).expect("json");
    assert_eq!(value["version"], 1);
    assert_eq!(value["kind"], "imap");
    assert_eq!(value["host"], "example.org");
    assert_eq!(value["username"], "Owner@Example.org");
    assert_eq!(value["password"], "imap-secret-sentinel");
    let on_disk_path = dir.path().join(sha_hex(account));
    let on_disk = fs::read(&on_disk_path).expect("read protected file");
    assert!(!on_disk.starts_with(b"{"), "file is protected");
    let rendered = String::from_utf8_lossy(&on_disk);
    for needle in ["example.org", "Owner@Example.org", "imap-secret-sentinel"] {
        assert!(!rendered.contains(needle), "file leaked {needle}");
    }
    assert_eq!(
        vault.load_imap(account).expect("load"),
        Some(expected.clone())
    );
    let rendered = format!("{expected:?}");
    for needle in ["example.org", "Owner@Example.org", "imap-secret-sentinel"] {
        assert!(!rendered.contains(needle), "debug leaked {needle}");
    }
    vault
        .save_imap(account, &imap_credential("new"))
        .expect("replace");
    assert_eq!(
        vault.load_imap(account).expect("load replaced"),
        Some(imap_credential("new"))
    );
    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![sha_hex(account)]);
}

#[test]
fn loading_one_credential_kind_as_the_other_is_unreadable() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let gmail_id = "gmail:owner@example.com";
    vault
        .save(gmail_id, &credential("one"))
        .expect("save gmail");
    assert_eq!(vault.load_imap(gmail_id), Err(VaultError::Unreadable));
    let imap_id = "imap:example.org:owner@example.org";
    vault
        .save_imap(imap_id, &imap_credential("one"))
        .expect("save imap");
    assert_eq!(vault.load(imap_id), Err(VaultError::Unreadable));

    let path = dir.path().join(sha_hex(imap_id));
    let bad_files: [&[u8]; 5] = [
        br#"{"version":1,"kind":"gmail","host":"example.org","username":"u","password":"p"}"#,
        br#"{"version":2,"kind":"imap","host":"example.org","username":"u","password":"p"}"#,
        br#"{"version":1,"kind":"imap","host":"example.org","username":"u"}"#,
        br#"{"version":1,"kind":"imap","host":"","username":"u","password":"p"}"#,
        br#"{"version":1,"kind":"imap","host":"example.org","username":"u","password":""}"#,
    ];
    for bad in bad_files {
        let protected = FakeProtector::new()
            .protect(bad, imap_id.as_bytes())
            .expect("protect bad");
        fs::write(&path, protected).expect("write bad");
        assert_eq!(vault.load_imap(imap_id), Err(VaultError::Unreadable));
    }
}

#[test]
fn imap_credentials_share_account_entropy_delete_and_retain() {
    let dir = TempDir::new();
    let entropies = Arc::new(Mutex::new(Vec::new()));
    let vault = Vault::with_protector(
        dir.path(),
        Box::new(EntropyProtector {
            entropies: entropies.clone(),
        }),
    );
    let account = "imap:example.org:owner@example.org";
    vault
        .save_imap(account, &imap_credential("one"))
        .expect("save imap");
    assert_eq!(entropies.lock().unwrap()[0], account.as_bytes());
    let orphan = "imap:example.org:orphan@example.org";
    vault
        .save_imap(orphan, &imap_credential("orphan"))
        .expect("save orphan");
    vault.retain([account]).expect("retain");
    assert!(vault.load_imap(account).expect("keep").is_some());
    assert_eq!(vault.load_imap(orphan).expect("orphan"), None);
    vault.delete(account).expect("delete");
    vault.delete(account).expect("delete again");
    assert_eq!(vault.load_imap(account).expect("after delete"), None);
}

#[cfg(not(windows))]
#[test]
fn default_protector_also_refuses_imap_credentials() {
    let dir = TempDir::new();
    let account = "imap:example.org:owner@example.org";
    let vault = Vault::new(dir.path());
    assert_eq!(
        vault.save_imap(account, &imap_credential("one")),
        Err(VaultError::Unsupported)
    );
    assert!(!dir.path().join(sha_hex(account)).exists());
    let fake = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    fake.save_imap(account, &imap_credential("one"))
        .expect("fake save");
    assert_eq!(vault.load_imap(account), Err(VaultError::Unsupported));
}

fn outlook_credential(label: &str) -> OutlookCredential {
    OutlookCredential {
        client_id: format!("client-{label}"),
        refresh_token: Secret::new(format!("refresh-{label}")),
    }
}

#[test]
fn outlook_credential_round_trip_is_protected_and_redacted() {
    let dir = TempDir::new();
    let (protector, captured) = FakeProtector::capturing();
    let vault = Vault::with_protector(dir.path(), Box::new(protector));
    let account = "outlook:owner@example.org";
    let expected = outlook_credential("sentinel");
    vault.save_outlook(account, &expected).expect("save");
    let value: serde_json::Value = serde_json::from_slice(&captured.lock().unwrap()).expect("json");
    assert_eq!(
        value,
        serde_json::json!({
            "version": 1,
            "kind": "outlook",
            "client_id": "client-sentinel",
            "refresh_token": "refresh-sentinel",
        })
    );
    let on_disk = fs::read(dir.path().join(sha_hex(account))).expect("read file");
    assert!(!String::from_utf8_lossy(&on_disk).contains("sentinel"));
    assert!(!format!("{expected:?}").contains("sentinel"));
    assert_eq!(vault.load_outlook(account), Ok(Some(expected)));

    // Another account cannot open it, and a new token replaces the old one.
    assert_eq!(vault.load_outlook("outlook:other@example.org"), Ok(None));
    let rotated = outlook_credential("rotated");
    vault.save_outlook(account, &rotated).expect("replace");
    assert_eq!(vault.load_outlook(account), Ok(Some(rotated)));
    vault.delete(account).expect("delete");
    assert_eq!(vault.load_outlook(account), Ok(None));
}

#[test]
fn outlook_credentials_never_load_as_another_kind() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    vault.save("a", &credential("one")).expect("gmail");
    vault.save_imap("b", &imap_credential("one")).expect("imap");
    vault
        .save_outlook("c", &outlook_credential("one"))
        .expect("outlook");
    assert_eq!(vault.load_outlook("a"), Err(VaultError::Unreadable));
    assert_eq!(vault.load_outlook("b"), Err(VaultError::Unreadable));
    assert_eq!(vault.load("c"), Err(VaultError::Unreadable));
    assert_eq!(vault.load_imap("c"), Err(VaultError::Unreadable));

    let bad_files: [&[u8]; 4] = [
        br#"{"version":2,"kind":"outlook","client_id":"c","refresh_token":"r"}"#,
        br#"{"version":1,"kind":"imap","client_id":"c","refresh_token":"r"}"#,
        br#"{"version":1,"kind":"outlook","client_id":"","refresh_token":"r"}"#,
        br#"{"version":1,"kind":"outlook","client_id":"c","refresh_token":""}"#,
    ];
    for bad in bad_files {
        let protected = FakeProtector::new().protect(bad, b"c").expect("protect");
        fs::write(dir.path().join(sha_hex("c")), protected).expect("write");
        assert_eq!(vault.load_outlook("c"), Err(VaultError::Unreadable));
    }
}

#[cfg(not(windows))]
#[test]
fn default_protector_also_refuses_outlook_credentials() {
    let dir = TempDir::new();
    let vault = Vault::new(dir.path());
    assert_eq!(
        vault.save_outlook("c", &outlook_credential("one")),
        Err(VaultError::Unsupported)
    );
    assert!(!dir.path().join(sha_hex("c")).exists());
}

#[test]
fn an_empty_outlook_credential_never_replaces_a_working_one() {
    let dir = TempDir::new();
    let vault = Vault::with_protector(dir.path(), Box::new(FakeProtector::new()));
    let working = outlook_credential("working");
    vault.save_outlook("c", &working).expect("save");
    let mut no_client = working.clone();
    no_client.client_id.clear();
    let mut no_token = working.clone();
    no_token.refresh_token = Secret::default();
    for empty in [no_client, no_token] {
        assert_eq!(vault.save_outlook("c", &empty), Err(VaultError::Protect));
        assert_eq!(vault.load_outlook("c"), Ok(Some(working.clone())));
    }
}
