//! Port of `tokenstore_test.go`: all 30 Go test functions 1:1, plus two
//! security additions for the fallback file backend (mgr-c): owner-only
//! item files and corrupt-file reads.
//!
//! Deviations from Go (docs/port/keyringstore.md):
//! - Go's `t.TempDir()` cleanup → a `TempDir` guard returned alongside the
//!   store so the directory outlives it.
//! - Go's `countingKeyring`/`failingKeyring` embed the interface and
//!   override methods → Rust test doubles wrapping an [`ArrayKeyring`].
//! - Go's permission assertion (0600 unix / 0666 windows) → strict 0600 on
//!   unix; Windows has no POSIX bits and the assertion is a no-op there.
//! - The 28 non-global tests are plain `#[test]`s (Go tests are sync); only
//!   the register test is `#[tokio::test]` because the crate-wide test lock
//!   is a tokio mutex. It holds the lock for its entire body and calls
//!   `reset_default_store()` inside the lock.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tempfile::TempDir;

use super::filekeyring::{file_keyring_passphrase, open_file_keyring};
use super::*;
use crate::oauthflow::now_epoch_secs;

/// 2025-01-01T00:00:00Z, Go's `time.Date(2025, 1, 1, ...)` in the JSON
/// round-trip test.
const EPOCH_2025: f64 = 1_735_689_600.0;

fn token(access: &str) -> OAuthToken {
    OAuthToken {
        access_token: access.into(),
        ..Default::default()
    }
}

/// Go `newTestStore`: returns a KeyringTokenStore backed by an in-memory
/// array keyring and a token file inside a fresh temp dir. The TempDir
/// guard rides along so the directory lives as long as the store.
fn new_test_store() -> (KeyringTokenStore, Arc<ArrayKeyring>, TempDir) {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let store = KeyringTokenStore::new(ring.clone(), dir.path().join(TOKEN_FILE_NAME));
    (store, ring, dir)
}

fn seed_legacy_token(ring: &ArrayKeyring, url: &str, token: &OAuthToken) {
    let data = serde_json::to_vec(token).expect("marshal legacy token");
    ring.set(Item {
        key: format!("{LEGACY_TOKEN_PREFIX}{url}"),
        data,
        ..Item::default()
    })
    .expect("seed legacy item");
}

/// Go's owner-only permission assertion: 0600 on unix. Windows has no POSIX
/// bits (Go's 0666 expectation is vacuous there), so the assertion is unix-
/// strict only (docs/port/keyringstore.md).
fn assert_owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = std::fs::metadata(path).expect("stat").mode() & 0o777;
        assert_eq!(
            mode,
            0o600,
            "{} permissions = {mode:o}, want 600",
            path.display()
        );
    }
    #[cfg(not(unix))]
    {
        assert!(path.exists(), "{} should exist", path.display());
    }
}

/// Go `countingKeyring`: tracks how many times Get and Set are invoked on
/// the underlying ring. Used to assert that the store touches the keyring at
/// most once per process regardless of how many tokens are looked up — the
/// property that avoids the "many keychain prompts on macOS" problem.
struct CountingKeyring {
    inner: ArrayKeyring,
    gets: AtomicUsize,
    sets: AtomicUsize,
}

impl CountingKeyring {
    fn new() -> Self {
        Self {
            inner: ArrayKeyring::new(),
            gets: AtomicUsize::new(0),
            sets: AtomicUsize::new(0),
        }
    }

    fn reset(&self) {
        self.gets.store(0, Ordering::SeqCst);
        self.sets.store(0, Ordering::SeqCst);
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.gets.load(Ordering::SeqCst),
            self.sets.load(Ordering::SeqCst),
        )
    }
}

impl Keyring for CountingKeyring {
    fn get(&self, key: &str) -> anyhow::Result<Item> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.inner.get(key)
    }

    fn set(&self, item: Item) -> anyhow::Result<()> {
        self.sets.fetch_add(1, Ordering::SeqCst);
        self.inner.set(item)
    }

    fn remove(&self, key: &str) -> anyhow::Result<()> {
        self.inner.remove(key)
    }

    fn keys(&self) -> anyhow::Result<Vec<String>> {
        self.inner.keys()
    }
}

/// Go `failingKeyring`: returns a fixed error from Get; used to make sure
/// the store doesn't permanently re-prompt when keychain access is denied.
/// The other methods are no-ops (Go embeds the interface with the same
/// no-op implementations).
struct FailingKeyring {
    get_err: &'static str,
}

impl Keyring for FailingKeyring {
    fn get(&self, _key: &str) -> anyhow::Result<Item> {
        Err(anyhow::anyhow!(self.get_err))
    }

    fn set(&self, _item: Item) -> anyhow::Result<()> {
        Ok(())
    }

    fn remove(&self, _key: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn keys(&self) -> anyhow::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

// ---- tokenstore_test.go ----

/// Go `TestRegister_IdempotentAfterStoreCreation`: Register runs on every
/// root.Execute, so a process that already materialized the default store
/// (e.g. by building a remote MCP toolset) must be able to call it again
/// without tripping the panic in SetDefaultTokenStoreFactory.
#[tokio::test]
async fn register_idempotent_after_store_creation() {
    let _lock = crate::test_lock::lock().await;
    let _reset = crate::tokenstore::reset_default_store();
    register();
    let _ = crate::tokenstore::new_keyring_token_store(); // materialize the process-wide store
    register(); // must be a no-op, not a panic
}

/// Go `TestKeyringTokenStore_RoundTrip`.
#[test]
fn keyring_token_store_round_trip() {
    // Use in-memory store to avoid triggering macOS keychain permission
    // dialogs or failing in CI environments without a keyring.
    let store = new_in_memory_token_store();

    let resource_url = "https://example.com/mcp";

    // Initially no token.
    assert!(
        store.get_token(resource_url).is_err(),
        "expected error for missing token"
    );

    // Store a token.
    let token = OAuthToken {
        access_token: "access-123".into(),
        token_type: "Bearer".into(),
        refresh_token: "refresh-456".into(),
        expires_in: 3600,
        expires_at: Some(now_epoch_secs() + 3600.0),
        ..Default::default()
    };
    store.store_token(resource_url, &token).expect("StoreToken");

    // Retrieve it.
    let got = store.get_token(resource_url).expect("GetToken");
    assert_eq!(got.access_token, "access-123");
    assert_eq!(got.refresh_token, "refresh-456");

    // Remove it.
    store.remove_token(resource_url).expect("RemoveToken");
    assert!(
        store.get_token(resource_url).is_err(),
        "expected error after RemoveToken"
    );
}

/// Go `TestKeyringTokenStore_JSONRoundTrip`: verifies OAuthToken
/// serializes correctly (important for keyring storage).
#[test]
fn keyring_token_store_json_round_trip() {
    let token = OAuthToken {
        access_token: "at".into(),
        token_type: "Bearer".into(),
        refresh_token: "rt".into(),
        expires_in: 7200,
        expires_at: Some(EPOCH_2025),
        scope: "read write".into(),
        ..Default::default()
    };

    let data = serde_json::to_vec(&token).expect("Marshal");
    let got: OAuthToken = serde_json::from_slice(&data).expect("Unmarshal");

    assert_eq!(got.access_token, token.access_token);
    assert_eq!(got.refresh_token, token.refresh_token);
    assert_eq!(got.scope, token.scope);
}

/// Go `TestKeyringTokenStore_RemoveNonExistent`.
#[test]
fn keyring_token_store_remove_non_existent() {
    let store = new_in_memory_token_store();
    store
        .remove_token("https://nonexistent.example.com")
        .expect("RemoveToken for non-existent key should not error");
}

/// Go `TestEncryptedStore_PersistsAcrossReload`: tokens written by one
/// store instance are readable by a fresh instance pointed at the same
/// keyring + file — i.e. they survive a process restart.
#[test]
fn encrypted_store_persists_across_reload() {
    let (store, ring, _dir) = new_test_store();

    let urls = [
        "https://server-a.example/mcp",
        "https://server-b.example/mcp",
        "https://server-c.example/mcp",
    ];
    for (i, url) in urls.iter().enumerate() {
        let access = format!("at-{}", (b'A' + i as u8) as char);
        store.store_token(url, &token(&access)).expect("StoreToken");
    }

    // A fresh store over the same ring + file (like a new process) must
    // decrypt and surface every token.
    let fresh = KeyringTokenStore::new(ring, store.file_path.clone());
    for (i, url) in urls.iter().enumerate() {
        let got = fresh.get_token(url).expect("GetToken");
        assert_eq!(got.access_token, format!("at-{}", (b'A' + i as u8) as char));
    }
}

/// Go `TestEncryptedStore_ReadsTouchKeyringOnce`: regardless of how many
/// resource URLs are looked up, a process touches the keyring exactly once
/// (to fetch the encryption key). Everything else is served from the
/// in-memory cache or the encrypted file.
#[test]
fn encrypted_store_reads_touch_keyring_once() {
    let urls = [
        "https://server-a.example/mcp",
        "https://server-b.example/mcp",
        "https://server-c.example/mcp",
    ];

    let ring = Arc::new(CountingKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(TOKEN_FILE_NAME);
    let store = KeyringTokenStore::new(ring.clone(), path.clone());
    for (i, url) in urls.iter().enumerate() {
        let access = format!("at-{}", (b'A' + i as u8) as char);
        store.store_token(url, &token(&access)).expect("StoreToken");
    }

    // Drop the cache by wrapping the same ring + file with a fresh store,
    // so we exercise a real load() like a new process would.
    ring.reset();
    let fresh = KeyringTokenStore::new(ring.clone(), path);

    // Read each token several times; only the first read should hit the
    // keyring (for the encryption key).
    for _ in 0..5 {
        for url in &urls {
            fresh.get_token(url).expect("GetToken");
        }
    }

    let (gets, sets) = ring.counts();
    assert_eq!(
        gets, 1,
        "expected exactly 1 underlying keyring Get (encryption key), got {gets}"
    );
    assert_eq!(
        sets, 0,
        "read-only path must not write to the keyring, got {sets} Set calls"
    );
}

/// Go `TestEncryptedStore_WritesTouchKeyringOnce`: repeated writes within a
/// process reuse the cached encryption key rather than re-fetching it from
/// the keyring on every persist.
#[test]
fn encrypted_store_writes_touch_keyring_once() {
    let ring = Arc::new(CountingKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(TOKEN_FILE_NAME);
    let store = KeyringTokenStore::new(ring.clone(), path);

    for i in 0..5 {
        let url = format!("https://server-{i}.example/mcp");
        store.store_token(&url, &token("at")).expect("StoreToken");
    }
    store
        .remove_token("https://server-0.example/mcp")
        .expect("RemoveToken");

    // The encryption key is fetched and created once on the first
    // operation; every subsequent write must reuse the cached key and not
    // touch the encryption-key item again. (The one-time Set is the key
    // creation.)
    let (_, sets) = ring.counts();
    assert_eq!(
        sets, 1,
        "expected exactly 1 keyring Set (key creation) across many writes, got {sets}"
    );
}

/// Go `TestEncryptedStore_GetMissDoesNotCreateKeyringItem`.
#[test]
fn encrypted_store_get_miss_does_not_create_keyring_item() {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let store = KeyringTokenStore::new(ring.clone(), dir.path().join(TOKEN_FILE_NAME));

    assert!(
        store.get_token("https://missing.example/mcp").is_err(),
        "expected missing token error"
    );

    let keys = ring.keys().expect("Keys");
    assert!(
        keys.is_empty(),
        "missing-token lookup should not create keyring entries, got {keys:?}"
    );
}

/// Go `TestEncryptedStore_CrossProcessStoresMerge`.
#[test]
fn encrypted_store_cross_process_stores_merge() {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(TOKEN_FILE_NAME);

    let process_a = KeyringTokenStore::new(ring.clone(), path.clone());
    let process_b = KeyringTokenStore::new(ring.clone(), path.clone());

    process_a
        .store_token("https://a.example/mcp", &token("a"))
        .expect("processA initial StoreToken");
    // Process B loads the same initial state before A writes again.
    process_b
        .get_token("https://a.example/mcp")
        .expect("processB load");
    process_a
        .store_token("https://c.example/mcp", &token("c"))
        .expect("processA second StoreToken");
    process_b
        .store_token("https://b.example/mcp", &token("b"))
        .expect("processB StoreToken");

    let fresh = KeyringTokenStore::new(ring, path);
    for (url, want) in [
        ("https://a.example/mcp", "a"),
        ("https://b.example/mcp", "b"),
        ("https://c.example/mcp", "c"),
    ] {
        let got = fresh.get_token(url).expect("GetToken");
        assert_eq!(got.access_token, want);
    }
}

/// Go `TestEncryptedStore_KeyringHoldsOnlyTheKey`: no matter how many
/// resource URLs are stored, the keyring holds exactly one item: the
/// encryption key. The tokens themselves live in the file, so macOS only
/// ever asks for permission on a single ACL.
#[test]
fn encrypted_store_keyring_holds_only_the_key() {
    let (store, ring, _dir) = new_test_store();

    for url in [
        "https://server-a.example/mcp",
        "https://server-b.example/mcp",
        "https://server-c.example/mcp",
    ] {
        store.store_token(url, &token("at")).expect("StoreToken");
    }

    let keys = ring.keys().expect("Keys");
    assert_eq!(
        keys,
        vec![ENCRYPTION_KEY_ITEM.to_string()],
        "expected single keyring item {ENCRYPTION_KEY_ITEM:?}, got {keys:?}"
    );
}

/// Go `TestEncryptedStore_FileIsNotPlaintext`: guards against accidentally
/// writing tokens in the clear — the access token must not be findable in
/// the file.
#[test]
fn encrypted_store_file_is_not_plaintext() {
    let (store, _ring, _dir) = new_test_store();

    const SECRET: &str = "super-secret-access-token-value";
    store
        .store_token("https://a.example/mcp", &token(SECRET))
        .expect("StoreToken");

    let data = std::fs::read(&store.file_path).expect("ReadFile");
    assert!(!data.is_empty(), "token file is empty");
    assert!(
        !data
            .windows(SECRET.len())
            .any(|window| window == SECRET.as_bytes()),
        "access token found in plaintext in the token file"
    );
}

/// Go `TestEncryptedStore_FilePermissions`: the token file is created with
/// owner-only permissions.
#[test]
fn encrypted_store_file_permissions() {
    let (store, _ring, _dir) = new_test_store();
    store
        .store_token("https://a.example/mcp", &token("x"))
        .expect("StoreToken");
    assert_owner_only(&store.file_path);
}

/// Go `TestEncryptedStore_LegacyBundleMigration`: tokens previously stored
/// in the single keyring bundle are folded into the encrypted file on first
/// load and the legacy keyring entry is cleaned up.
#[test]
fn encrypted_store_legacy_bundle_migration() {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(TOKEN_FILE_NAME);

    let bundle: BTreeMap<String, OAuthToken> = BTreeMap::from([
        (
            "https://legacy-a.example/mcp".to_string(),
            token("legacy-a"),
        ),
        (
            "https://legacy-b.example/mcp".to_string(),
            token("legacy-b"),
        ),
    ]);
    let data = serde_json::to_vec(&bundle).expect("marshal legacy bundle");
    ring.set(Item {
        key: LEGACY_BUNDLE_KEY.to_string(),
        data,
        ..Item::default()
    })
    .expect("seed legacy bundle");

    let store = KeyringTokenStore::new(ring.clone(), path.clone());
    for (url, want) in &bundle {
        let got = store.get_token(url).expect("GetToken");
        assert_eq!(got.access_token, want.access_token);
    }

    // The legacy bundle key must be gone; only the encryption key remains.
    let keys = ring.keys().expect("Keys");
    assert_eq!(
        keys,
        vec![ENCRYPTION_KEY_ITEM.to_string()],
        "expected only encryption key after migration, got {keys:?}"
    );

    // Tokens must now survive a reload purely from the file.
    let fresh = KeyringTokenStore::new(ring, path);
    assert!(
        fresh.get_token("https://legacy-a.example/mcp").is_ok(),
        "migrated token not readable after reload"
    );
}

/// Go `TestEncryptedStore_LegacyPerTokenMigration`: the oldest layout — one
/// keyring item per resource URL — is migrated and cleaned up.
#[test]
fn encrypted_store_legacy_per_token_migration() {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(TOKEN_FILE_NAME);

    let urls = [
        "https://legacy-a.example/mcp",
        "https://legacy-b.example/mcp",
    ];
    for url in urls {
        seed_legacy_token(&ring, url, &token(&format!("legacy-{url}")));
    }
    // Also seed the legacy index, which should be removed without becoming
    // a token entry.
    ring.set(Item {
        key: LEGACY_INDEX_KEY.to_string(),
        data: br#"["https://legacy-a.example/mcp"]"#.to_vec(),
        ..Item::default()
    })
    .expect("seed legacy index");

    let store = KeyringTokenStore::new(ring.clone(), path);
    for url in urls {
        let got = store.get_token(url).expect("GetToken");
        assert_eq!(got.access_token, format!("legacy-{url}"));
    }

    let keys = ring.keys().expect("Keys");
    assert_eq!(
        keys,
        vec![ENCRYPTION_KEY_ITEM.to_string()],
        "expected only encryption key after migration, got {keys:?}"
    );
}

/// Go `TestEncryptedStore_LegacyBundleWinsOverPerTokenMigration`.
#[test]
fn encrypted_store_legacy_bundle_wins_over_per_token_migration() {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join(TOKEN_FILE_NAME);
    const URL: &str = "https://legacy.example/mcp";

    seed_legacy_token(&ring, URL, &token("old-per-token"));
    let bundle_data = serde_json::to_vec(&BTreeMap::from([(URL.to_string(), token("new-bundle"))]))
        .expect("marshal legacy bundle");
    ring.set(Item {
        key: LEGACY_BUNDLE_KEY.to_string(),
        data: bundle_data,
        ..Item::default()
    })
    .expect("seed legacy bundle");

    let got = KeyringTokenStore::new(ring, path)
        .get_token(URL)
        .expect("GetToken");
    assert_eq!(got.access_token, "new-bundle", "want newer bundle token");
}

/// Go `TestEncryptedStore_MigrationKeepsLegacyOnPersistFailure`: the
/// regression test for the data-loss window — if the encrypted file cannot
/// be written, migration must NOT delete the legacy keyring entries, so a
/// later process can retry instead of leaving the user with no tokens.
#[test]
fn encrypted_store_migration_keeps_legacy_on_persist_failure() {
    let ring = Arc::new(ArrayKeyring::new());

    let bundle: BTreeMap<String, OAuthToken> = BTreeMap::from([(
        "https://legacy-a.example/mcp".to_string(),
        token("legacy-a"),
    )]);
    let data = serde_json::to_vec(&bundle).expect("marshal legacy bundle");
    ring.set(Item {
        key: LEGACY_BUNDLE_KEY.to_string(),
        data,
        ..Item::default()
    })
    .expect("seed legacy bundle");

    let dir = TempDir::new().expect("tempdir");
    let mut store = KeyringTokenStore::new(ring.clone(), dir.path().join(TOKEN_FILE_NAME));
    store.write = Arc::new(|_path: &Path, _data: &[u8]| -> anyhow::Result<()> {
        anyhow::bail!("simulated persist failure")
    });

    // The token is still served from the in-memory cache for this session.
    let got = store
        .get_token("https://legacy-a.example/mcp")
        .expect("GetToken after failed-persist migration");
    assert_eq!(got.access_token, "legacy-a");

    // The legacy bundle must still be in the keyring so the next process
    // can retry the migration.
    assert!(
        ring.get(LEGACY_BUNDLE_KEY).is_ok(),
        "legacy bundle must survive a failed persist so migration can retry"
    );
}

/// Go `TestEncryptedStore_StoreRefusesAfterUnreadableFile`: a token file
/// path under a regular file (ENOTDIR, deliberately NOT "not exist") must
/// make StoreToken refuse rather than overwrite anything.
#[test]
fn encrypted_store_store_refuses_after_unreadable_file() {
    let ring = Arc::new(ArrayKeyring::new());
    let dir = TempDir::new().expect("tempdir");
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"x").expect("write blocker");
    let store = KeyringTokenStore::new(ring, blocker.join(TOKEN_FILE_NAME));

    assert!(
        store
            .store_token("https://a.example/mcp", &token("a"))
            .is_err(),
        "StoreToken should refuse to overwrite after unreadable token file"
    );
}

/// Go `TestEncryptedStore_RemovePersists`: deleting a token rewrites the
/// file without it, so subsequent reads no longer see it even after the
/// in-memory cache is dropped.
#[test]
fn encrypted_store_remove_persists() {
    let (store, ring, _dir) = new_test_store();

    let url = "https://to-remove.example/mcp";
    store.store_token(url, &token("x")).expect("StoreToken");
    store.remove_token(url).expect("RemoveToken");

    let fresh = KeyringTokenStore::new(ring, store.file_path);
    assert!(
        fresh.get_token(url).is_err(),
        "expected GetToken to fail after RemoveToken"
    );
}

/// Go `TestEncryptedStore_CorruptFile`: a corrupt token file doesn't crash
/// callers — we treat it as empty and let the OAuth flow re-populate.
#[test]
fn encrypted_store_corrupt_file() {
    let (store, ring, _dir) = new_test_store();

    // Seed the encryption key by writing a real token first, then clobber
    // the file with garbage that won't decrypt.
    store
        .store_token("https://seed.example/mcp", &token("seed"))
        .expect("seed StoreToken");
    std::fs::write(&store.file_path, b"not-encrypted-garbage").expect("clobber file");

    let fresh = KeyringTokenStore::new(ring.clone(), store.file_path.clone());
    assert!(
        fresh.get_token("https://anything.example/mcp").is_err(),
        "expected GetToken to report missing token"
    );

    // StoreToken on top of a corrupt file should overwrite it.
    fresh
        .store_token("https://anything.example/mcp", &token("fresh"))
        .expect("StoreToken after corrupt file");
    let got = fresh
        .get_token("https://anything.example/mcp")
        .expect("GetToken after recovery");
    assert_eq!(got.access_token, "fresh");
}

/// Go `TestEncryptedStore_ListReturnsAllEntries`: exercises the list
/// helper used by `agent debug oauth list`.
#[test]
fn encrypted_store_list_returns_all_entries() {
    let (store, ring, _dir) = new_test_store();

    store
        .store_token("https://a.example/mcp", &token("a"))
        .expect("StoreToken");
    store
        .store_token("https://b.example/mcp", &token("b"))
        .expect("StoreToken");

    // Reload from the ring + file (mirroring what a fresh process would do).
    let entries = KeyringTokenStore::new(ring, store.file_path)
        .list_oauth_tokens()
        .expect("keyring store is a lister");
    assert_eq!(entries.len(), 2, "expected 2 entries, got {:?}", entries);
    let mut by_url = BTreeMap::new();
    for entry in &entries {
        by_url.insert(entry.resource_url.clone(), entry.token.access_token.clone());
    }
    assert_eq!(by_url["https://a.example/mcp"], "a");
    assert_eq!(by_url["https://b.example/mcp"], "b");
}

/// Go `TestEncryptedStore_KeyringFailureIsCachedOnce`: a keyring failure
/// does not turn into an avalanche of repeated prompts — load() marks the
/// cache as loaded eagerly so a denied access surfaces once per process,
/// not once per token operation.
#[test]
fn encrypted_store_keyring_failure_is_cached_once() {
    let ring = Arc::new(FailingKeyring {
        get_err: "simulated denied access",
    });
    let dir = TempDir::new().expect("tempdir");
    let store = KeyringTokenStore::new(ring, dir.path().join(TOKEN_FILE_NAME));

    assert!(
        store.get_token("https://a.example/mcp").is_err(),
        "expected GetToken to report missing token after denied keyring access"
    );
    assert!(
        store.get_token("https://b.example/mcp").is_err(),
        "expected GetToken to report missing token after denied keyring access"
    );
}

/// Go `TestSecureBackendsExcludeGenericFile`: the generic "file" and "pass"
/// backends must never be in the secure list, or openKeyring would silently
/// return a half-broken backend instead of an error the caller can fall
/// back from.
#[test]
fn secure_backends_exclude_generic_file() {
    for backend in SECURE_BACKENDS {
        assert_ne!(
            backend,
            BackendType::File,
            "secureBackends must not contain the generic File backend"
        );
        assert_ne!(
            backend,
            BackendType::Pass,
            "secureBackends must not contain the generic Pass backend"
        );
    }
}

/// Go `TestOpenFileKeyring_Persists`: the file-backed fallback used inside
/// a sandbox actually persists an item to disk and survives a reopen, so
/// tokens don't vanish between runs.
#[test]
fn open_file_keyring_persists() {
    let dir = TempDir::new().expect("tempdir");
    let keyring_dir = dir.path().join(FALLBACK_KEYRING_DIR);

    let ring = open_file_keyring(&keyring_dir)
        .expect("openFileKeyring")
        .expect("file keyring available");
    ring.set(Item {
        key: ENCRYPTION_KEY_ITEM.to_string(),
        data: b"secret".to_vec(),
        ..Item::default()
    })
    .expect("Set");

    let reopened = open_file_keyring(&keyring_dir)
        .expect("reopen openFileKeyring")
        .expect("file keyring available");
    let item = reopened.get(ENCRYPTION_KEY_ITEM).expect("Get after reopen");
    assert_eq!(item.data, b"secret");
}

/// Go `TestFileKeyringBackedStore_PersistsAcrossReload`: the full fallback
/// path a sandbox would take — a KeyringTokenStore backed by the file
/// keyring must round-trip tokens across a simulated process restart.
#[test]
fn file_keyring_backed_store_persists_across_reload() {
    let root = TempDir::new().expect("tempdir");
    let keyring_dir = root.path().join(FALLBACK_KEYRING_DIR);
    let token_path = root.path().join(TOKEN_FILE_NAME);

    let ring = open_file_keyring(&keyring_dir)
        .expect("openFileKeyring")
        .expect("file keyring available");

    const URL: &str = "https://mcp.notion.com/sse";
    KeyringTokenStore::new(ring, token_path.clone())
        .store_token(URL, &token("notion-token"))
        .expect("StoreToken");

    let reopened = open_file_keyring(&keyring_dir)
        .expect("reopen openFileKeyring")
        .expect("file keyring available");
    let got = KeyringTokenStore::new(reopened, token_path)
        .get_token(URL)
        .expect("GetToken after reload");
    assert_eq!(got.access_token, "notion-token");
}

/// Go `TestFileKeyringPassphrase_RandomAndPersistent`: the file-keyring
/// passphrase is generated randomly on first use, persisted with
/// owner-only permissions, and reused on subsequent calls — so it is unique
/// per install rather than a hardcoded constant baked into the binary.
#[test]
fn file_keyring_passphrase_random_and_persistent() {
    let root = TempDir::new().expect("tempdir");
    let dir_a = root.path().join(FALLBACK_KEYRING_DIR);
    ensure_private_dir(&dir_a).expect("ensurePrivateDir");

    let first = file_keyring_passphrase(&dir_a).expect("fileKeyringPassphrase");
    assert!(!first.is_empty(), "passphrase must not be empty");

    // A second call in the same dir must reuse the persisted passphrase.
    let second = file_keyring_passphrase(&dir_a).expect("fileKeyringPassphrase (reuse)");
    assert_eq!(second, first, "passphrase changed across calls");

    // The passphrase file must be owner-only.
    assert_owner_only(&dir_a.join(FALLBACK_PASSPHRASE_FILE));

    // A different install dir must get a different passphrase.
    let other_root = TempDir::new().expect("tempdir");
    let dir_b = other_root.path().join(FALLBACK_KEYRING_DIR);
    ensure_private_dir(&dir_b).expect("ensurePrivateDir");
    let other = file_keyring_passphrase(&dir_b).expect("fileKeyringPassphrase (dirB)");
    assert_ne!(
        other, first,
        "two independent installs must not share a passphrase"
    );
}

/// Go `TestBuildDefaultStore_PrefersNativeKeyring`: the native keyring is
/// used when it opens successfully, without ever consulting the fallback.
#[test]
fn build_default_store_prefers_native_keyring() {
    let native: Arc<dyn Keyring> = Arc::new(ArrayKeyring::new());
    let fallback_called = AtomicBool::new(false);

    let dir = TempDir::new().expect("tempdir");
    let store = build_default_store(
        dir.path(),
        || Ok(Some(native.clone())),
        |_dir: &Path| {
            fallback_called.store(true, Ordering::SeqCst);
            anyhow::bail!("should not be called")
        },
    );

    assert!(
        store.as_any().is::<KeyringTokenStore>(),
        "expected *KeyringTokenStore"
    );
    assert!(
        !fallback_called.load(Ordering::SeqCst),
        "fallback keyring must not be opened when the native keyring succeeds"
    );
}

/// Go `TestBuildDefaultStore_FallsBackToFileKeyring`: when the native
/// keyring is unavailable (as inside a sandbox), the file-backed keyring is
/// used — the regression path for issue #3037.
#[test]
fn build_default_store_falls_back_to_file_keyring() {
    let fallback: Arc<dyn Keyring> = Arc::new(ArrayKeyring::new());
    let got_dir = Mutex::new(None::<PathBuf>);

    let dir = TempDir::new().expect("tempdir");
    let store = build_default_store(
        dir.path(),
        || anyhow::bail!("no OS keyring"),
        |path: &Path| {
            *got_dir.lock().unwrap() = Some(path.to_path_buf());
            Ok(Some(fallback.clone()))
        },
    );

    let ks = store
        .as_any()
        .downcast_ref::<KeyringTokenStore>()
        .expect("expected *KeyringTokenStore");
    assert!(
        Arc::ptr_eq(&ks.ring, &fallback),
        "expected the store to be backed by the fallback keyring"
    );
    let got_dir = got_dir
        .lock()
        .unwrap()
        .clone()
        .expect("fallback opener called");
    assert_eq!(
        got_dir.file_name().and_then(|name| name.to_str()),
        Some(FALLBACK_KEYRING_DIR)
    );
}

/// Go `TestBuildDefaultStore_FallsBackToMemory`: the last-resort in-memory
/// store is used when neither keyring backend can be opened.
#[test]
fn build_default_store_falls_back_to_memory() {
    let dir = TempDir::new().expect("tempdir");
    let store = build_default_store(
        dir.path(),
        || anyhow::bail!("no OS keyring"),
        |_dir: &Path| anyhow::bail!("no file keyring"),
    );

    assert!(
        !store.as_any().is::<KeyringTokenStore>(),
        "expected in-memory store, got *KeyringTokenStore"
    );
}

/// Go `TestBuildDefaultStore_NilRingFallsThrough`: an opener returning
/// `Ok(None)` (Go's `(nil, nil)`) must be treated like an error and fall
/// through to the next tier rather than constructing a store that panics on
/// first use.
#[test]
fn build_default_store_nil_ring_falls_through() {
    let fallback: Arc<dyn Keyring> = Arc::new(ArrayKeyring::new());

    let dir = TempDir::new().expect("tempdir");
    // Native opener returns Ok(None): must not be used, must fall through.
    let store = build_default_store(
        dir.path(),
        || Ok(None),
        |_dir: &Path| Ok(Some(fallback.clone())),
    );
    let ks = store
        .as_any()
        .downcast_ref::<KeyringTokenStore>()
        .expect("expected *KeyringTokenStore");
    assert!(
        Arc::ptr_eq(&ks.ring, &fallback),
        "a nil native ring must fall through to the fallback keyring"
    );

    // Both openers return Ok(None): must land on the in-memory store.
    let mem_store = build_default_store(dir.path(), || Ok(None), |_dir: &Path| Ok(None));
    assert!(
        !mem_store.as_any().is::<KeyringTokenStore>(),
        "a nil fallback ring must fall through to the in-memory store"
    );
}

/// Go `TestKeyringTokenStore_ConcurrentAccess`: the store's thread-safety
/// contract — its mutex protects the cache/key/loaded fields against
/// concurrent GetToken/StoreToken/RemoveToken calls. The op count is kept
/// small on purpose. (Go notes `-race` for it to be meaningful; Rust's
/// equivalent is `cargo +nightly test -- -Zmiri` / TSAN builds, out of
/// scope for the standard gate.)
#[test]
fn keyring_token_store_concurrent_access() {
    let (store, _ring, _dir) = new_test_store();
    let store = Arc::new(store);

    const NUM_WORKERS: u8 = 3;
    const NUM_OPERATIONS: u8 = 10;

    std::thread::scope(|scope| {
        for i in 0..NUM_WORKERS {
            let store_reader = store.clone();
            scope.spawn(move || {
                let url = format!("https://server-{i}.example/mcp");
                for _ in 0..NUM_OPERATIONS {
                    let _ = store_reader.get_token(&url);
                }
            });
            let store_writer = store.clone();
            scope.spawn(move || {
                let url = format!("https://server-{i}.example/mcp");
                for j in 0..NUM_OPERATIONS {
                    let _ = store_writer.store_token(&url, &token(&format!("token-{i}-{j}")));
                }
            });
            let store_remover = store.clone();
            scope.spawn(move || {
                let url = format!("https://server-{i}.example/mcp");
                for _ in 0..NUM_OPERATIONS {
                    let _ = store_remover.remove_token(&url);
                }
            });
        }
    });

    // The store must still be usable after the concurrent churn.
    let _ = store.list_oauth_tokens();
}

// ---- security additions (mgr-c), beyond the 30 Go tests ----

/// File-keyring item files are created owner-only (0600): the sealed item
/// must never be world-readable, mirroring the token-file permission test
/// for the fallback backend.
#[test]
fn file_keyring_items_are_owner_only() {
    let dir = TempDir::new().expect("tempdir");
    let keyring_dir = dir.path().join(FALLBACK_KEYRING_DIR);
    let ring = open_file_keyring(&keyring_dir)
        .expect("openFileKeyring")
        .expect("file keyring available");
    ring.set(Item {
        key: "oauth:secret-item".to_string(),
        data: b"secret-value".to_vec(),
        ..Item::default()
    })
    .expect("Set");

    let item_path = keyring_dir.join(hex::encode("oauth:secret-item"));
    assert!(item_path.exists(), "item file should exist");
    assert_owner_only(&item_path);
    // The passphrase file is owner-only too.
    assert_owner_only(&keyring_dir.join(FALLBACK_PASSPHRASE_FILE));
}

/// Reads of corrupt fallback-backend files must error, never panic or
/// silently succeed: a garbage item file is rejected by decrypt, and an
/// empty passphrase file is rejected on open.
#[test]
fn file_keyring_corrupt_file_reads_error() {
    let dir = TempDir::new().expect("tempdir");
    let keyring_dir = dir.path().join(FALLBACK_KEYRING_DIR);
    let ring = open_file_keyring(&keyring_dir)
        .expect("openFileKeyring")
        .expect("file keyring available");
    ring.set(Item {
        key: "oauth:item".to_string(),
        data: b"x".to_vec(),
        ..Item::default()
    })
    .expect("Set");

    // Clobber the sealed item with garbage: Get must report a decrypt
    // failure, not return the garbage or crash.
    let item_path = keyring_dir.join(hex::encode("oauth:item"));
    std::fs::write(&item_path, b"not-encrypted-garbage").expect("clobber item");
    let err = ring.get("oauth:item").expect_err("corrupt item must error");
    assert!(
        err.to_string().contains("decrypt"),
        "unexpected error: {err}"
    );

    // An empty passphrase file must be rejected on open. (map to () so
    // expect_err's Debug bound sees a Debuggable Ok type.)
    std::fs::write(keyring_dir.join(FALLBACK_PASSPHRASE_FILE), b"").expect("empty passphrase");
    let err = open_file_keyring(&keyring_dir)
        .map(|_| ())
        .expect_err("empty passphrase must error");
    assert!(
        err.to_string().contains("passphrase is empty"),
        "unexpected error: {err}"
    );
}
