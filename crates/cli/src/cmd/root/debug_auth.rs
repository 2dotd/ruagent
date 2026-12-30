//! Port of `cmd/root/debug_auth.go`: `debug auth` prints the Docker token
//! (`ruagent_platform::desktop`) with its parsed JWT claims.
//!
//! The secrets-engine SDK's `ConnectError` is modelled by
//! [`SecretsEngineError`], converted from the platform's `EngineError`.
//! Deviation: no telemetry `TrackCommand` (telemetry is not wired in cli).

use std::io::Write;

use base64::Engine as _;
use chrono::{DateTime, Local, Utc};
use serde::Serialize;

/// Go `authInfo`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AuthInfo {
    pub token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subject: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub issuer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issued_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    pub expired: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets_engine: Option<SecretsEngineInfo>,
}

/// Go `secretsEngineInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SecretsEngineInfo {
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub socket: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

/// The secrets-engine SDK's `ConnectReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectReason {
    Unknown,
    NotRunning,
    PermissionDenied,
    Timeout,
}

impl ConnectReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::NotRunning => "not running",
            Self::PermissionDenied => "permission denied",
            Self::Timeout => "timeout",
        }
    }
}

/// Why the secrets engine supplied no token: the SDK's `ConnectError`
/// (possibly wrapped, `message` is the full error text) or any other error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretsEngineError {
    Connect {
        message: String,
        reason: ConnectReason,
        socket: String,
        hint: String,
    },
    Other(String),
}

impl SecretsEngineError {
    fn message(&self) -> &str {
        match self {
            Self::Connect { message, .. } | Self::Other(message) => message,
        }
    }
}

impl From<&ruagent_platform::desktop::secrets_client::EngineError> for SecretsEngineError {
    fn from(e: &ruagent_platform::desktop::secrets_client::EngineError) -> Self {
        use ruagent_platform::desktop::secrets_client::{ConnectReason as R, EngineError};
        match e {
            EngineError::Connect(c) => Self::Connect {
                message: c.to_string(),
                reason: match c.reason {
                    R::NotRunning => ConnectReason::NotRunning,
                    R::PermissionDenied => ConnectReason::PermissionDenied,
                    R::Timeout => ConnectReason::Timeout,
                    R::Unknown => ConnectReason::Unknown,
                },
                socket: c.socket_path.clone(),
                hint: c.hint(),
            },
            other => Self::Other(other.to_string()),
        }
    }
}

/// Go `noTokenInfo`.
#[derive(Debug, Serialize)]
struct NoTokenInfo {
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    secrets_engine: Option<SecretsEngineInfo>,
}

/// Go `newDebugAuthCmd` RunE.
pub async fn run(ctx: &ruagent_core::Context, w: &mut dyn Write, json: bool) -> Result<(), String> {
    use ruagent_platform::desktop;

    let (token, source) = desktop::login::get_token_with_source(ctx).await;
    let engine_err = desktop::secrets_engine_error().map(|e| SecretsEngineError::from(&e));
    let engine = new_secrets_engine_info(engine_err.as_ref(), !token.is_empty());
    let io = |e: std::io::Error| e.to_string();
    if token.is_empty() {
        if json {
            let out = NoTokenInfo {
                error: "no token found (is Docker Desktop running, or are you logged in with `docker login`?)".into(),
                secrets_engine: engine,
            };
            let s = serde_json::to_string(&out).map_err(|e| e.to_string())?;
            return writeln!(w, "{s}").map_err(io);
        }
        writeln!(
            w,
            "No token found. Is Docker Desktop running, or are you logged in with `docker login`?"
        )
        .map_err(io)?;
        return print_secrets_engine_text(w, engine.as_ref()).map_err(io);
    }
    let mut info = parse_auth_info(&token).map_err(|e| format!("failed to parse JWT: {e}"))?;
    info.source = source.as_str().to_string();
    info.secrets_engine = engine;
    let user = desktop::login::get_user_info(ctx).await;
    info.username = user.username;
    info.email = user.email;
    if json {
        let s = serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?;
        return writeln!(w, "{s}").map_err(io);
    }
    print_auth_info_text(w, &info).map_err(io)
}

/// Go `parseAuthInfo`: claims of an unverified JWT.
pub fn parse_auth_info(token: &str) -> Result<AuthInfo, String> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err("token is malformed: token contains an invalid number of segments".into());
    }
    let decode = |seg: &str| -> Result<serde_json::Value, String> {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(seg.trim_end_matches('='))
            .map_err(|e| format!("token is malformed: could not base64 decode: {e}"))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| format!("token is malformed: could not JSON decode: {e}"))
    };
    decode(parts[0])?;
    let claims = decode(parts[1])?;
    let str_claim = |k: &str| {
        claims
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let time_claim = |k: &str| {
        claims
            .get(k)
            .and_then(|v| v.as_f64())
            .and_then(|s| DateTime::from_timestamp(s.trunc() as i64, 0))
    };
    let expires_at = time_claim("exp");
    Ok(AuthInfo {
        token: token.to_string(),
        subject: str_claim("sub"),
        issuer: str_claim("iss"),
        issued_at: time_claim("iat"),
        expired: expires_at.is_some_and(|e| e < Utc::now()),
        expires_at,
        ..Default::default()
    })
}

fn local_rfc3339(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Go `printAuthInfoText`.
pub fn print_auth_info_text(w: &mut dyn Write, info: &AuthInfo) -> std::io::Result<()> {
    writeln!(
        w,
        "Token:      {}",
        super::debug_oauth::truncate_token(&info.token)
    )?;
    for (label, v) in [
        ("Source:     ", &info.source),
        ("Username:   ", &info.username),
        ("Email:      ", &info.email),
        ("Subject:    ", &info.subject),
        ("Issuer:     ", &info.issuer),
    ] {
        if !v.is_empty() {
            writeln!(w, "{label}{v}")?;
        }
    }
    if let Some(t) = info.issued_at {
        writeln!(w, "Issued at:  {}", local_rfc3339(t))?;
    }
    if let Some(t) = info.expires_at {
        writeln!(w, "Expires at: {}", local_rfc3339(t))?;
    }
    if info.expired {
        writeln!(w, "Status:     ❌ Expired")?;
    } else {
        writeln!(w, "Status:     ✅ Valid")?;
    }
    print_secrets_engine_text(w, info.secrets_engine.as_ref())
}

/// Go `newSecretsEngineInfo`: "not running" is left out when another source
/// supplied a token.
pub fn new_secrets_engine_info(
    err: Option<&SecretsEngineError>,
    token_found: bool,
) -> Option<SecretsEngineInfo> {
    let err = err?;
    if let SecretsEngineError::Connect {
        reason: ConnectReason::NotRunning,
        ..
    } = err
    {
        if token_found {
            return None;
        }
    }
    let mut info = SecretsEngineInfo {
        error: err.message().to_string(),
        ..Default::default()
    };
    if let SecretsEngineError::Connect {
        reason,
        socket,
        hint,
        ..
    } = err
    {
        if *reason != ConnectReason::Unknown {
            info.reason = reason.as_str().to_string();
        }
        info.socket = socket.clone();
        info.hint = hint.clone();
    }
    Some(info)
}

/// Go `printSecretsEngineText`.
pub fn print_secrets_engine_text(
    w: &mut dyn Write,
    info: Option<&SecretsEngineInfo>,
) -> std::io::Result<()> {
    let Some(info) = info else {
        return Ok(());
    };
    writeln!(w)?;
    let what = if info.reason.is_empty() {
        &info.error
    } else {
        &info.reason
    };
    writeln!(w, "Secrets engine: {what}")?;
    if !info.socket.is_empty() {
        writeln!(w, "Socket:         {}", info.socket)?;
    }
    if !info.hint.is_empty() {
        writeln!(w, "Hint:           {}", info.hint)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Go `buildTestJWT`.
    fn build_test_jwt(claims: serde_json::Value) -> String {
        let b = |s: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        format!(
            "{}.{}.{}",
            b(br#"{"alg":"HS256","typ":"JWT"}"#),
            b(claims.to_string().as_bytes()),
            b(b"fakesig")
        )
    }

    const TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.xxxxxxxxxxxx.yyyyyyyy1234567890";

    fn render(info: &AuthInfo) -> String {
        let mut out = Vec::new();
        print_auth_info_text(&mut out, info).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn parse_auth_info_valid_token() {
        let now = Utc::now().timestamp();
        let exp = now + 3600;
        let token = build_test_jwt(serde_json::json!({
            "sub": "user-123", "iss": "docker", "iat": now, "exp": exp,
        }));
        let info = parse_auth_info(&token).unwrap();
        assert_eq!(info.token, token);
        assert_eq!(info.subject, "user-123");
        assert_eq!(info.issuer, "docker");
        assert!(!info.expired);
        assert_eq!(info.issued_at.unwrap().timestamp(), now);
        assert_eq!(info.expires_at.unwrap().timestamp(), exp);
    }

    #[test]
    fn parse_auth_info_expired_token() {
        let exp = Utc::now().timestamp() - 3600;
        let token = build_test_jwt(serde_json::json!({"sub": "user-456", "exp": exp}));
        let info = parse_auth_info(&token).unwrap();
        assert!(info.expired);
        assert_eq!(info.subject, "user-456");
    }

    #[test]
    fn parse_auth_info_invalid_token() {
        assert!(parse_auth_info("not-a-jwt").is_err());
    }

    #[test]
    fn print_auth_info_text_fields() {
        let info = AuthInfo {
            token: TOKEN.into(),
            username: "testuser".into(),
            email: "test@example.com".into(),
            subject: "sub-123".into(),
            issuer: "docker".into(),
            issued_at: Some(Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap()),
            expires_at: Some(Utc.with_ymd_and_hms(2099, 1, 1, 0, 0, 0).unwrap()),
            ..Default::default()
        };
        let out = render(&info);
        for want in [
            "testuser",
            "test@example.com",
            "sub-123",
            "docker",
            "✅ Valid",
        ] {
            assert!(out.contains(want), "missing {want}: {out}");
        }
    }

    #[test]
    fn print_auth_info_text_secrets_engine() {
        let info = AuthInfo {
            token: TOKEN.into(),
            secrets_engine: Some(SecretsEngineInfo {
                error: "retrieve default account metadata: permission denied connecting to the secrets engine at /run/engine.sock: dial failed".into(),
                reason: "permission denied".into(),
                socket: "/run/engine.sock".into(),
                hint: "Grant access and retry.".into(),
            }),
            ..Default::default()
        };
        assert!(render(&info).contains(
            "✅ Valid\n\nSecrets engine: permission denied\nSocket:         /run/engine.sock\nHint:           Grant access and retry.\n"
        ));
    }

    #[test]
    fn print_secrets_engine_text_without_reason() {
        let mut out = Vec::new();
        print_secrets_engine_text(
            &mut out,
            Some(&SecretsEngineInfo {
                error: "retrieve default account metadata: access denied".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\nSecrets engine: retrieve default account metadata: access denied\n"
        );
    }

    /// Adapted: the SDK's `ConnectError` and hints are modelled locally.
    #[test]
    fn new_secrets_engine_info_rows() {
        let socket = "/run/desktop/secrets-engine.sock";
        let connect = |reason: ConnectReason, prefix: &str| SecretsEngineError::Connect {
            message: format!(
                "{prefix}{} connecting to the secrets engine at {socket}: dial failed",
                reason.as_str()
            ),
            reason,
            socket: socket.into(),
            hint: format!("hint for {}", reason.as_str()),
        };
        let not_running = connect(ConnectReason::NotRunning, "");
        let wrapped_denied = connect(
            ConnectReason::PermissionDenied,
            "retrieve default account metadata: ",
        );
        let unknown = connect(ConnectReason::Unknown, "");
        let access_denied =
            SecretsEngineError::Other("retrieve default account metadata: access denied".into());
        let info = |e: &SecretsEngineError, reason: &str| SecretsEngineInfo {
            error: e.message().into(),
            reason: reason.into(),
            socket: socket.into(),
            hint: match e {
                SecretsEngineError::Connect { hint, .. } => hint.clone(),
                SecretsEngineError::Other(_) => String::new(),
            },
        };
        let rows: Vec<(
            &str,
            Option<&SecretsEngineError>,
            bool,
            Option<SecretsEngineInfo>,
        )> = vec![
            ("the engine answered", None, false, None),
            (
                "not running with a token from elsewhere",
                Some(&not_running),
                true,
                None,
            ),
            (
                "not running without a token",
                Some(&not_running),
                false,
                Some(info(&not_running, "not running")),
            ),
            (
                "permission denied with a token from elsewhere",
                Some(&wrapped_denied),
                true,
                Some(info(&wrapped_denied, "permission denied")),
            ),
            (
                "an unknown connection failure",
                Some(&unknown),
                false,
                Some(info(&unknown, "")),
            ),
            (
                "not a connection failure",
                Some(&access_denied),
                false,
                Some(SecretsEngineInfo {
                    error: access_denied.message().into(),
                    ..Default::default()
                }),
            ),
        ];
        for (name, err, token_found, want) in rows {
            assert_eq!(new_secrets_engine_info(err, token_found), want, "{name}");
        }
    }

    #[test]
    fn print_auth_info_text_expired() {
        let info = AuthInfo {
            token: TOKEN.into(),
            expires_at: Some(Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap()),
            expired: true,
            ..Default::default()
        };
        assert!(render(&info).contains("❌ Expired"));
    }

    #[test]
    fn auth_info_json_omits_zero_fields() {
        let v = serde_json::to_value(AuthInfo {
            token: "t".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(v, serde_json::json!({"token": "t", "expired": false}));
    }
}
