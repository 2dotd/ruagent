//! Port of docker-agent `pkg/tools/mcp/keyringstore`: OAuth tokens are
//! encrypted with AES-256-GCM and written to a single file on disk; the
//! encryption key is the only thing kept in the OS keyring.
//!
//! This split solves two problems that the previous "everything in one
//! keyring item" layout could not solve at once:
//!
//! - Size: keyring backends cap item size (Windows Credential Manager at
//!   2560 bytes, the Linux kernel keyring at a per-user quota). A bundle of
//!   several multi-kilobyte OAuth tokens easily blows past that. The key we
//!   store is a fixed 32 bytes, so it always fits; the unbounded token blob
//!   lives in a file instead.
//! - Prompts: on macOS each keychain item carries its own ACL, so N items
//!   means N permission prompts (and re-prompts whenever the binary's
//!   signature changes). Keeping exactly one keyring item collapses that to
//!   a single prompt — and a single "Always Allow" — no matter how many MCP
//!   servers the user authorizes.
//!
//! Deviations from Go (docs/port/keyringstore.md):
//! - The `keyring` backends are third-party (99designs/keyring). The OS
//!   native backends (Windows Credential Manager, macOS Keychain, Secret
//!   Service, KWallet, keyctl) are not ported; [`open_keyring`] mirrors
//!   Go's `ErrNoAvailImpl` so [`build_default_store`] falls through to the
//!   self-contained file-backed keyring — exactly the sandbox path Go
//!   exercises. `SECURE_BACKENDS` + its test land verbatim for the
//!   follow-up slice.
//! - Go's `errors.Is(err, keyring.ErrKeyNotFound)` → `KeyNotFound` downcast.
//! - Go's `testing.Testing()` → `cfg!(test)` (same effect: the process-wide
//!   default store is in-memory under `cargo test`).
//! - Opener signatures return `Ok(None)` for Go's `(nil, nil)` (Rust has no
//!   nil trait value); [`build_default_store`] treats both like an error.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once, OnceLock};

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};

use crate::oauthflow::OAuthToken;
use crate::tokenstore::{
    new_in_memory_token_store, set_default_token_store_factory, OAuthTokenEntry, OAuthTokenStore,
};

mod filekeyring;
mod lock;

#[cfg(test)]
mod tests;

/// Go `keyringServiceName`. Only the (not-yet-ported) native backends and
/// the file-backend `Config` consume it; kept for the follow-up slice.
pub const KEYRING_SERVICE_NAME: &str = "docker-agent-oauth";

/// Go `encryptionKeyItem`: the single keyring item we read/write — the
/// AES-256 key that seals the on-disk token file.
const ENCRYPTION_KEY_ITEM: &str = "oauth:encryption-key";
const ENCRYPTION_KEY_SIZE: usize = 32; // AES-256

/// Go `tokenFileName`: the encrypted token bundle, stored under the config
/// dir alongside other agent state.
const TOKEN_FILE_NAME: &str = "mcp-oauth-tokens.enc";

/// Go `fallbackKeyringDir` / `fallbackPassphraseFile`: the file-backed
/// keyring used when no OS-native credential store is available (e.g.
/// inside a sandbox). It lives under the config dir next to the encrypted
/// token file; the passphrase lives inside the keyring dir, behind the same
/// 0700 boundary.
const FALLBACK_KEYRING_DIR: &str = "mcp-oauth-keyring";
const FALLBACK_PASSPHRASE_FILE: &str = "passphrase";

/// Legacy keyring keys from the previous "bundle in the keyring" layout.
/// Migrated into the encrypted file on first load, then removed.
const LEGACY_BUNDLE_KEY: &str = "oauth:tokens";
const LEGACY_TOKEN_PREFIX: &str = "oauth:";
const LEGACY_INDEX_KEY: &str = "oauth:_index";

/// Go `keyring.BackendType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendType {
    WinCred,
    Keychain,
    SecretService,
    KWallet,
    KeyCtl,
    File,
    Pass,
}

/// Go `secureBackends`: the OS-native credential stores we trust. The
/// generic "file" and "pass" backends are deliberately excluded: their
/// openers succeed unconditionally, so leaving them in would mask a missing
/// OS keyring (e.g. inside a sandbox) and defer the failure to the first
/// Get/Set, where it surfaces as an opaque backend error. Excluding them
/// lets [`open_keyring`] return an error we can fall back from.
pub const SECURE_BACKENDS: [BackendType; 5] = [
    BackendType::WinCred,
    BackendType::Keychain,
    BackendType::SecretService,
    BackendType::KWallet,
    BackendType::KeyCtl,
];

/// Go `keyring.Item` (99designs/keyring).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Item {
    pub key: String,
    pub data: Vec<u8>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// Go `keyring.Keyring` — the subset of the interface keyringstore
/// exercises. (`GetMetadata` is omitted: unused here and it has no analogue
/// in the fallback backends — docs/port/keyringstore.md.)
pub trait Keyring: Send + Sync {
    /// Go `Get`; missing key → [`KeyNotFound`].
    fn get(&self, key: &str) -> anyhow::Result<Item>;
    /// Go `Set`.
    fn set(&self, item: Item) -> anyhow::Result<()>;
    /// Go `Remove`.
    fn remove(&self, key: &str) -> anyhow::Result<()>;
    /// Go `Keys`.
    fn keys(&self) -> anyhow::Result<Vec<String>>;
}

/// Go `keyring.ErrKeyNotFound`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyNotFound;

impl std::fmt::Display for KeyNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The specified item could not be found in the keyring")
    }
}

impl std::error::Error for KeyNotFound {}

/// Go `errors.Is(err, keyring.ErrKeyNotFound)`.
fn is_key_not_found(err: &anyhow::Error) -> bool {
    err.downcast_ref::<KeyNotFound>().is_some()
}

/// Go `keyring.NewArrayKeyring(nil)`: in-memory keyring used by tests and
/// injected by the [`build_default_store`] tests.
#[derive(Default)]
pub struct ArrayKeyring {
    items: Mutex<BTreeMap<String, Item>>,
}

impl ArrayKeyring {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Keyring for ArrayKeyring {
    fn get(&self, key: &str) -> anyhow::Result<Item> {
        lock_items(&self.items)
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow::Error::new(KeyNotFound))
    }

    fn set(&self, item: Item) -> anyhow::Result<()> {
        lock_items(&self.items).insert(item.key.clone(), item);
        Ok(())
    }

    fn remove(&self, key: &str) -> anyhow::Result<()> {
        lock_items(&self.items).remove(key);
        Ok(())
    }

    fn keys(&self) -> anyhow::Result<Vec<String>> {
        Ok(lock_items(&self.items).keys().cloned().collect())
    }
}

// Poison-tolerant (house precedent: tokenstore::lock_defaults).
fn lock_items(
    items: &Mutex<BTreeMap<String, Item>>,
) -> std::sync::MutexGuard<'_, BTreeMap<String, Item>> {
    items
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Go `write func(string, []byte) error` — injectable so tests can
/// simulate a persist failure (docs/port/keyringstore.md).
type WriteTokenFile = Arc<dyn Fn(&Path, &[u8]) -> anyhow::Result<()> + Send + Sync>;

/// Everything Go guards with `s.mu` (`cache`/`key`/`loaded`/`loadErr`).
struct State {
    cache: BTreeMap<String, OAuthToken>,
    /// Cached encryption key; fetched from the keyring once.
    key: Option<Vec<u8>>,
    loaded: bool,
    /// Go `loadErr error`; stored as a formatted string because
    /// `anyhow::Error` is not Clone and the error is re-raised on every
    /// Store/Remove while the load failure persists.
    load_err: Option<String>,
}

/// Go `KeyringTokenStore`: keeps OAuth tokens in memory, sealing them to
/// disk with a key held in the OS keyring. The keyring is touched at most
/// once per process (to fetch or create the key), so the user's "Always
/// Allow" decision keeps applying to refreshes and to newly authorized
/// servers.
pub struct KeyringTokenStore {
    ring: Arc<dyn Keyring>,
    file_path: PathBuf,
    write: WriteTokenFile,
    state: Mutex<State>,
}

impl KeyringTokenStore {
    /// Go `newKeyringTokenStore`: wraps a keyring and an on-disk file path
    /// with the encrypt-and-cache store. Used by tests to inject an
    /// [`ArrayKeyring`] and a temp file.
    fn new(ring: Arc<dyn Keyring>, file_path: PathBuf) -> Self {
        Self {
            ring,
            file_path,
            write: Arc::new(write_token_file),
            state: Mutex::new(State {
                cache: BTreeMap::new(),
                key: None,
                loaded: false,
                load_err: None,
            }),
        }
    }

    // Poison-tolerant (Go's sync.Mutex survives panics; house precedent:
    // tokenstore::lock_defaults).
    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Go `load`: decrypts the on-disk token file on first use and caches
    /// it. Subsequent calls are no-ops, so methods can call `load` at the
    /// top of every operation without re-touching the keyring. Failures are
    /// logged but not propagated — an empty in-memory cache lets the OAuth
    /// flow re-populate fresh tokens, and marking the cache loaded eagerly
    /// keeps a denied keyring access from snowballing into a prompt on
    /// every call.
    fn load(&self, state: &mut State) {
        if state.loaded {
            return;
        }
        state.loaded = true;

        match std::fs::read(&self.file_path) {
            Ok(data) => match self.encryption_key(state) {
                Err(err) => {
                    tracing::warn!(error = %err, "Failed to obtain OAuth encryption key; using in-memory cache for this process");
                }
                Ok(key) => {
                    if let Err(err) = self.decrypt_into(&key, &data, state) {
                        tracing::warn!(error = %err, "OAuth token file is corrupt; starting fresh");
                        state.cache = BTreeMap::new();
                    }
                }
            },
            // Go: `errors.Is(err, os.ErrNotExist)`. ENOTDIR (path under a
            // regular file) is deliberately NOT "not exist" — it lands in
            // the default branch and blocks Store/Remove.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Possibly an upgrade from an older keyring-only layout.
                // Best-effort migration; failures here are silent so an
                // upgrade is never worse than a fresh install.
                self.migrate_legacy_locked(state);
            }
            Err(err) => {
                state.load_err = Some(format!("failed to read OAuth token file: {err}"));
                tracing::warn!(error = %err, "Failed to read OAuth token file; refusing to overwrite it");
            }
        }
    }

    /// Go `encryptionKey`: fetches the AES key from the keyring, generating
    /// and persisting a fresh one the first time. The key is cached in
    /// memory after the first call, so the keyring is touched at most once
    /// per process.
    fn encryption_key(&self, state: &mut State) -> anyhow::Result<Vec<u8>> {
        if let Some(key) = &state.key {
            return Ok(key.clone());
        }

        match self.ring.get(ENCRYPTION_KEY_ITEM) {
            Ok(item) => {
                if item.data.len() != ENCRYPTION_KEY_SIZE {
                    anyhow::bail!("stored encryption key has wrong size {}", item.data.len());
                }
                state.key = Some(item.data.clone());
                Ok(item.data)
            }
            Err(err) if is_key_not_found(&err) => {
                let mut key = vec![0u8; ENCRYPTION_KEY_SIZE];
                SystemRandom::new()
                    .fill(&mut key)
                    .map_err(|err| anyhow::anyhow!("failed to generate encryption key: {err}"))?;
                self.ring
                    .set(Item {
                        key: ENCRYPTION_KEY_ITEM.to_string(),
                        data: key.clone(),
                        label: "Docker Agent OAuth Encryption Key".to_string(),
                        description: String::new(),
                    })
                    .map_err(|err| anyhow::anyhow!("failed to store encryption key: {err}"))?;
                state.key = Some(key.clone());
                Ok(key)
            }
            Err(err) => Err(err),
        }
    }

    /// Go `decryptInto`: decrypts data into `state.cache`. The nonce is
    /// prepended to the ciphertext.
    fn decrypt_into(&self, key: &[u8], data: &[u8], state: &mut State) -> anyhow::Result<()> {
        let plaintext = open(key, data)?;
        let cache: BTreeMap<String, OAuthToken> = serde_json::from_slice(&plaintext)
            .map_err(|err| anyhow::anyhow!("failed to unmarshal token bundle: {err}"))?;
        state.cache = cache;
        Ok(())
    }

    /// Go `migrateLegacyLocked`: folds tokens written by the previous
    /// keyring-only layouts (the single "oauth:tokens" bundle, or the even
    /// older per-resource items) into `state.cache`, persists them to the
    /// encrypted file, and only then removes the legacy keyring entries.
    ///
    /// The persist-before-delete ordering is deliberate: if the file write
    /// fails we leave the legacy entries untouched so the next process can
    /// retry, rather than deleting the only copy of the user's tokens. The
    /// in-memory cache is still populated so the current session keeps
    /// working.
    fn migrate_legacy_locked(&self, state: &mut State) {
        let _lock = match lock::lock_token_file(&self.file_path) {
            Ok(guard) => guard,
            Err(err) => {
                tracing::warn!(error = %err, "Failed to lock OAuth token file for migration; leaving legacy keyring entries in place for retry");
                return;
            }
        };

        if let Err(err) = self.reload_from_disk_locked(state) {
            tracing::warn!(error = %err, "Failed to reload OAuth token file during migration; leaving legacy keyring entries in place for retry");
            return;
        }

        let legacy_keys = self.collect_legacy_tokens_locked(state);
        if legacy_keys.is_empty() {
            return;
        }

        if let Err(err) = self.persist_locked(state) {
            tracing::warn!(error = %err, "Failed to persist migrated OAuth tokens; leaving legacy keyring entries in place for retry");
            return;
        }
        tracing::debug!(count = state.cache.len(), "Migrated legacy OAuth tokens");

        for key in &legacy_keys {
            let _ = self.ring.remove(key);
        }
    }

    /// Go `collectLegacyTokensLocked`: reads tokens from both legacy
    /// keyring layouts into `state.cache` and returns the keyring keys that
    /// should be removed once the migration has been safely persisted. It
    /// does not mutate the keyring.
    fn collect_legacy_tokens_locked(&self, state: &mut State) -> Vec<String> {
        let mut legacy_keys: Vec<String> = Vec::new();
        let mut legacy_tokens: BTreeMap<String, OAuthToken> = BTreeMap::new();

        // Oldest legacy layout: one keyring item per resource URL.
        if let Ok(keys) = self.ring.keys() {
            for key in keys {
                if key == LEGACY_INDEX_KEY {
                    legacy_keys.push(key);
                    continue;
                }
                if key == LEGACY_BUNDLE_KEY
                    || key == ENCRYPTION_KEY_ITEM
                    || !key.starts_with(LEGACY_TOKEN_PREFIX)
                {
                    continue;
                }

                let item = match self.ring.get(&key) {
                    Ok(item) => item,
                    Err(_) => continue,
                };
                let token: OAuthToken = match serde_json::from_slice(&item.data) {
                    Ok(token) => token,
                    Err(_) => continue,
                };
                let url = key
                    .strip_prefix(LEGACY_TOKEN_PREFIX)
                    .expect("prefix checked above");
                legacy_tokens.insert(url.to_string(), token);
                legacy_keys.push(key);
            }
        }

        // Newer legacy layout: a single JSON bundle under one keyring item.
        // It intentionally wins over per-resource items for the same URL.
        if let Ok(item) = self.ring.get(LEGACY_BUNDLE_KEY) {
            if let Ok(bundle) = serde_json::from_slice::<BTreeMap<String, OAuthToken>>(&item.data) {
                legacy_tokens.extend(bundle);
            }
            legacy_keys.push(LEGACY_BUNDLE_KEY.to_string());
        }

        // The encrypted file is the newest source of truth. Legacy tokens
        // only fill gaps, which prevents a stale legacy entry from
        // overwriting a token another process just persisted while this
        // process was starting.
        for (url, token) in legacy_tokens {
            state.cache.entry(url).or_insert(token);
        }
        legacy_keys
    }

    /// Go `persistLocked`: encrypts the in-memory bundle and writes it
    /// atomically to disk.
    fn persist_locked(&self, state: &mut State) -> anyhow::Result<()> {
        let key = self.encryption_key(state)?;

        let plaintext = serde_json::to_vec(&state.cache)
            .map_err(|err| anyhow::anyhow!("failed to marshal token bundle: {err}"))?;

        let sealed = seal(&key, &plaintext)?;

        ensure_private_dir(parent_dir(&self.file_path))?;
        (self.write)(&self.file_path, &sealed)
    }

    /// Go `reloadFromDiskLocked`: refreshes `state.cache` from the
    /// encrypted file while the caller holds both the state lock and the
    /// cross-process file lock. A missing file is not an error; a corrupt
    /// file is treated as empty so `StoreToken` can recover by writing a
    /// fresh encrypted bundle.
    fn reload_from_disk_locked(&self, state: &mut State) -> anyhow::Result<()> {
        let data = match std::fs::read(&self.file_path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(anyhow::anyhow!("failed to read OAuth token file: {err}")),
        };
        let key = self.encryption_key(state)?;
        if let Err(err) = self.decrypt_into(&key, &data, state) {
            tracing::warn!(error = %err, "OAuth token file is corrupt; overwriting with fresh token bundle");
            state.cache = BTreeMap::new();
        }
        Ok(())
    }
}

impl OAuthTokenStore for KeyringTokenStore {
    /// Go `GetToken`.
    fn get_token(&self, resource_url: &str) -> anyhow::Result<OAuthToken> {
        let mut state = self.lock_state();
        self.load(&mut state);

        state
            .cache
            .get(resource_url)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no token found for resource: {resource_url}"))
    }

    /// Go `StoreToken`.
    fn store_token(&self, resource_url: &str, token: &OAuthToken) -> anyhow::Result<()> {
        let mut state = self.lock_state();
        self.load(&mut state);
        if let Some(msg) = state.load_err.clone() {
            anyhow::bail!("{msg}");
        }

        let _lock = lock::lock_token_file(&self.file_path)?;
        self.reload_from_disk_locked(&mut state)?;

        state.cache.insert(resource_url.to_string(), token.clone());
        self.persist_locked(&mut state)
    }

    /// Go `RemoveToken`.
    fn remove_token(&self, resource_url: &str) -> anyhow::Result<()> {
        let mut state = self.lock_state();
        self.load(&mut state);
        if let Some(msg) = state.load_err.clone() {
            anyhow::bail!("{msg}");
        }

        let _lock = lock::lock_token_file(&self.file_path)?;
        self.reload_from_disk_locked(&mut state)?;

        if !state.cache.contains_key(resource_url) {
            return Ok(());
        }
        state.cache.remove(resource_url);
        self.persist_locked(&mut state)
    }

    /// Go `ListOAuthTokens` — the `oauthTokenLister` capability: a
    /// snapshot of all stored tokens.
    fn list_oauth_tokens(&self) -> Option<Vec<OAuthTokenEntry>> {
        let mut state = self.lock_state();
        self.load(&mut state);

        Some(
            state
                .cache
                .iter()
                .map(|(url, token)| OAuthTokenEntry {
                    resource_url: url.clone(),
                    token: token.clone(),
                })
                .collect(),
        )
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Go `newGCM`: AES-256-GCM over the 32-byte key.
fn new_gcm(key: &[u8]) -> anyhow::Result<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key)
        .map(LessSafeKey::new)
        .map_err(|err| anyhow::anyhow!("failed to create cipher: {err}"))
}

/// Go `gcm.Seal(nonce, nonce, plaintext, nil)`: `nonce || ciphertext ||
/// tag` with a fresh random nonce. The nonce is prepended *after* the
/// payload is sealed — ring encrypts the whole `in_out` buffer in place,
/// so the nonce must not be inside it yet (Go's Seal likewise encrypts
/// only the plaintext).
fn seal(key: &[u8], plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
    let gcm = new_gcm(key)?;
    let mut nonce = [0u8; ring::aead::NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|err| anyhow::anyhow!("failed to generate nonce: {err}"))?;
    let mut in_out = Vec::with_capacity(plaintext.len() + ring::aead::MAX_TAG_LEN);
    in_out.extend_from_slice(plaintext);
    // ring encrypts the payload in place and returns the 16-byte tag
    // separately — the caller appends it (Go's gcm.Seal returns
    // nonce || ciphertext || tag in one buffer).
    let tag = gcm
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut in_out,
        )
        .map_err(|err| anyhow::anyhow!("failed to seal token file: {err}"))?;
    let mut sealed = Vec::with_capacity(nonce.len() + in_out.len() + tag.as_ref().len());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&in_out);
    sealed.extend_from_slice(tag.as_ref());
    Ok(sealed)
}

/// Go `gcm.Open`: splits the prepended nonce, decrypts, returns plaintext.
fn open(key: &[u8], data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let gcm = new_gcm(key)?;
    if data.len() < ring::aead::NONCE_LEN {
        anyhow::bail!("token file too short");
    }
    let (nonce, ciphertext) = data.split_at(ring::aead::NONCE_LEN);
    let nonce =
        Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow::anyhow!("invalid nonce"))?;
    let mut in_out = ciphertext.to_vec();
    let plaintext = gcm
        .open_in_place(nonce, Aad::empty(), &mut in_out)
        .map_err(|_| anyhow::anyhow!("failed to decrypt token file"))?;
    Ok(plaintext.to_vec())
}

/// Go `filepath.Dir`: "." for a bare file name.
fn parent_dir(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// Go `ensurePrivateDir`: owner-only directory for token material.
fn ensure_private_dir(dir: &Path) -> anyhow::Result<()> {
    create_dir_0700(dir)
        .map_err(|err| anyhow::anyhow!("failed to create token directory: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Directory needs the execute bit; 0700 is owner-only.
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|err| anyhow::anyhow!("failed to secure token directory: {err}"))?;
    }
    Ok(())
}

/// Go `os.MkdirAll(dir, 0o700)`: existing directories keep their mode;
/// only newly created ones get 0o700 (umask-adjusted, as in Go). Same
/// helper as `ruagent_platform::cache`.
fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Go `writeTokenFile` (the default `write` target).
fn write_token_file(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    ensure_private_dir(parent_dir(path))?;
    Ok(ruagent_support::atomicfile::write(path, data, 0o600)?)
}

/// Go `openKeyring`: opens the OS-native keyring restricted to
/// [`SECURE_BACKENDS`] with the Keychain trust/sync/accessibility options.
///
/// Deviation: the native backends are not ported yet
/// (docs/port/keyringstore.md), so this mirrors Go's `ErrNoAvailImpl` and
/// [`build_default_store`] falls through to the file keyring — exactly the
/// sandbox path Go exercises.
fn open_keyring() -> anyhow::Result<Option<Arc<dyn Keyring>>> {
    anyhow::bail!("Specified keyring backend not available")
}

/// Go `buildDefaultStore`: resolves the token store backend in order of
/// preference: the OS-native keyring, then a file-backed keyring under
/// `config_dir`, then an in-memory store. The keyring openers are injected
/// so the fallback ordering can be exercised in tests without touching a
/// real OS credential store.
///
/// Deviation: openers return `Ok(None)` for Go's `(nil, nil)`; both are
/// treated like an error and fall through (docs/port/keyringstore.md).
fn build_default_store<N, F>(
    config_dir: &Path,
    open_native: N,
    open_fallback: F,
) -> Arc<dyn OAuthTokenStore>
where
    N: Fn() -> anyhow::Result<Option<Arc<dyn Keyring>>>,
    F: Fn(&Path) -> anyhow::Result<Option<Arc<dyn Keyring>>>,
{
    let native = open_native();
    let ring = match native {
        Ok(Some(ring)) => ring,
        Ok(None) => {
            tracing::warn!(
                "OS keyring not available, falling back to file-based OAuth token store"
            );
            match open_fallback_ring(config_dir, open_fallback) {
                Some(ring) => ring,
                None => return new_in_memory_token_store(),
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "OS keyring not available, falling back to file-based OAuth token store");
            match open_fallback_ring(config_dir, open_fallback) {
                Some(ring) => ring,
                None => return new_in_memory_token_store(),
            }
        }
    };
    Arc::new(KeyringTokenStore::new(
        ring,
        config_dir.join(TOKEN_FILE_NAME),
    ))
}

fn open_fallback_ring<F>(config_dir: &Path, open_fallback: F) -> Option<Arc<dyn Keyring>>
where
    F: Fn(&Path) -> anyhow::Result<Option<Arc<dyn Keyring>>>,
{
    match open_fallback(&config_dir.join(FALLBACK_KEYRING_DIR)) {
        Ok(Some(ring)) => Some(ring),
        Ok(None) => {
            tracing::warn!(
                "File-based keyring not available, falling back to in-memory token store"
            );
            None
        }
        Err(err) => {
            tracing::warn!(error = %err, "File-based keyring not available, falling back to in-memory token store");
            None
        }
    }
}

/// Go `defaultStore` (`sync.OnceValue`): the process-wide token store,
/// opening the OS keyring lazily on first call. Multiple MCP toolsets share
/// its in-memory cache so they don't each trigger a credential prompt on
/// construction.
///
/// Under `cargo test` we always return an in-memory store — Go's
/// `testing.Testing()` equivalent (`cfg!(test)`): any test that constructs
/// a real toolset would otherwise reach into the real OS keychain on the
/// first outbound HTTP request, popping a macOS password prompt on
/// developer machines that have a token from a prior login.
fn default_store() -> Arc<dyn OAuthTokenStore> {
    static STORE: OnceLock<Arc<dyn OAuthTokenStore>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            if cfg!(test) {
                new_in_memory_token_store()
            } else {
                build_default_store(
                    &ruagent_support::paths::get_config_dir(),
                    open_keyring,
                    filekeyring::open_file_keyring,
                )
            }
        })
        .clone()
}

static REGISTER_ONCE: Once = Once::new();

/// Go `Register`: installs the keyring-backed token store as the default
/// for MCP OAuth. The CLI calls this during startup; embedders that don't
/// need persistent keyring-backed storage can simply not call it and keep
/// the in-memory default.
///
/// Register is idempotent: the entry point can run several times in one
/// process (e2e tests do this), and once a remote MCP toolset has
/// materialized the store, re-installing the same factory would otherwise
/// trip the misordering panic in `set_default_token_store_factory`.
pub fn register() {
    REGISTER_ONCE.call_once(|| {
        set_default_token_store_factory(Some(Arc::new(|| default_store())));
    });
}

/// Go `keyringstore.NewKeyringTokenStore` — distinct from
/// [`crate::tokenstore::new_keyring_token_store`], which is the mcp seam
/// (Go has the same two same-named functions). Returns the process-wide
/// token store backed by the OS keyring, falling back to the in-memory
/// store when no backend is available. Always the same instance.
pub fn new_keyring_token_store() -> Arc<dyn OAuthTokenStore> {
    default_store()
}
