//! Shared on-disk token cache — ports `docker-agent/pkg/hubauth/cache.go`.
//!
//! Minted tokens are shared between ruagent processes through a file in the
//! cache directory: a CLI invocation, the MCP server it spawns and a sandbox
//! helper all authenticate as the same user, and re-exchanging the PAT in each
//! costs a credential-helper exec plus a round-trip to Hub.
//!
//! The file holds a bearer token, so it is owner-only inside a directory of its
//! own (also owner-only), and it is tied to a fingerprint of the credentials
//! that minted it: after a `docker logout` or an account switch the entry is
//! simply ignored. Every failure here is non-fatal — the token is re-minted
//! instead. File modes are POSIX-only; elsewhere the token is left to the ACLs
//! it inherits (see `ruagent_support::atomicfile`).

use std::path::PathBuf;

use ruagent_support::paths::get_cache_dir;

use crate::hubauth::exchange::validate;

/// The cached entry: the credential fingerprint that minted the token, and the
/// token itself.
#[derive(serde::Deserialize, serde::Serialize)]
struct CacheEntry {
    credentials: String,
    token: String,
}

/// Keeps the token in a subdirectory of this package's own rather than in the
/// cache root: the shared cache root usually already exists, world-readable, so
/// the owner-only mode must land on a directory we create ourselves.
fn cache_path() -> PathBuf {
    get_cache_dir().join("hubauth").join("hub-token.json")
}

/// Returns a token minted from the given credentials by this or another
/// process, when one is cached and not due for renewal.
pub(crate) fn load(cred_hash: &str) -> Option<String> {
    let data = std::fs::read(cache_path()).ok()?;
    let entry: CacheEntry = serde_json::from_slice(&data).ok()?;
    if entry.credentials != cred_hash || entry.token.is_empty() {
        return None;
    }
    // The same checks a fresh exchange goes through: a file that somehow holds
    // a token from another issuer, for another audience, or one due for
    // renewal, is no more trustworthy than a response off the wire.
    if let Err(err) = validate(&entry.token) {
        tracing::debug!(target: "hubauth", error = %err, "Ignoring the cached Docker token");
        return None;
    }
    Some(entry.token)
}

/// Publishes a minted token for other processes to reuse.
pub(crate) fn store(cred_hash: &str, token: &str) {
    let data = match serde_json::to_vec(&CacheEntry {
        credentials: cred_hash.to_string(),
        token: token.to_string(),
    }) {
        Ok(data) => data,
        Err(err) => {
            tracing::debug!(target: "hubauth", error = %err, "Could not encode the Docker token cache");
            return;
        }
    };

    let path = cache_path();
    let dir = match path.parent() {
        Some(d) => d,
        None => return,
    };
    // 0700 on the directory keeps the token unreadable during the window
    // between the atomic rename and its chmod.
    if let Err(err) = std::fs::create_dir_all(dir) {
        tracing::debug!(
            target: "hubauth",
            error = %err,
            "Could not create the Docker token cache directory"
        );
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) =
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        {
            tracing::debug!(
                target: "hubauth",
                error = %err,
                "Could not tighten the Docker token cache directory mode"
            );
            // Keep going: the file write still applies its own 0600 mode.
        }
    }
    if let Err(err) = ruagent_support::atomicfile::write(&path, data.as_slice(), 0o600) {
        tracing::debug!(target: "hubauth", error = %err, "Could not cache the Docker token");
    }
}

/// Removes the shared token, so no process keeps using one that this one found
/// to be unusable.
pub(crate) fn forget() {
    match std::fs::remove_file(cache_path()) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::debug!(
                target: "hubauth",
                error = %err,
                "Could not remove the cached Docker token"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        // The hubauth test lock is a std Mutex held across awaits on purpose:
        // it serializes cases that mutate process-global state (Go runs a
        // package's tests sequentially), and each #[tokio::test] runs on its
        // own thread, so a blocked locker never stalls the holder.
        clippy::await_holding_lock
    )]
    use super::*;
    use crate::hubauth::clock::CLOCK_SKEW_NANOS;
    use crate::hubauth::credentials::fingerprint;
    use crate::hubauth::expiry::RENEW_BEFORE;
    use crate::hubauth::identity::HUB_CLAIM;
    use crate::hubauth::test_helpers::{install_fake_hub, install_secret, TEST_TOKEN};
    use crate::hubauth::test_lock::lock;
    use crate::hubauth::token::{invalidate, token};
    use base64::Engine;
    use chrono::{DateTime, Utc};
    use ruagent_core::Context;
    use serde_json::{json, Map, Value};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    fn b64url(input: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input.as_bytes())
    }

    // Ports Go makeToken: a fake-signed JWT shaped like the ones Docker issues
    // for Hub. The default issuer/audience are the trusted ones exchange.rs
    // validates against, so a fresh token passes `validate`.
    fn make_token(
        exp: DateTime<Utc>,
        edit: impl FnOnce(&mut Map<String, Value>),
    ) -> String {
        let mut claims = Map::new();
        claims.insert("exp".to_string(), json!(exp.timestamp()));
        claims.insert("iss".to_string(), json!("https://api.docker.com/"));
        claims.insert("aud".to_string(), json!(["https://hub.docker.com"]));
        claims.insert(
            HUB_CLAIM.to_string(),
            json!({"username": "bob", "email": "bob@example.com"}),
        );
        edit(&mut claims);

        let header = b64url(r#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = b64url(&Value::Object(claims).to_string());
        format!("{header}.{payload}.fakesig")
    }

    // Ports Go longLived: a token valid well past the renewal window.
    fn long_lived() -> String {
        make_token(Utc::now() + Duration::from_secs(600), |_| {})
    }

    /// RAII guard: homes the shared cache under a throw-away temp dir and
    /// restores the default on drop (Go `paths.SetCacheDir(t.TempDir())` +
    /// cleanup). Panic-safe. The field is never read — keeping the `TempDir`
    /// alive and cleaned up is its only job.
    #[allow(dead_code)]
    struct CacheDirGuard(tempfile::TempDir);
    impl CacheDirGuard {
        fn new() -> Self {
            let tmp = tempfile::tempdir().expect("temp dir");
            ruagent_support::paths::set_cache_dir(tmp.path());
            Self(tmp)
        }
    }
    impl Drop for CacheDirGuard {
        fn drop(&mut self) {
            ruagent_support::paths::set_cache_dir("");
        }
    }

    /// RAII guard: zeroes the process-global clock skew and restores it on drop.
    struct SkewGuard(i64);
    impl SkewGuard {
        fn new() -> Self {
            Self(CLOCK_SKEW_NANOS.swap(0, Ordering::Relaxed))
        }
    }
    impl Drop for SkewGuard {
        fn drop(&mut self) {
            CLOCK_SKEW_NANOS.store(self.0, Ordering::Relaxed);
        }
    }

    #[cfg(unix)]
    fn perm(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).expect("stat").permissions().mode() & 0o777
    }

    // Ports Go TestSharedCache (7 subtests). Each section isolates itself with
    // `forget()` so the shared file from one section can't leak into the next.
    #[test]
    fn shared_cache() {
        let _guard = lock();
        let _cache = CacheDirGuard::new();
        let _skew = SkewGuard::new();

        // round-trips a token
        forget();
        let token = long_lived();
        store("fingerprint", &token);
        assert_eq!(load("fingerprint").as_deref(), Some(token.as_str()));

        // ignores another account's token
        forget();
        store("fingerprint", &long_lived());
        assert!(load("other-fingerprint").is_none());

        // ignores a token due for renewal: exp is renewBefore/2 away, so
        // renewAt (exp - renewBefore) is already in the past.
        forget();
        let renewing = make_token(
            Utc::now() + chrono::Duration::from_std(RENEW_BEFORE / 2).unwrap(),
            |_| {},
        );
        store("fingerprint", &renewing);
        assert!(load("fingerprint").is_none());

        // ignores a token that isn't a Docker Hub token: the file gets the same
        // checks as a fresh exchange.
        forget();
        let evil = make_token(Utc::now() + Duration::from_secs(3600), |claims| {
            claims.insert("iss".to_string(), json!("https://evil.example.com/"));
        });
        store("fingerprint", &evil);
        assert!(load("fingerprint").is_none());

        // survives a missing or corrupt file
        forget();
        assert!(load("fingerprint").is_none(), "missing file");
        std::fs::create_dir_all(cache_path().parent().unwrap()).unwrap();
        std::fs::write(cache_path(), b"{not json").unwrap();
        assert!(load("fingerprint").is_none(), "corrupt file");

        // is owner-only (POSIX): the token must not rely on the cache root
        // being owner-only.
        #[cfg(unix)]
        {
            forget();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                get_cache_dir(),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();

            store("fingerprint", &long_lived());

            assert_eq!(perm(&cache_path()), 0o600, "token file mode");
            assert_eq!(
                perm(cache_path().parent().unwrap()),
                0o700,
                "cache directory mode"
            );
        }

        // forget removes the file, and is idempotent
        forget();
        store("fingerprint", &long_lived());
        forget();
        assert!(!cache_path().exists(), "forget removed the token");
        forget(); // idempotent
    }

    // Ports Go TestTokenReusesAnotherProcessesToken.
    #[tokio::test]
    async fn token_reuses_another_processes_token() {
        let _guard = lock();
        let hub = install_fake_hub(&long_lived());
        install_secret(TEST_TOKEN);

        let shared = long_lived();
        store(&fingerprint("bob", TEST_TOKEN), &shared);

        let got = token(&Context::background()).await.expect("no error");
        assert_eq!(got, shared);
        assert!(hub.received().is_empty(), "no exchange needed");
    }

    // Ports Go TestTokenPublishesForOtherProcesses.
    #[tokio::test]
    async fn token_publishes_for_other_processes() {
        let _guard = lock();
        let _hub = install_fake_hub(&long_lived());
        install_secret(TEST_TOKEN);

        let got = token(&Context::background()).await.expect("no error");

        let cached = load(&fingerprint("bob", TEST_TOKEN)).expect("published for other processes");
        assert_eq!(cached, got);
    }

    // Ports Go TestInvalidateRemovesTheSharedToken.
    #[tokio::test]
    async fn invalidate_removes_the_shared_token() {
        let _guard = lock();
        let _hub = install_fake_hub(&long_lived());
        install_secret(TEST_TOKEN);

        let got = token(&Context::background()).await.expect("no error");
        invalidate(&got);

        assert!(
            load(&fingerprint("bob", TEST_TOKEN)).is_none(),
            "other processes must not keep using a rejected token"
        );
    }
}
