//! Port of docker-agent `pkg/chatgpt/chatgpt.go`: the persisted credential
//! store (load/save/logout), non-secret fingerprints for sign-out
//! confirmation, and the cross-process CAS that keeps an in-flight refresh
//! from resurrecting a removed login.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use ruagent_core::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, MutexGuard};

use super::error::{wrap_io, Error};
use super::lock::{acquire_store_file_lock, StoreFileLock};
use super::seams;

/// Go `authFileName`: the credentials file under the config directory.
const AUTH_FILE_NAME: &str = "chatgpt-auth.json";

/// Go `clientID`: OpenAI's public OAuth client for Codex CLI sign-in. It is
/// a public (non-secret) identifier; PKCE protects the exchange.
pub(crate) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

/// Go `CredentialsFingerprint`: identifies a stored credentials snapshot
/// without carrying secrets, so interactive sign-out can verify that the
/// login confirmed by the user has not been replaced by another account
/// before unlinking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialsFingerprint {
    pub exists: bool,
    pub valid: bool,
    pub unreadable: bool,
    pub digest: String,
    pub login_id: String,
    pub account_id: String,
    pub email: String,
}

impl CredentialsFingerprint {
    /// Go `(*CredentialsFingerprint).matches`. The Go nil-receiver case
    /// (`f == nil` → true) is expressed at call sites by `Option::is_none`.
    pub(crate) fn matches(&self, current: &CredentialsFingerprint) -> bool {
        if !self.exists || !current.exists || self.login_id != current.login_id {
            return false;
        }
        // Fail closed for unreadable, directory, or symlinked entries whose
        // contents cannot be verified by digest.
        if self.unreadable || current.unreadable {
            return false;
        }
        if !self.digest.is_empty() && self.digest == current.digest {
            return true;
        }
        // Refreshes preserve the login ID and can fill in missing identity fields.
        !self.login_id.is_empty()
            && self.valid
            && current.valid
            && (self.account_id.is_empty() || self.account_id == current.account_id)
            && (self.email.is_empty() || self.email.eq_ignore_ascii_case(&current.email))
    }
}

/// Go `loginBaseCompatible`: reports whether `current` still matches the
/// credential generation observed when a LoginSession began, preventing a
/// pending login from resurrecting a removed login or clobbering a newer
/// sign-in (even for the same account) while still allowing routine token
/// refreshes of the original login generation.
pub(crate) fn login_base_compatible(
    initial: &CredentialsFingerprint,
    current: &CredentialsFingerprint,
) -> bool {
    if !initial.exists {
        return !current.exists;
    }
    if !current.exists {
        return false;
    }
    if initial.unreadable || current.unreadable {
        return false;
    }
    if !initial.digest.is_empty() && initial.digest == current.digest {
        return true;
    }
    if initial.valid && current.valid {
        return initial.matches(current);
    }
    false
}

/// Go `Credentials`: the persisted result of a ChatGPT account login.
/// Zero-valued timestamps use `Option` (Go's `time.Time` + `omitzero`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Credentials {
    // Go's `json:"access_token"` has no omitempty: a missing field loads as
    // "not signed in" (empty string), and an empty token still serializes.
    #[serde(default)]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub login_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plan: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh: Option<DateTime<Utc>>,
}

impl Credentials {
    /// Go `(*Credentials).Expired`: whether the access token is expired or
    /// about to expire. A zero (None) ExpiresAt means the expiry could not
    /// be determined; the token is then used as-is and a 401 from the
    /// backend surfaces naturally.
    pub fn expired(&self) -> bool {
        let Some(expires_at) = self.expires_at else {
            return false;
        };
        // Refresh slightly early so an in-flight request never carries a
        // token that expires mid-stream.
        Utc::now() + Duration::minutes(5) > expires_at
    }
}

/// Go `storeMu`: serializes load/refresh/save/logout so concurrent model
/// clients in one process trigger at most one token refresh and sign-out
/// cannot race an in-flight refresh. The tokio Mutex mirrors the 1-buffered
/// channel with context-aware acquisition, so interactive sign-out or login
/// cancellation never blocks behind a refresh.
static STORE_MU: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();

fn store_mu() -> &'static Mutex<()> {
    STORE_MU.get_or_init(|| Mutex::new(()))
}

/// Go `storeMu` acquisition used by `access_token` (token.go).
pub(crate) async fn lock_store() -> MutexGuard<'static, ()> {
    store_mu().lock().await
}

/// Go `lockStoreContext`: context-aware acquisition; cancellation while
/// waiting (or immediately after winning) releases the lock again.
pub(crate) async fn lock_store_context(ctx: &Context) -> Result<MutexGuard<'static, ()>, Error> {
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    tokio::select! {
        biased;
        _ = ctx.cancelled() => Err(Error::Cancelled),
        guard = store_mu().lock() => {
            // Go re-checks ctx.Err() after acquiring and releases.
            if ctx.is_cancelled() {
                drop(guard);
                return Err(Error::Cancelled);
            }
            Ok(guard)
        }
    }
}

/// Go `defaultCredentialsPath`: the host credentials file path on platforms
/// that support sharing the host config directory safely across processes.
pub fn default_credentials_path() -> Option<PathBuf> {
    if !super::lock::allow_default_host_store() {
        return None;
    }
    Some(ruagent_support::paths::get_config_dir().join(AUTH_FILE_NAME))
}

/// Go `credentialsPath`: the credentials file location. `None` when running
/// under `cargo test` without an explicit override (Go's `testing.Testing()`
/// guard), or on platforms whose host credential store is isolated
/// (js/wasm).
pub fn credentials_path() -> Option<PathBuf> {
    if let Some(path) = seams::credentials_path_override() {
        return Some(path);
    }
    #[cfg(test)]
    {
        // Go: `if testing.Testing() { return "", false }` — under the test
        // binary without an override every credential operation behaves as
        // "not signed in" so the developer's real login is never touched.
        None
    }
    #[cfg(not(test))]
    {
        default_credentials_path()
    }
}

/// Go `CredentialsPath`: the active credentials file path.
pub fn credentials_path_public() -> Option<PathBuf> {
    credentials_path()
}

/// Go `LoggedIn`: whether a ChatGPT account login is stored.
pub async fn logged_in() -> bool {
    load().await.is_ok()
}

/// Go `Load`: the stored credentials without refreshing them. Callers that
/// need a usable token should use `access_token` instead.
pub async fn load() -> Result<Credentials, Error> {
    let _guard = lock_store().await;
    load_inner().await
}

/// Go `LoadSnapshot`: reads the last atomically persisted credentials file
/// without acquiring storeMu. Because save writes via atomic temp-file +
/// rename, this always observes either the previous or newly committed file
/// and never blocks interactive UI paths behind an in-flight network token
/// refresh.
pub async fn load_snapshot() -> Result<Credentials, Error> {
    load_inner().await
}

/// Go `LoadSnapshotWithFingerprint`: reads the stored credentials without
/// acquiring storeMu and also returns a non-secret fingerprint of the file
/// on disk. Like Go's three-value return, the fingerprint is available even
/// when the credentials themselves failed to load.
pub async fn load_snapshot_with_fingerprint() -> (Result<Credentials, Error>, CredentialsFingerprint)
{
    let Some(path) = credentials_path() else {
        return (Err(Error::NotLoggedIn), CredentialsFingerprint::default());
    };
    read_credentials_with_fingerprint(&path).await
}

/// Go `HasCredentialsFile`: whether the local credentials file currently
/// exists on disk (even if empty, corrupt, or a dangling symlink) without
/// acquiring storeMu or reading token contents.
pub fn has_credentials_file() -> bool {
    let Some(path) = credentials_path() else {
        return false;
    };
    std::fs::symlink_metadata(&path).is_ok()
}

fn digest_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Go `readCredentialsWithFingerprint`: always yields the fingerprint of
/// the file on disk; the credentials result is `Err` when the file cannot
/// be used (missing, unreadable, corrupt, or empty).
pub(crate) async fn read_credentials_with_fingerprint(
    path: &Path,
) -> (Result<Credentials, Error>, CredentialsFingerprint) {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (Err(Error::NotLoggedIn), CredentialsFingerprint::default());
        }
        Err(e) => {
            return (
                Err(Error::wrapped(
                    "failed to inspect ChatGPT credentials",
                    Error::Message(e.to_string()),
                )),
                CredentialsFingerprint {
                    exists: true,
                    unreadable: true,
                    ..Default::default()
                },
            );
        }
    };
    if !meta.is_file() {
        return (
            Err(Error::Message(format!(
                "ChatGPT credentials path {} is not a regular file",
                path.display()
            ))),
            CredentialsFingerprint {
                exists: true,
                unreadable: true,
                ..Default::default()
            },
        );
    }

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (Err(Error::NotLoggedIn), CredentialsFingerprint::default());
        }
        Err(e) => {
            return (
                Err(Error::wrapped(
                    "failed to read ChatGPT credentials",
                    Error::Message(e.to_string()),
                )),
                CredentialsFingerprint {
                    exists: true,
                    unreadable: true,
                    ..Default::default()
                },
            );
        }
    };

    let mut fp = CredentialsFingerprint {
        exists: true,
        digest: digest_bytes(&data),
        ..Default::default()
    };
    let creds: Credentials = match serde_json::from_slice(&data) {
        Ok(creds) => creds,
        Err(e) => {
            return (
                Err(Error::Message(format!(
                    "ChatGPT credentials file {} is corrupt: {e}",
                    path.display()
                ))),
                fp,
            );
        }
    };
    if creds.access_token.is_empty() {
        return (Err(Error::NotLoggedIn), fp);
    }
    fp.valid = true;
    fp.login_id = if creds.login_id.is_empty() {
        // Legacy logins use the original file digest until their first
        // refresh persists it.
        fp.digest.clone()
    } else {
        creds.login_id.clone()
    };
    fp.account_id = creds.account_id.clone();
    fp.email = creds.email.clone();
    (Ok(creds), fp)
}

/// Go `loadWithRaw`.
pub(crate) async fn load_with_raw() -> Result<(Credentials, Vec<u8>), Error> {
    let path = credentials_path().ok_or(Error::NotLoggedIn)?;
    let data = std::fs::read(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::NotLoggedIn
        } else {
            Error::wrapped(
                "failed to read ChatGPT credentials",
                Error::Message(e.to_string()),
            )
        }
    })?;
    let creds: Credentials = serde_json::from_slice(&data).map_err(|e| {
        Error::Message(format!(
            "ChatGPT credentials file {} is corrupt: {e}",
            path.display()
        ))
    })?;
    if creds.access_token.is_empty() {
        return Err(Error::NotLoggedIn);
    }
    Ok((creds, data))
}

/// Go `load`.
async fn load_inner() -> Result<Credentials, Error> {
    let (creds, _) = load_with_raw().await?;
    Ok(creds)
}

/// Go `save`: atomic owner-only persist of the credentials file.
pub(crate) async fn save(creds: &Credentials) -> Result<(), Error> {
    let path = credentials_path().ok_or(Error::CredentialsStorageUnavailable)?;
    if let Some(dir) = path.parent() {
        create_dir_private(dir)?;
    }
    // Go uses json.MarshalIndent(creds, "", "  "); serde_json pretty uses
    // the same two-space indent and declaration-order fields.
    let data = serde_json::to_vec_pretty(creds).map_err(|e| {
        Error::wrapped(
            "failed to marshal ChatGPT credentials",
            Error::Message(e.to_string()),
        )
    })?;
    ruagent_support::atomicfile::write(&path, &data[..], 0o600).map_err(|e| {
        Error::wrapped(
            "failed to write ChatGPT credentials",
            Error::Message(e.to_string()),
        )
    })?;
    Ok(())
}

/// `os.MkdirAll(dir, 0o700)`: owner-only config directory.
fn create_dir_private(dir: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|e| wrap_io("failed to create config directory", e))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
            .map_err(|e| wrap_io("failed to create config directory", e))?;
    }
    Ok(())
}

/// Go `Logout`: removes the stored login. Reports whether a login file
/// existed.
pub async fn logout() -> Result<bool, Error> {
    let _guard = lock_store().await;
    remove_credentials_file(None, None).await
}

/// Go `LogoutContext`: removes the stored login, respecting `ctx`
/// cancellation while waiting for any in-flight credential operation (such
/// as a network token refresh). Reports whether a credentials file existed
/// and was removed.
pub async fn logout_context(ctx: &Context) -> Result<bool, Error> {
    logout_if_matches_context(ctx, None).await
}

/// Go `LogoutIfMatchesContext`: removes the stored login if `expected` is
/// None or still matches the credentials currently on disk (allowing
/// same-account token refreshes while refusing to delete a replacement
/// login or an unreadable/symlinked entry). Coordinates with concurrent
/// processes via the credentials lock file and respects `ctx` cancellation.
pub async fn logout_if_matches_context(
    ctx: &Context,
    expected: Option<&CredentialsFingerprint>,
) -> Result<bool, Error> {
    let _guard = lock_store_context(ctx).await?;
    remove_credentials_file(Some(ctx), expected).await
}

/// Go `removeCredentialsFile`.
pub(crate) async fn remove_credentials_file(
    ctx: Option<&Context>,
    expected: Option<&CredentialsFingerprint>,
) -> Result<bool, Error> {
    let path = match credentials_path() {
        Some(path) => path,
        None => return Ok(false),
    };
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok(false);
    }

    // Go's legacy context-free Logout path still locks, with a background
    // context.
    let owned_ctx;
    let lock_ctx: &Context = match ctx {
        Some(ctx) => ctx,
        None => {
            owned_ctx = Context::background();
            &owned_ctx
        }
    };
    let _lock: StoreFileLock = acquire_store_file_lock(lock_ctx, &path)
        .await
        .map_err(|e| {
            if super::error::is_cancelled(&e) {
                return e;
            }
            Error::wrapped("failed to remove ChatGPT credentials", e)
        })?;

    if let Some(expected) = expected {
        // Go ignores the read error here and only inspects the fingerprint
        // (which fails closed for unreadable/missing entries).
        let (_, current) = read_credentials_with_fingerprint(&path).await;
        if !current.exists {
            return Ok(false);
        }
        if !expected.matches(&current) {
            return Err(Error::CredentialsChanged);
        }
    }

    if let Some(ctx) = ctx {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
    }

    let previous_generation = read_logout_generation(&path).await?;
    // Advance the generation before unlinking so a crash cannot leave an
    // absent file that looks unchanged to a pending login.
    let generation = random_state()
        .map_err(|e| Error::wrapped("failed to generate ChatGPT sign-out generation", e))?;
    write_logout_generation(&path, &generation).await?;
    seams::on_before_remove_credentials();
    if let Some(ctx) = ctx {
        if ctx.is_cancelled() {
            // Go: errors.Join(ctx.Err(), writeLogoutGeneration(rollback)) —
            // Join skips the nil (successful) rollback.
            let mut causes = vec![Error::Cancelled];
            if let Err(r) = write_logout_generation(&path, &previous_generation).await {
                causes.push(r);
            }
            return Err(Error::join(causes));
        }
    }
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => {
            let rollback = write_logout_generation(&path, &previous_generation).await;
            let removal = Error::wrapped(
                "failed to remove ChatGPT credentials",
                Error::Message(e.to_string()),
            );
            Err(match rollback {
                Ok(()) => removal,
                Err(r) => Error::join(vec![removal, r]),
            })
        }
    }
}

/// Go `readLogoutGeneration`.
pub(crate) async fn read_logout_generation(path: &Path) -> Result<String, Error> {
    let gen_path = generation_path(path);
    match std::fs::read(&gen_path) {
        Ok(data) => Ok(String::from_utf8_lossy(&data).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(Error::wrapped(
            "failed to read ChatGPT sign-out generation",
            Error::Message(e.to_string()),
        )),
    }
}

/// Go `writeLogoutGeneration`.
pub(crate) async fn write_logout_generation(path: &Path, generation: &str) -> Result<(), Error> {
    let gen_path = generation_path(path);
    ruagent_support::atomicfile::write(&gen_path, generation.as_bytes(), 0o600).map_err(|e| {
        Error::wrapped(
            "failed to store ChatGPT sign-out generation",
            Error::Message(e.to_string()),
        )
    })
}

fn generation_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".logout-generation");
    PathBuf::from(os)
}

/// Go `saveIfUnchanged`: persists refreshed creds only if the credentials
/// file on disk still exists and matches `before_raw`. This prevents an
/// in-flight refresh in one process from resurrecting a file removed by
/// another process's /logout or clobbering a newly committed login.
pub(crate) async fn save_if_unchanged(
    ctx: &Context,
    before_raw: &[u8],
    refreshed: &Credentials,
) -> Result<(), Error> {
    let path = credentials_path().ok_or(Error::CredentialsStorageUnavailable)?;
    let _lock: StoreFileLock = acquire_store_file_lock(ctx, &path).await?;

    let current_raw = match std::fs::read(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(Error::wrapped(
                "failed to verify ChatGPT credentials before saving refresh",
                Error::Message(e.to_string()),
            ))
        }
    };
    if current_raw != before_raw {
        return Ok(());
    }
    let mut refreshed = refreshed.clone();
    if refreshed.login_id.is_empty() {
        refreshed.login_id = digest_bytes(before_raw);
    }
    save(&refreshed).await
}

/// Go `randomState`: 32 bytes of OS randomness, hex-encoded (Go uses
/// crypto/rand; Rust uses the OS RNG via `rand::rngs::OsRng`).
pub(crate) fn random_state() -> Result<String, Error> {
    use rand::RngCore;
    let mut raw = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut raw)
        .map_err(|e| Error::wrapped("failed to generate state", Error::Message(e.to_string())))?;
    Ok(hex::encode(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_matches_rules() {
        // Go TestRefreshedLoginGenerationAllowsPreviouslyUnknownIdentity.
        let initial = CredentialsFingerprint {
            exists: true,
            valid: true,
            login_id: "login".into(),
            digest: "old".into(),
            ..Default::default()
        };
        for current in [
            CredentialsFingerprint {
                exists: true,
                valid: true,
                login_id: "login".into(),
                digest: "refreshed".into(),
                ..Default::default()
            },
            CredentialsFingerprint {
                exists: true,
                valid: true,
                login_id: "login".into(),
                digest: "enriched".into(),
                email: "alice@example.com".into(),
                account_id: "account".into(),
                ..Default::default()
            },
        ] {
            assert!(initial.matches(&current));
            assert!(login_base_compatible(&initial, &current));
        }

        // Unreadable fingerprint never matches another fingerprint.
        let unreadable = CredentialsFingerprint {
            exists: true,
            unreadable: true,
            ..Default::default()
        };
        assert!(!unreadable.matches(&unreadable));
    }

    #[test]
    fn credentials_expired_rules() {
        // Go TestCredentialsExpired.
        assert!(
            !Credentials::default().expired(),
            "unknown expiry is not treated as expired"
        );
        assert!(!Credentials {
            expires_at: Some(Utc::now() + Duration::hours(1)),
            ..Default::default()
        }
        .expired());
        assert!(
            Credentials {
                expires_at: Some(Utc::now() + Duration::minutes(1)),
                ..Default::default()
            }
            .expired(),
            "tokens about to expire refresh early"
        );
        assert!(Credentials {
            expires_at: Some(Utc::now() - Duration::hours(1)),
            ..Default::default()
        }
        .expired());
    }

    #[test]
    fn credentials_json_round_trip() {
        // RFC3339 wire format + omitzero semantics (Go `omitzero`).
        let creds = Credentials {
            access_token: "tok".into(),
            expires_at: Some(
                DateTime::parse_from_rfc3339("2026-12-25T10:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
            ..Default::default()
        };
        let json = serde_json::to_string(&creds).unwrap();
        assert!(
            json.contains("\"expires_at\":\"2026-12-25T10:00:00Z\""),
            "{json}"
        );
        assert!(!json.contains("refresh_token"), "{json}");
        let back: Credentials = serde_json::from_str(&json).unwrap();
        assert_eq!(back, creds);

        // Zero timestamps stay absent.
        let bare = serde_json::to_string(&Credentials {
            access_token: "t".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(bare, r#"{"access_token":"t"}"#);
    }

    #[tokio::test]
    async fn credentials_store_round_trip() {
        // Go TestCredentialsStoreRoundTrip.
        use super::super::error::is_not_logged_in;
        use super::super::test_support::TempCreds;

        let creds_dir = TempCreds::new().await;

        let err = load().await.expect_err("no login yet");
        assert!(is_not_logged_in(&err));
        assert!(!logged_in().await);

        let creds = Credentials {
            access_token: "access".into(),
            refresh_token: "refresh".into(),
            account_id: "acc_1".into(),
            email: "user@example.com".into(),
            plan: "plus".into(),
            expires_at: Some(Utc::now() + Duration::hours(1)),
            ..Default::default()
        };
        creds_dir.write(&creds).await;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(&creds_dir.path).expect("stat credentials file");
            assert_eq!(
                meta.permissions().mode() & 0o777,
                0o600,
                "credentials must be owner-only"
            );
        }

        let loaded = load().await.expect("load after save");
        assert_eq!(loaded.access_token, creds.access_token);
        assert_eq!(loaded.email, creds.email);
        assert!(logged_in().await);

        assert!(
            logout().await.expect("logout"),
            "logout removes the stored login"
        );
        assert!(!logged_in().await);

        assert!(
            !logout().await.expect("second logout"),
            "second logout finds nothing to remove"
        );
    }

    #[tokio::test]
    async fn load_corrupt_file() {
        // Go TestLoadCorruptFile.
        use super::super::test_support::TempCreds;

        let creds_dir = TempCreds::new().await;
        std::fs::write(&creds_dir.path, b"{not json").expect("write corrupt file");

        let err = load().await.expect_err("corrupt file fails to load");
        assert!(err.to_string().contains("corrupt"), "{err}");
    }

    #[tokio::test]
    async fn credential_storage_unavailable_under_tests_without_override() {
        // Go TestCredentialStorageUnavailableUnderTestsWithoutOverride: no
        // path override, so the test binary must never read or write the
        // developer's real login. Other chatgpt tests install overrides
        // under the crate-wide lock, so this test must hold it too.
        use super::super::error::{is_not_logged_in, Error};
        use super::super::login::start_login;

        let _guard = crate::test_lock::lock().await;

        let err = load().await.expect_err("no storage under tests");
        assert!(is_not_logged_in(&err));
        assert!(!logged_in().await);

        assert!(
            !logout().await.expect("logout without storage"),
            "nothing to remove"
        );

        let err = save(&Credentials {
            access_token: "x".into(),
            ..Default::default()
        })
        .await
        .expect_err("save without storage");
        assert!(err.is(&Error::CredentialsStorageUnavailable), "{err}");

        let listen_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&listen_called);
        let restore = seams::set_callback_listener_for_tests(std::sync::Arc::new(
            move |_ctx, _network, _addr| {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                Err(std::io::Error::other("listener must not be reached"))
            },
        ));
        let err = start_login(&Context::background())
            .await
            .err()
            .expect("start login without storage");
        restore();
        assert!(err.is(&Error::CredentialsStorageUnavailable), "{err}");
        assert!(
            !listen_called.load(std::sync::atomic::Ordering::SeqCst),
            "StartLogin must fail upfront when credential storage is unavailable"
        );
    }

    #[tokio::test]
    async fn has_credentials_file_rules() {
        // Go TestHasCredentialsFile.
        use super::super::error::is_not_logged_in;
        use super::super::test_support::TempCreds;

        // Without an override under cargo test, must never inspect the
        // developer's real file. TempCreds::with_guard keeps the crate-wide
        // lock across both phases so a parallel test cannot install an
        // override mid-test.
        let guard = crate::test_lock::lock().await;
        assert!(!has_credentials_file());

        let creds = TempCreds::with_guard(guard);
        assert!(!has_credentials_file());

        std::fs::write(&creds.path, br#"{"refresh_token":"rt"}"#).expect("write file");
        assert!(has_credentials_file());
        let err = load_snapshot()
            .await
            .expect_err("refresh-token-only file has no access token");
        assert!(is_not_logged_in(&err), "{err}");

        assert!(
            logout_context(&Context::background())
                .await
                .expect("logout removes the corrupt-ish file"),
            "logout reports the removed file"
        );
        assert!(!has_credentials_file());
    }

    #[tokio::test]
    async fn logout_context_removes_corrupt_file() {
        // Go TestLogoutContext_RemovesCorruptFile.
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        std::fs::write(&creds.path, b"{not json").expect("write corrupt file");

        assert!(
            logout_context(&Context::background())
                .await
                .expect("logout removes the corrupt file"),
            "removed"
        );
        assert!(!has_credentials_file());
    }

    #[tokio::test]
    async fn logout_context_pre_canceled_leaves_credentials_intact() {
        // Go TestLogoutContext_PreCanceledLeavesCredentialsIntact.
        use super::super::error::is_cancelled;
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "keep-me".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;

        let ctx = Context::background();
        ctx.cancel.cancel();

        let err = logout_context(&ctx)
            .await
            .expect_err("pre-cancelled logout must fail");
        assert!(is_cancelled(&err), "{err}");

        let stored = load().await.expect("credentials intact");
        assert_eq!(stored.access_token, "keep-me");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn logout_context_cancels_while_refresh_holds_store_lock() {
        // Go TestLogoutContext_CancelsWhileRefreshHoldsStoreLock:
        // interactive sign-out must respect cancellation instead of blocking
        // behind the storeMu that an in-flight network refresh holds.
        use std::sync::Arc;

        use super::super::claims::{chatgpt_claims, make_jwt};
        use super::super::error::is_cancelled;
        use super::super::seams;
        use super::super::test_support::{
            Gate, IssuerResponse, IssuerServer, SeamStack, TempCreds,
        };
        use super::super::token::access_token;

        let new_access = make_jwt(&chatgpt_claims("acc_refreshed", "plus"));
        let gate = Arc::new(Gate::new());
        let issued = new_access.clone();
        let handler_gate = Arc::clone(&gate);
        let server = IssuerServer::start(Arc::new(move |_request, stream| {
            // Go: close(refreshStarted); <-releaseRefresh; encode tokens.
            handler_gate.entered();
            assert!(handler_gate.wait_release(stream), "gate released");
            IssuerResponse {
                status: 200,
                body: serde_json::json!({
                    "access_token": issued,
                    "refresh_token": "refresh-2",
                    "expires_in": 3600,
                })
                .to_string(),
            }
        }));

        let creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&server.uri()));

        creds
            .write(&Credentials {
                access_token: "expired".into(),
                refresh_token: "refresh-1".into(),
                expires_at: Some(Utc::now() - Duration::minutes(1)),
                ..Default::default()
            })
            .await;

        let refresh = tokio::spawn(async { access_token(&Context::background()).await });
        gate.wait_entered();

        let logout_ctx = Context::background();
        let task_ctx = logout_ctx.clone();
        let logout = tokio::spawn(async move { logout_context(&task_ctx).await });
        // Cancel logout while AccessToken still holds storeMu across the HTTP call.
        logout_ctx.cancel.cancel();

        let res = tokio::time::timeout(std::time::Duration::from_secs(2), logout)
            .await
            .expect("LogoutContext must respect cancellation instead of blocking on storeMu")
            .expect("logout task panicked");
        let err = res.expect_err("cancelled logout");
        assert!(is_cancelled(&err), "{err}");

        gate.release();
        let token = refresh.await.expect("refresh task").expect("refresh ok");
        assert_eq!(token, new_access);

        // Because logout was cancelled before acquiring storeMu, credentials remain intact.
        let stored = load().await.expect("load");
        assert_eq!(stored.access_token, new_access);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn logout_context_serialized_after_refresh_prevents_resurrection() {
        // Go TestLogoutContext_SerializedAfterRefreshPreventsResurrection:
        // logout queues behind the in-flight refresh on storeMu, then removes
        // the credentials the refresh persisted — the refresh must not
        // resurrect a removed login.
        use std::sync::Arc;

        use super::super::claims::{chatgpt_claims, make_jwt};
        use super::super::seams;
        use super::super::test_support::{
            Gate, IssuerResponse, IssuerServer, SeamStack, TempCreds,
        };
        use super::super::token::access_token;

        let new_access = make_jwt(&chatgpt_claims("acc_refreshed", "plus"));
        let gate = Arc::new(Gate::new());
        let issued = new_access.clone();
        let handler_gate = Arc::clone(&gate);
        let server = IssuerServer::start(Arc::new(move |_request, stream| {
            handler_gate.entered();
            assert!(handler_gate.wait_release(stream), "gate released");
            IssuerResponse {
                status: 200,
                body: serde_json::json!({
                    "access_token": issued,
                    "refresh_token": "refresh-2",
                    "expires_in": 3600,
                })
                .to_string(),
            }
        }));

        let creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&server.uri()));

        creds
            .write(&Credentials {
                access_token: "expired".into(),
                refresh_token: "refresh-1".into(),
                expires_at: Some(Utc::now() - Duration::minutes(1)),
                ..Default::default()
            })
            .await;

        let refresh = tokio::spawn(async { access_token(&Context::background()).await });
        gate.wait_entered();

        let logout = tokio::spawn(async { logout_context(&Context::background()).await });

        gate.release();
        let token = refresh.await.expect("refresh task").expect("refresh ok");
        assert_eq!(token, new_access);

        let removed = logout.await.expect("logout task").expect("logout ok");
        assert!(removed, "logout removes the refreshed credentials");
        assert!(
            !logged_in().await,
            "in-flight refresh must not resurrect credentials after logout"
        );
    }

    #[tokio::test]
    async fn logout_if_matches_rejects_replacement_account() {
        // Go TestLogoutIfMatchesContext subtest "rejects deleting replacement account".
        use super::super::error::is_credentials_changed;
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "access-A".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;

        let (_, fp_a) = load_snapshot_with_fingerprint().await;

        // Another process signs in as Account B before confirmation executes.
        creds
            .write(&Credentials {
                access_token: "access-B".into(),
                account_id: "acc_B".into(),
                email: "bob@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;

        let err = logout_if_matches_context(&Context::background(), Some(&fp_a))
            .await
            .expect_err("replacement account must be refused");
        assert!(is_credentials_changed(&err), "{err}");

        let stored = load().await.expect("load");
        assert_eq!(stored.email, "bob@example.com");
    }

    #[tokio::test]
    async fn logout_if_matches_corrupt_confirmation_rules() {
        // Go TestLogoutIfMatchesContext subtest "removes matching corrupt
        // file and rejects replacement after corrupt confirmation".
        use super::super::error::is_credentials_changed;
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        std::fs::write(&creds.path, b"{corrupt").expect("write corrupt file");

        let (snapshot_err, fp_corrupt) = load_snapshot_with_fingerprint().await;
        assert!(snapshot_err.is_err(), "corrupt file does not load");
        assert!(fp_corrupt.exists);
        assert!(!fp_corrupt.unreadable);
        assert!(!fp_corrupt.digest.is_empty());

        // Replacing the corrupt file with a valid login must be refused.
        creds
            .write(&Credentials {
                access_token: "fresh-valid".into(),
                account_id: "acc_B".into(),
                email: "bob@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;

        let err = logout_if_matches_context(&Context::background(), Some(&fp_corrupt))
            .await
            .expect_err("replacement after corrupt confirmation must be refused");
        assert!(is_credentials_changed(&err), "{err}");
        assert!(logged_in().await);

        // Confirming an unchanged corrupt file removes it cleanly.
        std::fs::write(&creds.path, b"{corrupt-2").expect("write corrupt file 2");
        let (_, fp_corrupt2) = load_snapshot_with_fingerprint().await;
        let removed = logout_if_matches_context(&Context::background(), Some(&fp_corrupt2))
            .await
            .expect("unchanged corrupt file removes cleanly");
        assert!(removed);
        assert!(!has_credentials_file());
    }

    #[tokio::test]
    async fn logout_if_matches_rejects_stale_same_account_relogin() {
        // Go TestLogoutIfMatchesContext subtest "rejects stale confirmation
        // after a new login to the same account".
        use super::super::error::is_credentials_changed;
        use super::super::test_support::{save_with_file_lock_for_tests, TempCreds};

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "old".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                login_id: "first".into(),
                ..Default::default()
            })
            .await;
        let (_, fingerprint) = load_snapshot_with_fingerprint().await;

        // A fresh login generation for the same account invalidates the
        // stale confirmation.
        save_with_file_lock_for_tests(&Credentials {
            access_token: "new".into(),
            account_id: "acc_A".into(),
            email: "alice@example.com".into(),
            login_id: "second".into(),
            ..Default::default()
        })
        .await;

        let err = logout_if_matches_context(&Context::background(), Some(&fingerprint))
            .await
            .expect_err("stale confirmation must be refused");
        assert!(is_credentials_changed(&err), "{err}");
        let stored = load().await.expect("load");
        assert_eq!(stored.login_id, "second");
    }

    #[tokio::test]
    async fn logout_if_matches_legacy_change_requires_fresh_confirmation() {
        // Go TestLogoutIfMatchesContext subtest "requires fresh confirmation
        // after same-account legacy credentials change".
        use super::super::error::is_credentials_changed;
        use super::super::test_support::{save_with_file_lock_for_tests, TempCreds};

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "old".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                ..Default::default()
            })
            .await;
        let (_, expected) = load_snapshot_with_fingerprint().await;

        save_with_file_lock_for_tests(&Credentials {
            access_token: "replacement".into(),
            account_id: "acc_A".into(),
            email: "alice@example.com".into(),
            ..Default::default()
        })
        .await;
        let err = logout_if_matches_context(&Context::background(), Some(&expected))
            .await
            .expect_err("legacy credentials changed under the same account");
        assert!(is_credentials_changed(&err), "{err}");

        let (_, current) = load_snapshot_with_fingerprint().await;
        let removed = logout_if_matches_context(&Context::background(), Some(&current))
            .await
            .expect("fresh confirmation removes");
        assert!(removed);
    }

    #[tokio::test]
    async fn logout_if_matches_allows_same_account_refresh() {
        // Go TestLogoutIfMatchesContext subtest "allows removal after
        // same-account token refresh".
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "access-A-1".into(),
                account_id: "acc_A".into(),
                login_id: "first".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::minutes(1)),
                ..Default::default()
            })
            .await;

        let (_, fp_a) = load_snapshot_with_fingerprint().await;

        // Routine token refresh for the same account updates access token.
        creds
            .write(&Credentials {
                access_token: "access-A-2".into(),
                account_id: "acc_A".into(),
                login_id: "first".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;

        let removed = logout_if_matches_context(&Context::background(), Some(&fp_a))
            .await
            .expect("same-account refresh still removes");
        assert!(removed);
        assert!(!logged_in().await);
    }

    #[tokio::test]
    async fn logout_if_matches_email_fallback_and_enrichment() {
        // Go TestLogoutIfMatchesContext subtest "allows same-account refresh
        // without AccountID via email fallback and enriches missing
        // AccountID".
        use super::super::error::is_credentials_changed;
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "access-1".into(),
                login_id: "same-login".into(),
                email: "Alice@Example.com".into(),
                expires_at: Some(Utc::now() + Duration::minutes(1)),
                ..Default::default()
            })
            .await;

        let (_, fp_alice) = load_snapshot_with_fingerprint().await;
        assert!(fp_alice.account_id.is_empty());

        // Different account without AccountID must be refused.
        creds
            .write(&Credentials {
                access_token: "access-bob".into(),
                login_id: "same-login".into(),
                email: "bob@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let err = logout_if_matches_context(&Context::background(), Some(&fp_alice))
            .await
            .expect_err("different account without AccountID");
        assert!(is_credentials_changed(&err), "{err}");

        // Different email with a new AccountID must be refused.
        creds
            .write(&Credentials {
                access_token: "access-bob-id".into(),
                login_id: "same-login".into(),
                account_id: "acc_bob".into(),
                email: "bob@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let err = logout_if_matches_context(&Context::background(), Some(&fp_alice))
            .await
            .expect_err("different email with AccountID");
        assert!(is_credentials_changed(&err), "{err}");

        // Refresh that populates a previously missing AccountID for the same
        // email (case-insensitive) must be allowed.
        creds
            .write(&Credentials {
                access_token: "access-enriched".into(),
                login_id: "same-login".into(),
                account_id: "acc_alice".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let removed = logout_if_matches_context(&Context::background(), Some(&fp_alice))
            .await
            .expect("enriched same-email refresh allowed");
        assert!(removed);
        assert!(!logged_in().await);

        // Same email with a conflicting AccountID or a dropped AccountID
        // must be refused.
        creds
            .write(&Credentials {
                access_token: "access-id-1".into(),
                login_id: "same-login".into(),
                account_id: "acc_workspace_1".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let (_, fp_with_id) = load_snapshot_with_fingerprint().await;

        creds
            .write(&Credentials {
                access_token: "access-id-2".into(),
                login_id: "same-login".into(),
                account_id: "acc_workspace_2".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let err = logout_if_matches_context(&Context::background(), Some(&fp_with_id))
            .await
            .expect_err("conflicting AccountID");
        assert!(is_credentials_changed(&err), "{err}");

        creds
            .write(&Credentials {
                access_token: "access-no-id".into(),
                login_id: "same-login".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let err = logout_if_matches_context(&Context::background(), Some(&fp_with_id))
            .await
            .expect_err("dropped AccountID");
        assert!(is_credentials_changed(&err), "{err}");

        // Same email (case-insensitive) with empty AccountID on both sides
        // succeeds.
        creds
            .write(&Credentials {
                access_token: "access-2".into(),
                login_id: "same-login".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let removed = logout_if_matches_context(&Context::background(), Some(&fp_alice))
            .await
            .expect("email fallback removes");
        assert!(removed);
        assert!(!logged_in().await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn logout_if_matches_cancels_while_file_lock_held_externally() {
        // Go TestLogoutIfMatchesContext subtest "cancels promptly while file
        // lock is held externally".
        use super::super::error::is_cancelled;
        use super::super::lock;
        use super::super::test_support::{os_file_lock_available, TempCreds};

        if !os_file_lock_available() {
            // Go requireOSFileLock: skip when the OS lock is unavailable.
            return;
        }

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "access-A".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let (_, fp_a) = load_snapshot_with_fingerprint().await;

        let external =
            lock::try_acquire_file_lock(&lock::lock_path_for(&creds.path)).expect("external lock");

        let ctx = Context::background();
        let task_ctx = ctx.clone();
        let done =
            tokio::spawn(async move { logout_if_matches_context(&task_ctx, Some(&fp_a)).await });
        ctx.cancel.cancel();

        let err = tokio::time::timeout(std::time::Duration::from_secs(2), done)
            .await
            .expect("LogoutIfMatchesContext must respect cancellation while waiting on file lock")
            .expect("logout task panicked")
            .expect_err("cancelled logout");
        assert!(is_cancelled(&err), "{err}");
        assert!(
            logged_in().await,
            "cancelled logout must leave credentials intact"
        );
        drop(external);
    }

    /// Go TestLogoutIfMatchesContext subtest "unreadable file directory and
    /// symlinks fail closed" (the `unreadable.matches(unreadable)` rules
    /// check lives in `fingerprint_matches_rules`; this is the file-system
    /// half, unix-only like Go's `GOOS != "windows"` branch).
    #[cfg(unix)]
    #[tokio::test]
    async fn logout_if_matches_unreadable_paths_fail_closed() {
        use std::os::unix::fs::PermissionsExt;

        use super::super::error::is_credentials_changed;
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;

        // Directory at credentials path fails closed on every OS.
        std::fs::create_dir(&creds.path).expect("mkdir at credentials path");
        let (snapshot_err, fp_dir) = load_snapshot_with_fingerprint().await;
        assert!(snapshot_err.is_err());
        assert!(fp_dir.exists);
        assert!(fp_dir.unreadable);

        let err = logout_if_matches_context(&Context::background(), Some(&fp_dir))
            .await
            .expect_err("directory fingerprint fails closed");
        assert!(is_credentials_changed(&err), "{err}");
        assert!(
            has_credentials_file(),
            "directory must remain intact when fingerprint fails closed"
        );
        std::fs::remove_dir(&creds.path).expect("remove directory");

        // Permission-denied regular file fails closed (skipped as root,
        // where mode 0o000 would not deny reads).
        if unsafe { libc::geteuid() } != 0 {
            std::fs::write(&creds.path, b"secret").expect("write secret");
            std::fs::set_permissions(&creds.path, std::fs::Permissions::from_mode(0o000))
                .expect("chmod 000");

            let (snapshot_err, fp_perm) = load_snapshot_with_fingerprint().await;
            assert!(snapshot_err.is_err());
            assert!(fp_perm.exists);
            assert!(fp_perm.unreadable);
            // Restore readability now (Go registers this as t.Cleanup
            // before asserting) so a failure cannot strand a 0o000 file.
            std::fs::set_permissions(&creds.path, std::fs::Permissions::from_mode(0o600))
                .expect("chmod 600");

            let err = logout_if_matches_context(&Context::background(), Some(&fp_perm))
                .await
                .expect_err("permission-denied file fails closed");
            assert!(is_credentials_changed(&err), "{err}");
            assert!(has_credentials_file());
            std::fs::remove_file(&creds.path).expect("remove secret");
        }

        // Dangling symlink fails closed.
        let scratch = tempfile::TempDir::new().expect("scratch dir");
        let missing = scratch.path().join("missing");
        std::os::unix::fs::symlink(&missing, &creds.path).expect("dangling symlink");
        let (snapshot_err, fp_dangling) = load_snapshot_with_fingerprint().await;
        assert!(snapshot_err.is_err());
        assert!(fp_dangling.exists);
        assert!(fp_dangling.unreadable);

        let err = logout_if_matches_context(&Context::background(), Some(&fp_dangling))
            .await
            .expect_err("dangling symlink fails closed");
        assert!(is_credentials_changed(&err), "{err}");
        assert!(has_credentials_file());
        std::fs::remove_file(&creds.path).expect("remove symlink");

        // Readable symlink also fails closed instead of following the link.
        let target = scratch.path().join("real-auth.json");
        std::fs::write(&target, br#"{"access_token":"tok"}"#).expect("write target");
        std::os::unix::fs::symlink(&target, &creds.path).expect("readable symlink");
        let (snapshot_err, fp_link) = load_snapshot_with_fingerprint().await;
        assert!(snapshot_err.is_err());
        assert!(fp_link.exists);
        assert!(fp_link.unreadable);

        let err = logout_if_matches_context(&Context::background(), Some(&fp_link))
            .await
            .expect_err("readable symlink fails closed");
        assert!(is_credentials_changed(&err), "{err}");
        assert!(has_credentials_file());
    }

    #[tokio::test]
    async fn logout_if_matches_cancel_after_generation_write() {
        // Go TestLogoutIfMatchesContext subtest "cancel after generation
        // write preserves credentials while post-unlink cancel preserves
        // removal".
        use super::super::error::is_cancelled;
        use super::super::seams;
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        write_logout_generation(&creds.path, "prior-generation")
            .await
            .expect("write generation");
        creds
            .write(&Credentials {
                access_token: "keep-if-cancelled".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
                ..Default::default()
            })
            .await;
        let (_, fp_a) = load_snapshot_with_fingerprint().await;

        // Ordering 1: cancel after the generation write and before the
        // unlink — credentials and generation must survive.
        let ctx = Context::background();
        let hook_token = ctx.cancel.clone();
        let hook_restore =
            seams::set_on_before_remove_credentials(std::sync::Arc::new(move || {
                hook_token.cancel();
            }));

        let err = logout_if_matches_context(&ctx, Some(&fp_a))
            .await
            .expect_err("cancel before unlink must fail");
        hook_restore(); // Go: onBeforeRemoveCredentials = nil
        assert!(is_cancelled(&err), "{err}");
        assert!(
            logged_in().await,
            "cancellation before unlink must leave credentials intact"
        );
        let generation = read_logout_generation(&creds.path)
            .await
            .expect("read generation");
        assert_eq!(generation, "prior-generation", "generation must roll back");

        // Ordering 2: unlink completes before cancel -> returns Ok(true).
        let ctx2 = Context::background();
        let removed = logout_if_matches_context(&ctx2, Some(&fp_a))
            .await
            .expect("logout completes before cancel");
        ctx2.cancel.cancel();
        assert!(removed);
        assert!(!logged_in().await);
    }

    #[tokio::test]
    async fn logout_restores_generation_when_removal_fails() {
        // Go TestLogoutRestoresGenerationWhenRemovalFails: a failed unlink
        // (non-empty directory at the credentials path) must restore the
        // previous sign-out generation.
        use super::super::test_support::TempCreds;

        let creds = TempCreds::new().await;
        write_logout_generation(&creds.path, "prior-generation")
            .await
            .expect("write generation");

        // A non-empty directory makes unlink fail.
        std::fs::create_dir(&creds.path).expect("mkdir at credentials path");
        std::fs::write(creds.path.join("child"), b"keep").expect("write child");

        let err = logout_context(&Context::background())
            .await
            .expect_err("unlink fails on a non-empty directory");
        assert!(
            err.to_string()
                .contains("failed to remove ChatGPT credentials"),
            "{err}"
        );

        let generation = read_logout_generation(&creds.path)
            .await
            .expect("read generation");
        assert_eq!(
            generation, "prior-generation",
            "failed removal must restore the previous generation"
        );
    }
}
