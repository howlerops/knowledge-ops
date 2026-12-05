#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use ko_kernel::TenantId;
use ko_vault::{Blobs, DirBlobs, LocalKms, MemoryBlobs, Sealed, Vault, VaultError};

const PLAIN: &str = "the quarterly numbers are SECRET-PLAINTEXT-7731";

fn t() -> TenantId {
    TenantId::new()
}

#[tokio::test]
async fn seal_open_round_trip() {
    let v = Vault::in_memory();
    let tenant = t();
    let s = v.seal(tenant, "source:a", PLAIN.as_bytes()).await.unwrap();
    assert_eq!(s.alg, "AES-256-GCM");
    assert_eq!(s.nonce.len(), 12);
    assert!(!String::from_utf8_lossy(&s.ciphertext).contains("SECRET-PLAINTEXT"));
    let out = v.open(tenant, "source:a", &s).await.unwrap().unwrap();
    assert_eq!(out, PLAIN.as_bytes());
    // Empty plaintext works too, and every seal uses a fresh nonce.
    let e1 = v.seal(tenant, "source:e", b"").await.unwrap();
    let e2 = v.seal(tenant, "source:e", b"").await.unwrap();
    assert_ne!(e1.nonce, e2.nonce);
    assert_eq!(v.open(tenant, "source:e", &e1).await.unwrap().unwrap(), b"");
}

#[tokio::test]
async fn sealed_serialises_as_base64_strings() {
    let v = Vault::in_memory();
    let tenant = t();
    let s = v.seal(tenant, "k", b"hello").await.unwrap();
    let json = serde_json::to_value(&s).unwrap();
    assert!(json["nonce"].is_string() && json["ciphertext"].is_string());
    let back: Sealed = serde_json::from_value(json).unwrap();
    assert_eq!(back, s);
    assert_eq!(v.open(tenant, "k", &back).await.unwrap().unwrap(), b"hello");
}

#[tokio::test]
async fn wrong_tenant_wrong_key_id_and_tampering_fail() {
    let v = Vault::in_memory();
    let (a, b) = (t(), t());
    let s = v.seal(a, "k1", b"alpha").await.unwrap();
    // Tenant b has its own key under the same id: the envelope must not open there.
    v.seal(b, "k1", b"beta").await.unwrap();
    assert!(matches!(
        v.open(b, "k1", &s).await,
        Err(VaultError::Decrypt)
    ));
    // Tenant b without a key sees nothing.
    assert!(v.open(t(), "k1", &s).await.unwrap().is_none());
    // Another key id of the same tenant.
    v.seal(a, "k2", b"other").await.unwrap();
    assert!(matches!(
        v.open(a, "k2", &s).await,
        Err(VaultError::Decrypt)
    ));
    // Flipped ciphertext, flipped nonce, truncated, wrong algorithm.
    let mut bad = s.clone();
    bad.ciphertext[0] ^= 1;
    assert!(matches!(
        v.open(a, "k1", &bad).await,
        Err(VaultError::Decrypt)
    ));
    let mut bad = s.clone();
    bad.nonce[0] ^= 1;
    assert!(matches!(
        v.open(a, "k1", &bad).await,
        Err(VaultError::Decrypt)
    ));
    let mut bad = s.clone();
    bad.ciphertext.pop();
    assert!(matches!(
        v.open(a, "k1", &bad).await,
        Err(VaultError::Decrypt)
    ));
    let mut bad = s.clone();
    bad.nonce.clear();
    assert!(matches!(
        v.open(a, "k1", &bad).await,
        Err(VaultError::Decrypt)
    ));
    let mut bad = s.clone();
    bad.alg = "ROT13".to_owned();
    assert!(matches!(
        v.open(a, "k1", &bad).await,
        Err(VaultError::UnsupportedAlg)
    ));
    // The original still opens.
    assert!(v.open(a, "k1", &s).await.unwrap().is_some());
}

#[tokio::test]
async fn shred_is_final_and_idempotent() {
    let v = Vault::in_memory();
    let tenant = t();
    let s = v.seal(tenant, "k", b"data").await.unwrap();
    assert!(!v.is_shredded(tenant, "k").await.unwrap());
    assert!(v.shred(tenant, "k").await.unwrap());
    assert!(v.open(tenant, "k", &s).await.unwrap().is_none());
    assert!(v.is_shredded(tenant, "k").await.unwrap());
    assert!(v.shredded_at(tenant, "k").await.unwrap().is_some());
    // Idempotent: nothing more to delete, still shredded, still unreadable.
    assert!(!v.shred(tenant, "k").await.unwrap());
    assert!(v.is_shredded(tenant, "k").await.unwrap());
    assert!(v.open(tenant, "k", &s).await.unwrap().is_none());
    // A shredded id can never be sealed under again.
    assert!(matches!(
        v.seal(tenant, "k", b"again").await,
        Err(VaultError::Shredded)
    ));
}

#[tokio::test]
async fn shredded_differs_from_never_existed() {
    let v = Vault::in_memory();
    let tenant = t();
    let s = v.seal(tenant, "real", b"x").await.unwrap();
    assert!(!v.is_shredded(tenant, "ghost").await.unwrap());
    assert!(v.open(tenant, "ghost", &s).await.unwrap().is_none());
    assert!(!v.shred(tenant, "ghost").await.unwrap());
    assert!(!v.is_shredded(tenant, "ghost").await.unwrap());
    v.shred(tenant, "real").await.unwrap();
    assert!(v.is_shredded(tenant, "real").await.unwrap());
    // Shredding one id leaves the others alone, and other tenants' same id too.
    let other = t();
    let o = v.seal(other, "real", b"y").await.unwrap();
    assert!(v.open(other, "real", &o).await.unwrap().is_some());
    assert!(!v.is_shredded(other, "real").await.unwrap());
}

#[tokio::test]
async fn shred_at_records_the_given_time() {
    let v = Vault::in_memory();
    let tenant = t();
    v.seal(tenant, "k", b"x").await.unwrap();
    let at = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    v.shred_at(tenant, "k", at).await.unwrap();
    assert_eq!(v.shredded_at(tenant, "k").await.unwrap(), Some(at));
    // A second shred does not move the time.
    v.shred_at(tenant, "k", at + chrono::Duration::days(1))
        .await
        .unwrap();
    assert_eq!(v.shredded_at(tenant, "k").await.unwrap(), Some(at));
}

#[tokio::test]
async fn secrets_crud_and_tenant_isolation() {
    let v = Vault::in_memory();
    let (a, b) = (t(), t());
    assert_eq!(v.get_secret(a, "openai").await.unwrap(), None);
    assert!(!v.has_secret(a, "openai").await.unwrap());
    v.put_secret(a, "openai", "sk-live-123").await.unwrap();
    assert!(v.has_secret(a, "openai").await.unwrap());
    assert_eq!(
        v.get_secret(a, "openai").await.unwrap().as_deref(),
        Some("sk-live-123")
    );
    // Overwrite.
    v.put_secret(a, "openai", "sk-live-456").await.unwrap();
    assert_eq!(
        v.get_secret(a, "openai").await.unwrap().as_deref(),
        Some("sk-live-456")
    );
    v.put_secret(a, "anthropic", "k2").await.unwrap();
    assert_eq!(
        v.list_secrets(a).await.unwrap(),
        vec!["anthropic".to_owned(), "openai".to_owned()]
    );
    // Isolation.
    assert_eq!(v.get_secret(b, "openai").await.unwrap(), None);
    assert!(!v.has_secret(b, "openai").await.unwrap());
    assert!(!v.delete_secret(b, "openai").await.unwrap());
    assert!(v.list_secrets(b).await.unwrap().is_empty());
    // Delete.
    assert!(v.delete_secret(a, "openai").await.unwrap());
    assert!(!v.delete_secret(a, "openai").await.unwrap());
    assert_eq!(v.get_secret(a, "openai").await.unwrap(), None);
    // Secrets and content keys do not share a namespace.
    v.put_secret(a, "same", "s").await.unwrap();
    let s = v.seal(a, "same", b"c").await.unwrap();
    assert_eq!(v.get_secret(a, "same").await.unwrap().as_deref(), Some("s"));
    assert_eq!(v.open(a, "same", &s).await.unwrap().unwrap(), b"c");
}

#[tokio::test]
async fn secret_blobs_cannot_be_moved_between_names_or_tenants() {
    let blobs = Arc::new(MemoryBlobs::new());
    let v = Vault::new(Arc::new(LocalKms::generate()), blobs.clone());
    let (a, b) = (t(), t());
    v.put_secret(a, "one", "value-one").await.unwrap();
    v.put_secret(a, "two", "value-two").await.unwrap();
    let one = blobs.get(a, "secret/one").await.unwrap().unwrap();
    // Same tenant, other name.
    blobs.put(a, "secret/two", &one).await.unwrap();
    assert!(matches!(
        v.get_secret(a, "two").await,
        Err(VaultError::Decrypt)
    ));
    // Other tenant.
    blobs.put(b, "secret/one", &one).await.unwrap();
    assert!(matches!(
        v.get_secret(b, "one").await,
        Err(VaultError::Decrypt)
    ));
    // Garbage.
    blobs.put(a, "secret/one", b"not json").await.unwrap();
    assert!(matches!(
        v.get_secret(a, "one").await,
        Err(VaultError::Corrupt)
    ));
}

#[tokio::test]
async fn different_master_key_cannot_open() {
    let blobs = Arc::new(MemoryBlobs::new());
    let key1 = [7u8; 32];
    let key2 = [8u8; 32];
    let v1 = Vault::new(Arc::new(LocalKms::from_master_key(&key1)), blobs.clone());
    let v1b = Vault::new(Arc::new(LocalKms::from_master_key(&key1)), blobs.clone());
    let v2 = Vault::new(Arc::new(LocalKms::from_master_key(&key2)), blobs.clone());
    let tenant = t();
    let s = v1.seal(tenant, "k", b"data").await.unwrap();
    v1.put_secret(tenant, "n", "v").await.unwrap();
    assert!(v2.open(tenant, "k", &s).await.is_err());
    assert!(v2.get_secret(tenant, "n").await.is_err());
    // The same master key (a restart) opens it.
    assert_eq!(v1b.open(tenant, "k", &s).await.unwrap().unwrap(), b"data");
    assert_eq!(
        v1b.get_secret(tenant, "n").await.unwrap().as_deref(),
        Some("v")
    );
}

#[tokio::test]
async fn local_kms_key_parsing_validates() {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    assert!(LocalKms::from_env("KO_TEST_MASTER_KEY_DOES_NOT_EXIST").is_err());
    let good = STANDARD.encode([1u8; 32]);
    assert!(LocalKms::from_base64(&good).is_ok());
    assert!(LocalKms::from_base64(&format!("  {good}\n")).is_ok());
    for bad in ["!!!not base64!!!", &STANDARD.encode([1u8; 16]), ""] {
        let err = LocalKms::from_base64(bad).unwrap_err();
        assert!(matches!(err, VaultError::BadMasterKey));
        assert!(!format!("{err} {err:?}").contains(bad) || bad.is_empty());
    }
    // The same encoded key gives the same wrapping behaviour.
    let blobs = Arc::new(MemoryBlobs::new());
    let tenant = t();
    let v1 = Vault::new(
        Arc::new(LocalKms::from_base64(&good).unwrap()),
        blobs.clone(),
    );
    let v2 = Vault::new(Arc::new(LocalKms::from_master_key(&[1u8; 32])), blobs);
    let s = v1.seal(tenant, "k", b"x").await.unwrap();
    assert!(v2.open(tenant, "k", &s).await.unwrap().is_some());
}

#[tokio::test]
async fn dir_blobs_survive_reopen_and_use_private_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    let kms = Arc::new(LocalKms::from_master_key(&[3u8; 32]));
    let tenant = t();
    let other = t();
    let sealed;
    {
        let v = Vault::new(kms.clone(), Arc::new(DirBlobs::open(&root).unwrap()));
        v.put_secret(tenant, "provider/openai", "sk-abc")
            .await
            .unwrap();
        sealed = v.seal(tenant, "source:1", PLAIN.as_bytes()).await.unwrap();
    }
    let v = Vault::new(kms, Arc::new(DirBlobs::open(&root).unwrap()));
    assert_eq!(
        v.get_secret(tenant, "provider/openai")
            .await
            .unwrap()
            .as_deref(),
        Some("sk-abc")
    );
    assert_eq!(
        v.open(tenant, "source:1", &sealed).await.unwrap().unwrap(),
        PLAIN.as_bytes()
    );
    assert_eq!(v.get_secret(other, "provider/openai").await.unwrap(), None);
    // Shredding persists across a reopen.
    v.shred(tenant, "source:1").await.unwrap();
    let v = Vault::new(
        Arc::new(LocalKms::from_master_key(&[3u8; 32])),
        Arc::new(DirBlobs::open(&root).unwrap()),
    );
    assert!(v.open(tenant, "source:1", &sealed).await.unwrap().is_none());
    assert!(v.is_shredded(tenant, "source:1").await.unwrap());
    // Names with slashes and colons do not escape the tenant directory.
    let tenant_dir = root.join(tenant.as_uuid().to_string());
    assert!(tenant_dir.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut files = 0;
        for e in std::fs::read_dir(&tenant_dir).unwrap() {
            let e = e.unwrap();
            let mode = e.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{:?}", e.file_name());
            files += 1;
        }
        assert!(files >= 2);
        let dmode = std::fs::metadata(&tenant_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dmode, 0o700);
    }
    // No plaintext on disk, and no temp files left behind.
    for e in std::fs::read_dir(&tenant_dir).unwrap() {
        let e = e.unwrap();
        assert!(!e.file_name().to_string_lossy().starts_with('.'));
        let bytes = std::fs::read(e.path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("sk-abc") && !text.contains("SECRET-PLAINTEXT"));
    }
}

#[tokio::test]
async fn dir_blobs_basic_operations() {
    let dir = tempfile::tempdir().unwrap();
    let b = DirBlobs::open(dir.path()).unwrap();
    let (a, c) = (t(), t());
    assert_eq!(b.get(a, "x/y").await.unwrap(), None);
    assert!(b.list(a, "").await.unwrap().is_empty());
    b.put(a, "x/y", b"1").await.unwrap();
    b.put(a, "x/z", b"2").await.unwrap();
    b.put(a, "w", b"3").await.unwrap();
    b.put(a, "x/y", b"4").await.unwrap();
    assert_eq!(b.get(a, "x/y").await.unwrap().unwrap(), b"4");
    assert_eq!(
        b.list(a, "x/").await.unwrap(),
        vec!["x/y".to_owned(), "x/z".to_owned()]
    );
    assert!(b.list(c, "").await.unwrap().is_empty());
    assert_eq!(b.get(c, "x/y").await.unwrap(), None);
    // Hostile names stay inside the directory.
    b.put(a, "../../escape", b"e").await.unwrap();
    b.put(a, "..", b"dots").await.unwrap();
    assert_eq!(b.get(a, "..").await.unwrap().unwrap(), b"dots");
    assert!(!dir.path().parent().unwrap().join("escape").exists());
    assert!(b.delete(a, "x/y").await.unwrap());
    assert!(!b.delete(a, "x/y").await.unwrap());
    assert!(matches!(
        b.put(a, &"n".repeat(300), b"x").await,
        Err(VaultError::InvalidName)
    ));
}

#[tokio::test]
async fn invalid_names_are_rejected() {
    let v = Vault::in_memory();
    let tenant = t();
    for bad in ["", "a\nb", &"n".repeat(81)] {
        assert!(matches!(
            v.put_secret(tenant, bad, "x").await,
            Err(VaultError::InvalidName)
        ));
        assert!(matches!(
            v.seal(tenant, bad, b"x").await,
            Err(VaultError::InvalidName)
        ));
    }
}

#[tokio::test]
async fn nothing_sensitive_in_debug_or_errors() {
    let blobs = Arc::new(MemoryBlobs::new());
    let master = [0x5au8; 32];
    let kms = Arc::new(LocalKms::from_master_key(&master));
    let v = Vault::new(kms.clone(), blobs.clone());
    let tenant = t();
    let s = v.seal(tenant, "src", PLAIN.as_bytes()).await.unwrap();
    v.put_secret(tenant, "tok", "sk-very-secret").await.unwrap();

    let mut shown = vec![
        format!("{v:?}"),
        format!("{kms:?}"),
        format!("{blobs:?}"),
        format!("{s:?}"),
        format!("{:#?}", Some(&s)),
    ];
    // Errors from failed operations.
    let mut bad = s.clone();
    bad.ciphertext[0] ^= 1;
    shown.push(format!(
        "{:?}",
        v.open(tenant, "src", &bad).await.unwrap_err()
    ));
    shown.push(format!(
        "{}",
        v.open(tenant, "src", &bad).await.unwrap_err()
    ));
    let other = Vault::new(
        Arc::new(LocalKms::from_master_key(&[9u8; 32])),
        blobs.clone(),
    );
    shown.push(format!(
        "{}",
        other.get_secret(tenant, "tok").await.unwrap_err()
    ));
    shown.push(format!(
        "{}",
        other.open(tenant, "src", &s).await.unwrap_err()
    ));
    shown.push(format!("{}", VaultError::Storage("Other".into())));
    shown.push(format!("{}", LocalKms::from_env("KO_NOPE").unwrap_err()));

    let master_hex: String = master.iter().map(|b| format!("{b:02x}")).collect();
    for text in &shown {
        for needle in ["SECRET-PLAINTEXT", "sk-very-secret", "5a5a5a", &master_hex] {
            assert!(!text.contains(needle), "{needle} leaked in {text}");
        }
    }
    // Ciphertext bytes are not printed either.
    let ct_b64 = serde_json::to_value(&s).unwrap()["ciphertext"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(shown.iter().all(|t| !t.contains(&ct_b64)));
}
