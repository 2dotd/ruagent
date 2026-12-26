# ruagent-mcp keyringstore port (owner: ru-mcp)

Ports `pkg/tools/mcp/keyringstore` into `crates/mcp/src/keyringstore/`.
Companion to `docs/port/mcp.md` (which flags this slice as deferred wave-1b).

The store keeps OAuth tokens encrypted (AES-256-GCM) in a single file on
disk; the OS keyring holds only the 32-byte encryption key. This collapses
keyring item-size limits and macOS keychain ACL prompts to one item
regardless of how many MCP servers are authorized (Go `tokenstore.go` doc
comment).

## 1. Go structure → Rust modules

| Go file(s) | Rust module | Status |
|---|---|---|
| `tokenstore.go` (`KeyringTokenStore`, `load`, `persistLocked`, `reloadFromDiskLocked`, `migrateLegacyLocked`, `collectLegacyTokensLocked`, `encryptionKey`, `decryptInto`, `GetToken`/`StoreToken`/`RemoveToken`/`ListOAuthTokens`) | `mcp::keyringstore::KeyringTokenStore` + `OAuthTokenStore` impl | **done** |
| `tokenstore.go` crypto helpers (`newGCM`, seal/open via `crypto/aes` + `cipher/gcm`) | `mcp::keyringstore::{new_gcm, seal, open}` (ring 0.17 AES-256-GCM) | **done** |
| `tokenstore.go` `openFileKeyring`, `fileKeyringPassphrase` + `99designs/keyring` file backend | `mcp::keyringstore::filekeyring` (`open_file_keyring`, `file_keyring_passphrase`, `FileKeyring`) | **done** (crypto/filename deviations below) |
| `tokenstore_lock.go` + `tokenstore_lock_unix.go` (flock) / `tokenstore_lock_windows.go` (LockFileEx) | `mcp::keyringstore::lock` (`lock_token_file`, `LockGuard`; fs4 `lock_exclusive`) | **done** |
| `tokenstore.go` `buildDefaultStore` / `defaultStore` / `Register` / `NewKeyringTokenStore` | `mcp::keyringstore::{build_default_store, default_store, register, new_keyring_token_store}` | **done** |
| `99designs/keyring` `Keyring` interface, `Item`, `ErrKeyNotFound`, `NewArrayKeyring` | `mcp::keyringstore::{Keyring, Item, KeyNotFound, ArrayKeyring}` | **done** (`GetMetadata` omitted) |
| native backends (Windows Credential Manager, macOS Keychain, Secret Service, KWallet, keyctl, pass) | — | deferred: `open_keyring()` mirrors Go `ErrNoAvailImpl` so `build_default_store` falls through to the file keyring; `SECURE_BACKENDS` + `BackendType` + its test ported verbatim for the follow-up slice |
| `tokenstore_test.go` (30 tests) | `mcp::keyringstore::tests` (32 tests) | **done** (+2 security additions) |

## 2. Patterns and their mapping

- **`keyring.Keyring` interface → `Keyring` trait** (`get`/`set`/`remove`/
  `keys`). Go `errors.Is(err, keyring.ErrKeyNotFound)` →
  `err.downcast_ref::<KeyNotFound>()`.
- **`s.mu` → one `Mutex<State>`** guarding `cache`/`key`/`loaded`/`loadErr`
  (poison-tolerant, house precedent `tokenstore::lock_defaults`). Every Go
  method takes the same lock, including across the file-lock acquisition.
- **Injectable `write func(string, []byte) error` → `WriteTokenFile`**
  (`Arc<dyn Fn(&Path, &[u8]) -> anyhow::Result<()> + Send + Sync>`), default
  `write_token_file` (atomicfile, 0600); replaced in the persist-failure
  regression test.
- **`sync.OnceValue` `defaultStore` → `OnceLock`**; Go `testing.Testing()`
  → `cfg!(test)` (process-wide default is in-memory under `cargo test`).
- **Opener `(nil, nil)` → `Ok(None)`**: opener signatures are
  `Fn() -> anyhow::Result<Option<Arc<dyn Keyring>>>`; `build_default_store`
  treats `Ok(None)` and `Err` alike and falls through (the
  `NilRingFallsThrough` test ports 1:1).
- **`Register` idempotency → `Once::call_once`** around
  `set_default_token_store_factory`.
- **flock / LockFileEx → `fs4::fs_std::FileExt::lock_exclusive`** with a
  `LockGuard` that unlocks on drop (Go `defer unlock()`); the long-lived
  `<path>.lock` sibling is kept deliberately (deleting it would let two
  processes lock different inodes for the same logical file).
- **AES-GCM wire format identical to Go**: `nonce || ciphertext || tag`,
  fresh random nonce per seal, 32-byte key. Note ring's
  `seal_in_place_separate_tag` encrypts the whole buffer in place and
  returns the tag separately — the nonce must not be inside the sealed
  buffer, and the caller appends the tag (Go's `gcm.Seal` does both in one
  call).
- **`KeyringTokenStore` construction** mirrors Go `newKeyringTokenStore`:
  private inherent `new(ring, file_path)`; tests inject an `ArrayKeyring`
  and a temp-dir file via `new_test_store()`.

## 3. Behaviours (kept from Go)

- Persist-before-delete migration ordering: if the encrypted file cannot be
  written, legacy keyring entries stay untouched for a later process to
  retry; the in-memory cache is still populated so the session keeps
  working.
- Legacy bundle (`oauth:tokens`) wins over per-token (`oauth:<url>`) items
  for the same URL; the bundle key is appended to the removal list even if
  its unmarshal fails; `oauth:_index` is removed without becoming a token;
  non-`oauth:`-prefixed keys and the encryption-key item are skipped;
  legacy tokens only fill cache gaps (the encrypted file is newest).
- `load()` failures are logged, not propagated — but a recorded `loadErr`
  blocks `StoreToken`/`RemoveToken`; `loaded` is set eagerly before the
  work so a denied keyring access surfaces once per process, not once per
  operation.
- The keyring is touched at most once per process (fetch-or-create the
  key); reads and writes both reuse the cached key.
- ENOTDIR (token path under a regular file) is deliberately NOT "not
  exist": it lands in the default branch and blocks Store/Remove rather
  than overwriting anything.
- A corrupt token file is treated as empty (cache reset); the next
  `StoreToken` overwrites it with a fresh sealed bundle.
- Token file 0600, keyring/passphrase/token directories 0700; passphrase
  generated randomly per install (never a hardcoded constant).

## 4. Deviations

| Deviation | Reason |
|---|---|
| Native OS keyring backends not ported; `open_keyring()` bails `"Specified keyring backend not available"` (Go `ErrNoAvailImpl`) so `build_default_store` falls through to the file keyring | The backends are third-party (`99designs/keyring`); the fallback chain and the sandbox path are fully exercised by the ported tests. `SECURE_BACKENDS`/`BackendType` + test land verbatim for the follow-up slice |
| `Keyring` trait omits `GetMetadata` | unused by keyringstore; no analogue in the fallback backends |
| Opener signatures return `Ok(None)` for Go's `(nil, nil)` | Rust has no nil trait value; precedent: `with_oauth_token_store` uses `Option<Arc<…>>`. Both are treated like an error (fall through) |
| `FileKeyring` seals items with AES-256-GCM keyed by SHA-256(passphrase) instead of the library's PBES2-HS256-A128KW + A256GCM (jose2go) | same guarantee — items are never plaintext on disk, the passphrase file is the only secret and lives behind the same owner-only directory; keeps the crate on one AEAD primitive (ring) |
| `FileKeyring` item filenames hex-encode the key instead of percent-encoding | any key round-trips (legacy per-token keys embed full URLs with `/` and `:`) and no filename can escape the directory |
| `FileKeyring::keys` skips the passphrase file | it is never valid hex; Go's file backend would surface it as a key named `"passphrase"`. keyringstore ignores non-`oauth:` keys either way |
| `FileKeyring::keys` maps ReadDir errors to `Ok(empty)` | matches Go's file-backend behaviour |
| Go `testing.Testing()` → `cfg!(test)` in `default_store` | same effect: the process-wide default store is in-memory under `cargo test` (no macOS keychain prompt in tests) |
| `loadErr` stored as a formatted `String`, re-raised via `anyhow::bail!` | `anyhow::Error` is not Clone and the error is returned on every Store/Remove while the failure persists; identical message |
| Windows permission assertions (Go's 0666) are best-effort (existence only) | Windows has no POSIX bits; 0600 is asserted strictly on unix, where the gate runs |
| Go's js/wasm no-op lock variant not ported | ruagent does not target wasm |
| `countingKeyring`/`failingKeyring` are wrapping test doubles (atomics for counters) | Go embeds the interface and overrides methods; Rust trait objects need explicit impls. `anyhow::Error` not Clone → `FailingKeyring` stores `&'static str` |

## 5. Test ledger

Legend: ✅ ported 1:1 · 🔁 adapted (noted) · 🆕 Rust-only addition.

Gate: `cargo test -p ruagent-mcp` (143 lib + 7 integration tests, all
passing) and `cargo clippy -p ruagent-mcp --all-targets --no-deps -- -D
warnings` (clean), run in worktree `.wt/qw-c3`.

### tokenstore_test.go (30 Go tests → 32 Rust: 30 ported + 2 additions)

| Go test | Rust test (`keyringstore::tests`) | Status |
|---|---|---|
| TestRegister_IdempotentAfterStoreCreation | `register_idempotent_after_store_creation` | 🔁 `#[tokio::test]` (crate-wide lock); materializes the process-wide store through the `tokenstore` factory seam like Go's `mcp.NewKeyringTokenStore()` |
| TestKeyringTokenStore_RoundTrip | `keyring_token_store_round_trip` | ✅ |
| TestKeyringTokenStore_JSONRoundTrip | `keyring_token_store_json_round_trip` | ✅ (Go's `time.Date(2025,1,1,…)` ↔ epoch f64 `1735689600.0`) |
| TestKeyringTokenStore_RemoveNonExistent | `keyring_token_store_remove_non_existent` | ✅ |
| TestEncryptedStore_PersistsAcrossReload | `encrypted_store_persists_across_reload` | ✅ |
| TestEncryptedStore_ReadsTouchKeyringOnce | `encrypted_store_reads_touch_keyring_once` | 🔁 `CountingKeyring` double (atomic counters) |
| TestEncryptedStore_WritesTouchKeyringOnce | `encrypted_store_writes_touch_keyring_once` | 🔁 same double |
| TestEncryptedStore_GetMissDoesNotCreateKeyringItem | `encrypted_store_get_miss_does_not_create_keyring_item` | ✅ |
| TestEncryptedStore_CrossProcessStoresMerge | `encrypted_store_cross_process_stores_merge` | ✅ |
| TestEncryptedStore_KeyringHoldsOnlyTheKey | `encrypted_store_keyring_holds_only_the_key` | ✅ |
| TestEncryptedStore_FileIsNotPlaintext | `encrypted_store_file_is_not_plaintext` | ✅ |
| TestEncryptedStore_FilePermissions | `encrypted_store_file_permissions` | 🔁 0600 strict on unix; Windows assertion best-effort (deviation above) |
| TestEncryptedStore_LegacyBundleMigration | `encrypted_store_legacy_bundle_migration` | ✅ |
| TestEncryptedStore_LegacyPerTokenMigration | `encrypted_store_legacy_per_token_migration` | ✅ (index removed without becoming a token) |
| TestEncryptedStore_LegacyBundleWinsOverPerTokenMigration | `encrypted_store_legacy_bundle_wins_over_per_token_migration` | ✅ |
| TestEncryptedStore_MigrationKeepsLegacyOnPersistFailure | `encrypted_store_migration_keeps_legacy_on_persist_failure` | ✅ (injects failing `WriteTokenFile`) |
| TestEncryptedStore_StoreRefusesAfterUnreadableFile | `encrypted_store_store_refuses_after_unreadable_file` | ✅ (ENOTDIR ≠ NotFound) |
| TestEncryptedStore_RemovePersists | `encrypted_store_remove_persists` | ✅ |
| TestEncryptedStore_CorruptFile | `encrypted_store_corrupt_file` | ✅ |
| TestEncryptedStore_ListReturnsAllEntries | `encrypted_store_list_returns_all_entries` | ✅ (via the `list_oauth_tokens` capability method) |
| TestEncryptedStore_KeyringFailureIsCachedOnce | `encrypted_store_keyring_failure_is_cached_once` | 🔁 `FailingKeyring` double |
| TestSecureBackendsExcludeGenericFile | `secure_backends_exclude_generic_file` | ✅ |
| TestOpenFileKeyring_Persists | `open_file_keyring_persists` | ✅ |
| TestFileKeyringBackedStore_PersistsAcrossReload | `file_keyring_backed_store_persists_across_reload` | ✅ |
| TestFileKeyringPassphrase_RandomAndPersistent | `file_keyring_passphrase_random_and_persistent` | 🔁 Windows perm assertion best-effort |
| TestBuildDefaultStore_PrefersNativeKeyring | `build_default_store_prefers_native_keyring` | 🔁 `AtomicBool` fallback flag; `Ok(Some(…))` openers |
| TestBuildDefaultStore_FallsBackToFileKeyring | `build_default_store_falls_back_to_file_keyring` | ✅ (Go interface equality ↔ `Arc::ptr_eq`) |
| TestBuildDefaultStore_FallsBackToMemory | `build_default_store_falls_back_to_memory` | ✅ |
| TestBuildDefaultStore_NilRingFallsThrough | `build_default_store_nil_ring_falls_through` | 🔁 `Ok(None)` ↔ Go `(nil, nil)` |
| TestKeyringTokenStore_ConcurrentAccess | `keyring_token_store_concurrent_access` | 🔁 `thread::scope` (3×3 workers, 10 ops each); Go notes `-race` — Rust equivalent (TSAN/miri) is out of scope for the standard gate |
| — | `file_keyring_items_are_owner_only` | 🆕 mgr-c security: fallback item files + passphrase file created 0600 |
| — | `file_keyring_corrupt_file_reads_error` | 🆕 mgr-c security: garbage item file fails decrypt (no panic, no silent success); empty passphrase file rejected on open |

### Shared test lock (coordination: qw-c2)

`keyringstore` and `tokenstore` tests that touch process-global state share
one crate-wide lock: `#[cfg(test)] pub(crate) mod test_lock` in `lib.rs`
(platform shape, async `lock()` only). `tokenstore.rs` keeps its
`async fn test_lock()` wrapper but delegates to `crate::test_lock::lock()`
(call sites unchanged). The register test holds the lock for its entire
body and calls `reset_default_store()` inside the lock; no `lock_blocking()`
is used from async contexts (the 28 sync tests don't touch global state and
need no lock).

## 6. Follow-ups

- Native keyring backends (Windows Credential Manager, macOS Keychain,
  Secret Service, KWallet, keyctl) + `GetMetadata` + keychain trust/sync/
  accessibility options; wire `open_keyring()` to a real backend and drop
  the `ErrNoAvailImpl` stub. `SECURE_BACKENDS` filtering is already in
  place.
