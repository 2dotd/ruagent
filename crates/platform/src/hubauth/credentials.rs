//! Credential helpers — ports `docker-agent/pkg/hubauth/credentials.go`.
//!
//! `dockerConfigCredentials` is intentionally not ported in this slice: it
//! needs the Docker CLI credential-helper plumbing and is deferred to a later
//! slice.

use sha2::{Digest, Sha256};

/// The credential store key `docker login` uses for Hub.
#[allow(dead_code)]
pub(crate) const INDEX_SERVER: &str = "https://index.docker.io/v1/";

/// Marks a stored secret as a Docker-issued access token (`dckr_pat_`,
/// `dckr_oat_`, ...). Anything else is an account password: 2FA can make it
/// unusable here and it is too sensitive to send around, so we never exchange
/// it.
#[allow(dead_code)]
pub(crate) const TOKEN_PREFIX: &str = "dckr_";

/// Reports whether `secret` is a Docker access token rather than a password.
#[allow(dead_code)]
pub(crate) fn is_access_token(secret: &str) -> bool {
    secret.starts_with(TOKEN_PREFIX)
}

/// Identifies a credential pair without keeping it in memory: sha256 hex of
/// `username + "\0" + secret`.
#[allow(dead_code)]
pub(crate) fn fingerprint(username: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(username.as_bytes());
    hasher.update([0]);
    hasher.update(secret.as_bytes());
    hex::encode(hasher.finalize())
}
