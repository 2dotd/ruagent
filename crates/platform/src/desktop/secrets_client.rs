//! Port of the `github.com/docker/secrets-engine/client` subset docker-agent
//! uses: Connect unary RPC over the engine socket (`rpc/`), `Authorize`,
//! `GetSecrets` and `Version` (`client.go`), connection errors with hints
//! (`errors.go`), secret patterns (`secrets/pattern.go`), the Docker realms
//! (`realms/`) and the Docker Hub session lookup (`dockerhub/`).

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::backend::{Conn, DialFuture};
use super::http1;
use super::proto::{self, Field};
use super::socket::dial_unix;

/// Connect error codes (`rpc.Code`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            f.write_str(&self.code)
        } else {
            write!(f, "{}: {}", self.code, self.message)
        }
    }
}

/// The SDK's `ConnectReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectReason {
    Unknown,
    NotRunning,
    PermissionDenied,
    Timeout,
}

impl ConnectReason {
    /// Go `ConnectReason.String`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRunning => "not running",
            Self::PermissionDenied => "permission denied",
            Self::Timeout => "timeout",
            Self::Unknown => "unknown",
        }
    }

    fn sentinel(self) -> Option<&'static str> {
        match self {
            Self::NotRunning => Some("secrets engine is not running"),
            Self::PermissionDenied => Some("permission denied connecting to the secrets engine"),
            Self::Timeout => Some("secrets engine did not respond in time"),
            Self::Unknown => None,
        }
    }
}

/// The SDK's `ConnectError`: the socket could not be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub reason: ConnectReason,
    pub socket_path: String,
    pub err: String,
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut msg = self
            .reason
            .sentinel()
            .unwrap_or("cannot connect to the secrets engine")
            .to_owned();
        if !self.socket_path.is_empty() {
            msg.push_str(" at ");
            msg.push_str(&self.socket_path);
        }
        if !self.err.is_empty() {
            msg.push_str(": ");
            msg.push_str(&self.err);
        }
        f.write_str(&msg)
    }
}

impl ConnectError {
    /// Go `ConnectError.Hint`.
    pub fn hint(&self) -> String {
        let socket = if self.socket_path.is_empty() {
            "the secrets engine socket".to_owned()
        } else {
            format!("{:?}", self.socket_path)
        };
        let desktop = !self.socket_path.is_empty()
            && std::path::Path::new(&self.socket_path)
                == std::path::Path::new(&desktop_socket_path());
        match (self.reason, desktop) {
            (ConnectReason::NotRunning, true) => {
                "Start Docker Desktop and retry: the secrets engine runs as part of it.".into()
            }
            (ConnectReason::NotRunning, false) => {
                format!("Start the secrets engine and retry: nothing is listening on {socket}.")
            }
            (ConnectReason::Timeout, true) => {
                "The secrets engine did not respond. Restart Docker Desktop and retry.".into()
            }
            (ConnectReason::Timeout, false) => {
                format!("The secrets engine on {socket} did not respond. Restart it and retry.")
            }
            (ConnectReason::PermissionDenied, _) => format!(
                "Your user lacks permission to connect to {socket}. Grant it read and write access to the socket and retry."
            ),
            (ConnectReason::Unknown, _) => String::new(),
        }
    }
}

/// A secrets-engine failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    Connect(ConnectError),
    Rpc(RpcError),
    /// `secrets.ErrAccessDenied`.
    AccessDenied,
    /// `secrets.ErrNotFound`.
    NotFound,
    /// `dockerhub.ErrNoSession` (and `ErrNoDefaultProfile`).
    NoSession(String),
    /// `dockerhub.ErrMissingAccessToken` / `ErrInvalidAccessToken`.
    InvalidSession(String),
    Other(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(e) => e.fmt(f),
            Self::Rpc(e) => e.fmt(f),
            Self::AccessDenied => f.write_str("access denied"),
            Self::NotFound => f.write_str("secret not found"),
            Self::NoSession(m) | Self::InvalidSession(m) | Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for EngineError {}

/// Go `clientconfig.DesktopSocketPath`: `<user cache dir>/docker-secrets-engine/engine.sock`.
pub fn desktop_socket_path() -> String {
    let cache = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library").join("Caches"))
    } else if cfg!(windows) {
        std::env::var_os("LocalAppData").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    };
    cache
        .unwrap_or_else(std::env::temp_dir)
        .join("docker-secrets-engine")
        .join("engine.sock")
        .to_string_lossy()
        .into_owned()
}

/// Go `connectReason`.
fn connect_reason(e: &io::Error) -> ConnectReason {
    match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => ConnectReason::NotRunning,
        io::ErrorKind::PermissionDenied => ConnectReason::PermissionDenied,
        io::ErrorKind::TimedOut => ConnectReason::Timeout,
        _ => ConnectReason::Unknown,
    }
}

/// Go `secrets.Pattern.Match`: `*` is one component, `**` any number.
pub fn pattern_matches(pattern: &str, id: &str) -> bool {
    fn go(p: &[&str], s: &[&str]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((&"**", rest)) => (0..=s.len()).any(|i| go(rest, &s[i..])),
            Some((head, rest)) => match s.split_first() {
                Some((first, tail)) => (*head == "*" || head == first) && go(rest, tail),
                None => false,
            },
        }
    }
    let p: Vec<&str> = pattern.split('/').collect();
    let s: Vec<&str> = id.split('/').collect();
    go(&p, &s)
}

/// Go `ExpandPattern`: replaces the single `**` component.
pub fn expand_pattern(pattern: &str, with: &str) -> String {
    pattern
        .split('/')
        .map(|c| if c == "**" { with } else { c })
        .collect::<Vec<_>>()
        .join("/")
}

/// Go `secrets.ParseID` (the subset that matters here): non-empty
/// components without glob characters.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.split('/').all(|c| !c.is_empty() && !c.contains('*'))
}

/// Docker Hub realms (`realms/docker.go`).
pub const DOCKER_HUB_AUTH: &str = "docker/auth/hub/**";
pub const DOCKER_HUB_STAGING_AUTH: &str = "docker/auth/hub-staging/**";
pub const DOCKER_HUB_AUTH_METADATA: &str = "docker/auth/metadata/hub/**";
pub const DOCKER_HUB_STAGING_AUTH_METADATA: &str = "docker/auth/metadata/hub-staging/**";

/// One `GetSecrets` result (`secrets.Envelope`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Envelope {
    pub id: String,
    pub value: Vec<u8>,
    pub metadata: BTreeMap<String, String>,
    pub provider: String,
}

/// Go `resolver.AuthorizeResponse`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthorizeResponse {
    pub allow: bool,
    pub expiry: Option<DateTime<Utc>>,
}

/// The engine operations docker-agent needs (Go `engineAPI` + `Resolver`).
#[async_trait]
pub trait Engine: Send + Sync {
    async fn authorize(
        &self,
        patterns: &[String],
        timeout: Duration,
    ) -> Result<AuthorizeResponse, EngineError>;
    async fn get_secrets(
        &self,
        pattern: &str,
        timeout: Duration,
    ) -> Result<Vec<Envelope>, EngineError>;
    async fn version(&self, timeout: Duration) -> Result<String, EngineError>;
}

/// Go `client.New(WithSocketPath(...))`: Connect unary calls over HTTP/1.1.
pub struct SocketClient {
    pub socket_path: String,
    dial: std::sync::Arc<dyn Fn() -> DialFuture + Send + Sync>,
}

impl SocketClient {
    pub fn new(socket_path: impl Into<String>) -> Self {
        let socket_path = socket_path.into();
        let path = socket_path.clone();
        Self {
            socket_path,
            dial: std::sync::Arc::new(move || {
                let path = path.clone();
                Box::pin(async move { Ok(Box::new(dial_unix(&path).await?) as Box<dyn Conn>) })
            }),
        }
    }

    /// Go `rpc.Client.Call` + the SDK's dial-error mapping.
    async fn call(
        &self,
        procedure: &str,
        req: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, EngineError> {
        let connect_err = |e: io::Error| {
            EngineError::Connect(ConnectError {
                reason: connect_reason(&e),
                socket_path: self.socket_path.clone(),
                err: e.to_string(),
            })
        };
        let timeout_ms = timeout.as_millis().max(1).to_string();
        let fut = async {
            let conn = (self.dial)().await.map_err(connect_err)?;
            http1::send(
                conn,
                "POST",
                procedure,
                &[
                    ("Content-Type", "application/proto"),
                    ("Connect-Protocol-Version", "1"),
                    ("Connect-Timeout-Ms", &timeout_ms),
                ],
                req,
            )
            .await
            .map_err(|e| {
                EngineError::Rpc(RpcError {
                    code: "unavailable".into(),
                    message: e.to_string(),
                })
            })
        };
        let resp = tokio::time::timeout(timeout, fut).await.map_err(|_| {
            EngineError::Rpc(RpcError {
                code: "deadline_exceeded".into(),
                message: "context deadline exceeded".into(),
            })
        })??;
        let content_type = resp
            .header("content-type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if resp.status != 200 {
            let mut code = match resp.status {
                400 => "internal",
                401 => "unauthenticated",
                403 => "permission_denied",
                404 => "unimplemented",
                429 | 502 | 503 | 504 => "unavailable",
                _ => "unknown",
            }
            .to_owned();
            let mut message = resp.status_text.clone();
            if content_type == "application/json" {
                #[derive(Deserialize)]
                struct Wire {
                    #[serde(default)]
                    code: String,
                    #[serde(default)]
                    message: String,
                }
                if let Ok(w) = serde_json::from_slice::<Wire>(&resp.body) {
                    if !w.code.is_empty() {
                        code = w.code;
                    }
                    message = w.message;
                }
            }
            return Err(EngineError::Rpc(RpcError { code, message }));
        }
        if content_type != "application/proto" {
            return Err(EngineError::Rpc(RpcError {
                code: "unknown".into(),
                message: format!(
                    "invalid content-type {content_type:?}: expecting \"application/proto\""
                ),
            }));
        }
        Ok(resp.body)
    }
}

fn decode_err(e: String) -> EngineError {
    EngineError::Rpc(RpcError {
        code: "internal".into(),
        message: format!("unmarshal response: {e}"),
    })
}

#[async_trait]
impl Engine for SocketClient {
    async fn authorize(
        &self,
        patterns: &[String],
        timeout: Duration,
    ) -> Result<AuthorizeResponse, EngineError> {
        let mut req = Vec::new();
        for p in patterns {
            proto::put_bytes(&mut req, 1, p.as_bytes());
        }
        let body = match self
            .call("/resolver.v1.AuthorizerService/Authorize", &req, timeout)
            .await
        {
            Err(EngineError::Rpc(e)) if e.code == "permission_denied" => {
                return Err(EngineError::AccessDenied)
            }
            other => other?,
        };
        let mut out = AuthorizeResponse::default();
        for (n, f) in proto::fields(&body).map_err(decode_err)? {
            match (n, &f) {
                (1, Field::Varint(d)) => out.allow = *d == 1,
                (2, _) => out.expiry = proto::timestamp(&f).map_err(decode_err)?,
                _ => {}
            }
        }
        Ok(out)
    }

    async fn get_secrets(
        &self,
        pattern: &str,
        timeout: Duration,
    ) -> Result<Vec<Envelope>, EngineError> {
        let mut req = Vec::new();
        proto::put_bytes(&mut req, 1, pattern.as_bytes());
        let body = match self
            .call("/resolver.v1.ResolverService/GetSecrets", &req, timeout)
            .await
        {
            Err(EngineError::Rpc(e)) if e.code == "not_found" => return Err(EngineError::NotFound),
            other => other?,
        };
        let mut out = Vec::new();
        for (n, f) in proto::fields(&body).map_err(decode_err)? {
            let (1, Field::Bytes(env)) = (n, f) else {
                continue;
            };
            let mut e = Envelope::default();
            for (n, f) in proto::fields(env).map_err(decode_err)? {
                match (n, &f) {
                    (1, _) => e.id = proto::string(&f),
                    (2, Field::Bytes(v)) => e.value = v.to_vec(),
                    (3, _) => e.provider = proto::string(&f),
                    (8, Field::Bytes(entry)) => {
                        let (mut k, mut v) = (String::new(), String::new());
                        for (n, f) in proto::fields(entry).map_err(decode_err)? {
                            match n {
                                1 => k = proto::string(&f),
                                2 => v = proto::string(&f),
                                _ => {}
                            }
                        }
                        e.metadata.insert(k, v);
                    }
                    _ => {}
                }
            }
            // Go skips envelopes whose ID does not parse.
            if valid_id(&e.id) {
                out.push(e);
            }
        }
        Ok(out)
    }

    async fn version(&self, timeout: Duration) -> Result<String, EngineError> {
        let body = self
            .call("/health.v1.VersionService/GetVersion", &[], timeout)
            .await?;
        let mut version = String::new();
        for (n, f) in proto::fields(&body).map_err(decode_err)? {
            if n == 1 {
                version = proto::string(&f);
            }
        }
        Ok(version)
    }
}

/// Go `dockerhub.UserSession`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct UserSession {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub claims: Claims,
}

/// The Docker Hub session claims docker-agent reads.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Claims {
    #[serde(default, rename = "exp", deserialize_with = "numeric_date")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub username: String,
}

/// Go `NumericDate.UnmarshalJSON`: fractional epoch seconds, null is unset.
fn numeric_date<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    let v: Option<f64> = Option::deserialize(d)?;
    let Some(epoch) = v else { return Ok(None) };
    if epoch.abs() > 1e15 {
        return Err(serde::de::Error::custom(format!(
            "parse numeric date: {epoch} is out of range"
        )));
    }
    let secs = epoch.trunc() as i64;
    let nanos = ((epoch - epoch.trunc()) * 1e9) as u32;
    Ok(DateTime::from_timestamp(secs, nanos))
}

/// Go `checkJWT`: three segments, a header with `alg`, an object payload,
/// a base64url signature.
fn check_jwt(token: &str) -> Result<(), String> {
    let segs: Vec<&str> = token.split('.').collect();
    if segs.len() != 3 {
        return Err(format!(
            "expected 3 dot-separated segments, got {}",
            segs.len()
        ));
    }
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header: serde_json::Value = b64
        .decode(segs[0])
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("header: invalid")?;
    if header
        .get("alg")
        .and_then(|a| a.as_str())
        .unwrap_or("")
        .is_empty()
    {
        return Err("header: missing alg".into());
    }
    let payload: serde_json::Value = b64
        .decode(segs[1])
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("payload: invalid")?;
    if !payload.is_object() {
        return Err("payload: not a JSON object".into());
    }
    if segs[2].is_empty() {
        return Err("missing signature".into());
    }
    b64.decode(segs[2]).map_err(|e| format!("signature: {e}"))?;
    Ok(())
}

fn parse_user_session(env: &Envelope) -> Result<UserSession, EngineError> {
    let session: UserSession = serde_json::from_slice(&env.value)
        .map_err(|e| EngineError::Other(format!("decode user session: {e}")))?;
    if session.access_token.is_empty() {
        return Err(EngineError::InvalidSession(
            "decode user session: no access token in payload".into(),
        ));
    }
    check_jwt(&session.access_token).map_err(|e| {
        EngineError::InvalidSession(format!(
            "decode user session: access token is not a JWT: {e}"
        ))
    })?;
    Ok(session)
}

/// Go `dockerhub.ClientAuth.GetDefaultSession`: the default profile names
/// the account entry whose session is returned.
pub async fn get_default_session(
    engine: &dyn Engine,
    staging: bool,
    timeout: Duration,
) -> Result<UserSession, EngineError> {
    let (accounts, profiles) = if staging {
        (DOCKER_HUB_STAGING_AUTH, DOCKER_HUB_STAGING_AUTH_METADATA)
    } else {
        (DOCKER_HUB_AUTH, DOCKER_HUB_AUTH_METADATA)
    };
    const NO_DEFAULT: &str =
        "no default account profile set: user is not authenticated for this application";
    let default_entry = expand_pattern(profiles, "default");
    let envelopes = match engine.get_secrets(&default_entry, timeout).await {
        Err(EngineError::NotFound) => return Err(EngineError::NoSession(NO_DEFAULT.into())),
        Err(e) => {
            return Err(EngineError::Other(format!(
                "retrieve default account metadata: {e}"
            )))
        }
        Ok(v) => v,
    };
    #[derive(Deserialize)]
    struct Profile {
        #[serde(default)]
        user_id: String,
    }
    let mut errs = Vec::new();
    let mut user_id = None;
    for env in &envelopes {
        match serde_json::from_slice::<Profile>(&env.value) {
            Ok(p) if !p.user_id.is_empty() => {
                user_id = Some(p.user_id);
                break;
            }
            Ok(_) => errs.push("decode profile metadata: no user ID in payload".to_owned()),
            Err(e) => errs.push(format!("decode profile metadata: {e}")),
        }
    }
    let Some(user_id) = user_id else {
        return Err(if errs.is_empty() {
            EngineError::NoSession(NO_DEFAULT.into())
        } else {
            EngineError::Other(errs.join("\n"))
        });
    };
    if !valid_id(&user_id) {
        return Err(EngineError::Other(format!(
            "default profile user id: invalid ID {user_id:?}"
        )));
    }
    let account_entry = expand_pattern(accounts, "*");
    if !pattern_matches(&account_entry, &user_id) {
        return Err(EngineError::Other(format!(
            "default profile user id {user_id:?} is not an account entry in the {accounts} realm"
        )));
    }
    let envelopes = match engine.get_secrets(&user_id, timeout).await {
        Err(EngineError::NotFound) => {
            return Err(EngineError::NoSession(
                "user is not authenticated for this application".into(),
            ))
        }
        Err(e) => {
            return Err(EngineError::Other(format!(
                "retrieve user access token: {e}"
            )))
        }
        Ok(v) => v,
    };
    let mut first_err = None;
    for env in &envelopes {
        match parse_user_session(env) {
            Ok(s) => return Ok(s),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap_or_else(|| {
        EngineError::NoSession("user is not authenticated for this application".into())
    }))
}
