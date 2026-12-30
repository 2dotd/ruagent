//! Port of `pkg/tools/mcp/oauthflow`: `OAuthToken` + `AuthorizationServerMetadata`
//! (types.go, wave-1b-2) and the client-side flows core (oauthflow.go,
//! wave-1b-3): PKCE/state generation, the authorize-URL builder, form
//! encoding, token exchange/refresh, and dynamic client registration. The
//! loopback callback server, browser opener, and traces (server.go,
//! oauthflow traces) land in wave-1b-4.
//!
//! Deviations from Go (docs/port/mcp.md):
//! - `ExpiresAt time.Time` becomes `expires_at: Option<f64>` (epoch seconds,
//!   `None` = Go zero time). No Go test asserts the on-disk/wire format of
//!   the token struct; the skills-cache epoch-f64 precedent applies.
//! - Go `IsZero()` maps to `expires_at.is_none()`.
//! - Go threads `context.Context` through every flow function for
//!   cancellation; reqwest carries no context (dropping the send future
//!   cancels the request), so the flow functions take no ctx.
//! - Go's `SetHTTPClientForTesting` global swap (TestMain) has no Rust
//!   equivalent: tests pass explicit loopback clients through the
//!   `_with_client` variants and the transport's `oauth_http_client`
//!   field instead. `default_http_client` stays SSRF-safe and is only
//!   reached through the no-client variants.
//! - Non-200 error bodies: Go `io.LimitReader(512)` bounds the read;
//!   reqwest reads the body then truncates to 512 bytes for the message
//!   (same message, memory bound is post-hoc).
//! - `generate_pkce_verifier`: x/oauth2 `GenerateVerifier` panics on a
//!   crypto/rand failure; `thread_rng().fill_bytes` is infallible, so the
//!   panic branch has no Rust counterpart.

// Staged port: the flows core is wired into production by the wave-1b-4
// flow drivers and the standalone login (oauth_login.rs); a few items stay
// test-only, which trips dead_code (house pattern: oauth.rs).
#![allow(dead_code)]

pub mod server;

use std::time::{SystemTime, UNIX_EPOCH};

/// Go `oauthflow.OAuthToken`, aliased into package mcp by
/// `oauth_helpers.go:21`. An OAuth 2.0 access token together with the
/// refresh token, client credentials and scope bookkeeping needed to
/// refresh it later.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OAuthToken {
    // Go's json.Unmarshal leaves missing fields at their zero value; the
    // legacy-token fixture (authmethod_test.go:280) relies on that for
    // fields stored before token_endpoint_auth_method existed.
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub token_type: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_in: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// Go `ExpiresAt time.Time`; epoch seconds, `None` = zero time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_server: String,
    /// TokenEndpointAuthMethod is the RFC 7591 method agreed at
    /// registration. Empty means client_secret_post, which is what tokens
    /// stored before this field used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_endpoint_auth_method: String,
    /// RequestedScopes records the scope list actually requested when this
    /// token was obtained: the configured scopes, or — on a successful
    /// dynamic client registration with no configured override — the
    /// challenge- or protected-resource-metadata-derived scopes selected by
    /// selectDCRScopes. Unlike Scope (which is whatever the authorization
    /// server chose to return), RequestedScopes reflects our intent and is
    /// used to detect when the config has changed and a new OAuth flow is
    /// required (Go doc comment, types.go:23-31).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_scopes: Vec<String>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl OAuthToken {
    /// Go `IsExpired`: a zero expiry never expires; otherwise the token is
    /// considered expired 30 seconds before actual expiry for safety.
    pub fn is_expired(&self) -> bool {
        let Some(expires_at) = self.expires_at else {
            return false;
        };
        now_epoch_secs() + 30.0 > expires_at
    }
}

/// Go `oauthflow.AuthorizationServerMetadata` (RFC 8414), aliased into
/// package mcp by oauth_helpers.go:24. Decoded from the well-known
/// metadata documents during authorization-server discovery.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuthorizationServerMetadata {
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub authorization_endpoint: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub registration_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revocation_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub introspection_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub jwks_uri: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes_supported: Vec<String>,
    /// Go's tag has no omitempty here (types.go:53): always serialized.
    #[serde(default)]
    pub response_types_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub response_modes_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grant_types_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_endpoint_auth_methods_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revocation_endpoint_auth_methods_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub code_challenge_methods_supported: Vec<String>,
}

/// Wall clock in epoch seconds (Go `time.Now().Add(...)` comparisons).
pub(crate) fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default()
}

// ---- flows core (Go oauthflow.go, wave-1b-3) ----

use std::sync::OnceLock;

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use rand::RngCore as _;
use sha2::{Digest as _, Sha256};

use crate::oauth_http::OauthHttp;

/// Go `maxErrorBodyBytes` (oauthflow.go:37): caps how much of a non-200
/// response body is read for error messages. The body comes from a server
/// the user pointed us at, but errors end up in logs; a bound keeps a
/// hostile or misconfigured endpoint from stuffing megabytes (or secrets
/// past the first error fields) into them.
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 512;

/// Go `defaultHTTPClient`/`DefaultHTTPClient` (oauthflow.go:51-61): the
/// client used for outbound OAuth requests (metadata discovery, token
/// exchange, refresh, dynamic client registration). The endpoint URLs come
/// from MCP server metadata, i.e. effectively the remote server's choice —
/// so a hostile MCP server could otherwise redirect us at, or hold a
/// connection open to, an internal address. The dialer rejects non-public
/// IPs (defeating SSRF and DNS rebinding to loopback / link-local /
/// RFC1918 / cloud metadata), and the wall-clock timeout puts an upper
/// bound on a slow-loris token endpoint.
///
/// Go keeps this behind an atomic pointer that only tests may swap (see
/// the module-header deviation note); Rust builds it once and tests pass
/// explicit clients instead.
pub(crate) fn default_http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| crate::oauth_http::client_for_allow_private_ips(false))
        .clone()
}

/// Go `HTTPClientForAllowPrivateIPs` (oauthflow.go:99): the shared
/// SSRF-safe client, or a variant that may reach private IPs when
/// allowPrivateIPs is set (used by configurations that explicitly opt in
/// to talking to a server on a private network).
pub(crate) fn http_client_for_allow_private_ips(allow_private_ips: bool) -> reqwest::Client {
    crate::oauth_http::client_for_allow_private_ips(allow_private_ips)
}

/// Go `GenerateState` (oauthflow.go:107): a random state parameter for
/// OAuth CSRF protection — 16 bytes, base64url without padding.
pub fn generate_state() -> Result<String> {
    let mut b = [0u8; 16];
    // Go's crypto/rand.Read error path is surfaced 1:1; rand 0.8's
    // try_fill_bytes is the equivalent fallible CSPRNG call.
    rand::thread_rng()
        .try_fill_bytes(&mut b)
        .map_err(|e| anyhow!("failed to read random state: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}

/// Go `GeneratePKCEVerifier` (oauthflow.go:435) → x/oauth2
/// `GenerateVerifier` (pkce.go:27): a 32-octet random sequence,
/// base64url-encoded to a 43-char URL-safe string (RFC 7636 §4.1).
pub fn generate_pkce_verifier() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

/// Go `oauth2.S256ChallengeFromVerifier` (x/oauth2 pkce.go:49): SHA-256 of
/// the verifier, base64url without padding.
pub fn s256_challenge_from_verifier(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

/// Go `url.QueryEscape` (verified against the toolchain): unreserved =
/// alphanumerics plus `-`, `_`, `.`, `~`; space → `+`; every other byte
/// → uppercase `%XX` (UTF-8 bytes escaped individually).
pub(crate) fn query_escape(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0xF) as usize] as char);
            }
        }
    }
    out
}

/// Go `url.Values` (the subset the flows use): Set replaces all values for
/// a key, Del removes, Encode sorts keys and QueryEscapes each pair.
#[derive(Debug, Default)]
pub(crate) struct FormParams(Vec<(String, String)>);

impl FormParams {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Go `Values.Set`.
    pub(crate) fn set(&mut self, key: &str, value: &str) {
        self.0.retain(|(k, _)| k != key);
        self.0.push((key.to_string(), value.to_string()));
    }

    /// Go `Values.Del`.
    pub(crate) fn del(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }

    /// Go `Values.Get`.
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Go `Values.Encode`: keys sorted lexicographically, each pair
    /// QueryEscaped and joined with "&".
    pub(crate) fn encode(&self) -> String {
        let mut sorted = self.0.clone();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        sorted
            .iter()
            .map(|(k, v)| format!("{}={}", query_escape(k), query_escape(v)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

/// Go `BuildAuthorizationURL` (oauthflow.go:119): builds the OAuth
/// authorization URL with PKCE. Merges the OAuth parameters into any query
/// string already present on authEndpoint (e.g. Grafana Cloud's
/// grafana_url= selector) so the result always has exactly one '?' even
/// when the endpoint carries pre-existing params.
///
/// Deviation: on a parse failure Go degrades to `url.URL{Path: endpoint}`
/// (which re-escapes the path on String()); no test covers that branch,
/// so Rust appends the encoded query to the raw endpoint verbatim.
pub fn build_authorization_url(
    auth_endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
    resource_url: &str,
    scopes: &[String],
) -> String {
    let mut q = FormParams::new();
    let (base, fragment) = match url::Url::parse(auth_endpoint) {
        Ok(parsed) => {
            // Preserve any params the auth server baked into the endpoint
            // (e.g. grafana_url) — Go's u.Query().
            for (k, v) in parsed.query_pairs() {
                q.set(&k, &v);
            }
            let full = parsed.as_str();
            // Go's u.String() re-emits scheme://authority/path + RawQuery +
            // fragment; cut at the first '?' (or '#' when there is none)
            // and re-append a fragment verbatim afterwards.
            let (before_query, after_query) = match full.split_once('?') {
                Some((b, a)) => (b, a),
                None => (full, ""),
            };
            match after_query.split_once('#') {
                Some((_b, f)) => (before_query.to_string(), format!("#{f}")),
                None => (before_query.to_string(), String::new()),
            }
        }
        // Degrade gracefully: treat the whole input as an opaque endpoint.
        Err(_) => (auth_endpoint.to_string(), String::new()),
    };

    q.set("response_type", "code");
    q.set("client_id", client_id);
    q.set("redirect_uri", redirect_uri);
    q.set("state", state);
    q.set("code_challenge", code_challenge);
    q.set("code_challenge_method", "S256");
    q.set("resource", resource_url); // RFC 8707: Resource Indicators
    if !scopes.is_empty() {
        q.set("scope", &scopes.join(" "));
    }
    format!("{base}?{}{fragment}", q.encode())
}

/// Go `arrangeClientAuth` (oauthflow.go:409): puts the client secret where
/// method says it goes. An empty method is client_secret_post. For basic
/// it returns the id and secret for an Authorization header and strips
/// them from the form.
pub(crate) fn arrange_client_auth(
    data: &mut FormParams,
    client_id: &str,
    client_secret: &str,
    method: &str,
) -> Result<(String, String)> {
    match method {
        "client_secret_basic" => {
            data.del("client_id");
            data.del("client_secret");
            Ok((client_id.to_string(), client_secret.to_string()))
        }
        "none" => {
            data.del("client_secret");
            Ok((String::new(), String::new()))
        }
        "" | "client_secret_post" => {
            if !client_secret.is_empty() {
                data.set("client_secret", client_secret);
            }
            Ok((String::new(), String::new()))
        }
        other => Err(anyhow!("unsupported token endpoint auth method {other:?}")),
    }
}

/// Go `setClientBasicAuth` (oauthflow.go:430): sets an RFC 6749
/// client-secret-basic header. Each credential is
/// application/x-www-form-urlencoded on its own; SetBasicAuth only
/// base64-encodes the raw user:pass.
fn set_client_basic_auth(req: &mut reqwest::Request, id: &str, secret: &str) {
    let raw = format!("{}:{}", query_escape(id), query_escape(secret));
    let value = format!("Basic {}", STANDARD.encode(raw.as_bytes()));
    if let Ok(header) = reqwest::header::HeaderValue::from_str(&value) {
        req.headers_mut()
            .insert(reqwest::header::AUTHORIZATION, header);
    }
}

/// Go `tokenResponse` (oauthflow.go:214): the on-the-wire shape of an
/// OAuth 2.0 token response. Accepts both the standard flat shape defined
/// by RFC 6749 §5.1 and Slack's user-token flow (`oauth.v2.user.access`),
/// which nests the user token inside an `authed_user` object and signals
/// application-level success/failure with an `ok` boolean and `error`
/// string rather than via HTTP status alone.
#[derive(Debug, serde::Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    token_type: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    scope: String,
    /// Slack application-level status. A pointer so "field absent"
    /// (standard OAuth response) is distinguishable from "ok:false".
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    error: String,
    /// Slack user-token flow nests the actual token under authed_user.
    #[serde(default)]
    authed_user: Option<AuthedUser>,
}

#[derive(Debug, serde::Deserialize)]
struct AuthedUser {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    token_type: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    scope: String,
}

/// Go `parseTokenResponse` (oauthflow.go:240): decodes a JSON token
/// response body and normalizes it to an OAuthToken, supporting both the
/// standard flat OAuth 2.0 shape and Slack's nested `authed_user` shape.
/// Errors when the response signals `ok:false` or contains no usable
/// access token.
pub(crate) fn parse_token_response(body: &[u8]) -> Result<OAuthToken> {
    let resp: TokenResponse = serde_json::from_slice(body)?;

    // Slack surfaces application-level failures with HTTP 200 + ok:false.
    if resp.ok == Some(false) {
        if !resp.error.is_empty() {
            return Err(anyhow!("token endpoint returned error: {}", resp.error));
        }
        return Err(anyhow!(
            "token endpoint returned ok:false with no error details"
        ));
    }

    let mut token = OAuthToken {
        access_token: resp.access_token,
        token_type: resp.token_type,
        expires_in: resp.expires_in,
        refresh_token: resp.refresh_token,
        scope: resp.scope,
        ..Default::default()
    };

    // Fall back to authed_user for providers that nest the user token there
    // (notably Slack's oauth.v2.user.access endpoint).
    if token.access_token.is_empty() {
        if let Some(user) = resp.authed_user.filter(|u| !u.access_token.is_empty()) {
            token.access_token = user.access_token;
            if token.token_type.is_empty() {
                token.token_type = user.token_type;
            }
            if token.expires_in == 0 {
                token.expires_in = user.expires_in;
            }
            if token.refresh_token.is_empty() {
                token.refresh_token = user.refresh_token;
            }
            if token.scope.is_empty() {
                token.scope = user.scope;
            }
        }
    }

    if token.access_token.is_empty() {
        return Err(anyhow!("token response did not contain an access_token"));
    }

    if token.expires_in > 0 {
        token.expires_at = Some(now_epoch_secs() + token.expires_in as f64);
    }

    Ok(token)
}

/// Go `constantTimeStateEqual` (oauthflow.go:295): compares two OAuth
/// state values in constant time to avoid leaking the expected value
/// through timing side-channels. False when either value is empty so the
/// caller doesn't accept a missing expected state as a match.
///
/// Hand-rolled (no `subtle` crate): Go's ConstantTimeCompare also returns
/// early on a length mismatch, so the length check is not a side channel.
pub(crate) fn constant_time_state_equal(got: &str, want: &str) -> bool {
    if got.is_empty() || want.is_empty() {
        return false;
    }
    if got.len() != want.len() {
        return false;
    }
    let mut acc = 0u8;
    for (a, b) in got.as_bytes().iter().zip(want.as_bytes()) {
        acc |= a ^ b;
    }
    acc == 0
}

/// Go `ExchangeCodeForToken` (oauthflow.go:141): exchanges an
/// authorization code for an access token.
pub(crate) async fn exchange_code_for_token(
    token_endpoint: &str,
    code: &str,
    code_verifier: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
) -> Result<OAuthToken> {
    exchange_code_for_token_with_client(
        &default_http_client(),
        token_endpoint,
        code,
        code_verifier,
        client_id,
        client_secret,
        redirect_uri,
        "",
        "",
    )
    .await
}

/// Go `ExchangeCodeForTokenWithResource` (oauthflow.go:147): exchanges an
/// authorization code and sends the RFC 8707 resource indicator to token
/// endpoints that require it.
pub async fn exchange_code_for_token_with_resource(
    token_endpoint: &str,
    code: &str,
    code_verifier: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    resource_url: &str,
) -> Result<OAuthToken> {
    exchange_code_for_token_with_client(
        &default_http_client(),
        token_endpoint,
        code,
        code_verifier,
        client_id,
        client_secret,
        redirect_uri,
        resource_url,
        "",
    )
    .await
}

/// Go `ExchangeCodeForTokenWithClient(DefaultHTTPClient(), …, authMethod)`
/// for callers outside this crate (the remote runtime's OAuth elicitation):
/// the default SSRF-safe client with the registered token endpoint auth
/// method.
#[allow(clippy::too_many_arguments)]
pub async fn exchange_code_for_token_with_auth_method(
    token_endpoint: &str,
    code: &str,
    code_verifier: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    resource_url: &str,
    auth_method: &str,
) -> Result<OAuthToken> {
    exchange_code_for_token_with_client(
        &default_http_client(),
        token_endpoint,
        code,
        code_verifier,
        client_id,
        client_secret,
        redirect_uri,
        resource_url,
        auth_method,
    )
    .await
}

/// Go `ExchangeCodeForTokenWithClient` (oauthflow.go:154):
/// ExchangeCodeForTokenWithResource with an explicit client, for callers
/// that layer per-server headers or private-IP policies on top of the
/// default client.
#[allow(clippy::too_many_arguments)] // mirrors Go's 9-positional-param signature
pub(crate) async fn exchange_code_for_token_with_client(
    client: &impl OauthHttp,
    token_endpoint: &str,
    code: &str,
    code_verifier: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    resource_url: &str,
    auth_method: &str,
) -> Result<OAuthToken> {
    let mut data = FormParams::new();
    data.set("grant_type", "authorization_code");
    data.set("code", code);
    data.set("redirect_uri", redirect_uri);
    data.set("client_id", client_id);
    data.set("code_verifier", code_verifier);
    if !resource_url.is_empty() {
        data.set("resource", resource_url);
    }
    let (basic_id, basic_secret) =
        arrange_client_auth(&mut data, client_id, client_secret, auth_method)?;

    let mut req = client
        .raw()
        .post(token_endpoint)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(data.encode())
        .build()
        .map_err(|e| anyhow!("failed to create token request: {e}"))?;
    if auth_method == "client_secret_basic" {
        set_client_basic_auth(&mut req, &basic_id, &basic_secret);
    }

    let resp = client
        .execute(req)
        .await
        .map_err(|e| anyhow!("failed to exchange code for token: {e}"))?;

    if resp.status() != reqwest::StatusCode::OK {
        let status = resp.status();
        let err_body = resp.bytes().await.unwrap_or_default();
        let body = truncate_error_body(&err_body);
        return Err(anyhow!(
            "token exchange failed with status {}: {}",
            status.as_u16(),
            body
        ));
    }

    let bytes = resp.bytes().await?;
    let mut token = parse_token_response(&bytes)
        .map_err(|e| anyhow!("failed to decode token response: {e}"))?;
    token.client_id = client_id.to_string();
    token.client_secret = client_secret.to_string();
    token.token_endpoint_auth_method = auth_method.to_string();

    Ok(token)
}

/// Go `RefreshAccessToken` (oauthflow.go:441): uses a refresh token to
/// obtain a new access token without user interaction.
pub(crate) async fn refresh_access_token(
    token_endpoint: &str,
    refresh_token: &str,
    client_id: &str,
    client_secret: &str,
) -> Result<OAuthToken> {
    refresh_access_token_with_client(
        &default_http_client(),
        token_endpoint,
        refresh_token,
        client_id,
        client_secret,
        "",
    )
    .await
}

/// Go `RefreshAccessTokenWithClient` (oauthflow.go:446).
pub(crate) async fn refresh_access_token_with_client(
    client: &impl OauthHttp,
    token_endpoint: &str,
    refresh_token: &str,
    client_id: &str,
    client_secret: &str,
    auth_method: &str,
) -> Result<OAuthToken> {
    let mut data = FormParams::new();
    data.set("grant_type", "refresh_token");
    data.set("refresh_token", refresh_token);
    // client_id is always sent, even when empty (Go sets it unconditionally).
    data.set("client_id", client_id);
    let (basic_id, basic_secret) =
        arrange_client_auth(&mut data, client_id, client_secret, auth_method)?;

    let mut req = client
        .raw()
        .post(token_endpoint)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(data.encode())
        .build()
        .map_err(|e| anyhow!("failed to create refresh request: {e}"))?;
    if auth_method == "client_secret_basic" {
        set_client_basic_auth(&mut req, &basic_id, &basic_secret);
    }

    let resp = client
        .execute(req)
        .await
        .map_err(|e| anyhow!("failed to refresh token: {e}"))?;

    if resp.status() != reqwest::StatusCode::OK {
        let status = resp.status();
        let err_body = resp.bytes().await.unwrap_or_default();
        let body = truncate_error_body(&err_body);
        return Err(anyhow!(
            "token refresh failed with status {}: {}",
            status.as_u16(),
            body
        ));
    }

    let bytes = resp.bytes().await?;
    let mut token = parse_token_response(&bytes)
        .map_err(|e| anyhow!("failed to decode refresh response: {e}"))?;
    // Preserve the refresh token if the server didn't issue a new one.
    if token.refresh_token.is_empty() {
        token.refresh_token = refresh_token.to_string();
    }

    // Preserve client credentials so subsequent refreshes work.
    token.client_id = client_id.to_string();
    token.client_secret = client_secret.to_string();
    token.token_endpoint_auth_method = auth_method.to_string();

    Ok(token)
}

/// Reads a non-200 body and truncates it to the error-message cap. Go
/// bounds the read itself with io.LimitReader; reqwest reads then
/// truncates (module-header deviation note).
fn truncate_error_body(bytes: &[u8]) -> String {
    let capped = &bytes[..bytes.len().min(MAX_ERROR_BODY_BYTES)];
    String::from_utf8_lossy(capped).into_owned()
}

/// Go `RegisterClient` (oauthflow.go:303): performs dynamic client
/// registration.
pub async fn register_client(
    auth_metadata: &AuthorizationServerMetadata,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<(String, String, String)> {
    register_client_with_client(&default_http_client(), auth_metadata, redirect_uri, scopes).await
}

/// Go `RegisterClientWithClient` (oauthflow.go:311): RegisterClient with
/// an explicit client. The returned authMethod is the token endpoint auth
/// method to use afterwards. A response that omits
/// token_endpoint_auth_method is client_secret_basic (RFC 7591), not
/// confirmation of the method we asked for.
pub(crate) async fn register_client_with_client(
    client: &impl OauthHttp,
    auth_metadata: &AuthorizationServerMetadata,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<(String, String, String)> {
    if auth_metadata.registration_endpoint.is_empty() {
        return Err(anyhow!(
            "authorization server does not support dynamic client registration"
        ));
    }

    let mut auth_method =
        select_token_endpoint_auth_method(&auth_metadata.token_endpoint_auth_methods_supported)?;

    let mut req_body = serde_json::Map::new();
    req_body.insert("redirect_uris".into(), serde_json::json!([redirect_uri]));
    req_body.insert("client_name".into(), serde_json::json!("docker-agent"));
    req_body.insert(
        "grant_types".into(),
        serde_json::json!(["authorization_code", "refresh_token"]),
    );
    req_body.insert("response_types".into(), serde_json::json!(["code"]));
    if !auth_method.is_empty() {
        req_body.insert(
            "token_endpoint_auth_method".into(),
            serde_json::Value::String(auth_method.clone()),
        );
    }
    if !scopes.is_empty() {
        req_body.insert("scope".into(), serde_json::json!(scopes.join(" ")));
    }
    let body_bytes = serde_json::to_vec(&serde_json::Value::Object(req_body))
        .map_err(|e| anyhow!("failed to marshal registration request: {e}"))?;

    let req = client
        .raw()
        .post(&auth_metadata.registration_endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body_bytes)
        .build()
        .map_err(|e| anyhow!("failed to create registration request: {e}"))?;

    let resp = client
        .execute(req)
        .await
        .map_err(|e| anyhow!("failed to register client: {e}"))?;

    if resp.status() != reqwest::StatusCode::CREATED && resp.status() != reqwest::StatusCode::OK {
        let status = resp.status();
        let err_body = resp.bytes().await.unwrap_or_default();
        let body = truncate_error_body(&err_body);
        return Err(anyhow!(
            "client registration failed with status {}: {}",
            status.as_u16(),
            body
        ));
    }

    let bytes = resp.bytes().await?;
    #[derive(serde::Deserialize)]
    struct RegisterResponse {
        #[serde(default)]
        client_id: String,
        #[serde(default)]
        client_secret: String,
        #[serde(default)]
        token_endpoint_auth_method: String,
    }
    let resp_body: RegisterResponse = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow!("failed to decode registration response: {e}"))?;

    if resp_body.client_id.is_empty() {
        return Err(anyhow!("registration response missing client_id"));
    }
    if !resp_body.token_endpoint_auth_method.is_empty() {
        auth_method = resp_body.token_endpoint_auth_method;
    } else {
        // RFC 7591: an omitted method on the registration response is
        // client_secret_basic, even when the request asked for post or none.
        auth_method = "client_secret_basic".to_string();
    }
    if !supported_client_auth_method(&auth_method) {
        return Err(anyhow!(
            "unsupported token endpoint auth method {auth_method:?}"
        ));
    }
    Ok((resp_body.client_id, resp_body.client_secret, auth_method))
}

/// Go `selectTokenEndpointAuthMethod` (oauthflow.go:383): picks a method
/// both sides can use. An omitted list means only client_secret_basic
/// (RFC 8414). A list that does not include post, basic, or none is an
/// error: do not pretend it is post.
pub(crate) fn select_token_endpoint_auth_method(supported: &[String]) -> Result<String> {
    if supported.is_empty() {
        return Ok("client_secret_basic".to_string());
    }
    for want in ["client_secret_post", "client_secret_basic", "none"] {
        if supported.iter().any(|m| m == want) {
            return Ok(want.to_string());
        }
    }
    Err(anyhow!(
        "authorization server advertises no usable token endpoint auth method ({})",
        supported.join(", ")
    ))
}

/// Go `supportedClientAuthMethod` (oauthflow.go:397): reports methods this
/// client can actually send. Empty is the legacy client_secret_post stored
/// on tokens from before the field existed.
pub(crate) fn supported_client_auth_method(method: &str) -> bool {
    matches!(
        method,
        "" | "client_secret_post" | "client_secret_basic" | "none"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go oauth tests set `ExpiresAt: time.Now().Add(±1h)` and check
    /// `IsZero()` (oauth_test.go:166,247,361,496); the flow-level ports
    /// land in wave-1b-3. This pins the `IsExpired` mapping itself.
    #[test]
    fn is_expired_matches_go_semantics() {
        // Zero/None expiry never expires.
        assert!(!OAuthToken::default().is_expired());
        assert!(!OAuthToken {
            expires_at: None,
            ..Default::default()
        }
        .is_expired());

        let now = now_epoch_secs();
        // Expired an hour ago.
        assert!(OAuthToken {
            expires_at: Some(now - 3600.0),
            ..Default::default()
        }
        .is_expired());
        // One hour out.
        assert!(!OAuthToken {
            expires_at: Some(now + 3600.0),
            ..Default::default()
        }
        .is_expired());
        // Inside the 30s safety margin counts as expired.
        assert!(OAuthToken {
            expires_at: Some(now + 10.0),
            ..Default::default()
        }
        .is_expired());
        // Outside the margin does not.
        assert!(!OAuthToken {
            expires_at: Some(now + 60.0),
            ..Default::default()
        }
        .is_expired());
    }

    /// Go `TestOAuthTokenClientCredentials_JSONRoundTrip` (oauth_test.go:353).
    /// Go's `ExpiresAt` is `time.Date(2025, 6, 1, 0, 0, 0, 0, UTC)` =
    /// epoch 1748736000; the epoch-f64 representation round-trips through
    /// serde, and the Go test only asserts the credential fields.
    #[test]
    fn oauth_token_client_credentials_json_round_trip() {
        let token = OAuthToken {
            access_token: "at".to_string(),
            token_type: "Bearer".to_string(),
            refresh_token: "rt".to_string(),
            expires_in: 3600,
            expires_at: Some(1748736000.0),
            client_id: "cid".to_string(),
            client_secret: "csec".to_string(),
            auth_server: "https://auth.example.com".to_string(),
            ..Default::default()
        };

        let data = serde_json::to_string(&token).unwrap();
        let got: OAuthToken = serde_json::from_str(&data).unwrap();

        assert_eq!(got.client_id, "cid");
        assert_eq!(got.client_secret, "csec");
        assert_eq!(got.auth_server, "https://auth.example.com");
    }

    /// Go `TestOAuthTokenClientCredentials_OmittedWhenEmpty`
    /// (oauth_test.go:390): the omitempty tags keep tokens without client
    /// credentials from leaking empty fields.
    #[test]
    fn oauth_token_client_credentials_omitted_when_empty() {
        let token = OAuthToken {
            access_token: "at".to_string(),
            token_type: "Bearer".to_string(),
            ..Default::default()
        };

        let data = serde_json::to_string(&token).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&data).unwrap();

        assert!(
            raw.get("client_id").is_none(),
            "client_id should be omitted when empty"
        );
        assert!(
            raw.get("client_secret").is_none(),
            "client_secret should be omitted when empty"
        );
    }

    // ---- auth-method tests (Go oauthflow/authmethod_test.go) ----

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    /// One captured request: Authorization header + parsed body (form or
    /// JSON, whichever the request carried).
    #[derive(Clone, Debug, Default)]
    struct CapturedRequest {
        authorization: String,
        form: BTreeMap<String, String>,
        json: Option<serde_json::Value>,
    }

    type Captures = Arc<Mutex<Vec<CapturedRequest>>>;

    /// Go's `httptest.NewServer` with per-test capture vars: an axum server
    /// on an ephemeral loopback port that records every request's
    /// Authorization header and body, then replies with `response` under
    /// `status`.
    async fn spawn_capturing_server(
        captured: Captures,
        status: axum::http::StatusCode,
        response: serde_json::Value,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/",
                axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                    let captured = captured.clone();
                    async move {
                        let mut entry = CapturedRequest {
                            authorization: headers
                                .get(axum::http::header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_string(),
                            ..Default::default()
                        };
                        match serde_json::from_str::<serde_json::Value>(&body) {
                            Ok(v) => entry.json = Some(v),
                            Err(_) => entry.form = parse_form(&body),
                        }
                        captured.lock().unwrap().push(entry);
                        (status, axum::Json(response.clone()))
                    }
                }),
            );
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    /// Go `url.ParseQuery` (the subset the flows produce): split on `&`/`=`,
    /// percent-decode, `+` → space.
    fn parse_form(body: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for pair in body.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            map.insert(percent_decode(k), percent_decode(v));
        }
        map
    }

    fn percent_decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' if i + 2 < bytes.len() => {
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                    out.push(u8::from_str_radix(hex, 16).unwrap_or(b'%'));
                    i += 3;
                }
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                _ => {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Go `TestRegisterClientHonorsServerAuthMethod`
    /// (authmethod_test.go:14): with both post and basic supported,
    /// registration asks for post; the server's negotiated method wins.
    #[tokio::test]
    async fn register_client_honors_server_auth_method() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::CREATED,
            serde_json::json!({
                "client_id": "cid",
                "client_secret": "sec",
                "token_endpoint_auth_method": "client_secret_basic",
            }),
        )
        .await;

        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin,
            token_endpoint_auth_methods_supported: vec![
                "client_secret_basic".to_string(),
                "client_secret_post".to_string(),
            ],
            ..Default::default()
        };
        let (id, secret, method) =
            register_client_with_client(&reqwest::Client::new(), &meta, "http://127.0.0.1/cb", &[])
                .await
                .unwrap();
        assert_eq!(id, "cid");
        assert_eq!(secret, "sec");
        assert_eq!(method, "client_secret_basic");

        let entries = captured.lock().unwrap();
        assert_eq!(
            entries[0].json.as_ref().unwrap()["token_endpoint_auth_method"],
            serde_json::json!("client_secret_post"),
            "registration asked for client_secret_post"
        );
    }

    /// Go `TestRegisterClientAsksForBasicWhenThatIsAll`
    /// (authmethod_test.go:44): a basic-only supported list asks for basic
    /// and keeps it.
    #[tokio::test]
    async fn register_client_asks_for_basic_when_that_is_all() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::CREATED,
            serde_json::json!({
                "client_id": "cid",
                "client_secret": "sec",
                "token_endpoint_auth_method": "client_secret_basic",
            }),
        )
        .await;

        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin,
            token_endpoint_auth_methods_supported: vec!["client_secret_basic".to_string()],
            ..Default::default()
        };
        let (_, _, method) =
            register_client_with_client(&reqwest::Client::new(), &meta, "http://127.0.0.1/cb", &[])
                .await
                .unwrap();
        assert_eq!(method, "client_secret_basic");

        let entries = captured.lock().unwrap();
        assert_eq!(
            entries[0].json.as_ref().unwrap()["token_endpoint_auth_method"],
            serde_json::json!("client_secret_basic"),
            "registration asked for client_secret_basic"
        );
    }

    /// Go `TestRegisterClientOmittedMetadataUsesBasic`
    /// (authmethod_test.go:69): an omitted supported list means
    /// client_secret_basic (RFC 8414), on both the request and the returned
    /// method.
    #[tokio::test]
    async fn register_client_omitted_metadata_uses_basic() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::CREATED,
            // Basic-only server that omits the method on the response.
            serde_json::json!({"client_id": "cid", "client_secret": "sec"}),
        )
        .await;

        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin,
            ..Default::default()
        };
        let (_, _, method) =
            register_client_with_client(&reqwest::Client::new(), &meta, "http://127.0.0.1/cb", &[])
                .await
                .unwrap();
        assert_eq!(method, "client_secret_basic");

        let entries = captured.lock().unwrap();
        assert_eq!(
            entries[0].json.as_ref().unwrap()["token_endpoint_auth_method"],
            serde_json::json!("client_secret_basic"),
            "registration asked for client_secret_basic"
        );
    }

    /// Go `TestRegisterClientOmittedResponseIsBasic`
    /// (authmethod_test.go:94): RFC 7591 — an omitted method on the
    /// registration *response* is client_secret_basic even when the request
    /// asked for post.
    #[tokio::test]
    async fn register_client_omitted_response_is_basic() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::CREATED,
            serde_json::json!({"client_id": "cid", "client_secret": "sec"}),
        )
        .await;

        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin,
            token_endpoint_auth_methods_supported: vec![
                "client_secret_basic".to_string(),
                "client_secret_post".to_string(),
            ],
            ..Default::default()
        };
        let (_, _, method) =
            register_client_with_client(&reqwest::Client::new(), &meta, "http://127.0.0.1/cb", &[])
                .await
                .unwrap();
        assert_eq!(method, "client_secret_basic");

        let entries = captured.lock().unwrap();
        assert_eq!(
            entries[0].json.as_ref().unwrap()["token_endpoint_auth_method"],
            serde_json::json!("client_secret_post"),
            "registration asked for client_secret_post"
        );
    }

    /// Go `TestExchangeUsesBasicWhenRegisteredThatWay`
    /// (authmethod_test.go:119): basic auth puts the credentials in the
    /// Authorization header and strips them from the form; the negotiated
    /// method is stored on the token.
    #[tokio::test]
    async fn exchange_uses_basic_when_registered_that_way() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::OK,
            serde_json::json!({"access_token": "tok", "token_type": "Bearer"}),
        )
        .await;

        let tok = exchange_code_for_token_with_client(
            &reqwest::Client::new(),
            &origin,
            "code",
            "ver",
            "cid",
            "sec",
            "http://127.0.0.1/cb",
            "",
            "client_secret_basic",
        )
        .await
        .unwrap();
        assert_eq!(tok.token_endpoint_auth_method, "client_secret_basic");

        let entries = captured.lock().unwrap();
        assert_eq!(entries.len(), 1);
        let c = &entries[0];
        assert!(
            !c.form.contains_key("client_secret") && !c.form.contains_key("client_id"),
            "basic auth still put credentials in the form: {:?}",
            c.form
        );
        let want = format!("Basic {}", STANDARD.encode(b"cid:sec"));
        assert_eq!(c.authorization, want);
    }

    /// Go `TestExchangePostsSecretByDefault` (authmethod_test.go:147): an
    /// empty method posts the credentials in the form and sends no
    /// Authorization header.
    #[tokio::test]
    async fn exchange_posts_secret_by_default() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::OK,
            serde_json::json!({"access_token": "tok", "token_type": "Bearer"}),
        )
        .await;

        exchange_code_for_token_with_client(
            &reqwest::Client::new(),
            &origin,
            "code",
            "ver",
            "cid",
            "sec",
            "http://127.0.0.1/cb",
            "",
            "",
        )
        .await
        .unwrap();

        let entries = captured.lock().unwrap();
        let c = &entries[0];
        assert_eq!(c.form["client_secret"], "sec");
        assert_eq!(c.form["client_id"], "cid");
        assert_eq!(c.authorization, "", "unexpected Authorization header");
    }

    /// Go `TestBasicAuthEncodesReservedCharacters`
    /// (authmethod_test.go:170): each credential is
    /// application/x-www-form-urlencoded on its own before the base64, so
    /// spaces/`+`/`@`/`:` survive the round trip through exchange → JSON →
    /// refresh.
    #[tokio::test]
    async fn basic_auth_encodes_reserved_characters() {
        const ID: &str = "ci d+1";
        const SECRET: &str = "s@ec:ret";
        // Go computes the expectation with url.QueryEscape; pin the exact
        // escaped pair here so the assertion does not mirror the impl.
        let want = format!("Basic {}", STANDARD.encode(b"ci+d%2B1:s%40ec%3Aret"));

        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::OK,
            serde_json::json!({
                "access_token": "tok",
                "token_type": "Bearer",
                "expires_in": 60,
                "refresh_token": "rt",
            }),
        )
        .await;
        let client = reqwest::Client::new();

        let tok = exchange_code_for_token_with_client(
            &client,
            &origin,
            "code",
            "ver",
            ID,
            SECRET,
            "http://127.0.0.1/cb",
            "",
            "client_secret_basic",
        )
        .await
        .unwrap();

        let by_grant = |grant: &str| {
            captured
                .lock()
                .unwrap()
                .iter()
                .find(|c| c.form.get("grant_type").map(String::as_str) == Some(grant))
                .expect("request with that grant_type")
                .clone()
        };
        let exchange = by_grant("authorization_code");
        assert_eq!(exchange.authorization, want, "exchange Authorization");
        assert!(
            !exchange.form.contains_key("client_id")
                && !exchange.form.contains_key("client_secret"),
            "exchange form still has credentials: {:?}",
            exchange.form
        );

        // Go round-trips the token through JSON so the refresh exercises
        // the reloaded credentials + method.
        let raw = serde_json::to_string(&tok).unwrap();
        let loaded: OAuthToken = serde_json::from_str(&raw).unwrap();
        assert_eq!(loaded.token_endpoint_auth_method, "client_secret_basic");

        let refreshed = refresh_access_token_with_client(
            &client,
            &origin,
            &loaded.refresh_token,
            &loaded.client_id,
            &loaded.client_secret,
            &loaded.token_endpoint_auth_method,
        )
        .await
        .unwrap();
        let refresh = by_grant("refresh_token");
        assert_eq!(refresh.authorization, want, "refresh Authorization");
        assert!(
            !refresh.form.contains_key("client_id") && !refresh.form.contains_key("client_secret"),
            "refresh form still has credentials: {:?}",
            refresh.form
        );
        assert_eq!(refreshed.token_endpoint_auth_method, "client_secret_basic");
    }

    /// Go `TestNoneOmitsClientSecret` (authmethod_test.go:228): the `none`
    /// method sends no Authorization header and omits the secret from the
    /// form (client_id stays), through exchange and refresh alike.
    #[tokio::test]
    async fn none_omits_client_secret() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::OK,
            serde_json::json!({
                "access_token": "tok",
                "token_type": "Bearer",
                "refresh_token": "rt",
            }),
        )
        .await;
        let client = reqwest::Client::new();

        let tok = exchange_code_for_token_with_client(
            &client,
            &origin,
            "code",
            "ver",
            "cid",
            "sec",
            "http://127.0.0.1/cb",
            "",
            "none",
        )
        .await
        .unwrap();
        assert_eq!(tok.token_endpoint_auth_method, "none");

        let refreshed = refresh_access_token_with_client(
            &client,
            &origin,
            &tok.refresh_token,
            &tok.client_id,
            &tok.client_secret,
            &tok.token_endpoint_auth_method,
        )
        .await
        .unwrap();
        assert_eq!(refreshed.token_endpoint_auth_method, "none");

        let entries = captured.lock().unwrap();
        assert_eq!(entries.len(), 2, "want one exchange + one refresh");
        let mut saw_exchange = false;
        let mut saw_refresh = false;
        for c in entries.iter() {
            assert_eq!(c.authorization, "", "unexpected Authorization header");
            assert!(!c.form.contains_key("client_secret"), "form = {:?}", c.form);
            assert_eq!(c.form["client_id"], "cid");
            match c.form["grant_type"].as_str() {
                "authorization_code" => saw_exchange = true,
                "refresh_token" => saw_refresh = true,
                other => panic!("unexpected grant_type {other:?}"),
            }
        }
        assert!(
            saw_exchange && saw_refresh,
            "saw exchange={saw_exchange} refresh={saw_refresh}"
        );
    }

    /// Go `TestLegacyEmptyMethodStillPostsSecret`
    /// (authmethod_test.go:269): a token stored before
    /// token_endpoint_auth_method existed (empty method) still posts the
    /// secret and stays empty through the refresh.
    #[tokio::test]
    async fn legacy_empty_method_still_posts_secret() {
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::OK,
            serde_json::json!({
                "access_token": "tok",
                "token_type": "Bearer",
                "refresh_token": "rt2",
            }),
        )
        .await;

        // A token stored before token_endpoint_auth_method existed.
        let raw = r#"{"access_token":"old","refresh_token":"rt","client_id":"cid","client_secret":"sec"}"#;
        let loaded: OAuthToken = serde_json::from_str(raw).unwrap();
        assert_eq!(
            loaded.token_endpoint_auth_method, "",
            "legacy method must decode empty"
        );

        let refreshed = refresh_access_token_with_client(
            &reqwest::Client::new(),
            &origin,
            &loaded.refresh_token,
            &loaded.client_id,
            &loaded.client_secret,
            &loaded.token_endpoint_auth_method,
        )
        .await
        .unwrap();

        let entries = captured.lock().unwrap();
        let c = &entries[0];
        assert_eq!(c.form["client_id"], "cid");
        assert_eq!(c.form["client_secret"], "sec");
        assert_eq!(c.authorization, "");
        assert_eq!(
            refreshed.token_endpoint_auth_method, "",
            "legacy method changed"
        );
    }

    /// Go `TestUnsupportedAuthMethodIsRejected`
    /// (authmethod_test.go:300): three rejection paths — a supported list
    /// with no usable method (error before any request), a server that
    /// negotiates a method this client cannot send, and an exchange with an
    /// unsupported method.
    #[tokio::test]
    async fn unsupported_auth_method_is_rejected() {
        // 1. Nothing listening at the endpoint: selection must fail before
        //    any request goes out (Go hits http.DefaultClient + a dead URL
        //    the same way).
        let meta = AuthorizationServerMetadata {
            registration_endpoint: "http://127.0.0.1/register".to_string(),
            token_endpoint_auth_methods_supported: vec![
                "client_secret_jwt".to_string(),
                "private_key_jwt".to_string(),
            ],
            ..Default::default()
        };
        let err =
            register_client_with_client(&reqwest::Client::new(), &meta, "http://127.0.0.1/cb", &[])
                .await
                .unwrap_err();
        let msg = format!("{err:?}");
        assert!(
            msg.contains("no usable token endpoint auth method"),
            "register err = {msg}"
        );

        // 2. Server negotiates private_key_jwt, which this client cannot
        //    send (supported list only has post).
        let captured: Captures = Default::default();
        let origin = spawn_capturing_server(
            captured.clone(),
            axum::http::StatusCode::CREATED,
            serde_json::json!({
                "client_id": "cid",
                "client_secret": "sec",
                "token_endpoint_auth_method": "private_key_jwt",
            }),
        )
        .await;
        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin.clone(),
            token_endpoint_auth_methods_supported: vec!["client_secret_post".to_string()],
            ..Default::default()
        };
        let err =
            register_client_with_client(&reqwest::Client::new(), &meta, "http://127.0.0.1/cb", &[])
                .await
                .unwrap_err();
        let msg = format!("{err:?}");
        assert!(msg.contains("private_key_jwt"), "negotiated err = {msg}");

        // 3. Exchange rejects an unsupported method (arrange_client_auth
        //    fails before any request).
        let err = exchange_code_for_token_with_client(
            &reqwest::Client::new(),
            &origin,
            "code",
            "ver",
            "cid",
            "sec",
            "http://127.0.0.1/cb",
            "",
            "client_secret_jwt",
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:?}").contains("client_secret_jwt"),
            "exchange accepted client_secret_jwt"
        );
    }
}
