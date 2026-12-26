//! Credential helpers — ports `docker-agent/pkg/hubauth/credentials.go`.
//!
//! `dockerConfigCredentials` reads the Hub credentials the Docker CLI config
//! (`docker login`, including Docker Desktop's sign-in) leaves behind, going
//! through the configured credential helper when there is one.

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine;
use ruagent_support::paths::get_home_dir;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::hubauth::HubError;

/// The credential store key `docker login` uses for Hub.
pub(crate) const INDEX_SERVER: &str = "https://index.docker.io/v1/";

/// Marks a stored secret as a Docker-issued access token (`dckr_pat_`,
/// `dckr_oat_`, ...). Anything else is an account password: 2FA can make it
/// unusable here and it is too sensitive to send around, so we never exchange
/// it.
pub(crate) const TOKEN_PREFIX: &str = "dckr_";

/// Reports whether `secret` is a Docker access token rather than a password.
#[allow(dead_code)] // wired by `token.rs` (slice 2b's freshToken)
pub(crate) fn is_access_token(secret: &str) -> bool {
    secret.starts_with(TOKEN_PREFIX)
}

/// Identifies a credential pair without keeping it in memory: sha256 hex of
/// `username + "\0" + secret`.
#[allow(dead_code)] // wired by `token.rs` (slice 2b's freshToken)
pub(crate) fn fingerprint(username: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(username.as_bytes());
    hasher.update([0]);
    hasher.update(secret.as_bytes());
    hex::encode(hasher.finalize())
}

/// Reads the Hub credentials from the Docker CLI config, going through the
/// configured credential helper when there is one.
///
/// A helper that answers with an identity token instead of a password is of no
/// use here: that token authenticates to the registry, not to Hub. The caller
/// (`freshToken`) filters on [`is_access_token`], so a registry token is
/// rejected there rather than exchanged.
pub(crate) fn docker_config_credentials() -> Result<(String, String), HubError> {
    let cfg: DockerConfig = std::fs::read(docker_config_path())
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default();
    resolve_in(&cfg, INDEX_SERVER)
        .ok_or_else(|| HubError::other("reading Docker credentials"))
}

/// Go `docker/cli` `config.Load(config.Dir())`: `$DOCKER_CONFIG/config.json`,
/// else `~/.docker/config.json`.
fn docker_config_path() -> PathBuf {
    match std::env::var_os("DOCKER_CONFIG") {
        Some(dir) => PathBuf::from(dir).join("config.json"),
        None => get_home_dir().join(".docker").join("config.json"),
    }
}

#[derive(Deserialize, Default)]
struct DockerConfig {
    #[serde(default)]
    auths: BTreeMap<String, AuthEntry>,
    #[serde(default, rename = "credHelpers")]
    cred_helpers: BTreeMap<String, String>,
    #[serde(default, rename = "credsStore")]
    creds_store: String,
}

#[derive(Deserialize, Default)]
struct AuthEntry {
    #[serde(default)]
    auth: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

/// Go `cfg.GetAuthConfig(indexServer)`: a per-server `credHelpers` entry, then
/// the `auths` map, then the default `credsStore`. Returns the username and
/// secret (password / PAT) it resolves to.
fn resolve_in(cfg: &DockerConfig, key: &str) -> Option<(String, String)> {
    if let Some(helper) = cfg.cred_helpers.get(key) {
        if let Some(cred) = helper_get(helper, key) {
            return Some(cred);
        }
    }

    let entry = cfg.auths.get(key).or_else(|| {
        let want = normalize_server(key);
        cfg.auths
            .iter()
            .find(|(k, _)| normalize_server(k) == want)
            .map(|(_, v)| v)
    });
    if let Some(e) = entry {
        if !e.username.is_empty() {
            return Some((e.username.clone(), e.password.clone()));
        }
        // The `auth` field is base64 of "username:password".
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(&e.auth) {
            if let Some((u, p)) = String::from_utf8_lossy(&raw).split_once(':') {
                return Some((u.to_string(), p.to_string()));
            }
        }
    }

    if !cfg.creds_store.is_empty() {
        if let Some(cred) = helper_get(&cfg.creds_store, key) {
            return Some(cred);
        }
    }
    None
}

/// Runs `docker-credential-<helper> get`, feeding it `server` on stdin, and
/// parses the `{Username, Secret}` it answers with.
fn helper_get(helper: &str, server: &str) -> Option<(String, String)> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[derive(Deserialize)]
    struct Cred {
        #[serde(rename = "Username")]
        username: String,
        #[serde(rename = "Secret")]
        secret: String,
    }

    let mut child = Command::new(format!("docker-credential-{helper}"))
        .arg("get")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.as_mut()?.write_all(server.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let cred: Cred = serde_json::from_slice(&out.stdout).ok()?;
    Some((cred.username, cred.secret))
}

/// Strips the scheme and trailing slash so `https://index.docker.io/v1/` and
/// `index.docker.io/v1` match the same server.
fn normalize_server(server: &str) -> String {
    server
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}
