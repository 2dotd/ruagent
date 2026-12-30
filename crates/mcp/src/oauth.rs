//! Port of `pkg/tools/mcp/oauth.go` — the OAuth helper surface shared by
//! the runtime-managed and docker-agent-driven unmanaged flows: RFC 7235
//! WWW-Authenticate parsing, RFC 9728 protected-resource metadata, RFC 8414
//! authorization-server discovery, scope selection, and the `oauthTransport`
//! itself (RoundTrip, getValidToken, silent refresh, credential resolution)
//! plus the three interactive flow drivers (`handleOAuthFlow` and its
//! managed / unmanaged branches).
//!
//! Deviations from Go (docs/port/mcp.md):
//! - Go threads `context.Context` through every helper for cancellation
//!   and scoped logging. reqwest carries no context: dropping the send
//!   future cancels the in-flight request, and the 1b-3 transport wires
//!   timeouts/cancellation where Go's flows rely on it.
//! - Go's `encoding/json` decode-error wording ("invalid character …")
//!   has no serde_json equivalent; the ports assert the positional marker
//!   serde_json does include ("line 1 column N").
//! - `consume_quoted_string` is char-wise where Go is byte-wise, so a
//!   backslash-escaped multi-byte rune stays intact instead of being
//!   split (Go would emit invalid UTF-8 there; no test covers either).
//! - `metadata_discovery_urls` rebuilds the origin from scheme+host+port;
//!   the url crate normalizes default ports away (`:443` on https), where
//!   Go's `parsed.Host` keeps them.
//! - The otel spans Go opens around refresh/flow work are skipped: this
//!   port has no otel wiring (docs/port/mcp.md).

// Staged port: the transport is wired into the remote client
// (`create_http_client`) and the standalone login (oauth_login.rs) reuses
// its discovery helpers, so items are reachable from production code;
// the crate-wide dead_code allowance is kept for the few accessors only
// tests read (house pattern: teamloader/src/loader.rs staged items).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _, Result};
use async_trait::async_trait;
use http_body_util::BodyExt as _;
use ruagent_config::latest::RemoteOAuthConfig;
use ruagent_core::Context;
use ruagent_platform::upstream;
use ruagent_tools::elicitation::{
    ElicitParams, ElicitationAction, ElicitationHandler, ElicitationResult,
};
use ruagent_tools::interactive::{
    interactive_prompts_allowed, AuthorizationRequiredError, OAuthDeclinedError,
};
use ruagent_tools::lifecycle;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::cancellable_parent::cancellable_parent_from_context;
use crate::oauth_http::{OAuthHttpClient, OauthHttp};
use crate::oauthflow::server::{
    request_authorization_code, AuthorizationRequest, CallbackAddress, PrepareAuthorization,
};
use crate::oauthflow::{self, AuthorizationServerMetadata, OAuthToken};
use crate::pending_oauth::{default_pending_oauth, PendingOAuthCallback};
use crate::remote::sanitize_url_for_log;
use crate::tokenstore::OAuthTokenStore;

// ---- WWW-Authenticate parsing (Go oauth.go:33-447) ----

/// Go `errorCodeFromWWWAuth` (oauth.go:35): the RFC 6750 error code from a
/// WWW-Authenticate header value (e.g. "invalid_token"), or "" when absent.
pub(crate) fn error_code_from_www_auth(www_auth: &str) -> String {
    parse_auth_params(www_auth)
        .get("error")
        .cloned()
        .unwrap_or_default()
}

/// Go `challengeScopesFromWWWAuth` (oauth.go:42): the space-delimited scopes
/// advertised by a 401 challenge's WWW-Authenticate header (RFC 6750
/// scope=), or None when the header carries no scope parameter.
pub(crate) fn challenge_scopes_from_www_auth(www_auth: &str) -> Option<Vec<String>> {
    let scope = parse_auth_params(www_auth)
        .get("scope")
        .cloned()
        .unwrap_or_default();
    if scope.is_empty() {
        return None;
    }
    Some(scope.split_whitespace().map(str::to_string).collect())
}

/// Go `resourceMetadataFromWWWAuth` (oauth.go:265).
pub(crate) fn resource_metadata_from_www_auth(www_auth: &str) -> String {
    let params = parse_auth_params(www_auth);
    let resource_metadata = params
        .get("resource_metadata")
        .map(String::as_str)
        .unwrap_or("");
    if !resource_metadata.is_empty() {
        return resource_metadata.to_string();
    }
    params.get("resource").cloned().unwrap_or_default()
}

/// Go `parseAuthParams` (oauth.go:371): parses the top-level auth-params
/// across every challenge in a WWW-Authenticate header value (RFC 7235
/// auth-param, as profiled by RFC 6750 for the Bearer scheme) into a
/// single lowercase-key map. It is quote-aware: a comma or "name=" sequence
/// inside another parameter's quoted value (e.g.
/// error_description="insufficient scope=read") is part of that value,
/// never a new top-level parameter.
///
/// RFC 7235 allows a header to list multiple challenges separated by commas
/// (e.g. `Basic realm="corp", Bearer resource_metadata="..."`). Each
/// challenge's own auth-scheme token has no "=" following it, so the
/// scanner skips it and keeps going rather than stopping there — otherwise
/// every param of a later challenge (notably a later Bearer's
/// resource_metadata, scope, or error) would be lost. Callers that care
/// about a single specific challenge are not distinguished here; if two
/// challenges share a param name, the later one wins.
pub(crate) fn parse_auth_params(www_auth: &str) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();

    let mut s = www_auth.trim();
    // Skip the leading auth-scheme token (e.g. "Bearer").
    let Some(space) = s.find([' ', '\t']) else {
        return params;
    };
    s = s[space + 1..].trim_start_matches([' ', '\t']);

    loop {
        s = s.trim_start_matches([' ', '\t', ',']);
        if s.is_empty() {
            break;
        }

        let Some(name_end) = s.find(['=', ' ', '\t', ',']) else {
            break;
        };
        // Go breaks on nameEnd <= 0: a delimiter at position 0 means the
        // remainder is not a name=value pair.
        if name_end == 0 {
            break;
        }
        let name = s[..name_end].to_lowercase();
        s = s[name_end..].trim_start_matches([' ', '\t']);
        let Some(rest) = s.strip_prefix('=') else {
            // A bare token rather than a name=value auth-param. In a
            // multi-challenge header this is the next challenge's
            // auth-scheme token (e.g. "Bearer" in
            // `Basic realm="corp", Bearer resource_metadata="..."`), so we
            // must keep scanning rather than stop, or every auth-param of
            // later challenges would be silently dropped. This also means
            // a token68 credential (RFC 7235) is skipped rather than
            // consumed: any "=" padding within it is then misread as the
            // start of a name=value pair on the next iteration. Accepted
            // limitation — see parse_auth_params_multi_challenge for the
            // documented, deterministic behavior on such input.
            continue;
        };
        s = rest.trim_start_matches([' ', '\t']);

        let value;
        if s.starts_with('"') {
            let (consumed, remainder) = consume_quoted_string(s);
            value = consumed;
            s = remainder;
        } else {
            let end = s.find([',', ' ', '\t']).unwrap_or(s.len());
            value = s[..end].to_string();
            s = &s[end..];
        }
        params.insert(name, value);
    }

    params
}

/// Go `consumeQuotedString` (oauth.go:431): consumes a leading RFC 7230
/// quoted-string from `s` (which must start with '"'), honoring backslash
/// escapes, and returns the unescaped value plus the remainder of `s` after
/// the closing quote. An unterminated quoted string consumes the rest as
/// its value.
fn consume_quoted_string(s: &str) -> (String, &str) {
    let mut out = String::with_capacity(s.len());
    let mut rest = &s[1..]; // skip the opening quote
    loop {
        let Some(c) = rest.chars().next() else {
            return (out, "");
        };
        if c == '\\' {
            // Go copies the byte after the backslash when one remains; a
            // trailing backslash falls through to the default branch and
            // is kept literally.
            let mut tail = rest[1..].chars();
            match tail.next() {
                Some(escaped) => {
                    out.push(escaped);
                    rest = tail.as_str();
                }
                None => {
                    out.push('\\');
                    return (out, "");
                }
            }
        } else if c == '"' {
            return (out, &rest[1..]);
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
}

// ---- RFC 9728 protected-resource metadata (Go oauth.go:67-353) ----

/// Go `protectedResourceMetadata` (oauth.go:68): OAuth 2.0 Protected
/// Resource Metadata (RFC 8707/9728).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProtectedResourceMetadata {
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resource_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bearer_methods_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_signing_alg_values_supported: Vec<String>,
}

/// Go `protectedResourceMetadataOptions` (oauth.go:274); the zero value is
/// every runtime call site's default: no fallback candidates, 404 tolerated.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProtectedResourceMetadataOptions {
    /// FallbackCandidateURLs are additional protected-resource metadata URLs
    /// tried, in order, only after the primary resourceURL 404s. Leave this
    /// empty for runtime callers, which must preserve the existing
    /// single-candidate, supplied-origin-default behavior exactly. Computing
    /// these candidates (RFC 9728 path-insertion, then origin-root) is the
    /// standalone CLI discovery flow's responsibility, not this helper's.
    pub fallback_candidate_urls: Vec<String>,
    /// NotFoundIsHardError turns a 404 on the candidate it is checked
    /// against into a hard error (no fallback tried, metadata not
    /// defaulted) instead of the default "treat as empty metadata"
    /// outcome. Default-off (false) so every runtime call site keeps its
    /// existing 404-tolerant behavior unmodified.
    pub not_found_is_hard_error: bool,
}

/// Go `fetchProtectedResourceMetadata` (oauth.go:312): fetches and decodes
/// RFC 9728 OAuth protected-resource metadata for a challenged MCP server.
///
/// `resource_url` is the primary candidate (normally the challenge's
/// resource_metadata, or otherwise authServer's
/// /.well-known/oauth-protected-resource). By default a 404 on a candidate
/// is not an error: it is treated as an empty metadata document, and
/// AuthorizationServers is defaulted to `auth_server` below once every
/// candidate has been tried. Callers that set `not_found_is_hard_error` opt
/// out of that tolerance: a 404 is then a hard error like any other
/// non-404/non-200 response.
///
/// Any decode failure or non-404/non-200 response (including another 2xx
/// like 201 or 204) on any attempted candidate is a hard error: no further
/// candidate is tried and the caller must not proceed to
/// authorization-server discovery, DCR, or token work.
pub(crate) async fn fetch_protected_resource_metadata(
    client: &impl OauthHttp,
    resource_url: &str,
    auth_server: &str,
    opts: &ProtectedResourceMetadataOptions,
) -> Result<ProtectedResourceMetadata> {
    let mut candidates = vec![resource_url.to_string()];
    candidates.extend(opts.fallback_candidate_urls.iter().cloned());

    let mut metadata = ProtectedResourceMetadata::default();
    for candidate_url in &candidates {
        let req =
            client.raw().get(candidate_url).build().map_err(|e| {
                anyhow!("failed to create protected resource metadata request: {e}")
            })?;
        let resp = client.execute(req).await?;
        let status = resp.status().as_u16();

        if status == 404 {
            // Go closes the body before continuing; reqwest frees the
            // connection when an unconsumed response is dropped.
            if opts.not_found_is_hard_error {
                return Err(anyhow!("failed to fetch protected resource metadata"));
            }
            continue;
        }
        if status != 200 {
            // Drain the body (Go io.ReadAll) so the connection can be
            // reused.
            let _ = resp.bytes().await;
            return Err(anyhow!("failed to fetch protected resource metadata"));
        }

        match resp.json::<ProtectedResourceMetadata>().await {
            Ok(decoded) => {
                metadata = decoded;
                break;
            }
            Err(err) => return Err(err.into()),
        }
    }

    if metadata.authorization_servers.is_empty() {
        tracing::debug!(
            "No authorization servers in resource metadata, using auth server from WWW-Authenticate header"
        );
        metadata.authorization_servers = vec![auth_server.to_string()];
    }

    Ok(metadata)
}

// ---- RFC 8414 authorization-server discovery (Go oauth.go:62-263) ----

/// Go `oauth` (oauth.go:62) — "a simple struct for compatibility with
/// existing code": carries the HTTP client used for metadata discovery.
/// Constructed per flow with the transport's OAuth client
/// (oauth.go:1072,1266,1521; oauth_login.go:98).
pub(crate) struct OAuth {
    client: OAuthHttpClient,
}

/// Go `fetchAuthorizationServerMetadata`'s `(metadata, status, err)` triple,
/// exactly one shape at a time (oauth.go:135-138).
enum FetchAttempt {
    /// (metadata, 200, nil)
    Metadata(Box<AuthorizationServerMetadata>),
    /// (nil, status, nil) — a non-OK status the caller weighs for fallback.
    Status(u16),
    /// (nil, 0, err) — transport or decode failure.
    Failed(anyhow::Error),
}

impl OAuth {
    pub(crate) fn new(client: impl Into<OAuthHttpClient>) -> Self {
        Self {
            client: client.into(),
        }
    }

    /// Go `getAuthorizationServerMetadata` (oauth.go:77).
    pub(crate) async fn get_authorization_server_metadata(
        &self,
        auth_server_url: &str,
    ) -> Result<AuthorizationServerMetadata> {
        let candidates = metadata_discovery_urls(auth_server_url)?;

        // Walk the candidate list in order. Spec-compliant URLs (RFC 8414
        // §3.1) come first; the legacy "append the well-known suffix to
        // the full issuer URL" forms come after for compatibility with the
        // many auth servers that ship that way.
        //
        // A 200 with a decodable body wins. The candidates are best-effort
        // guesses about where metadata might live, so a non-200 on any one
        // of them must not short-circuit the probe — we keep trying. Only
        // after every candidate has failed do we decide what to do: if
        // everyone 404'd we fall back to default metadata (matching the
        // legacy behaviour); if at least one candidate returned a non-404
        // status or a transport/decode error, we surface that so a
        // misconfigured auth server doesn't get papered over.
        let mut notable_err: Option<anyhow::Error> = None;
        let mut notable_status: u16 = 0;
        let mut notable_url = String::new();
        for candidate in &candidates {
            match self.fetch_authorization_server_metadata(candidate).await {
                FetchAttempt::Metadata(metadata) => {
                    return Ok(validate_and_fill_defaults(*metadata, auth_server_url));
                }
                FetchAttempt::Failed(err) => {
                    tracing::debug!(
                        url = %sanitize_url_for_log(candidate),
                        error = %err,
                        "Metadata discovery candidate failed, trying next"
                    );
                    if notable_err.is_none() && notable_status == 0 {
                        notable_err = Some(err);
                        notable_url = candidate.clone();
                    }
                }
                FetchAttempt::Status(status) => {
                    if status != 404 {
                        tracing::debug!(
                            url = %sanitize_url_for_log(candidate),
                            status,
                            "Metadata discovery candidate returned unexpected status, trying next"
                        );
                        if notable_status == 0 {
                            notable_status = status;
                            notable_url = candidate.clone();
                            // A later non-404 status supersedes an earlier
                            // transport error (Go's switch, oauth.go:113-119).
                            notable_err = None;
                        }
                    }
                }
            }
        }

        if let Some(err) = notable_err {
            return Err(anyhow!(
                "failed to fetch authorization server metadata from {}: {err}",
                sanitize_url_for_log(&notable_url)
            ));
        }
        if notable_status != 0 {
            return Err(anyhow!(
                "unexpected status {notable_status} from {}",
                sanitize_url_for_log(&notable_url)
            ));
        }

        tracing::debug!(
            auth_server_url = %sanitize_url_for_log(auth_server_url),
            "All metadata discovery URLs returned 404, returning default metadata"
        );
        Ok(create_default_metadata(auth_server_url))
    }

    /// Go `fetchAuthorizationServerMetadata` (oauth.go:139): GETs a single
    /// discovery URL. Returns Metadata on 200 + decode, Status on any other
    /// status (which the caller considers for fallback), Failed on transport
    /// or decode failure.
    async fn fetch_authorization_server_metadata(&self, metadata_url: &str) -> FetchAttempt {
        let safe_url = sanitize_url_for_log(metadata_url);
        let req = match self
            .client
            .raw()
            .get(metadata_url)
            .header("Accept", "application/json")
            .build()
        {
            Ok(req) => req,
            Err(err) => {
                return FetchAttempt::Failed(anyhow!(
                    "creating metadata request for {safe_url}: {err}"
                ));
            }
        };
        let resp = match self.client.execute(req).await {
            Ok(resp) => resp,
            // Go drops the underlying detail here ("request failed").
            Err(_) => {
                return FetchAttempt::Failed(anyhow!(
                    "fetching metadata from {safe_url}: request failed"
                ));
            }
        };

        let status = resp.status().as_u16();
        if status != 200 {
            // Drain the body so the connection can be reused for the next
            // candidate probe (Go io.Copy(io.Discard), oauth.go:154-158).
            let _ = resp.bytes().await;
            return FetchAttempt::Status(status);
        }

        match resp.json::<AuthorizationServerMetadata>().await {
            Ok(metadata) => FetchAttempt::Metadata(Box::new(metadata)),
            Err(err) => {
                FetchAttempt::Failed(anyhow!("failed to decode metadata from {safe_url}: {err}"))
            }
        }
    }
}

/// Go `metadataDiscoveryURLs` (oauth.go:184): the ordered list of well-known
/// URLs to try when discovering authorization-server metadata.
///
/// For an issuer with a path component (e.g. https://access.stripe.com/mcp)
/// RFC 8414 §3.1 requires inserting the well-known suffix between origin
/// and path. Many widely-deployed auth servers (Auth0, Okta, …) however
/// append the suffix to the full issuer URL instead, so both are tried. OIDC
/// Discovery 1.0 §4 unconditionally appends openid-configuration, kept as
/// the last fallback. If the URL already contains /.well-known/, the caller
/// is trusted and it is returned as a single candidate.
pub(crate) fn metadata_discovery_urls(auth_server_url: &str) -> Result<Vec<String>> {
    if auth_server_url.contains("/.well-known/") {
        return Ok(vec![auth_server_url.to_string()]);
    }

    let parsed = url::Url::parse(auth_server_url)
        .map_err(|err| anyhow!("invalid authorization server URL {auth_server_url:?}: {err}"))?;
    // RFC 8414 §2 forbids query and fragment components on issuer URLs.
    // Reject them rather than silently dropping the query string and
    // generating discovery URLs that would point at the wrong tenant —
    // some multi-tenant Keycloak deployments are known to advertise
    // query-bearing URLs in violation of the spec.
    if parsed.query().is_some_and(|q| !q.is_empty())
        || parsed.fragment().is_some_and(|f| !f.is_empty())
    {
        return Err(anyhow!(
            "authorization server URL {auth_server_url:?} must not contain a query or fragment"
        ));
    }

    // Go uses parsed.Host verbatim; the url crate normalizes default ports
    // away and returns bare IPv6 hosts, re-bracketed here to match Go
    // (module-doc deviation).
    let host = match parsed.host() {
        Some(url::Host::Ipv6(addr)) => format!("[{addr}]"),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    let origin = format!("{}://{authority}", parsed.scheme());

    // The url crate normalizes an empty path to "/"; Go's url.Parse leaves
    // it "". Go's TrimSuffix removes a single trailing slash — not all of
    // them (trim_end_matches would differ on "tenant//").
    let raw_path = parsed.path();
    let path = if raw_path == "/" {
        ""
    } else {
        raw_path.strip_suffix('/').unwrap_or(raw_path)
    };

    // No path: spec-compliant and append forms are identical.
    if path.is_empty() {
        return Ok(vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]);
    }

    Ok(vec![
        format!("{origin}/.well-known/oauth-authorization-server{path}"),
        format!("{origin}{path}/.well-known/oauth-authorization-server"),
        format!("{origin}/.well-known/openid-configuration{path}"),
        format!("{origin}{path}/.well-known/openid-configuration"),
    ])
}

/// Go `validateAndFillDefaults` (oauth.go:221): validates required fields
/// and fills in defaults.
pub(crate) fn validate_and_fill_defaults(
    mut metadata: AuthorizationServerMetadata,
    auth_server_url: &str,
) -> AuthorizationServerMetadata {
    if metadata.issuer.is_empty() {
        metadata.issuer = auth_server_url.to_string();
    }
    if metadata.response_types_supported.is_empty() {
        metadata.response_types_supported = vec!["code".to_string()];
    }
    if metadata.response_modes_supported.is_empty() {
        metadata.response_modes_supported = vec!["query".to_string(), "fragment".to_string()];
    }
    if metadata.grant_types_supported.is_empty() {
        metadata.grant_types_supported =
            vec!["authorization_code".to_string(), "implicit".to_string()];
    }
    if metadata.token_endpoint_auth_methods_supported.is_empty() {
        // RFC 8414: omitting token_endpoint_auth_methods_supported means
        // only client_secret_basic is supported.
        metadata.token_endpoint_auth_methods_supported = vec!["client_secret_basic".to_string()];
    }
    if metadata
        .revocation_endpoint_auth_methods_supported
        .is_empty()
    {
        metadata.revocation_endpoint_auth_methods_supported =
            vec!["client_secret_basic".to_string()];
    }
    if metadata.authorization_endpoint.is_empty() {
        metadata.authorization_endpoint = format!("{auth_server_url}/authorize");
    }
    if metadata.token_endpoint.is_empty() {
        metadata.token_endpoint = format!("{auth_server_url}/token");
    }
    // Do NOT fabricate a registration_endpoint — if the server doesn't
    // advertise one, dynamic client registration is not supported.

    metadata
}

/// Go `createDefaultMetadata` (oauth.go:251): minimal metadata when
/// discovery fails.
pub(crate) fn create_default_metadata(auth_server_url: &str) -> AuthorizationServerMetadata {
    AuthorizationServerMetadata {
        issuer: auth_server_url.to_string(),
        authorization_endpoint: format!("{auth_server_url}/authorize"),
        token_endpoint: format!("{auth_server_url}/token"),
        response_types_supported: vec!["code".to_string()],
        response_modes_supported: vec!["query".to_string(), "fragment".to_string()],
        grant_types_supported: vec!["authorization_code".to_string()],
        token_endpoint_auth_methods_supported: vec!["client_secret_basic".to_string()],
        revocation_endpoint_auth_methods_supported: vec!["client_secret_basic".to_string()],
        code_challenge_methods_supported: vec!["S256".to_string()],
        ..Default::default()
    }
}

// ---- Scope selection (Go oauth.go:1157-1215) ----

/// Go `configuredScopes` (oauth.go:1159): nil-safe accessor for the Scopes
/// slice on the optional RemoteOAuthConfig.
pub(crate) fn configured_scopes(c: Option<&RemoteOAuthConfig>) -> &[String] {
    c.map(|c| c.scopes.as_slice()).unwrap_or_default()
}

/// Go `normalizeScopes` (oauth.go:1169): trims each entry, drops empties,
/// and de-duplicates while preserving order, so the same scope list
/// compares equal regardless of which upstream source (config, challenge,
/// PRM) it came from. None = Go's nil.
pub(crate) fn normalize_scopes(scopes: &[String]) -> Option<Vec<String>> {
    if scopes.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(scopes.len());
    for s in scopes {
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        if !seen.insert(s.to_string()) {
            continue;
        }
        out.push(s.to_string());
    }
    if out.is_empty() {
        return None;
    }
    Some(out)
}

/// Go `selectDCRScopes` (oauth.go:1207): deterministically picks the scope
/// list to request for a newly dynamically-registered (RFC 7591) OAuth
/// client, in priority order: configured scopes, then the 401 challenge's
/// scope= (RFC 6750), then the PRM's scopes_supported (RFC 8707/9728).
/// None when none of the three are available: omitting the parameter lets
/// the authorization server apply its own default rather than us guessing
/// one. The caller must reuse the exact same return value for the DCR
/// request, the /authorize URL, and the resulting token's RequestedScopes.
pub(crate) fn select_dcr_scopes(
    configured: &[String],
    challenge_scopes: &[String],
    prm_scopes_supported: &[String],
) -> Option<Vec<String>> {
    if let Some(scopes) = normalize_scopes(configured) {
        return Some(scopes);
    }
    if let Some(scopes) = normalize_scopes(challenge_scopes) {
        return Some(scopes);
    }
    normalize_scopes(prm_scopes_supported)
}

// ---- Error-body extraction (Go oauth.go:954) ----

/// Go `extractServerMessage` (oauth.go:954): picks the most human-readable
/// string out of whatever the server returned so it can be shown as a TUI
/// warning, falling back gracefully instead of leaking opaque JSON.
/// Returns "" when the body is empty or contains only whitespace.
pub(crate) fn extract_server_message(body: &[u8]) -> String {
    let body = String::from_utf8_lossy(body);
    let body = body.trim();
    if body.is_empty() {
        return String::new();
    }

    #[derive(serde::Deserialize)]
    struct ErrorEnvelope {
        #[serde(default)]
        error: serde_json::Value,
        #[serde(default)]
        message: String,
    }
    #[derive(serde::Deserialize)]
    struct NestedError {
        #[serde(default)]
        message: String,
    }

    if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelope>(body.as_bytes()) {
        // Nested object: {"error":{"message":"..."}}.
        if let Ok(nested) = serde_json::from_value::<NestedError>(envelope.error.clone()) {
            if !nested.message.is_empty() {
                return nested.message;
            }
        }
        // Plain string: {"error":"some_code"}.
        if let Ok(s) = serde_json::from_value::<String>(envelope.error) {
            if !s.is_empty() {
                return s;
            }
        }
        if !envelope.message.is_empty() {
            return envelope.message;
        }
    }

    // Fall back to the raw body, collapsed to a single line so it's safe
    // to embed in an error message. Caps the length conservatively.
    const MAX_LEN: usize = 400;
    let text: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.len() > MAX_LEN {
        // Go slices bytes at 400, which could split a multi-byte rune;
        // truncate at the last char boundary within 400 bytes instead.
        let mut end = MAX_LEN;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        return format!("{}…", &text[..end]);
    }
    text
}

// ---- oauthTransport (Go oauth.go:469-1842) ----

/// Go `unmanagedOAuthWaitTimeout` (oauth.go:60): the default bound on how
/// long an unmanaged OAuth flow waits for a client reply.
const UNMANAGED_OAUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Go `interactiveOAuthMu` (oauth.go:639): serializes interactive OAuth
/// flows across transports (the per-transport oauthFlowMu only serializes
/// flows for one server). Toolsets start concurrently, so two
/// OAuth-requiring servers could otherwise prompt the user at the same
/// time and race to bind a fixed callback port. One flow at a time
/// restores the sequential-start behavior.
fn interactive_oauth_mu() -> &'static tokio::sync::Mutex<()> {
    static MU: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    MU.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// The seam through which the transport launches an interactive flow.
/// Go dispatches straight from `oauthTransport.handleOAuthFlow` on
/// `t.managed`; the crate-private async trait exists only so tests can
/// inject a no-op flow without a browser or a callback server, and
/// production uses [`RuntimeFlowDriver`].
#[async_trait]
pub(crate) trait OAuthFlowDriver: Send + Sync {
    /// Go `t.handleOAuthFlow(ctx, authServer, wwwAuth)`. Takes the
    /// transport itself so drivers can reuse its elicit / token-store /
    /// notify helpers; passing `&OAuthTransport` resolves the circular
    /// reference (the transport calls the driver, the driver calls back
    /// into the transport).
    async fn handle_oauth_flow(
        &self,
        transport: &OAuthTransport,
        ctx: &Context,
        auth_server: &str,
        www_auth: &str,
    ) -> Result<()>;
}

/// Production driver: the transport's own managed / unmanaged flow.
pub(crate) struct RuntimeFlowDriver;

#[async_trait]
impl OAuthFlowDriver for RuntimeFlowDriver {
    async fn handle_oauth_flow(
        &self,
        transport: &OAuthTransport,
        ctx: &Context,
        auth_server: &str,
        www_auth: &str,
    ) -> Result<()> {
        transport
            .handle_oauth_flow(ctx, auth_server, www_auth)
            .await
    }
}

/// The owned pieces of the transport the flow drivers need inside
/// `'static` closures (Go's `prepare` closures capture `t` by reference;
/// a boxed `'static` future can't, so the flow clones these handles once
/// per flow instead).
#[derive(Clone)]
struct FlowEnv {
    base_url: String,
    oauth_config: Option<RemoteOAuthConfig>,
    oauth_client: OAuthHttpClient,
    request_elicitation: Option<ElicitationHandler>,
}

/// The outer variables Go's managed-flow `prepare` closure assigns by
/// reference (redirectURI, clientID, …, prepared). The boxed `'static`
/// prepare future can't borrow them, so it reports them back through
/// this shared cell instead.
#[derive(Default)]
struct ManagedFlowPrepared {
    redirect_uri: String,
    client_id: String,
    client_secret: String,
    scopes: Option<Vec<String>>,
    auth_method: String,
    state: String,
    verifier: String,
    /// Go `prepared`: set once the prepare closure ran to completion
    /// (user accepted); drives the error wrap below.
    prepared: bool,
}

/// Go `defer defaultPendingOAuth.unregister(expectedState)`
/// (oauth.go:1596): removes the flow's registry waiter on every exit
/// path (success, decline, timeout, cancellation).
struct UnregisterOnDrop(Option<String>);

impl Drop for UnregisterOnDrop {
    fn drop(&mut self) {
        if let Some(state) = self.0.take() {
            default_pending_oauth().unregister(&state);
        }
    }
}

/// The mutex-protected bookkeeping fields of [`OAuthTransport`] (Go's
/// `mu sync.Mutex` + the six fields it guards, oauth.go:509-528). Kept in
/// one struct so every read/write takes the same short-lived guard.
#[derive(Default)]
struct TransportState {
    /// Go `refreshFailedAt`: last silent-refresh failure, to avoid
    /// hammering the token endpoint on every request.
    refresh_failed_at: Option<Instant>,
    /// Go `lastErrStatus` / `lastErrBody` / `lastErrRetryAfter`: the most
    /// recent non-2xx response, read by callers of Initialize() to enrich
    /// bubbled-up errors. 0 status = nothing captured yet.
    last_err_status: u16,
    last_err_body: Vec<u8>,
    last_err_retry_after: String,
    /// Go `lastAuthRequired`: an interactive OAuth flow was
    /// short-circuited because the request context disallowed prompts.
    last_auth_required: bool,
    /// Go `lastOAuthDeclined`: the user declined/cancelled an interactive
    /// flow (sticky-decline latch).
    last_oauth_declined: bool,
}

/// What a 401 with a challenge leads to ([`OAuthTransport::handle_unauthorized`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnauthorizedOutcome {
    /// Credentials were refreshed or obtained: replay the request once.
    Retry,
    /// The 401 stands (a bare rejection of a token believed valid).
    PassThrough,
}

/// Go `oauthTransport` (oauth.go:469): an HTTP transport wrapper that
/// attaches OAuth bearer tokens to MCP requests, silently refreshes
/// expired tokens, and drives interactive re-authorization on 401s.
pub(crate) struct OAuthTransport {
    /// Go `base http.RoundTripper`. Deviation: typed as a concrete
    /// `reqwest::Client` instead of an `upstream::Transport` trait object —
    /// platform's trait is built on reqwest 0.12 while this crate is on
    /// reqwest 0.13 (rmcp's transport client pins the same major), so the
    /// request/response types don't cross the crate boundary. Go's base is
    /// likewise just "the HTTP client below me". The inherent `round_trip`
    /// below is NOT an `upstream::Transport` impl on purpose — the trait
    /// returns `HttpResult`, whose `Other(String)` variant would lose the
    /// sentinel error types the callers match on.
    base: reqwest::Client,
    /// Go `requestElicitation` (oauth.go:473): forwards an elicitation
    /// raised by the OAuth flow to the runtime's registered handler;
    /// production wiring points it at sessionClient.requestElicitation.
    /// May be None (tests); elicit() then defers the flow with
    /// AuthorizationRequiredError.
    request_elicitation: Option<ElicitationHandler>,
    /// Go `onOAuthSuccess` (oauth.go:480): notifies the runtime that a
    /// token was obtained or silently refreshed; None = no-op.
    on_oauth_success: Option<Arc<dyn Fn(Context) + Send + Sync>>,
    token_store: Arc<dyn OAuthTokenStore>,
    base_url: String,
    /// Go `managed` (oauth.go:497): selects the managed (loopback callback
    /// server + browser) or unmanaged (elicitation-driven) flow.
    managed: bool,
    unmanaged_oauth_redirect_uri: String,
    oauth_config: Option<RemoteOAuthConfig>,
    oauth_http_client: Option<OAuthHttpClient>,
    /// Go `oauthFlowMu` (oauth.go:500): serializes the recovery paths
    /// (first-contact authorize, server-rejected-token handling) for one
    /// server.
    oauth_flow_mu: tokio::sync::Mutex<()>,
    /// Go `waitTimeout` (oauth.go:505): overrides the unmanaged-OAuth
    /// reply wait bound; None = UNMANAGED_OAUTH_WAIT_TIMEOUT.
    wait_timeout: Option<Duration>,
    driver: Arc<dyn OAuthFlowDriver>,
    /// Go `mu sync.Mutex` (oauth.go:509).
    state: std::sync::Mutex<TransportState>,
}

impl OAuthTransport {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        base: reqwest::Client,
        request_elicitation: Option<ElicitationHandler>,
        on_oauth_success: Option<Arc<dyn Fn(Context) + Send + Sync>>,
        token_store: Arc<dyn OAuthTokenStore>,
        base_url: String,
        managed: bool,
        unmanaged_oauth_redirect_uri: String,
        oauth_config: Option<RemoteOAuthConfig>,
        oauth_http_client: Option<OAuthHttpClient>,
        wait_timeout: Option<Duration>,
        driver: Arc<dyn OAuthFlowDriver>,
    ) -> Self {
        Self {
            base,
            request_elicitation,
            on_oauth_success,
            token_store,
            base_url,
            managed,
            unmanaged_oauth_redirect_uri,
            oauth_config,
            oauth_http_client,
            oauth_flow_mu: tokio::sync::Mutex::new(()),
            wait_timeout,
            driver,
            state: std::sync::Mutex::new(TransportState::default()),
        }
    }

    /// Go `t.baseURL` accessor (used by the flow drivers, wave-1b-4).
    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Go `t.oauthConfig` accessor (used by the flow drivers).
    pub(crate) fn oauth_config(&self) -> Option<&RemoteOAuthConfig> {
        self.oauth_config.as_ref()
    }

    /// Go `t.managed` accessor.
    #[allow(dead_code)] // configuration parity; the flows read the field directly
    pub(crate) fn is_managed(&self) -> bool {
        self.managed
    }

    /// Go `t.tokenStore` accessor (used by the flow drivers).
    pub(crate) fn token_store(&self) -> &Arc<dyn OAuthTokenStore> {
        &self.token_store
    }

    /// The owned handles the interactive flows capture into their
    /// `'static` prepare closures.
    fn flow_env(&self) -> FlowEnv {
        FlowEnv {
            base_url: self.base_url.clone(),
            oauth_config: self.oauth_config.clone(),
            oauth_client: self.oauth_client(),
            request_elicitation: self.request_elicitation.clone(),
        }
    }

    /// Go `elicit` (oauth.go:545), on the transport's own handles.
    async fn elicit(
        &self,
        ctx: Context,
        params: ElicitParams,
    ) -> ruagent_core::Result<ElicitationResult> {
        self.flow_env().elicit(ctx, params).await
    }

    /// Go `notifyOAuthSuccess` (oauth.go:553): invokes the injected
    /// OAuth-success callback, if any.
    fn notify_oauth_success(&self, ctx: Context) {
        if let Some(cb) = &self.on_oauth_success {
            cb(ctx);
        }
    }

    /// Go `oauthClient` (oauth.go:559): the per-server client when one was
    /// injected, else the shared SSRF-safe default.
    pub(crate) fn oauth_client(&self) -> OAuthHttpClient {
        match &self.oauth_http_client {
            Some(c) => c.clone(),
            None => oauthflow::default_http_client().into(),
        }
    }

    /// Go `waitTimeoutOrDefault` (oauth.go:561).
    pub(crate) fn wait_timeout_or_default(&self) -> Duration {
        self.wait_timeout.unwrap_or(UNMANAGED_OAUTH_WAIT_TIMEOUT)
    }

    /// Go `unmanagedRedirectURI` (oauth.go:1477): the redirect_uri
    /// docker-agent should use when driving the unmanaged OAuth flow
    /// itself. Per-toolset config takes precedence
    /// (CallbackRedirectURL) over the runtime-wide default. Empty means
    /// the flow falls back to the legacy client-driven behavior.
    pub(crate) fn unmanaged_redirect_uri(&self) -> String {
        match &self.oauth_config {
            Some(c) if !c.callback_redirect_url.is_empty() => c.callback_redirect_url.clone(),
            _ => self.unmanaged_oauth_redirect_uri.clone(),
        }
    }

    /// Go `handleOAuthFlow` (oauth.go:1218): dispatches to the managed
    /// (loopback callback server + browser) or unmanaged
    /// (elicitation-driven) flow. The otel `oauth.flow` span Go opens
    /// around the flow is skipped (no otel wiring in this port).
    async fn handle_oauth_flow(
        &self,
        ctx: &Context,
        auth_server: &str,
        www_auth: &str,
    ) -> Result<()> {
        if self.managed {
            self.handle_managed_oauth_flow(ctx, auth_server, www_auth)
                .await
        } else {
            self.handle_unmanaged_oauth_flow(ctx, auth_server, www_auth)
                .await
        }
    }

    /// Go `handleManagedOAuthFlow` (oauth.go:1254): the runtime-managed
    /// flow. Binds the loopback callback server, resolves credentials,
    /// asks the user to proceed (elicitation), opens the browser and
    /// exchanges the authorization code (PKCE) for a token.
    async fn handle_managed_oauth_flow(
        &self,
        ctx: &Context,
        auth_server: &str,
        www_auth: &str,
    ) -> Result<()> {
        debug!(url = %sanitize_url_for_log(&self.base_url), "Starting OAuth flow for server");

        let resource_url = or_default(&resource_metadata_from_www_auth(www_auth), || {
            format!("{auth_server}/.well-known/oauth-protected-resource")
        });
        let resource_metadata = fetch_protected_resource_metadata(
            &self.oauth_client(),
            &resource_url,
            auth_server,
            &ProtectedResourceMetadataOptions::default(),
        )
        .await?;

        let oauth = OAuth::new(self.oauth_client());
        let auth_server_url = resource_metadata.authorization_servers[0].clone();
        let auth_server_metadata = oauth
            .get_authorization_server_metadata(&auth_server_url)
            .await
            .context("failed to fetch authorization server metadata")?;

        let resource_indicator = or_default(&resource_metadata.resource, || self.base_url.clone());

        // Go's prepare closure assigns the outer variables (redirectURI,
        // clientID, …, prepared) by reference; the boxed `'static` future
        // reports them back through this shared cell instead.
        let prepared = Arc::new(Mutex::new(ManagedFlowPrepared::default()));
        let prepare: PrepareAuthorization = {
            let env = self.flow_env();
            let prepared = prepared.clone();
            let auth_server_metadata = auth_server_metadata.clone();
            let www_auth = www_auth.to_string();
            let resource_indicator = resource_indicator.clone();
            let scopes_supported = resource_metadata.scopes_supported.clone();
            Arc::new(move |ctx: Context, address: CallbackAddress| {
                let env = env.clone();
                let prepared = prepared.clone();
                let auth_server_metadata = auth_server_metadata.clone();
                let www_auth = www_auth.clone();
                let resource_indicator = resource_indicator.clone();
                let scopes_supported = scopes_supported.clone();
                Box::pin(async move {
                    let redirect_uri = address.resolve_redirect_uri(&callback_redirect_url_from(
                        env.oauth_config.as_ref(),
                    ));
                    debug!("Using redirect URI {redirect_uri}");

                    let (client_id, client_secret, scopes, auth_method) = env
                        .resolve_client_credentials(
                            &ctx,
                            &auth_server_metadata,
                            &redirect_uri,
                            challenge_scopes_from_www_auth(&www_auth).as_deref(),
                            &scopes_supported,
                        )
                        .await?;

                    let state = oauthflow::generate_state().context("failed to generate state")?;
                    let verifier = oauthflow::generate_pkce_verifier();
                    let auth_url = oauthflow::build_authorization_url(
                        &auth_server_metadata.authorization_endpoint,
                        &client_id,
                        &redirect_uri,
                        &state,
                        &oauthflow::s256_challenge_from_verifier(&verifier),
                        &resource_indicator,
                        scopes.as_deref().unwrap_or(&[]),
                    );

                    let result = env
                        .elicit(
                            ctx.clone(),
                            ElicitParams {
                                message: format!(
                                    "The MCP server at {} requires OAuth authorization. Do you want to proceed?",
                                    env.base_url
                                ),
                                requested_schema: None,
                                meta: Some(serde_json::json!({
                                    "docker-agent/type": "oauth_flow",
                                    "docker-agent/server_url": env.base_url,
                                })),
                                ..Default::default()
                            },
                        )
                        .await
                        .map_err(|e| -> anyhow::Error {
                            anyhow::Error::new(e).context("failed to send elicitation request")
                        })?;

                    if result.action != ElicitationAction::Accept {
                        return Err(anyhow!("user declined OAuth authorization"));
                    }

                    debug!(url = %sanitize_url_for_log(&auth_url), "Requesting authorization code");
                    *prepared.lock().unwrap() = ManagedFlowPrepared {
                        redirect_uri,
                        client_id,
                        client_secret,
                        scopes,
                        auth_method,
                        state: state.clone(),
                        verifier: verifier.clone(),
                        prepared: true,
                    };
                    Ok(AuthorizationRequest {
                        url: auth_url,
                        state,
                    })
                })
            })
        };

        let code_result = request_authorization_code(
            ctx.clone(),
            callback_port_from(self.oauth_config.as_ref()),
            prepare,
        )
        .await;
        let prepared = Arc::try_unwrap(prepared)
            .map(|m| m.into_inner().unwrap())
            .unwrap_or_default();
        let (code, received_state) = match code_result {
            Ok(result) => result,
            Err(e) => {
                if !prepared.prepared {
                    return Err(e);
                }
                return Err(e.context("failed to get authorization code"));
            }
        };
        if received_state != prepared.state {
            return Err(anyhow!("state mismatch in authorization response"));
        }

        debug!("Exchanging authorization code for token");
        let mut token = self
            .exchange_authorization_code(
                ctx,
                &code,
                &auth_server_metadata,
                &prepared.verifier,
                &prepared.client_id,
                &prepared.client_secret,
                &prepared.redirect_uri,
                &resource_indicator,
                &prepared.auth_method,
            )
            .await?;

        token.client_id = prepared.client_id;
        token.client_secret = prepared.client_secret;
        token.token_endpoint_auth_method = prepared.auth_method;
        token.auth_server = auth_server_url;
        token.requested_scopes = prepared.scopes.unwrap_or_default();

        if let Err(e) = self.token_store.store_token(&self.base_url, &token) {
            return Err(anyhow!("failed to store token: {e}"));
        }

        // Notify the runtime that the OAuth flow was successful.
        self.notify_oauth_success(ctx.clone());
        debug!("OAuth flow completed successfully");
        Ok(())
    }

    /// Go `handleUnmanagedOAuthFlow` (oauth.go:1508): runs the flow when
    /// the runtime is not managing the browser/callback machinery itself.
    /// Two sub-behaviors:
    ///
    /// - If a redirect URI is configured (per-toolset CallbackRedirectURL
    ///   or the runtime-wide default), docker-agent drives the flow:
    ///   state + PKCE, DCR if needed, the authorize URL, and an
    ///   elicitation carrying authorize_url + state; the client returns
    ///   {code, state} and docker-agent exchanges the code.
    /// - Otherwise the client drives the flow end to end and returns
    ///   {access_token, refresh_token, …}.
    ///
    /// Both reply shapes are accepted regardless of which sub-behavior
    /// emitted the request. On the driven path an embedder can also POST
    /// the deeplink payload to the pending-OAuth registry; both delivery
    /// paths race and the first to arrive wins.
    ///
    /// Deviation: Go runs the elicitation in a goroutine scoped to
    /// `elicCtx` (a context.WithTimeout of the wait bound) and cancels
    /// that context when another arm wins. Here the elicitation runs in
    /// a spawned task fed a cancellable child context, and the timeout
    /// arm is a bare `sleep` (Rust Context has no WithTimeout); the
    /// winner cancels the child so the handler dismisses its dialog.
    #[allow(clippy::too_many_lines)]
    async fn handle_unmanaged_oauth_flow(
        &self,
        ctx: &Context,
        auth_server: &str,
        www_auth: &str,
    ) -> Result<()> {
        debug!(url = %sanitize_url_for_log(&self.base_url), "Starting unmanaged OAuth flow for server");

        let resource_url = or_default(&resource_metadata_from_www_auth(www_auth), || {
            format!("{auth_server}/.well-known/oauth-protected-resource")
        });
        let resource_metadata = fetch_protected_resource_metadata(
            &self.oauth_client(),
            &resource_url,
            auth_server,
            &ProtectedResourceMetadataOptions::default(),
        )
        .await?;

        let oauth = OAuth::new(self.oauth_client());
        let auth_server_url = resource_metadata.authorization_servers[0].clone();
        let auth_server_metadata = oauth
            .get_authorization_server_metadata(&auth_server_url)
            .await
            .context("failed to fetch authorization server metadata")?;

        // Decide which sub-behavior to run based on whether a redirect URI
        // is configured. When set, docker-agent does the OAuth dance
        // itself and emits authorize_url + state in the elicitation;
        // otherwise it emits only metadata and waits for the client to
        // return a ready token.
        let redirect_uri = self.unmanaged_redirect_uri();
        let drive_flow = !redirect_uri.is_empty();

        let mut meta = serde_json::json!({
            "docker-agent/type": "oauth_flow",
            "docker-agent/server_url": self.base_url,
            "auth_server": auth_server_url,
            "auth_server_metadata": serde_json::to_value(&auth_server_metadata)?,
            "resource_metadata": serde_json::to_value(&resource_metadata)?,
        });

        // Populated only on the docker-agent-driven path; needed after the
        // elicitation if the client returns {code, state}.
        let mut client_id = String::new();
        let mut client_secret = String::new();
        let mut scopes = None;
        let mut auth_method = String::new();
        let mut expected_state = String::new();
        let mut pkce_verifier = String::new();
        let mut resource_indicator = String::new();

        if drive_flow {
            let (id, secret, requested, method) = self
                .resolve_client_credentials(
                    ctx,
                    &auth_server_metadata,
                    &redirect_uri,
                    challenge_scopes_from_www_auth(www_auth).as_deref(),
                    &resource_metadata.scopes_supported,
                )
                .await?;
            client_id = id;
            client_secret = secret;
            scopes = requested;
            auth_method = method;

            expected_state = oauthflow::generate_state().context("failed to generate state")?;
            pkce_verifier = oauthflow::generate_pkce_verifier();
            resource_indicator = or_default(&resource_metadata.resource, || self.base_url.clone());

            let auth_url = oauthflow::build_authorization_url(
                &auth_server_metadata.authorization_endpoint,
                &client_id,
                &redirect_uri,
                &expected_state,
                &oauthflow::s256_challenge_from_verifier(&pkce_verifier),
                &resource_indicator,
                scopes.as_deref().unwrap_or(&[]),
            );
            // Forward the values the client needs to open the browser and
            // later correlate the deeplink callback back to this flow.
            meta["docker-agent/authorize_url"] = serde_json::Value::String(auth_url);
            meta["docker-agent/state"] = serde_json::Value::String(expected_state.clone());
        }

        // Waiter for an out-of-band callback (Go `callbackCh`), registered
        // before the elicitation goes out; unregistered on every exit
        // path.
        let mut callback_rx = if drive_flow {
            let (tx, rx) = mpsc::channel(1);
            default_pending_oauth()
                .register(&expected_state, tx)
                .map_err(|e| anyhow!("failed to register pending oauth callback: {e}"))?;
            Some(rx)
        } else {
            None
        };
        let _unregister = UnregisterOnDrop(drive_flow.then(|| expected_state.clone()));

        debug!(drive_flow, "Sending OAuth elicitation request to client");

        // The elicitation runs in a task scoped to `elicitation_ctx`, an
        // upper bound on how long the flow waits: `ctx` is the detached
        // context the connector set up, whose cancellation never fires on
        // its own, so a silently disconnected client would otherwise hold
        // the flow forever. User-initiated cancellation still wins through
        // the cancellable parent attached to ctx.
        let wait_timeout = self.wait_timeout_or_default();
        let elicitation_ctx = ctx.child();
        let elicit_env = self.flow_env();
        let elicitation_params = ElicitParams {
            message: format!("OAuth authorization required for {}", self.base_url),
            requested_schema: None,
            meta: Some(meta),
            ..Default::default()
        };
        let mut elicitation_task = tokio::spawn({
            let elicitation_ctx = elicitation_ctx.clone();
            async move {
                elicit_env
                    .elicit(elicitation_ctx, elicitation_params)
                    .await
                    .map_err(|e| -> anyhow::Error {
                        anyhow::Error::new(e).context("failed to send elicitation request")
                    })
            }
        });
        let user_parent = cancellable_parent_from_context(ctx);

        let token = tokio::select! {
            _ = ctx.cancelled() => Err(anyhow::Error::new(lifecycle::Error::canceled())),
            // The host aborted the in-progress run: surface the parent's
            // cancellation so the agent loop sees a cancellable error.
            _ = user_cancellation(user_parent.as_ref()) => {
                Err(anyhow::Error::new(lifecycle::Error::canceled()))
            }
            _ = tokio::time::sleep(wait_timeout) => Err(anyhow!(
                "OAuth flow timed out waiting for a reply after {}",
                go_duration_string(wait_timeout)
            )),
            cb = pending_callback(&mut callback_rx) => match cb {
                // State was validated by the registry lookup: only flows
                // the runtime itself started are registered.
                Some(PendingOAuthCallback { code, error, err_desc: _ }) if error.is_empty() => {
                    debug!("OAuth callback received via deeplink, exchanging code for token");
                    self.exchange_authorization_code(
                        ctx,
                        &code,
                        &auth_server_metadata,
                        &pkce_verifier,
                        &client_id,
                        &client_secret,
                        &redirect_uri,
                        &resource_indicator,
                        &auth_method,
                    )
                    .await
                }
                Some(PendingOAuthCallback { error, err_desc, .. }) => {
                    // Go: msg = Error + ": " + ErrDesc when ErrDesc is set.
                    let msg = if err_desc.is_empty() {
                        error
                    } else {
                        format!("{error}: {err_desc}")
                    };
                    Err(anyhow!("OAuth flow declined by provider: {msg}"))
                }
                None => Err(anyhow!("pending oauth callback channel closed")),
            },
            result = &mut elicitation_task => {
                let result = result
                    .map_err(|e| anyhow!("failed to send elicitation request: {e}"))??;
                debug!(action = ?result.action, "Received elicitation response from client");
                if result.action != ElicitationAction::Accept {
                    // A recognisable sentinel so callers can distinguish
                    // "user dismissed the dialog" from a transport failure.
                    return Err(anyhow::Error::new(OAuthDeclinedError {
                        url: self.base_url.clone(),
                    }));
                }
                // Go: `Content == nil` — an accept with no content map.
                if result.content.is_empty() {
                    return Err(anyhow!("no payload received from client"));
                }
                // On this path the state arrives from the client and MUST
                // be validated against expected_state.
                self.consume_unmanaged_elicitation_reply(
                    ctx,
                    &result.content,
                    &auth_server_metadata,
                    drive_flow,
                    &expected_state,
                    &pkce_verifier,
                    &client_id,
                    &client_secret,
                    &redirect_uri,
                    &resource_indicator,
                    &auth_method,
                )
                .await
            }
        };
        // Release the in-flight elicitation (Go `defer elicCancel()`).
        elicitation_ctx.cancel.cancel();

        let mut token = token?;
        if drive_flow {
            // docker-agent generated the credentials: stamp them onto the
            // token for silent refresh later.
            token.client_id = client_id;
            token.client_secret = client_secret;
            token.token_endpoint_auth_method = auth_method;
            token.requested_scopes = scopes.unwrap_or_default();
        } else if let Some(c) = &self.oauth_config {
            token.requested_scopes = c.scopes.clone();
        }
        token.auth_server = auth_server_url;

        if let Err(e) = self.token_store.store_token(&self.base_url, &token) {
            return Err(anyhow!("failed to store token: {e}"));
        }

        // Notify the runtime that the OAuth flow was successful.
        self.notify_oauth_success(ctx.clone());
        debug!("Unmanaged OAuth flow completed successfully");
        Ok(())
    }

    /// Go `RoundTrip` (oauth.go:540).
    pub(crate) async fn round_trip(
        &self,
        ctx: &Context,
        req: reqwest::Request,
    ) -> Result<reqwest::Response> {
        self.round_trip_impl(ctx, req, false).await
    }

    /// Go `roundTrip` (oauth.go:692).
    ///
    /// Deviations (docs/port/mcp.md):
    /// - Go re-attaches the buffered body to the shared request before
    ///   each attempt; Rust builds a fresh clone per attempt instead
    ///   (reqwest requests are consume-on-send).
    /// - Redirects are followed by the base client itself; reqwest strips
    ///   Authorization/Cookie headers when the host, port, or scheme
    ///   changes (reqwest src/redirect.rs:239-250), which is the same
    ///   observable contract Go's DoesNotForwardBearerAcrossOrigins test
    ///   pins. round_trip never follows redirects itself.
    async fn round_trip_impl(
        &self,
        ctx: &Context,
        req: reqwest::Request,
        is_retry: bool,
    ) -> Result<reqwest::Response> {
        // Go oauth.go:693-701: buffer the body once so every attempt
        // (initial + OAuth replays) can resend it. Reusable bodies are
        // copied straight out; streaming bodies are collected first.
        let mut req = req;
        let mut body_bytes: Vec<u8> = Vec::new();
        if let Some(body) = req.body_mut().take() {
            if let Some(reusable) = body.as_bytes() {
                body_bytes = reusable.to_vec();
            } else {
                let collected = body
                    .collect()
                    .await
                    .map_err(|e| anyhow!("failed to read request body: {e}"))?;
                body_bytes = collected.to_bytes().to_vec();
            }
        }

        let mut is_retry = is_retry;
        loop {
            // Go oauth.go:705-713: attach a valid token only to the configured
            // MCP origin. Redirects to another origin must never receive
            // bearer credentials.
            let mut attached_token: Option<OAuthToken> = None;
            if upstream::same_origin(&self.base_url, req.url()) {
                attached_token = self.get_valid_token(ctx).await;
            }

            let mut attempt = req
                .try_clone()
                .ok_or_else(|| anyhow!("failed to clone request for the OAuth transport"))?;
            if let Some(token) = &attached_token {
                let value = reqwest::header::HeaderValue::from_str(&format!(
                    "Bearer {}",
                    token.access_token
                ))
                .map_err(|e| anyhow!("invalid bearer token: {e}"))?;
                attempt
                    .headers_mut()
                    .insert(reqwest::header::AUTHORIZATION, value);
            }
            if !body_bytes.is_empty() {
                *attempt.body_mut() = Some(reqwest::Body::from(body_bytes.clone()));
            }

            let resp = self
                .base
                .execute(attempt)
                .await
                .map_err(anyhow::Error::new)?;

            if resp.status() == reqwest::StatusCode::UNAUTHORIZED && !is_retry {
                let www_auth = resp
                    .headers()
                    .get(reqwest::header::WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                if !www_auth.is_empty() {
                    if let Some(attached) = attached_token {
                        let status = resp.status();
                        let headers = resp.headers().clone();
                        let body = resp.bytes().await.unwrap_or_default();
                        let server_msg = extract_server_message(&body);
                        match self
                            .handle_unauthorized(
                                ctx,
                                req.url(),
                                Some(&attached),
                                &www_auth,
                                &server_msg,
                            )
                            .await?
                        {
                            UnauthorizedOutcome::Retry => {
                                is_retry = true;
                                continue;
                            }
                            UnauthorizedOutcome::PassThrough => {
                                return Ok(rebuild_response(status, headers, body.to_vec()));
                            }
                        }
                    }
                    self.handle_unauthorized(ctx, req.url(), None, &www_auth, "")
                        .await?;
                    is_retry = true;
                    continue;
                }
            }

            // On the authenticated retry (and on any other >=400), log the
            // response body when the server rejects us with an error status.
            // Otherwise the failure bubbles up as a generic "Bad Request" /
            // "Forbidden" / ... with no detail. (Go oauth.go:826-848: some
            // servers answer a non-standard 400 instead of 401 when a stored
            // token is no longer accepted — e.g. Slack's MCP endpoint — and
            // surfacing the body is the only way to see the real cause.)
            if resp.status().as_u16() >= 400 {
                return self.log_error_response(req.url(), resp).await;
            }

            return Ok(resp);
        }
    }

    /// The 401-with-challenge branch of Go `roundTrip` (oauth.go:735-824),
    /// shared by [`OAuthTransport::round_trip`] and the streamable-HTTP
    /// client wrapper (`remote::OAuthStreamClient`). `server_msg` is the
    /// rejection body's message, when the caller has it.
    pub(crate) async fn handle_unauthorized(
        &self,
        ctx: &Context,
        url: &reqwest::Url,
        attached: Option<&OAuthToken>,
        www_auth: &str,
        server_msg: &str,
    ) -> Result<UnauthorizedOutcome> {
        // If a Bearer token was attached and the server is signalling a
        // credential rejection (RFC 6750 invalid_token), attempt silent
        // eviction + refresh before falling back to interactive OAuth. This
        // handles the common "token was rotated/revoked server-side" case
        // without user interaction.
        if let Some(attached) = attached {
            let error_code = error_code_from_www_auth(www_auth);
            // Signal is: RFC 6750 error="invalid_token" in the header, or
            // "invalid_token" / "invalid token" in the response body.
            let is_invalid_token = error_code.to_lowercase().contains("invalid_token")
                || server_msg.to_lowercase().contains("invalid_token")
                || server_msg.to_lowercase().contains("invalid token");
            if is_invalid_token {
                self.handle_server_rejected_token(ctx, attached, www_auth)
                    .await?;
                // Token refreshed successfully; replay the request.
                return Ok(UnauthorizedOutcome::Retry);
            }
            // Token was attached but the server returned a bare 401 without
            // invalid_token. This is an app-level authorization failure
            // (wrong permissions, revoked app access, etc.) the transport
            // cannot silently recover from: no eviction, no /token call,
            // stored credential untouched.
            return Ok(UnauthorizedOutcome::PassThrough);
        }

        // If the caller asked for non-interactive operation (e.g. the
        // runtime is populating sidebar tool counts during startup), don't
        // block on an OAuth elicitation that the TUI is not yet ready to
        // surface. Surface a recognisable error instead so the toolset can
        // be flagged "needs auth".
        if !interactive_prompts_allowed(ctx) {
            debug!(
                url = %sanitize_url_for_log(&self.base_url),
                "Skipping OAuth elicitation in non-interactive context"
            );
            self.state.lock().unwrap().last_auth_required = true;
            return Err(anyhow::Error::new(AuthorizationRequiredError {
                url: self.base_url.clone(),
            }));
        }

        let auth_server = format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default());
        if let Err(e) = self.authorize_once(ctx, &auth_server, www_auth).await {
            // requestElicitation surfaces a bare AuthorizationRequiredError
            // when the runtime hasn't wired up the elicitation bridge yet —
            // treat the same as the explicit non-interactive path: flag the
            // toolset as needing auth and let it retry on the next
            // conversation turn with a properly-wired bridge. (Go mutates the
            // sentinel's URL to baseURL when empty; the re-wrap below does
            // the same.)
            if chain_has::<AuthorizationRequiredError>(&e) {
                let url = chain_find::<AuthorizationRequiredError>(&e)
                    .filter(|h| !h.url.is_empty())
                    .map(|h| h.url)
                    .unwrap_or_else(|| self.base_url.clone());
                debug!(
                    url = %sanitize_url_for_log(&self.base_url),
                    "OAuth flow deferred: elicitation bridge not ready"
                );
                self.state.lock().unwrap().last_auth_required = true;
                return Err(anyhow::Error::new(AuthorizationRequiredError { url }));
            }
            // User-driven decline of the host's Authentication Request
            // dialog. Flag it explicitly so callers can recover the sentinel
            // through enrichConnectError.
            if chain_has::<OAuthDeclinedError>(&e) {
                let url = chain_find::<OAuthDeclinedError>(&e)
                    .filter(|h| !h.url.is_empty())
                    .map(|h| h.url)
                    .unwrap_or_else(|| self.base_url.clone());
                debug!(
                    url = %sanitize_url_for_log(&self.base_url),
                    "OAuth flow declined by user"
                );
                self.state.lock().unwrap().last_oauth_declined = true;
                return Err(anyhow::Error::new(OAuthDeclinedError { url }));
            }
            // Go: fmt.Errorf("OAuth flow failed: %w", err) — the wrapped
            // error stays in the chain so lifecycle cancellation sentinels
            // survive this wrap.
            let msg = format!("OAuth flow failed: {e}");
            return Err(e.context(msg));
        }
        Ok(UnauthorizedOutcome::Retry)
    }

    /// The bearer token Go `roundTrip` attaches (oauth.go:705-713): a valid
    /// token, only for requests to the configured MCP origin.
    pub(crate) async fn bearer_for(&self, ctx: &Context, url: &reqwest::Url) -> Option<OAuthToken> {
        if upstream::same_origin(&self.base_url, url) {
            self.get_valid_token(ctx).await
        } else {
            None
        }
    }

    /// Records a server-side failure the way `logErrorResponse` does, for
    /// callers that see the rejection without the raw response.
    pub(crate) fn record_server_error(&self, status: u16, body: Vec<u8>, retry_after: String) {
        let mut st = self.state.lock().unwrap();
        st.last_err_status = status;
        st.last_err_body = body;
        st.last_err_retry_after = retry_after;
    }

    /// Go `handleServerRejectedToken` (oauth.go:586): called when the
    /// server returned 401 for a request that carried a Bearer token we
    /// believed valid. Attempts silent recovery (coalesce → evict →
    /// refresh → interactive fallback). The is_retry flag in round_trip
    /// prevents a second call within one request, so there is no infinite
    /// recursion.
    async fn handle_server_rejected_token(
        &self,
        ctx: &Context,
        prev: &OAuthToken,
        www_auth: &str,
    ) -> Result<()> {
        let _flow_guard = self.oauth_flow_mu.lock().await;

        // Coalesce: if another caller already refreshed successfully, the
        // stored token is now different. Return Ok so round_trip replays.
        if let Ok(current) = self.token_store.get_token(&self.base_url) {
            if current.access_token != prev.access_token {
                debug!(
                    url = %sanitize_url_for_log(&self.base_url),
                    "Token already refreshed by concurrent request; reusing"
                );
                return Ok(());
            }
        }

        // Evict the stale token; the refresh or interactive flow will store
        // a fresh one.
        if let Err(e) = self.token_store.remove_token(&self.base_url) {
            debug!(
                url = %sanitize_url_for_log(&self.base_url),
                error = %e,
                "Failed to evict stale token"
            );
        }

        // Attempt a silent refresh when we have a refresh token.
        if !prev.refresh_token.is_empty() {
            match self.refresh_stored_token(ctx, prev).await {
                Ok(_) => {
                    debug!(
                        url = %sanitize_url_for_log(&self.base_url),
                        "Silently refreshed server-rejected token"
                    );
                    self.notify_oauth_success(ctx.clone());
                    return Ok(());
                }
                Err(e) => {
                    debug!(
                        url = %sanitize_url_for_log(&self.base_url),
                        error = %e,
                        "Refresh failed after server-side token rejection; falling back to interactive auth"
                    );
                }
            }
        }

        // Refresh not possible or failed: fall back to interactive OAuth if
        // the context allows it.
        if !interactive_prompts_allowed(ctx) {
            debug!(
                url = %sanitize_url_for_log(&self.base_url),
                "Non-interactive context: deferring re-auth after server-side token rejection"
            );
            self.state.lock().unwrap().last_auth_required = true;
            return Err(anyhow::Error::new(AuthorizationRequiredError {
                url: self.base_url.clone(),
            }));
        }

        // Route through start_interactive_flow_locked so the
        // sticky-decline latch is honored.
        self.start_interactive_flow_locked(ctx, &self.base_url.clone(), www_auth)
            .await
    }

    /// Go `startInteractiveFlowLocked` (oauth.go:648): runs the interactive
    /// OAuth flow while oauthFlowMu is already held. Enforces the
    /// sticky-decline guard: a prior user cancel short-circuits
    /// immediately and returns OAuthDeclinedError, and a new cancel is
    /// latched so subsequent callers queued on oauthFlowMu observe it too.
    ///
    /// Single call-site for launching an interactive flow so both
    /// authorize_once (first-contact 401) and
    /// handle_server_rejected_token (recovery after failed refresh) share
    /// the same decline-guard logic without double-locking oauthFlowMu.
    async fn start_interactive_flow_locked(
        &self,
        ctx: &Context,
        auth_server: &str,
        www_auth: &str,
    ) -> Result<()> {
        {
            let declined = self.state.lock().unwrap().last_oauth_declined;
            if declined {
                debug!(
                    url = %sanitize_url_for_log(&self.base_url),
                    "OAuth flow short-circuited: user already declined on this transport"
                );
                return Err(anyhow::Error::new(OAuthDeclinedError {
                    url: self.base_url.clone(),
                }));
            }
        }

        // Queue behind other transports' flows only after the cheap decline
        // short-circuit; flows on this transport are already serialized by
        // oauthFlowMu, so the latch cannot change while we wait here.
        let _global_guard = interactive_oauth_mu().lock().await;

        let result = self
            .driver
            .handle_oauth_flow(self, ctx, auth_server, www_auth)
            .await;
        if let Err(e) = &result {
            // Latch the decline state BEFORE releasing oauthFlowMu so any
            // caller queued on it observes the latch on its next attempt.
            if chain_has::<OAuthDeclinedError>(e) {
                self.state.lock().unwrap().last_oauth_declined = true;
            }
        }
        result
    }

    /// Go `authorizeOnce` (oauth.go:683): first-contact 401 handler.
    async fn authorize_once(&self, ctx: &Context, auth_server: &str, www_auth: &str) -> Result<()> {
        let _flow_guard = self.oauth_flow_mu.lock().await;

        if self.get_valid_token(ctx).await.is_some() {
            return Ok(());
        }

        // Sticky decline: the MCP client's Connect() runs several
        // initialize-stage RPCs concurrently. Each one that gets a 401
        // queues here on oauthFlowMu; start_interactive_flow_locked checks
        // the latch so concurrent callers that arrive after a user-cancel
        // observe the prior decline and short-circuit without re-popping
        // the dialog.
        self.start_interactive_flow_locked(ctx, auth_server, www_auth)
            .await
    }

    /// Go `getValidToken` (oauth.go:1001): returns a non-expired token for
    /// the server, silently refreshing an expired token when a refresh
    /// token is available. None if no usable token can be obtained.
    ///
    /// If the stored token's recorded RequestedScopes no longer cover the
    /// scopes currently requested by the config, the stored token is
    /// discarded so that the next request triggers a fresh OAuth flow.
    async fn get_valid_token(&self, ctx: &Context) -> Option<OAuthToken> {
        let token = match self.token_store.get_token(&self.base_url) {
            Ok(t) => t,
            Err(_) => return None,
        };

        if !self.token_covers_configured_scopes(&token) {
            debug!(
                url = %sanitize_url_for_log(&self.base_url),
                "Stored token scopes no longer cover configured scopes; discarding to force re-auth"
            );
            if let Err(e) = self.token_store.remove_token(&self.base_url) {
                debug!(
                    url = %sanitize_url_for_log(&self.base_url),
                    error = %e,
                    "Failed to remove stale token"
                );
            }
            return None;
        }

        if !token.is_expired() {
            return Some(token);
        }

        if token.refresh_token.is_empty() {
            return None;
        }

        self.refresh_stored_token(ctx, &token).await.ok()
    }

    /// Go `refreshStoredToken` (oauth.go:1039): attempts a silent
    /// refresh-token grant for prev. Honours the 30-second refreshFailedAt
    /// backoff to avoid hammering the token endpoint on repeated failures,
    /// and resets it on success. Deviation: the otel refresh span is
    /// skipped (no otel wiring in this port).
    async fn refresh_stored_token(&self, _ctx: &Context, prev: &OAuthToken) -> Result<OAuthToken> {
        // Avoid hammering the token endpoint if a recent refresh failed.
        const REFRESH_BACKOFF: Duration = Duration::from_secs(30);
        let failed_at = self.state.lock().unwrap().refresh_failed_at;
        if let Some(failed_at) = failed_at {
            let since = failed_at.elapsed();
            if since < REFRESH_BACKOFF {
                return Err(anyhow!(
                    "skipping refresh: last attempt failed {} ago",
                    go_rounded_duration(since)
                ));
            }
        }

        debug!(
            url = %sanitize_url_for_log(&self.base_url),
            "Attempting silent token refresh"
        );

        let auth_server = if !prev.auth_server.is_empty() {
            prev.auth_server.clone()
        } else {
            self.base_url.clone()
        };
        let o = OAuth::new(self.oauth_client());
        let metadata = match o.get_authorization_server_metadata(&auth_server).await {
            Ok(m) => m,
            Err(e) => {
                debug!(
                    auth_server = %sanitize_url_for_log(&auth_server),
                    error = %e,
                    "Failed to fetch auth server metadata for refresh"
                );
                return Err(e);
            }
        };

        let mut new_token = match oauthflow::refresh_access_token_with_client(
            &self.oauth_client(),
            &metadata.token_endpoint,
            &prev.refresh_token,
            &prev.client_id,
            &prev.client_secret,
            &prev.token_endpoint_auth_method,
        )
        .await
        {
            Ok(t) => t,
            Err(e) => {
                debug!(error = %e, "Token refresh failed, will require interactive auth");
                self.state.lock().unwrap().refresh_failed_at = Some(Instant::now());
                return Err(e);
            }
        };
        new_token.auth_server = auth_server;
        new_token.requested_scopes = prev.requested_scopes.clone();

        self.state.lock().unwrap().refresh_failed_at = None; // reset on success

        if let Err(e) = self.token_store.store_token(&self.base_url, &new_token) {
            warn!(error = %e, "Failed to store refreshed token");
        }

        debug!(
            url = %sanitize_url_for_log(&self.base_url),
            "Token refreshed successfully"
        );
        Ok(new_token)
    }

    /// Go `tokenCoversConfiguredScopes` (oauth.go:1122): reports whether
    /// the stored token was obtained with a scope set that still satisfies
    /// the config.
    ///
    /// Scoping rules (kept deliberately simple):
    /// - If the config declares no scopes, any token is sufficient.
    /// - If the stored token has no RequestedScopes (legacy tokens stored
    ///   before this field was introduced), it is treated as sufficient to
    ///   avoid forcing a re-auth on upgrade.
    /// - Otherwise, every configured scope must appear in the token's
    ///   RequestedScopes.
    ///
    /// Both sides are compared through normalize_scopes: selectDCRScopes
    /// stamps the normalized (trimmed, deduplicated) form of the
    /// configured scopes onto RequestedScopes on a successful DCR grant,
    /// so comparing that against raw config entries would fail whenever
    /// the config has stray whitespace or duplicates.
    fn token_covers_configured_scopes(&self, token: &OAuthToken) -> bool {
        let Some(configured) = normalize_scopes(configured_scopes(self.oauth_config.as_ref()))
        else {
            return true;
        };
        let Some(stored_scopes) = normalize_scopes(&token.requested_scopes) else {
            return true;
        };
        configured
            .iter()
            .all(|s| stored_scopes.iter().any(|stored| stored == s))
    }

    /// Go `resolveClientCredentials` (oauth.go:1381) on the transport's own
    /// handles; the logic lives on [`FlowEnv`] so the `'static` prepare
    /// closures can run it too.
    #[allow(clippy::type_complexity)]
    pub(crate) async fn resolve_client_credentials(
        &self,
        ctx: &Context,
        auth_server_metadata: &AuthorizationServerMetadata,
        redirect_uri: &str,
        challenge_scopes: Option<&[String]>,
        prm_scopes_supported: &[String],
    ) -> Result<(String, String, Option<Vec<String>>, String)> {
        self.flow_env()
            .resolve_client_credentials(
                ctx,
                auth_server_metadata,
                redirect_uri,
                challenge_scopes,
                prm_scopes_supported,
            )
            .await
    }
}

impl FlowEnv {
    /// Go `elicit` (oauth.go:545): sends an elicitation request through
    /// the injected callback. When no callback is wired up, the flow is
    /// deferred with the recognisable AuthorizationRequiredError
    /// sentinel, exactly like sessionClient.requestElicitation does when
    /// no handler is registered.
    async fn elicit(
        &self,
        ctx: Context,
        params: ElicitParams,
    ) -> ruagent_core::Result<ElicitationResult> {
        match &self.request_elicitation {
            Some(handler) => handler(ctx, params).await,
            None => Err(AuthorizationRequiredError {
                url: self.base_url.clone(),
            }
            .into()),
        }
    }

    /// Go `resolveClientCredentials` (oauth.go:1381): picks the OAuth
    /// client_id (and optional secret + scopes) used for both the authorize
    /// URL and the token exchange. Explicit credentials from the
    /// per-toolset config take precedence; otherwise we attempt RFC 7591
    /// Dynamic Client Registration against the authorization server. When
    /// registration is unsupported or fails, we fall back to asking the
    /// user for pre-registered client credentials via a form elicitation.
    ///
    /// challenge_scopes and prm_scopes_supported feed select_dcr_scopes:
    /// on a successful dynamic registration the returned scopes are
    /// deterministically chosen (configured > challenge > PRM > none) and
    /// are the exact scopes requested at DCR, so callers must reuse them
    /// for /authorize and the stored token's RequestedScopes. The
    /// explicit-credentials and prompt-fallback branches never widen scope
    /// via discovery: they always return only the configured scopes (None
    /// when none are configured).
    #[allow(clippy::type_complexity)]
    async fn resolve_client_credentials(
        &self,
        ctx: &Context,
        auth_server_metadata: &AuthorizationServerMetadata,
        redirect_uri: &str,
        challenge_scopes: Option<&[String]>,
        prm_scopes_supported: &[String],
    ) -> Result<(String, String, Option<Vec<String>>, String)> {
        if let Some(c) = &self.oauth_config {
            if !c.client_id.is_empty() {
                // Use explicit credentials from config
                debug!("Using explicit OAuth credentials from config");
                return Ok((
                    c.client_id.clone(),
                    c.client_secret.clone(),
                    non_empty_scopes(&c.scopes),
                    String::new(),
                ));
            }
        }
        if !auth_server_metadata.registration_endpoint.is_empty() {
            debug!("Attempting dynamic client registration");
            // Select before registering so the exact same scopes go into
            // the DCR request and are returned for reuse at /authorize and
            // on the stored token.
            let requested_scopes = select_dcr_scopes(
                configured_scopes(self.oauth_config.as_ref()),
                challenge_scopes.unwrap_or(&[]),
                prm_scopes_supported,
            );
            match oauthflow::register_client_with_client(
                &self.oauth_client.clone(),
                auth_server_metadata,
                redirect_uri,
                requested_scopes.as_deref().unwrap_or(&[]),
            )
            .await
            {
                Ok((client_id, client_secret, auth_method)) => {
                    Ok((client_id, client_secret, requested_scopes, auth_method))
                }
                Err(err) => {
                    debug!(
                        error = %err,
                        "Dynamic registration failed, asking the user for client credentials"
                    );
                    match self
                        .prompt_for_client_credentials(ctx, "Dynamic client registration failed.")
                        .await
                    {
                        Ok((prompted_id, prompted_secret)) => Ok((
                            prompted_id,
                            prompted_secret,
                            configured_scopes_option(self.oauth_config.as_ref()),
                            String::new(),
                        )),
                        Err(prompt_err) => Err(
                            // Go: fmt.Errorf("dynamic client registration failed (%w): %w", err, promptErr)
                            // — both errors stay in the chain (anyhow context +
                            // the core::Error below it), so IsOAuthDeclined and
                            // friends keep working through the wrap.
                            anyhow::Error::new(prompt_err)
                                .context(format!("dynamic client registration failed ({err})")),
                        ),
                    }
                }
            }
        } else {
            debug!(
                "Authorization server does not support dynamic client registration, asking the user for client credentials"
            );
            match self
                .prompt_for_client_credentials(
                    ctx,
                    "The authorization server does not support dynamic client registration.",
                )
                .await
            {
                Ok((prompted_id, prompted_secret)) => Ok((
                    prompted_id,
                    prompted_secret,
                    configured_scopes_option(self.oauth_config.as_ref()),
                    String::new(),
                )),
                Err(prompt_err) => Err(
                    // Go: %w over promptErr — keep the sentinel (and the
                    // elicitation error it may wrap) in the anyhow chain.
                    anyhow::Error::new(prompt_err).context(
                        "authorization server does not support dynamic client registration and no explicit OAuth credentials configured",
                    ),
                ),
            }
        }
    }

    /// Go `promptForClientCredentials` (oauth.go:1435): asks the user for
    /// an OAuth client_id and an optional client_secret via a form
    /// elicitation. It is the fallback for authorization servers where
    /// Dynamic Client Registration is unavailable or failed. `reason` is a
    /// short, user-facing sentence explaining why the credentials are
    /// needed.
    ///
    /// A decline or cancel surfaces as OAuthDeclinedError so callers latch
    /// it exactly like a declined authorization dialog; when no
    /// elicitation bridge is available, elicit() defers with
    /// AuthorizationRequiredError. The secret is never logged.
    async fn prompt_for_client_credentials(
        &self,
        ctx: &Context,
        reason: &str,
    ) -> ruagent_core::Result<(String, String)> {
        let result = self
            .elicit(
                ctx.clone(),
                ElicitParams {
                    message: format!(
                        "{reason} Enter the OAuth client ID (and client secret, if any) of an application registered with the authorization server for {}.",
                        self.base_url
                    ),
                    requested_schema: Some(serde_json::json!({
                        "type": "object",
                        "properties": {
                            "client_id": {
                                "type": "string",
                                "title": "Client ID",
                            },
                            "client_secret": {
                                "type": "string",
                                "title": "Client secret (optional)",
                                "format": "password",
                            },
                        },
                        "required": ["client_id"],
                    })),
                    meta: Some(serde_json::json!({
                        "docker-agent/type": "oauth_client_credentials",
                        "docker-agent/server_url": self.base_url,
                    })),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| -> ruagent_core::Error {
                // Go: fmt.Errorf("failed to request OAuth client credentials: %w", err).
                // The elicit error (possibly an AuthorizationRequiredError when
                // no bridge is wired) must stay findable in the chain.
                anyhow::Error::new(e)
                    .context("failed to request OAuth client credentials")
                    .into()
            })?;
        if result.action != ElicitationAction::Accept {
            return Err(OAuthDeclinedError {
                url: self.base_url.clone(),
            }
            .into());
        }
        let client_id = result
            .content
            .get("client_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if client_id.is_empty() {
            return Err(anyhow!("elicitation reply did not include a client_id").into());
        }
        let client_secret = result
            .content
            .get("client_secret")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        Ok((client_id, client_secret))
    }
}

impl OAuthTransport {
    /// Go `exchangeAuthorizationCode` (oauth.go:1806): posts to the auth
    /// server's token endpoint and returns the resulting token. Shared
    /// between the elicitation-reply path (after state validation against
    /// the client-supplied state) and the out-of-band callback path (where
    /// state was already validated by the pending-OAuth registry lookup,
    /// so no in-flow state check is needed).
    #[allow(clippy::too_many_arguments)] // mirrors Go's positional signature
    pub(crate) async fn exchange_authorization_code(
        &self,
        _ctx: &Context,
        code: &str,
        auth_server_metadata: &AuthorizationServerMetadata,
        pkce_verifier: &str,
        client_id: &str,
        client_secret: &str,
        redirect_uri: &str,
        resource_indicator: &str,
        auth_method: &str,
    ) -> Result<OAuthToken> {
        debug!("Exchanging authorization code received from client");
        oauthflow::exchange_code_for_token_with_client(
            &self.oauth_client(),
            &auth_server_metadata.token_endpoint,
            code,
            pkce_verifier,
            client_id,
            client_secret,
            redirect_uri,
            resource_indicator,
            auth_method,
        )
        .await
        .map_err(|e| anyhow!("failed to exchange code for token: {e}"))
    }

    /// Go `consumeUnmanagedElicitationReply` (oauth.go:1743): turns the
    /// ResumeElicitation payload into an OAuthToken. It accepts two
    /// shapes:
    ///
    /// - {access_token, token_type?, expires_in?, refresh_token?, scope?}
    ///   The client did the OAuth dance itself; we just record the token.
    ///
    /// - {code, state}
    ///   The client received the deeplink callback; docker-agent verifies
    ///   the state, exchanges the code at the token endpoint, and returns
    ///   the resulting token. Only valid on the docker-agent-driven path
    ///   (we need the stored PKCE verifier + client credentials to make
    ///   the exchange).
    ///
    /// If the client mixes shapes (e.g. supplies both access_token and
    /// code), the access_token wins to preserve the client-driven
    /// behavior.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn consume_unmanaged_elicitation_reply(
        &self,
        ctx: &Context,
        content: &BTreeMap<String, serde_json::Value>,
        auth_server_metadata: &AuthorizationServerMetadata,
        drive_flow: bool,
        expected_state: &str,
        pkce_verifier: &str,
        client_id: &str,
        client_secret: &str,
        redirect_uri: &str,
        resource_indicator: &str,
        auth_method: &str,
    ) -> Result<OAuthToken> {
        if let Some(access_token) = content.get("access_token").and_then(|v| v.as_str()) {
            if !access_token.is_empty() {
                let mut token = OAuthToken {
                    access_token: access_token.to_string(),
                    ..Default::default()
                };
                if let Some(token_type) = content.get("token_type").and_then(|v| v.as_str()) {
                    token.token_type = token_type.to_string();
                }
                // Go asserts float64 (every JSON number decodes to float64
                // in map[string]any); as_f64 matches that, and `as i64`
                // truncates like Go's int() conversion.
                if let Some(expires_in) = content.get("expires_in").and_then(|v| v.as_f64()) {
                    token.expires_in = expires_in as i64;
                    token.expires_at = Some(oauthflow::now_epoch_secs() + expires_in);
                }
                if let Some(refresh_token) = content.get("refresh_token").and_then(|v| v.as_str()) {
                    token.refresh_token = refresh_token.to_string();
                }
                return Ok(token);
            }
        }

        let code = content
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let state = content
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if code.is_empty() || state.is_empty() {
            return Err(anyhow!(
                "elicitation reply must include either access_token or {{code, state}}"
            ));
        }
        if !drive_flow {
            // We never sent an authorize_url; receiving {code, state} means
            // the client is confused about which contract is in effect.
            return Err(anyhow!(
                "received {{code, state}} in elicitation reply but no redirect URI was configured for unmanaged OAuth flow"
            ));
        }
        if !oauthflow::constant_time_state_equal(state, expected_state) {
            return Err(anyhow!("state mismatch in elicitation reply"));
        }
        self.exchange_authorization_code(
            ctx,
            code,
            auth_server_metadata,
            pkce_verifier,
            client_id,
            client_secret,
            redirect_uri,
            resource_indicator,
            auth_method,
        )
        .await
    }

    /// Go `logErrorResponse` (oauth.go:857): peeks at an error response
    /// body (up to 2048 bytes) and logs it so the user can see what the
    /// server is actually complaining about, without preventing the caller
    /// from reading the body themselves.
    ///
    /// Deviation: reqwest::Response has no public body setter, so the
    /// capped body is re-attached by rebuilding the response through
    /// `From<http::Response<Body>>` (reqwest
    /// src/async_impl/response.rs:459). Go's io.Copy(io.Discard) drain
    /// after the cap means the caller only ever sees the first 2048 bytes
    /// anyway — the rebuilt response matches that observable contract.
    async fn log_error_response(
        &self,
        url: &url::Url,
        resp: reqwest::Response,
    ) -> Result<reqwest::Response> {
        const MAX_BODY: usize = 2048;
        let status = resp.status();
        let headers = resp.headers().clone();
        let www_auth = headers
            .get(reqwest::header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let content_type = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();

        let body = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                warn!(
                    url = %sanitize_url_for_log(url.as_str()),
                    status = status.as_u16(),
                    error = %e,
                    "Authenticated MCP request failed; could not read response body"
                );
                // Ensure the body is in a usable state for the caller.
                return Ok(rebuild_response(status, headers, Vec::new()));
            }
        };

        let capped = body.slice(..body.len().min(MAX_BODY)).to_vec();

        // Remember the last server-side failure so higher layers
        // (Initialize / doStart) can enrich their error with a
        // human-readable explanation rather than the SDK's bare
        // "Bad Request".
        {
            let mut st = self.state.lock().unwrap();
            st.last_err_status = status.as_u16();
            st.last_err_body = capped.clone();
            st.last_err_retry_after = headers
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
        }

        warn!(
            url = %sanitize_url_for_log(url.as_str()),
            status = status.as_u16(),
            www_authenticate = %www_auth,
            content_type = %content_type,
            body = %String::from_utf8_lossy(&capped),
            "Authenticated MCP request was rejected by the server"
        );

        Ok(rebuild_response(status, headers, capped))
    }

    /// Go `lastServerErrorSnapshot` (oauth.go:905): the status code, a
    /// short human-readable explanation, and the raw Retry-After header
    /// value, all captured together under a single lock from the most
    /// recent non-2xx response seen by this transport. status 0 = no such
    /// response captured; msg and retryAfter "" when the body yielded no
    /// useful text / no header was present.
    pub(crate) fn last_server_error_snapshot(&self) -> (u16, String, String) {
        let (status, body, retry_after) = {
            let st = self.state.lock().unwrap();
            (
                st.last_err_status,
                st.last_err_body.clone(),
                st.last_err_retry_after.clone(),
            )
        };
        if status == 0 {
            return (0, String::new(), String::new());
        }
        (status, extract_server_message(&body), retry_after)
    }

    /// Go `authorizationRequired` (oauth.go:930): reports whether the
    /// transport short-circuited an interactive OAuth flow because the
    /// request context disallowed prompts. Callers can use this to
    /// recognise the deferred-OAuth case even though the MCP SDK destroys
    /// the underlying error chain by wrapping with %v.
    pub(crate) fn authorization_required(&self) -> bool {
        self.state.lock().unwrap().last_auth_required
    }

    /// Go `oauthDeclined` (oauth.go:941): reports whether the user
    /// explicitly declined or cancelled the most recent interactive OAuth
    /// flow handled by this transport.
    pub(crate) fn oauth_declined(&self) -> bool {
        self.state.lock().unwrap().last_oauth_declined
    }
}

/// Go's `errors.AsType[*T]` over an anyhow error: walk the cause chain and
/// downcast each link with `ruagent_tools::errors::find`, which also
/// descends into `core::Error::Other` wraps (the sentinel currency of
/// `elicit`/`prompt_for_client_credentials` — a plain downcast_ref would
/// miss `AuthorizationRequiredError`/`OAuthDeclinedError` hidden inside).
fn chain_has<E: std::error::Error + 'static>(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|l| ruagent_tools::errors::find::<E>(l).is_some())
}

/// Like [`chain_has`], returning the first matching error.
fn chain_find<E: std::error::Error + Clone + 'static>(e: &anyhow::Error) -> Option<E> {
    e.chain()
        .find_map(|l| ruagent_tools::errors::find::<E>(l).cloned())
}

/// Go's `time.Since(failedAt).Round(time.Second)` printed with
/// `time.Duration.String()`: round to the nearest second, then format
/// Go-style ("5s", "1m5s", "2h1m5s").
fn go_rounded_duration(d: Duration) -> String {
    let secs = (d.as_millis() as u64 + 500) / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{}h{}m{}s", secs / 3600, (secs % 3600) / 60, secs % 60)
    }
}

/// Go `cmp.Or` (go stdlib): the first non-zero-value argument, else the
/// fallback's result. For strings the zero value is "".
fn or_default(value: &str, fallback: impl FnOnce() -> String) -> String {
    if value.is_empty() {
        fallback()
    } else {
        value.to_string()
    }
}

/// Go `time.Duration.String()` (go/src/time/time.go:947): "72h3m0.5s"
/// with leading zero units omitted; sub-second durations switch to a
/// smaller unit (ns / µs / ms) so the leading digit is non-zero, with
/// trailing-zero-trimmed fractions. Used verbatim in the unmanaged
/// flow's timeout message; [`go_rounded_duration`] above is the separate
/// refresh-backoff renderer (Go rounds to whole seconds there).
/// Deviation: Rust durations are never negative, so Go's sign handling
/// has no counterpart.
fn go_duration_string(d: Duration) -> String {
    let u = d.as_nanos();
    if u < 1_000_000_000 {
        // Sub-second: special-case the smaller units, e.g. "1.5µs".
        if u == 0 {
            return "0s".to_string();
        }
        let (unit, prec) = if u < 1_000 {
            ("ns", 0)
        } else if u < 1_000_000 {
            ("\u{b5}s", 3)
        } else {
            ("ms", 6)
        };
        let (frac, whole) = fmt_frac(u, prec);
        format!("{whole}{frac}{unit}")
    } else {
        let (frac, secs_total) = fmt_frac(u, 9);
        let mut out = format!("{}{frac}s", secs_total % 60);
        let mut mins = secs_total / 60;
        if mins > 0 {
            out.insert_str(0, &format!("{}m", mins % 60));
            mins /= 60;
            if mins > 0 {
                out.insert_str(0, &format!("{mins}h"));
            }
        }
        out
    }
}

/// Go `fmtFrac` (go/src/time/time.go:1033): formats the fraction of
/// v/10**prec, omitting trailing zeros (and the decimal point when the
/// fraction is zero). Returns (fraction, v / 10**prec).
fn fmt_frac(v: u128, prec: u32) -> (String, u128) {
    let mut digits: Vec<char> = Vec::new();
    let mut v = v;
    let mut print = false;
    for _ in 0..prec {
        let digit = v % 10;
        print |= digit != 0;
        if print {
            digits.push(char::from(b'0' + digit as u8));
        }
        v /= 10;
    }
    if print {
        digits.push('.');
    }
    digits.reverse();
    (digits.into_iter().collect(), v)
}

/// Go `callbackRedirectURLFrom` (oauth.go:451): nil-safe accessor for
/// the optional CallbackRedirectURL field on a RemoteOAuthConfig.
pub(crate) fn callback_redirect_url_from(c: Option<&RemoteOAuthConfig>) -> String {
    c.map(|c| c.callback_redirect_url.clone())
        .unwrap_or_default()
}

/// Go `callbackPortFrom` (oauth.go:461): nil-safe accessor for the
/// optional CallbackPort; zero means "let the OS pick a free port".
/// Deviation: Go hands the raw int to net.Listen, so a negative port
/// fails the bind; out-of-range values here fall back to 0.
pub(crate) fn callback_port_from(c: Option<&RemoteOAuthConfig>) -> u16 {
    match c {
        Some(c) => u16::try_from(c.callback_port).unwrap_or(0),
        None => 0,
    }
}

/// Go's `userCancelCh` select arm (oauth.go:1655): the Done channel of
/// the caller context stashed at the Connect boundary. Go's nil channel
/// is never selected; `None` parks here forever.
async fn user_cancellation(parent: Option<&Context>) {
    match parent {
        Some(parent) => parent.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Go's `callbackCh` select arm: receives the out-of-band deeplink
/// callback. `None` (the non-driven path) has no channel in Go, so the
/// case never fires — park here.
async fn pending_callback(
    rx: &mut Option<mpsc::Receiver<PendingOAuthCallback>>,
) -> Option<PendingOAuthCallback> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Rebuild a reqwest::Response with the given status, headers and body.
/// Go's equivalent is re-attaching a `bytes.NewReader` to `resp.Body`.
fn rebuild_response(
    status: reqwest::StatusCode,
    headers: reqwest::header::HeaderMap,
    body: Vec<u8>,
) -> reqwest::Response {
    let mut http_resp = http::Response::builder()
        .status(status)
        .body(reqwest::Body::from(body))
        .expect("status and body are always valid");
    *http_resp.headers_mut() = headers;
    reqwest::Response::from(http_resp)
}

/// Go's nil-safe `configuredScopes` mapped to the None = nil convention
/// used by the rest of the port (the raw-config branches of
/// resolveClientCredentials return nil when no scopes are configured).
fn configured_scopes_option(c: Option<&RemoteOAuthConfig>) -> Option<Vec<String>> {
    non_empty_scopes(configured_scopes(c))
}

/// Empty-slice → None mapping for raw config scope lists.
fn non_empty_scopes(scopes: &[String]) -> Option<Vec<String>> {
    if scopes.is_empty() {
        None
    } else {
        Some(scopes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Go oauth_test.go: pure helpers ----

    /// Rust-only edge case: `consume_quoted_string`'s backslash handling
    /// has no direct Go test (it is exercised only indirectly). Pins the
    /// escape semantics: `\"` yields a literal quote, `\\` a literal
    /// backslash, an unterminated string consumes the rest, and a trailing
    /// backslash is kept literally (Go's default branch).
    #[test]
    fn consume_quoted_string_handles_backslash_escapes() {
        let (value, rest) = consume_quoted_string(r#""a\"b\\c""#);
        assert_eq!(value, r#"a"b\c"#);
        assert_eq!(rest, "");

        let (value, rest) = consume_quoted_string("\"unterminated");
        assert_eq!(value, "unterminated");
        assert_eq!(rest, "");

        let (value, rest) = consume_quoted_string("\"trailing\\");
        assert_eq!(value, "trailing\\");
        assert_eq!(rest, "");

        // The remainder after the closing quote is passed through.
        let (value, rest) = consume_quoted_string("\"closed\", other=1");
        assert_eq!(value, "closed");
        assert_eq!(rest, ", other=1");
    }

    /// Go `TestExtractServerMessage` (oauth_test.go:967).
    #[test]
    fn extract_server_message() {
        let cases: &[(&str, Vec<u8>, String)] = &[
            (
                "jsonrpc_error_message",
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"App is not enabled."}}"#.to_vec(),
                "App is not enabled.".to_string(),
            ),
            ("top_level_message", br#"{"message":"rate limited"}"#.to_vec(), "rate limited".to_string()),
            ("slack_style_error_string", br#"{"ok":false,"error":"invalid_auth"}"#.to_vec(), "invalid_auth".to_string()),
            ("plain_text", b"Service   Unavailable\n\n".to_vec(), "Service Unavailable".to_string()),
            ("empty_body", b"   ".to_vec(), String::new()),
            (
                "very_long_plaintext_is_capped",
                "A".repeat(1000).into_bytes(),
                format!("{}…", "A".repeat(400)),
            ),
        ];
        for (name, body, want) in cases {
            assert_eq!(&super::extract_server_message(body), want, "case {name}");
        }
    }

    /// Go `TestMetadataDiscoveryURLs` (oauth_test.go:1326).
    #[test]
    fn metadata_discovery_urls() {
        // Origin only.
        assert_eq!(
            super::metadata_discovery_urls("https://auth.example.com").unwrap(),
            vec![
                "https://auth.example.com/.well-known/oauth-authorization-server",
                "https://auth.example.com/.well-known/openid-configuration",
            ]
        );

        // Issuer with path (Stripe-style): access.stripe.com/mcp serves
        // metadata at /.well-known/oauth-authorization-server/mcp (RFC 8414
        // §3.1) — the "append" form 404s. Both must be tried.
        assert_eq!(
            super::metadata_discovery_urls("https://access.stripe.com/mcp").unwrap(),
            vec![
                "https://access.stripe.com/.well-known/oauth-authorization-server/mcp",
                "https://access.stripe.com/mcp/.well-known/oauth-authorization-server",
                "https://access.stripe.com/.well-known/openid-configuration/mcp",
                "https://access.stripe.com/mcp/.well-known/openid-configuration",
            ]
        );

        // Trailing slash on path is normalized.
        assert_eq!(
            super::metadata_discovery_urls("https://auth.example.com/tenant/").unwrap(),
            vec![
                "https://auth.example.com/.well-known/oauth-authorization-server/tenant",
                "https://auth.example.com/tenant/.well-known/oauth-authorization-server",
                "https://auth.example.com/.well-known/openid-configuration/tenant",
                "https://auth.example.com/tenant/.well-known/openid-configuration",
            ]
        );

        // Explicit well-known URL passes through.
        let explicit = "https://auth.example.com/.well-known/oauth-authorization-server";
        assert_eq!(
            super::metadata_discovery_urls(explicit).unwrap(),
            vec![explicit]
        );

        // Query string is rejected: RFC 8414 §2 forbids query components on
        // issuer URLs. Multi-tenant Keycloak installations sometimes
        // advertise query-bearing URLs anyway; surface the misconfiguration
        // instead of silently building wrong discovery URLs.
        let err =
            super::metadata_discovery_urls("https://auth.example.com/realms/r?x=1").unwrap_err();
        assert!(err.to_string().contains("query"), "{err}");

        // Fragment is rejected.
        assert!(super::metadata_discovery_urls("https://auth.example.com/realms/r#x").is_err());
    }

    /// Go `TestSelectDCRScopes` (oauth_test.go:3315).
    #[test]
    fn select_dcr_scopes() {
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        struct Case {
            name: &'static str,
            configured: Vec<String>,
            challenge: Vec<String>,
            prm: Vec<String>,
            want: Option<Vec<String>>,
        }
        let cases = [
            Case {
                name: "configured wins over challenge and PRM",
                configured: s(&["read", "write"]),
                challenge: s(&["admin"]),
                prm: s(&["everything"]),
                want: Some(s(&["read", "write"])),
            },
            Case {
                name: "challenge scope used when nothing is configured",
                configured: vec![],
                challenge: s(&["repo"]),
                prm: s(&["everything"]),
                want: Some(s(&["repo"])),
            },
            Case {
                name: "PRM scopes_supported used when configured and challenge are both empty",
                configured: vec![],
                challenge: vec![],
                prm: s(&["read", "write"]),
                want: Some(s(&["read", "write"])),
            },
            Case {
                name: "omitted entirely (None) when none of the three are available",
                configured: vec![],
                challenge: vec![],
                prm: vec![],
                want: None,
            },
            Case {
                name: "a challenge scope of only whitespace falls through to PRM",
                configured: vec![],
                challenge: s(&["  "]),
                prm: s(&["read"]),
                want: Some(s(&["read"])),
            },
            Case {
                name: "duplicates and surrounding whitespace are normalized, order preserved",
                configured: s(&[" read ", "write", "read"]),
                challenge: vec![],
                prm: vec![],
                want: Some(s(&["read", "write"])),
            },
        ];
        for case in cases {
            assert_eq!(
                &super::select_dcr_scopes(&case.configured, &case.challenge, &case.prm),
                &case.want,
                "case {}",
                case.name
            );
        }
    }

    /// Go `TestChallengeScopesFromWWWAuth` (oauth_test.go:3367).
    #[test]
    fn challenge_scopes_from_www_auth() {
        let cases: &[(&str, &str, Option<Vec<&str>>)] = &[
            (
                "quoted multi-value scope",
                r#"Bearer resource="https://x", scope="read write""#,
                Some(vec!["read", "write"]),
            ),
            (
                "unquoted single scope",
                "Bearer scope=read",
                Some(vec!["read"]),
            ),
            ("no scope parameter", r#"Bearer resource="https://x""#, None),
            ("empty header", "", None),
            (
                // The literal text "scope=read" is entirely inside the
                // quoted value of error_description, not a top-level
                // auth-param: a naive regex scan of the raw header would
                // still match it and inject a bogus scope into DCR
                // selection.
                "scope= text inside another parameter's quoted value is ignored",
                r#"Bearer error="insufficient_scope", error_description="Missing scope=read write; please retry""#,
                None,
            ),
            (
                "a genuine top-level scope param survives alongside a decoy quoted one",
                r#"Bearer error_description="try scope=bogus", scope="read write""#,
                Some(vec!["read", "write"]),
            ),
            (
                "parameter name is case-insensitive",
                r#"Bearer SCOPE="read write""#,
                Some(vec!["read", "write"]),
            ),
            (
                "parameter ordering does not matter",
                r#"Bearer scope="read write", resource="https://x", resource_metadata="https://y""#,
                Some(vec!["read", "write"]),
            ),
            (
                // The scanner must not stop at Basic's bare-token-less realm
                // challenge boundary and miss the Bearer challenge that
                // follows.
                "multi-challenge: scope on a later Bearer challenge survives",
                r#"Basic realm="corp", Bearer scope="read write""#,
                Some(vec!["read", "write"]),
            ),
        ];
        for (name, www_auth, want) in cases {
            let want: Option<Vec<String>> = want
                .clone()
                .map(|v| v.into_iter().map(String::from).collect());
            assert_eq!(
                &super::challenge_scopes_from_www_auth(www_auth),
                &want,
                "case {name}"
            );
        }
    }

    /// Go `TestResourceMetadataFromWWWAuth_PrefersResourceMetadataParam`
    /// (oauth_test.go:1136).
    #[test]
    fn resource_metadata_from_www_auth_prefers_resource_metadata_param() {
        const HEADER: &str = r#"Bearer realm="agentic-platform-mcp", resource="https://mcp.example.test/api/mcp/remote", resource_metadata="https://mcp.example.test/.well-known/oauth-protected-resource""#;
        assert_eq!(
            resource_metadata_from_www_auth(HEADER),
            "https://mcp.example.test/.well-known/oauth-protected-resource"
        );
    }

    /// Go `TestResourceMetadataFromWWWAuth_FallsBackToLegacyResourceParam`
    /// (oauth_test.go:1147).
    #[test]
    fn resource_metadata_from_www_auth_falls_back_to_legacy_resource_param() {
        const HEADER: &str =
            r#"Bearer resource="https://mcp.example.test/.well-known/oauth-protected-resource""#;
        assert_eq!(
            resource_metadata_from_www_auth(HEADER),
            "https://mcp.example.test/.well-known/oauth-protected-resource"
        );
    }

    /// Go `TestResourceMetadataFromWWWAuth_IgnoresQuotedValueFalsePositive`
    /// (oauth_test.go:3429): proves resourceMetadataFromWWWAuth is
    /// quote-aware the same way challengeScopesFromWWWAuth is:
    /// "resource_metadata=" (or "resource=") text that appears inside
    /// another parameter's quoted value must never be read as a top-level
    /// auth-param, and a genuine top-level param must still be found
    /// alongside such a decoy.
    #[test]
    fn resource_metadata_from_www_auth_ignores_quoted_value_false_positive() {
        // Escaped (not raw) string: the header contains literal `\"`
        // sequences that the quoted-string scanner must unescape.
        let cases: &[(&str, &str, &str)] = &[
            (
                "resource_metadata= text inside a quoted value is ignored",
                "Bearer error=\"invalid_request\", error_description=\"see resource_metadata=\\\"https://evil.test\\\"\"",
                "",
            ),
            (
                "resource= text inside a quoted value is ignored",
                r#"Bearer error_description="try resource=https://evil.test instead""#,
                "",
            ),
            (
                "a genuine top-level resource_metadata param survives alongside a decoy quoted one",
                r#"Bearer error_description="see resource_metadata=https://evil.test", resource_metadata="https://real.test/prm""#,
                "https://real.test/prm",
            ),
            (
                // Live Atlassian-shaped example: a Basic challenge precedes
                // the Bearer one carrying resource_metadata.
                "multi-challenge: resource_metadata on a later Bearer challenge survives",
                r#"Basic realm="corp", Bearer resource_metadata="https://real.test/prm""#,
                "https://real.test/prm",
            ),
        ];
        for (name, www_auth, want) in cases {
            assert_eq!(
                resource_metadata_from_www_auth(www_auth),
                *want,
                "case {name}"
            );
        }
    }

    /// Go `TestParseAuthParams_MultiChallenge` (oauth_test.go:3472): proves
    /// the quote-aware auth-param scanner continues scanning after a bare
    /// auth-scheme token instead of stopping there, so a valid RFC 7235
    /// multi-challenge WWW-Authenticate header does not lose the params
    /// carried by a later challenge.
    #[test]
    fn parse_auth_params_multi_challenge() {
        // Basic then Bearer: resource_metadata on the later challenge survives.
        let www_auth = r#"Basic realm="corp", Bearer resource_metadata="https://real.test/prm""#;
        assert_eq!(
            parse_auth_params(www_auth),
            smap(&[
                ("realm", "corp"),
                ("resource_metadata", "https://real.test/prm")
            ])
        );
        assert_eq!(
            resource_metadata_from_www_auth(www_auth),
            "https://real.test/prm"
        );

        // Basic then Bearer: scope and error on the later challenge both survive.
        let www_auth = r#"Basic realm="corp", Bearer error="invalid_token", scope="read write""#;
        assert_eq!(
            super::challenge_scopes_from_www_auth(www_auth),
            Some(vec!["read".to_string(), "write".to_string()])
        );
        assert_eq!(error_code_from_www_auth(www_auth), "invalid_token");

        // Quoted commas and name= text spanning the challenge boundary do
        // not confuse the scan: realm's quoted value contains a comma, and
        // error_description's quoted value contains decoy "scope=" and
        // "resource_metadata=" text; only the genuine top-level params
        // after the Bearer scheme token must be extracted.
        let www_auth = r#"Basic realm="corp, still corp", Bearer error_description="try scope=bogus, resource_metadata=https://evil.test", scope="read write", resource_metadata="https://real.test/prm""#;
        assert_eq!(
            super::challenge_scopes_from_www_auth(www_auth),
            Some(vec!["read".to_string(), "write".to_string()])
        );
        assert_eq!(
            resource_metadata_from_www_auth(www_auth),
            "https://real.test/prm"
        );

        // Single-challenge behavior is unchanged.
        let www_auth = r#"Bearer resource_metadata="https://real.test/prm", scope="read write", error="invalid_token""#;
        assert_eq!(
            parse_auth_params(www_auth),
            smap(&[
                ("resource_metadata", "https://real.test/prm"),
                ("scope", "read write"),
                ("error", "invalid_token"),
            ])
        );

        // token68 credential with no '=' padding: later Bearer scope still
        // found. The token68 credential has no auth-params of its own, so
        // skipping it as a bare token and continuing is safe: it never
        // appears as a map key (the leading auth-scheme, "Negotiate", is
        // stripped once up front, same as for a single-challenge header).
        let www_auth = r#"Negotiate YWxhZGRpbjpvcGVuc2VzYW1l, Bearer scope="read""#;
        assert_eq!(parse_auth_params(www_auth), smap(&[("scope", "read")]));

        // token68 credential with '=' padding: accepted limitation, pinned.
        // RFC 7235 token68 syntax allows trailing "=" padding, which this
        // scanner cannot distinguish from a bare name followed by "=value"
        // once it has skipped past the credential's start. The padded
        // token68 is therefore misread as its own (bogus, harmless) param
        // instead of being recognized as one opaque credential. This is a
        // documented, deterministic limitation — not a crash or data loss —
        // and it does not prevent the later Bearer challenge's genuine
        // scope from being found.
        let www_auth = r#"Negotiate YWxhZGRpbjpvcGVuc2VzYW1l=, Bearer scope="read""#;
        let got = parse_auth_params(www_auth);
        assert_eq!(got.get("scope").map(String::as_str), Some("read"));
        assert!(got
            .get("ywxhzgrpbjpvcgvuc2vzyw1l")
            .map(String::as_str)
            .unwrap_or("")
            .is_empty());
        assert_eq!(got.len(), 2);
    }

    // ---- Go oauth_test.go / protected_resource_metadata_test.go: HTTP ----
    //
    // Test servers omit Go's explicit Content-Type: application/json
    // header; reqwest's `.json()` parses the body regardless, and no port
    // assertion depends on the header.

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::http::{header, StatusCode};
    use axum::routing::get;

    /// `BTreeMap<String, String>` from `&str` pairs — the type
    /// parse_auth_params returns. rustc infers `&str` keys from a tuple
    /// array, and BTreeMap (unlike HashMap) has no cross-type PartialEq,
    /// so the literals must be built as String/String.
    fn smap(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    /// Binds an ephemeral loopback port and serves `app` for the test's
    /// lifetime, returning the bare origin (Go's `srv.URL`). Unlike
    /// remote.rs's spawn_router this appends no path suffix.
    async fn spawn_router(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    /// Like `spawn_router`, but builds the router through a factory that
    /// receives the bound origin, so handlers can embed it in JSON bodies
    /// the way Go handlers close over `srv.URL`.
    async fn spawn_router_with_origin(router: impl FnOnce(String) -> axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let app = router(origin.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        origin
    }

    /// Go `TestGetAuthorizationServerMetadata_RFC8414PathAware`
    /// (oauth_test.go:1393): the legacy "append" URL must NOT be hit
    /// successfully — it 404s; the RFC 8414 §3.1 spec-compliant variant
    /// (well-known between origin and path) wins.
    #[tokio::test]
    async fn get_authorization_server_metadata_rfc8414_path_aware() {
        let origin = spawn_router_with_origin(|origin| {
            axum::Router::new()
                .route(
                    "/mcp/.well-known/oauth-authorization-server",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-authorization-server/mcp",
                    get(move || {
                        let origin = origin.clone();
                        async move {
                            (
                                [(header::CONTENT_TYPE, "application/json")],
                                format!(
                                    r#"{{"issuer":"{origin}/mcp","authorization_endpoint":"{origin}/oauth/authorize","token_endpoint":"{origin}/oauth/token","registration_endpoint":"{origin}/oauth/register"}}"#
                                ),
                            )
                        }
                    }),
                )
        })
        .await;

        let md = OAuth::new(reqwest::Client::new())
            .get_authorization_server_metadata(&format!("{origin}/mcp"))
            .await
            .unwrap();
        assert_eq!(
            md.authorization_endpoint,
            format!("{origin}/oauth/authorize")
        );
        assert_eq!(md.token_endpoint, format!("{origin}/oauth/token"));
        assert_eq!(
            md.registration_endpoint,
            format!("{origin}/oauth/register"),
            "the registration endpoint must come from the RFC 8414 path-aware metadata, \
             not from create_default_metadata's empty fallback"
        );
    }

    /// Go `TestGetAuthorizationServerMetadata_AppendFormStillWorks`
    /// (oauth_test.go:1428): many widely-deployed auth servers serve
    /// metadata at the "append" URL only, so that variant must still be
    /// tried and accepted.
    #[tokio::test]
    async fn get_authorization_server_metadata_append_form_still_works() {
        let origin = spawn_router_with_origin(|origin| {
            axum::Router::new().route(
                "/tenant/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin.clone();
                    async move {
                        (
                            [(header::CONTENT_TYPE, "application/json")],
                            format!(
                                r#"{{"issuer":"{origin}/tenant","authorization_endpoint":"{origin}/tenant/authorize","token_endpoint":"{origin}/tenant/token"}}"#
                            ),
                        )
                    }
                }),
            )
        })
        .await;

        let md = OAuth::new(reqwest::Client::new())
            .get_authorization_server_metadata(&format!("{origin}/tenant"))
            .await
            .unwrap();
        assert_eq!(
            md.authorization_endpoint,
            format!("{origin}/tenant/authorize")
        );
        assert_eq!(md.token_endpoint, format!("{origin}/tenant/token"));
    }

    /// Go `TestGetAuthorizationServerMetadata_NonFatalCandidateStatus`
    /// (oauth_test.go:1457): a non-200/non-404 response on one candidate
    /// (e.g. 403 on the path-aware variant a gateway doesn't implement)
    /// does NOT abort the probe — the next candidate is still tried, and
    /// a 200 there wins.
    #[tokio::test]
    async fn get_authorization_server_metadata_non_fatal_candidate_status() {
        let origin = spawn_router_with_origin(|origin| {
            axum::Router::new()
                // First candidate: path-aware variant returns 403 (some gateways do this).
                .route(
                    "/.well-known/oauth-authorization-server/tenant",
                    get(|| async { StatusCode::FORBIDDEN }),
                )
                // Second candidate: legacy append form returns valid metadata.
                .route(
                    "/tenant/.well-known/oauth-authorization-server",
                    get(move || {
                        let origin = origin.clone();
                        async move {
                            (
                                [(header::CONTENT_TYPE, "application/json")],
                                format!(
                                    r#"{{"issuer":"{origin}/tenant","authorization_endpoint":"{origin}/tenant/authorize","token_endpoint":"{origin}/tenant/token"}}"#
                                ),
                            )
                        }
                    }),
                )
        })
        .await;

        let md = OAuth::new(reqwest::Client::new())
            .get_authorization_server_metadata(&format!("{origin}/tenant"))
            .await
            .expect("a 403 on a speculative candidate must not abort the probe");
        assert_eq!(
            md.authorization_endpoint,
            format!("{origin}/tenant/authorize")
        );
    }

    /// Go `TestGetAuthorizationServerMetadata_AllUnreachableSurfacesError`
    /// (oauth_test.go:1489): when every candidate fails with a non-404
    /// status, the probe surfaces an error instead of silently returning
    /// fabricated default metadata that will fail later in the OAuth
    /// handshake.
    #[tokio::test]
    async fn get_authorization_server_metadata_all_unreachable_surfaces_error() {
        let origin = spawn_router(
            axum::Router::new().fallback(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .await;

        let err = OAuth::new(reqwest::Client::new())
            .get_authorization_server_metadata(&format!("{origin}/tenant"))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("500"), "{err}");
    }

    /// Go `TestGetAuthorizationServerMetadata_All404FallsBackToDefaults`
    /// (oauth_test.go:1507): a 404 from every candidate means "this server
    /// doesn't expose discovery metadata", which is OK — fall back to
    /// fabricated defaults rather than erroring out.
    #[tokio::test]
    async fn get_authorization_server_metadata_all_404_falls_back_to_defaults() {
        let origin =
            spawn_router(axum::Router::new().fallback(|| async { StatusCode::NOT_FOUND })).await;

        let issuer = format!("{origin}/tenant");
        let md = OAuth::new(reqwest::Client::new())
            .get_authorization_server_metadata(&issuer)
            .await
            .unwrap();
        assert_eq!(
            md.authorization_endpoint,
            format!("{issuer}/authorize"),
            "defaults must be derived from the issuer URL"
        );
    }

    /// Go `TestFetchProtectedResourceMetadata`
    /// (protected_resource_metadata_test.go:20): characterizes
    /// fetchProtectedResourceMetadata against the RFC 9728
    /// discovery outcome/action table — exact challenged metadata is
    /// authoritative, a 404 defaults AuthorizationServers to the supplied
    /// origin without touching decoded Resource/ScopesSupported, and any
    /// decode failure or non-404/non-200 response is a hard error with
    /// exactly one request made.
    #[tokio::test]
    async fn fetch_protected_resource_metadata() {
        struct Case {
            name: &'static str,
            status: u16,
            body: &'static str,
            want_err: Option<&'static str>,
            want: Option<ProtectedResourceMetadata>,
        }
        let cases = [
            Case {
                name: "exact challenged metadata with 200 is decoded and returned unmodified",
                status: 200,
                body: r#"{"resource":"https://res.example.test","authorization_servers":["https://as.example.test"],"scopes_supported":["read","write"]}"#,
                want_err: None,
                want: Some(ProtectedResourceMetadata {
                    resource: "https://res.example.test".to_string(),
                    authorization_servers: vec!["https://as.example.test".to_string()],
                    scopes_supported: vec!["read".to_string(), "write".to_string()],
                    ..Default::default()
                }),
            },
            Case {
                name: "404 is not an error and defaults AuthorizationServers to the supplied origin",
                status: 404,
                body: "",
                want_err: None,
                want: Some(ProtectedResourceMetadata {
                    authorization_servers: vec!["https://auth.example.test".to_string()],
                    ..Default::default()
                }),
            },
            Case {
                name: "non-404/non-200 is a hard error",
                status: 500,
                body: "boom",
                want_err: Some("failed to fetch protected resource metadata"),
                want: None,
            },
            Case {
                name: "a non-200 2xx status (e.g. 204) is a hard error, not treated as success",
                status: 204,
                body: "",
                want_err: Some("failed to fetch protected resource metadata"),
                want: None,
            },
            Case {
                // Go asserts the encoding/json wording "invalid character";
                // serde_json's decode error carries the positional marker
                // "line 1 column N" instead (module-doc deviation).
                name: "200 with an undecodable body is a hard error",
                status: 200,
                body: "{not valid json",
                want_err: Some("line 1"),
                want: None,
            },
            Case {
                name: "200 with empty authorization_servers defaults to the supplied origin while preserving resource and scopes",
                status: 200,
                body: r#"{"resource":"https://res.example.test","scopes_supported":["read"]}"#,
                want_err: None,
                want: Some(ProtectedResourceMetadata {
                    resource: "https://res.example.test".to_string(),
                    authorization_servers: vec!["https://auth.example.test".to_string()],
                    scopes_supported: vec!["read".to_string()],
                    ..Default::default()
                }),
            },
        ];

        for case in cases {
            let counter = Arc::new(AtomicUsize::new(0));
            let count = counter.clone();
            let (status, body) = (case.status, case.body.to_string());
            let origin = spawn_router_with_origin(move |_origin| {
                let count = count.clone();
                axum::Router::new().route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        count.fetch_add(1, Ordering::SeqCst);
                        let body = body.clone();
                        async move { (StatusCode::from_u16(status).unwrap(), Body::from(body)) }
                    }),
                )
            })
            .await;

            let resource_url = format!("{origin}/.well-known/oauth-protected-resource");
            let result = super::fetch_protected_resource_metadata(
                &reqwest::Client::new(),
                &resource_url,
                "https://auth.example.test",
                &ProtectedResourceMetadataOptions::default(),
            )
            .await;

            if let Some(want_err) = case.want_err {
                // Go's err.Error() sees the whole wrap chain (including the
                // raw encoding/json message for decode failures); anyhow's
                // Display does not, so its Debug format — which prints the
                // full cause chain — is the closest equivalent.
                let err = format!("{:?}", result.unwrap_err());
                assert!(err.contains(want_err), "case {}: {err}", case.name);
                assert_eq!(
                    counter.load(Ordering::SeqCst),
                    1,
                    "case {}: a hard error must not retry or try another candidate",
                    case.name
                );
            } else {
                let got = result.unwrap();
                assert_eq!(got, case.want.unwrap(), "case {}", case.name);
                assert_eq!(
                    counter.load(Ordering::SeqCst),
                    1,
                    "case {}: fallback is disabled by default: exactly one request for the exact candidate",
                    case.name
                );
            }
        }
    }

    /// Go `TestFetchProtectedResourceMetadata_RuntimeFallbackDisabled`
    /// (protected_resource_metadata_test.go:116): the zero-value options
    /// (every runtime call site's default) never tries a fallback
    /// candidate: even when the primary candidate 404s, the result matches
    /// the current runtime outcome with no second request.
    #[tokio::test]
    async fn fetch_protected_resource_metadata_runtime_fallback_disabled() {
        let primary_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let (primary, fallback) = (primary_calls.clone(), fallback_calls.clone());

        let origin = spawn_router_with_origin(move |_origin| {
            let (primary, fallback) = (primary.clone(), fallback.clone());
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        primary.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::NOT_FOUND }
                    }),
                )
                .route(
                    "/mcp/.well-known/oauth-protected-resource",
                    get(move || {
                        fallback.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::NOT_FOUND }
                    }),
                )
        })
        .await;

        // opts is the zero value: fallback_candidate_urls is empty, which
        // is what every runtime caller (managed and driven-unmanaged
        // flows) passes.
        let result = super::fetch_protected_resource_metadata(
            &reqwest::Client::new(),
            &format!("{origin}/.well-known/oauth-protected-resource"),
            &origin,
            &ProtectedResourceMetadataOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(result.authorization_servers, vec![origin]);
        assert_eq!(
            primary_calls.load(Ordering::SeqCst),
            1,
            "only the primary candidate is tried when fallback is disabled"
        );
        assert_eq!(
            fallback_calls.load(Ordering::SeqCst),
            0,
            "no path-aware fallback candidate must be tried when disabled (the default)"
        );
    }

    /// Go `TestFetchProtectedResourceMetadata_FallbackCandidatesTriedInOrderAfter404`
    /// (protected_resource_metadata_test.go:152): when
    /// fallback_candidate_urls is non-empty, they are tried in order only
    /// after the primary candidate 404s, and the walk stops at the first
    /// candidate that isn't a 404. Every candidate request uses GET.
    /// Runtime callers never set this; it exists for the standalone CLI
    /// discovery flow to build on.
    #[tokio::test]
    async fn fetch_protected_resource_metadata_fallback_candidates_tried_in_order_after_404() {
        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let methods = Arc::new(Mutex::new(Vec::<String>::new()));
        let (order0, methods0) = (order.clone(), methods.clone());

        let origin = spawn_router_with_origin(move |origin| {
            // Go's fallback2 handler embeds r.Host in the resource field;
            // the bound origin's host:port is the same value.
            let body = format!(
                r#"{{"resource":"{origin}","authorization_servers":["https://as.example.test"]}}"#
            );
            let (order1, methods1) = (order0.clone(), methods0.clone());
            let (order2, methods2) = (order0.clone(), methods0.clone());
            axum::Router::new()
                .route(
                    "/primary",
                    get(move |method: axum::http::Method| {
                        let (order, methods) = (order1.clone(), methods1.clone());
                        async move {
                            order.lock().unwrap().push("primary".to_string());
                            methods.lock().unwrap().push(method.as_str().to_string());
                            (StatusCode::NOT_FOUND, Body::empty())
                        }
                    }),
                )
                .route(
                    "/fallback1",
                    get(move |method: axum::http::Method| {
                        let (order, methods) = (order2.clone(), methods2.clone());
                        async move {
                            order.lock().unwrap().push("fallback1".to_string());
                            methods.lock().unwrap().push(method.as_str().to_string());
                            (StatusCode::NOT_FOUND, Body::empty())
                        }
                    }),
                )
                .route(
                    "/fallback2",
                    get(move |method: axum::http::Method| {
                        let (order, methods) = (order0.clone(), methods0.clone());
                        let body = body.clone();
                        async move {
                            order.lock().unwrap().push("fallback2".to_string());
                            methods.lock().unwrap().push(method.as_str().to_string());
                            ([(header::CONTENT_TYPE, "application/json")], body)
                        }
                    }),
                )
        })
        .await;

        let result = super::fetch_protected_resource_metadata(
            &reqwest::Client::new(),
            &format!("{origin}/primary"),
            "https://auth.example.test",
            &ProtectedResourceMetadataOptions {
                fallback_candidate_urls: vec![
                    format!("{origin}/fallback1"),
                    format!("{origin}/fallback2"),
                ],
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            *order.lock().unwrap(),
            vec!["primary", "fallback1", "fallback2"],
            "candidates must be tried strictly in order, exactly once each, stopping at the first non-404"
        );
        assert_eq!(
            *methods.lock().unwrap(),
            vec!["GET", "GET", "GET"],
            "every candidate request, including fallbacks, must use GET"
        );
        assert_eq!(
            result.authorization_servers,
            vec!["https://as.example.test"]
        );
    }

    /// Go `TestFetchProtectedResourceMetadata_FallbackHardStopsAndExhaustion`
    /// (protected_resource_metadata_test.go:201): a decode failure or a
    /// non-404/non-200 status (including a non-200 2xx like 204) on any
    /// candidate reached after a prior 404 is a hard error that tries no
    /// further candidate, and exhausting every candidate with 404s falls
    /// back to the supplied origin. Every request, including ones that
    /// never fire, is accounted for.
    #[tokio::test]
    async fn fetch_protected_resource_metadata_fallback_hard_stops_and_exhaustion() {
        struct Case {
            name: &'static str,
            /// One entry per candidate that must be reached.
            statuses: Vec<u16>,
            bodies: Vec<&'static str>,
            want_err: Option<&'static str>,
            want_servers: Option<Vec<String>>,
        }
        const AUTH_SERVER: &str = "https://auth.example.test";
        let cases = [
            Case {
                // Go asserts the encoding/json wording "invalid character";
                // serde_json gives "…at line 1 column N" instead
                // (module-doc deviation).
                name: "404 then invalid JSON on the fallback hard-stops with no later candidate tried",
                statuses: vec![404, 200],
                bodies: vec!["", "{not valid json"],
                want_err: Some("line 1"),
                want_servers: None,
            },
            Case {
                name: "404 then non-404/non-200 on the fallback hard-stops with no later candidate tried",
                statuses: vec![404, 500],
                bodies: vec!["", "boom"],
                want_err: Some("failed to fetch protected resource metadata"),
                want_servers: None,
            },
            Case {
                name: "404 then a non-200 2xx (204) on the fallback hard-stops with no later candidate tried",
                statuses: vec![404, 204],
                bodies: vec!["", ""],
                want_err: Some("failed to fetch protected resource metadata"),
                want_servers: None,
            },
            Case {
                name: "exhausting every candidate with 404 defaults AuthorizationServers to the supplied origin",
                statuses: vec![404, 404, 404],
                bodies: vec!["", "", ""],
                want_err: None,
                want_servers: Some(vec![AUTH_SERVER.to_string()]),
            },
        ];

        const NUM_CANDIDATE_SLOTS: usize = 3;
        for case in cases {
            #[derive(Default)]
            struct Slot {
                calls: AtomicUsize,
                methods: Mutex<Vec<String>>,
            }
            let slots: Vec<Arc<Slot>> = (0..NUM_CANDIDATE_SLOTS)
                .map(|_| Arc::new(Slot::default()))
                .collect();
            let (statuses, bodies) = (case.statuses.clone(), case.bodies.clone());

            let slots_for_router = slots.clone();
            let origin = spawn_router_with_origin(move |_origin| {
                let mut router = axum::Router::new();
                for (i, slot) in slots_for_router.iter().enumerate() {
                    let slot = slot.clone();
                    let (statuses, bodies) = (statuses.clone(), bodies.clone());
                    router = router.route(
                        &format!("/c{i}"),
                        get(move |method: axum::http::Method| {
                            let slot = slot.clone();
                            let (statuses, bodies) = (statuses.clone(), bodies.clone());
                            async move {
                                slot.calls.fetch_add(1, Ordering::SeqCst);
                                slot.methods
                                    .lock()
                                    .unwrap()
                                    .push(method.as_str().to_string());
                                if i >= statuses.len() {
                                    return (StatusCode::NOT_FOUND, Body::empty());
                                }
                                let status = StatusCode::from_u16(statuses[i]).unwrap();
                                (status, Body::from(bodies[i].to_string()))
                            }
                        }),
                    );
                }
                router
            })
            .await;

            let fallbacks: Vec<String> = (1..NUM_CANDIDATE_SLOTS)
                .map(|i| format!("{origin}/c{i}"))
                .collect();
            let result = super::fetch_protected_resource_metadata(
                &reqwest::Client::new(),
                &format!("{origin}/c0"),
                AUTH_SERVER,
                &ProtectedResourceMetadataOptions {
                    fallback_candidate_urls: fallbacks,
                    ..Default::default()
                },
            )
            .await;

            let want_reached = case.statuses.len();
            for (i, slot) in slots.iter().enumerate() {
                let want_calls = usize::from(i < want_reached);
                assert_eq!(
                    slot.calls.load(Ordering::SeqCst),
                    want_calls,
                    "case {}: candidate /c{i} call count",
                    case.name
                );
                if want_calls == 1 {
                    assert_eq!(
                        *slot.methods.lock().unwrap(),
                        vec!["GET".to_string()],
                        "case {}: candidate /c{i} must be requested with GET",
                        case.name
                    );
                }
            }

            if let Some(want_err) = case.want_err {
                // Debug format prints the full cause chain, matching Go's
                // err.Error() for the raw decode-error case (see the
                // fetch_protected_resource_metadata test above).
                let err = format!("{:?}", result.unwrap_err());
                assert!(err.contains(want_err), "case {}: {err}", case.name);
            } else {
                let got = result.unwrap();
                assert_eq!(
                    got.authorization_servers,
                    case.want_servers.unwrap(),
                    "case {}",
                    case.name
                );
            }
        }
    }

    /// Go `TestFetchProtectedResourceMetadata_NotFoundIsHardError`
    /// (protected_resource_metadata_test.go:308): the opt-in
    /// not_found_is_hard_error flag turns a 404 on the primary candidate
    /// into a hard error with zero fallback and zero further requests,
    /// while the flag stays default-off for every existing call.
    #[tokio::test]
    async fn fetch_protected_resource_metadata_not_found_is_hard_error() {
        let primary_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let (primary, fallback) = (primary_calls.clone(), fallback_calls.clone());

        let origin = spawn_router_with_origin(move |_origin| {
            let (primary, fallback) = (primary.clone(), fallback.clone());
            axum::Router::new()
                .route(
                    "/primary",
                    get(move || {
                        primary.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::NOT_FOUND }
                    }),
                )
                .route(
                    "/fallback",
                    get(move || {
                        fallback.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::NOT_FOUND }
                    }),
                )
        })
        .await;

        let result = super::fetch_protected_resource_metadata(
            &reqwest::Client::new(),
            &format!("{origin}/primary"),
            &origin,
            &ProtectedResourceMetadataOptions {
                // A fallback candidate is set to prove it is never tried:
                // the hard error on the primary candidate must stop the
                // walk before it ever reaches a fallback.
                fallback_candidate_urls: vec![format!("{origin}/fallback")],
                not_found_is_hard_error: true,
            },
        )
        .await;

        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("failed to fetch protected resource metadata"),
            "{err}"
        );
        assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            fallback_calls.load(Ordering::SeqCst),
            0,
            "not_found_is_hard_error must stop before any fallback candidate is tried"
        );
    }
}
// ---- oauthTransport tests (Go oauth_test.go, wave-1b-3 subset) ----

#[cfg(test)]
mod transport_tests {
    use super::*;
    use axum::body::Bytes;
    use axum::extract::Json;
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::IntoResponse as _;
    use axum::response::Redirect;
    use axum::routing::{any, get, post};
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use futures::future::BoxFuture;
    use ruagent_tools::interactive::without_interactive_prompts;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::Mutex;

    use crate::cancellable_parent::with_cancellable_parent;
    use crate::oauth_http::{client_with_headers, OAuthHeaderResolver};
    use crate::oauthflow::server::set_browser_opener_for_testing;
    use crate::pending_oauth::deliver_pending_oauth_callback;
    use crate::tokenstore::new_in_memory_token_store;

    // ---- helpers ----

    /// Go `newTestTransport` (oauth_test.go:31): a per-test client so
    /// parallel tests don't share a connection pool. reqwest::Client::new()
    /// gives the same isolation (its own pool per client).
    fn test_client() -> reqwest::Client {
        reqwest::Client::new()
    }

    /// Go `oauthHTTPClientForAllowPrivateIPs(true)` (oauthflow.go:96): the
    /// loopback-permissive client the invalid-token tests need to reach the
    /// 127.0.0.1 test servers.
    fn allow_private() -> reqwest::Client {
        oauthflow::http_client_for_allow_private_ips(true)
    }

    /// Driver stub for the non-flow tests: none of these tests reach the
    /// interactive flow (they short-circuit non-interactively or recover
    /// silently). The flow-driver tests below inject this same stub.
    struct NoopDriver;

    #[async_trait]
    impl OAuthFlowDriver for NoopDriver {
        async fn handle_oauth_flow(
            &self,
            _transport: &OAuthTransport,
            _ctx: &Context,
            _auth_server: &str,
            _www_auth: &str,
        ) -> Result<()> {
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn new_transport(
        base_url: &str,
        store: Arc<dyn OAuthTokenStore>,
        elicitation: Option<ElicitationHandler>,
        on_oauth_success: Option<Arc<dyn Fn(Context) + Send + Sync>>,
        oauth_config: Option<RemoteOAuthConfig>,
        oauth_http_client: Option<reqwest::Client>,
    ) -> OAuthTransport {
        OAuthTransport::new(
            test_client(),
            elicitation,
            on_oauth_success,
            store,
            base_url.to_string(),
            false,
            String::new(),
            oauth_config,
            oauth_http_client.map(OAuthHttpClient::from),
            None,
            Arc::new(NoopDriver),
        )
    }

    /// Go `newTransportWithStaleToken` (oauth_test.go:2386): the token half
    /// of the helper — a non-expired stale "old-at" that carries a refresh
    /// token and client credentials so the silent refresh path is exercised.
    fn stale_token(base_url: &str) -> OAuthToken {
        OAuthToken {
            access_token: "old-at".to_string(),
            token_type: "Bearer".to_string(),
            refresh_token: "old-rt".to_string(),
            // Non-expired so getValidToken returns it without local-expiry
            // refresh.
            expires_at: Some(oauthflow::now_epoch_secs() + 3600.0),
            client_id: "cid".to_string(),
            client_secret: "csec".to_string(),
            auth_server: base_url.to_string(), // metadata discovery goes to the same server
            ..Default::default()
        }
    }

    type CapturedElicit = Arc<Mutex<Option<ElicitParams>>>;

    /// Go `clientCredsElicit` (oauth_test.go:2906): captures the
    /// oauth_client_credentials request and answers with the given result.
    fn client_creds_elicitation(
        captured: CapturedElicit,
        result: ElicitationResult,
    ) -> ElicitationHandler {
        Arc::new(move |_ctx: Context, params: ElicitParams| {
            *captured.lock().unwrap() = Some(params);
            let result = result.clone();
            Box::pin(async move { Ok(result) })
        })
    }

    /// A POST request shaped like the MCP calls the tests issue
    /// (Content-Type: application/json, body "{}").
    fn mcp_request(url: &str) -> reqwest::Request {
        let mut req = reqwest::Request::new(reqwest::Method::POST, url::Url::parse(url).unwrap());
        *req.body_mut() = Some(reqwest::Body::from("{}"));
        req.headers_mut().insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        req
    }

    /// percent-decoding for the small form bodies the test servers receive
    /// (Go `r.ParseForm` + `r.FormValue`).
    fn percent_decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b'%' if i + 2 < bytes.len() => {
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                    out.push(u8::from_str_radix(hex, 16).unwrap_or(b'?'));
                    i += 3;
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn parse_form(body: &str) -> BTreeMap<String, String> {
        body.split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (percent_decode(k), percent_decode(v))
            })
            .collect()
    }

    /// Binds an ephemeral loopback port and serves `app` for the test's
    /// lifetime, returning the bare origin (Go's `srv.URL`). Local copy:
    /// the ones in `mod tests` are private to that module.
    async fn spawn_router(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    /// Like `spawn_router`, but builds the router through a factory that
    /// receives the bound origin, so handlers can embed it in JSON bodies
    /// the way Go handlers close over `srv.URL`.
    async fn spawn_router_with_origin(router: impl FnOnce(String) -> axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let app = router(origin.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        origin
    }

    /// Go `newInvalidTokenTestServer` (oauth_test.go:2333): emulates a
    /// server that returns 401 + WWW-Authenticate invalid_token for the
    /// stale bearer "old-at", 200 for "fresh-at", and serves OAuth
    /// metadata + a /token refresh endpoint. Returns the origin and the
    /// token-endpoint call counter.
    async fn new_invalid_token_test_server() -> (String, Arc<AtomicI32>) {
        let token_calls = Arc::new(AtomicI32::new(0));
        let tc = token_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let tc = tc.clone();
            let md_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let o = md_origin.clone();
                        async move {
                            Json(json!({
                                "issuer": o,
                                "authorization_endpoint": format!("{o}/authorize"),
                                "token_endpoint": format!("{o}/token"),
                            }))
                        }
                    }),
                )
                .route("/token", post(move || {
                    let tc = tc.clone();
                    async move {
                        tc.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "access_token": "fresh-at",
                            "token_type": "Bearer",
                            "expires_in": 3600,
                            "refresh_token": "fresh-rt",
                        }))
                    }
                }))
                .fallback(any(|headers: HeaderMap| {
                    async move {
                        if headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
                            == Some("Bearer fresh-at")
                        {
                            (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain")], "ok")
                                .into_response()
                        } else {
                            // All other tokens (including the stale
                            // "old-at") → invalid_token.
                            (
                                StatusCode::UNAUTHORIZED,
                                [
                                    (
                                        header::WWW_AUTHENTICATE,
                                        r#"Bearer realm="test", error="invalid_token""#,
                                    ),
                                    (header::CONTENT_TYPE, "application/json"),
                                ],
                                r#"{"error":"invalid_token","error_description":"Invalid access token"}"#,
                            )
                            .into_response()
                        }
                    }
                }))
        })
        .await;
        (origin, token_calls)
    }
    // ---- Go oauthflow-level tests ----
    //
    // Deviation (docs/port/mcp.md): Go's TestMain swaps the package-level
    // default HTTP client so httptest loopback servers are reachable from
    // the SSRF-safe default; the Rust flows keep the SSRF-safe default for
    // production, so these tests drive the `_with_client` variants with
    // `allow_private()` — the same client production would use for a
    // loopback-configured server.

    /// Go `TestExchangeCodeForToken_PreservesClientCredentials`
    /// (oauth_test.go:41).
    #[tokio::test]
    async fn exchange_code_for_token_preserves_client_credentials() {
        let received: Arc<Mutex<(String, String)>> =
            Arc::new(Mutex::new((String::new(), String::new())));
        let rx = received.clone();
        let origin = spawn_router(axum::Router::new().route(
            "/token",
            post(move |body: Bytes| {
                let rx = rx.clone();
                async move {
                    let form = parse_form(&String::from_utf8_lossy(&body));
                    *rx.lock().unwrap() = (
                        form.get("client_id").cloned().unwrap_or_default(),
                        form.get("client_secret").cloned().unwrap_or_default(),
                    );
                    Json(json!({
                        "access_token": "at-new",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "refresh_token": "rt-new",
                    }))
                }
            }),
        ))
        .await;

        let token = oauthflow::exchange_code_for_token_with_client(
            &allow_private(),
            &format!("{origin}/token"),
            "code",
            "verifier",
            "my-client",
            "my-secret",
            "http://localhost/callback",
            "",
            "",
        )
        .await
        .expect("ExchangeCodeForToken");

        assert_eq!(token.client_id, "my-client");
        assert_eq!(token.client_secret, "my-secret");
        let (cid, csec) = received.lock().unwrap().clone();
        assert_eq!(cid, "my-client", "token endpoint received client_id");
        assert_eq!(csec, "my-secret", "token endpoint received client_secret");
    }

    /// Go `TestRefreshAccessToken_PreservesClientCredentials`
    /// (oauth_test.go:80).
    #[tokio::test]
    async fn refresh_access_token_preserves_client_credentials() {
        let received: Arc<Mutex<(String, String)>> =
            Arc::new(Mutex::new((String::new(), String::new())));
        let rx = received.clone();
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(move |body: Bytes| {
                let rx = rx.clone();
                async move {
                    let form = parse_form(&String::from_utf8_lossy(&body));
                    *rx.lock().unwrap() = (
                        form.get("client_id").cloned().unwrap_or_default(),
                        form.get("client_secret").cloned().unwrap_or_default(),
                    );
                    Json(json!({
                        "access_token": "at-refreshed",
                        "token_type": "Bearer",
                        "expires_in": 7200,
                        // Server does NOT return a new refresh_token —
                        // the old one should be preserved.
                    }))
                }
            }),
        ))
        .await;

        let token = oauthflow::refresh_access_token_with_client(
            &allow_private(),
            &origin,
            "old-rt",
            "cid",
            "csec",
            "",
        )
        .await
        .expect("RefreshAccessToken");

        assert_eq!(token.access_token, "at-refreshed");
        assert_eq!(
            token.refresh_token, "old-rt",
            "refresh token must be preserved"
        );
        assert_eq!(token.client_id, "cid");
        assert_eq!(token.client_secret, "csec");
        let (cid, csec) = received.lock().unwrap().clone();
        assert_eq!(cid, "cid");
        assert_eq!(csec, "csec");
    }

    /// Go `TestExchangeCodeForToken_SlackNestedResponse` (oauth_test.go:458):
    /// Slack's oauth.v2.user.access shape nests the user token inside
    /// `authed_user`.
    #[tokio::test]
    async fn exchange_code_for_token_slack_nested_response() {
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(|| async {
                Json(json!({
                    "ok": true,
                    "app_id": "A12345678",
                    "authed_user": {
                        "id": "U12345678",
                        "scope": "search:read.public,users:read",
                        "token_type": "user",
                        "access_token": "xoxp-slack-user-token",
                        "expires_in": 43200,
                        "refresh_token": "xoxe-1-slack-refresh",
                    },
                    "team": {"id": "T12345678", "name": "My Workspace"},
                }))
            }),
        ))
        .await;

        let token = oauthflow::exchange_code_for_token_with_client(
            &allow_private(),
            &origin,
            "code",
            "verifier",
            "cid",
            "csec",
            "http://localhost/callback",
            "",
            "",
        )
        .await
        .expect("ExchangeCodeForToken");

        assert_eq!(token.access_token, "xoxp-slack-user-token");
        assert_eq!(token.token_type, "user");
        assert_eq!(token.refresh_token, "xoxe-1-slack-refresh");
        assert_eq!(token.expires_in, 43200);
        assert!(
            token.expires_at.is_some(),
            "ExpiresAt should be set when expires_in is non-zero"
        );
        assert_eq!(token.scope, "search:read.public,users:read");
    }

    /// Go `TestExchangeCodeForToken_SlackOkFalse` (oauth_test.go:508).
    #[tokio::test]
    async fn exchange_code_for_token_slack_ok_false() {
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(|| async { Json(json!({"ok": false, "error": "invalid_code"})) }),
        ))
        .await;

        let err = oauthflow::exchange_code_for_token_with_client(
            &allow_private(),
            &origin,
            "code",
            "verifier",
            "cid",
            "csec",
            "http://localhost/callback",
            "",
            "",
        )
        .await
        .expect_err("expected an error for ok:false response");
        assert!(
            format!("{err:#}").contains("invalid_code"),
            "error = {err:#}, want it to contain the Slack error code"
        );
    }

    /// Go `TestExchangeCodeForToken_MissingAccessToken` (oauth_test.go:532).
    #[tokio::test]
    async fn exchange_code_for_token_missing_access_token() {
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(|| async { Json(json!({"token_type": "Bearer"})) }),
        ))
        .await;

        let err = oauthflow::exchange_code_for_token_with_client(
            &allow_private(),
            &origin,
            "code",
            "verifier",
            "cid",
            "csec",
            "http://localhost/callback",
            "",
            "",
        )
        .await
        .expect_err("expected an error for response with no access_token");
        assert!(
            format!("{err:#}").contains("access_token"),
            "error = {err:#}, want it to mention access_token"
        );
    }

    /// Go `TestExchangeCodeForTokenWithResourceSendsResource`
    /// (oauth_test.go:1284): the RFC 8707 resource indicator must reach the
    /// token endpoint form.
    #[tokio::test]
    async fn exchange_code_for_token_with_resource_sends_resource() {
        let got_resource: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let gr = got_resource.clone();
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(move |body: Bytes| {
                let gr = gr.clone();
                async move {
                    let form = parse_form(&String::from_utf8_lossy(&body));
                    *gr.lock().unwrap() = form.get("resource").cloned();
                    Json(json!({"access_token": "at", "token_type": "Bearer"}))
                }
            }),
        ))
        .await;

        oauthflow::exchange_code_for_token_with_client(
            &allow_private(),
            &origin,
            "code",
            "verifier",
            "cid",
            "",
            "http://localhost/callback",
            "https://mcp.example.com",
            "",
        )
        .await
        .expect("ExchangeCodeForTokenWithResource");

        assert_eq!(
            got_resource.lock().unwrap().clone().unwrap_or_default(),
            "https://mcp.example.com"
        );
    }

    /// Go `TestRefreshAccessToken_SendsEmptyClientIDWhenNotStored`
    /// (oauth_test.go:419): client_id is always sent (even empty);
    /// client_secret is omitted when empty.
    #[tokio::test]
    async fn refresh_access_token_sends_empty_client_id_when_not_stored() {
        let received: Arc<Mutex<Option<BTreeMap<String, String>>>> = Arc::new(Mutex::new(None));
        let rx = received.clone();
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(move |body: Bytes| {
                let rx = rx.clone();
                async move {
                    *rx.lock().unwrap() = Some(parse_form(&String::from_utf8_lossy(&body)));
                    Json(json!({"access_token": "new-at", "token_type": "Bearer"}))
                }
            }),
        ))
        .await;

        oauthflow::refresh_access_token_with_client(&allow_private(), &origin, "rt", "", "", "")
            .await
            .expect("RefreshAccessToken");

        let form = received.lock().unwrap().clone().expect("form captured");
        // client_id is always sent (even empty) per the current implementation.
        assert_eq!(form.get("client_id").map(String::as_str), Some(""));
        // client_secret should NOT be sent when empty.
        assert!(
            !form.contains_key("client_secret"),
            "client_secret should not be sent when empty"
        );
    }

    /// Go `TestRegisterClient_GrantTypesIncludeRefreshToken`
    /// (oauth_test.go:2271): RFC 7591 registration must advertise both
    /// grant types the client uses — strict authorization servers like
    /// Miro reject registrations that omit refresh_token.
    #[tokio::test]
    async fn register_client_grant_types_include_refresh_token() {
        let body: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
        let bx = body.clone();
        let origin = spawn_router(axum::Router::new().route(
            "/",
            post(move |Json(b): Json<serde_json::Value>| {
                let bx = bx.clone();
                async move {
                    *bx.lock().unwrap() = Some(b);
                    (
                        StatusCode::CREATED,
                        [(header::CONTENT_TYPE, "application/json")],
                        r#"{"client_id":"test-client","client_secret":"test-secret"}"#,
                    )
                }
            }),
        ))
        .await;

        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin.clone(),
            ..Default::default()
        };
        let (client_id, client_secret, auth_method) = oauthflow::register_client_with_client(
            &allow_private(),
            &meta,
            "https://example.test/oauth/cb",
            &[],
        )
        .await
        .expect("RegisterClient");

        assert_eq!(client_id, "test-client");
        assert_eq!(client_secret, "test-secret");
        assert_eq!(auth_method, "client_secret_basic");

        let b = body.lock().unwrap().clone().expect("registration body");
        assert_eq!(
            b["token_endpoint_auth_method"],
            json!("client_secret_basic")
        );
        let grant_types = b["grant_types"].as_array().expect("grant_types");
        assert_eq!(
            grant_types.len(),
            2,
            "grant_types must list both grants the client uses"
        );
        assert!(grant_types.contains(&json!("authorization_code")));
        assert!(
            grant_types.contains(&json!("refresh_token")),
            "grant_types must include refresh_token (RFC 7591; required by strict servers such as Miro)"
        );
        let response_types = b["response_types"].as_array().expect("response_types");
        assert!(response_types.contains(&json!("code")));
    }

    /// Go `TestBuildAuthorizationURL` (oauth_test.go:2820): the authorize
    /// URL always carries exactly one '?' regardless of whether the auth
    /// endpoint already contains a query string (regression test for #3229).
    #[test]
    fn build_authorization_url() {
        const CLIENT_ID: &str = "test-client";
        const REDIRECT_URI: &str = "https://example.com/callback";
        const STATE: &str = "test-state";
        const CHALLENGE: &str = "test-challenge";
        const RESOURCE: &str = "https://mcp.example.com";

        let check = |result: &str, want_scope: Option<&str>, want_preserved: &[(&str, &str)]| {
            // Exactly one '?' in the result.
            assert_eq!(
                result.matches('?').count(),
                1,
                "result must contain exactly one '?': {result}"
            );
            let u = url::Url::parse(result).expect("result must be a valid URL");
            let q: BTreeMap<String, String> = u.query_pairs().into_owned().collect();
            assert_eq!(q["response_type"], "code");
            assert_eq!(q["client_id"], CLIENT_ID);
            assert_eq!(q["redirect_uri"], REDIRECT_URI);
            assert_eq!(q["state"], STATE);
            assert_eq!(q["code_challenge"], CHALLENGE);
            assert_eq!(q["code_challenge_method"], "S256");
            assert_eq!(q["resource"], RESOURCE);
            match want_scope {
                Some(want) => assert_eq!(q["scope"], want),
                None => assert!(
                    !q.contains_key("scope"),
                    "scope param must be absent when scopes is empty"
                ),
            }
            for (k, want) in want_preserved {
                assert_eq!(
                    q[*k], *want,
                    "pre-existing param {k:?} must be preserved unchanged"
                );
            }
        };

        // plain endpoint without existing query string
        let result = oauthflow::build_authorization_url(
            "https://auth.example.com/authorize",
            CLIENT_ID,
            REDIRECT_URI,
            STATE,
            CHALLENGE,
            RESOURCE,
            &["read".to_string(), "write".to_string()],
        );
        check(&result, Some("read write"), &[]);

        // endpoint with pre-existing query string (Grafana Cloud bakes
        // grafana_url= into the endpoint — regression case)
        let result = oauthflow::build_authorization_url(
            "https://mcp.grafana.com/mcp/oauth/authorize?grafana_url=https%3A%2F%2Fdockerinc.grafana.net",
            CLIENT_ID,
            REDIRECT_URI,
            STATE,
            CHALLENGE,
            RESOURCE,
            &["metrics:read".to_string()],
        );
        check(
            &result,
            Some("metrics:read"),
            &[("grafana_url", "https://dockerinc.grafana.net")],
        );

        // empty scopes omits scope param
        let result = oauthflow::build_authorization_url(
            "https://auth.example.com/authorize",
            CLIENT_ID,
            REDIRECT_URI,
            STATE,
            CHALLENGE,
            RESOURCE,
            &[],
        );
        check(&result, None, &[]);

        // multiple scopes are space-joined
        let result = oauthflow::build_authorization_url(
            "https://auth.example.com/authorize",
            CLIENT_ID,
            REDIRECT_URI,
            STATE,
            CHALLENGE,
            RESOURCE,
            &[
                "openid".to_string(),
                "profile".to_string(),
                "email".to_string(),
            ],
        );
        check(&result, Some("openid profile email"), &[]);
    }
    // ---- Go TestGetValidToken_* (transport-level) ----

    /// Go `TestGetValidToken_UsesStoredCredentialsForRefresh`
    /// (oauth_test.go:126): silent refresh sends the stored client
    /// credentials and carries them (plus RequestedScopes) forward.
    #[tokio::test]
    async fn get_valid_token_uses_stored_credentials_for_refresh() {
        let received: Arc<Mutex<(String, String)>> =
            Arc::new(Mutex::new((String::new(), String::new())));
        let rx = received.clone();
        let origin = spawn_router_with_origin(|origin| {
            let rx = rx.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let o = origin.clone();
                        async move {
                            Json(json!({
                                "issuer": o,
                                "token_endpoint": format!("{o}/token"),
                                "authorization_endpoint": format!("{o}/authorize"),
                            }))
                        }
                    }),
                )
                .route(
                    "/token",
                    post(move |body: Bytes| {
                        let rx = rx.clone();
                        async move {
                            let form = parse_form(&String::from_utf8_lossy(&body));
                            *rx.lock().unwrap() = (
                                form.get("client_id").cloned().unwrap_or_default(),
                                form.get("client_secret").cloned().unwrap_or_default(),
                            );
                            Json(json!({
                                "access_token": "fresh-at",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "refresh_token": "fresh-rt",
                            }))
                        }
                    }),
                )
        })
        .await;

        // Pre-populate an expired token with stored client credentials.
        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "old-at".to_string(),
                    token_type: "Bearer".to_string(),
                    refresh_token: "old-rt".to_string(),
                    expires_at: Some(oauthflow::now_epoch_secs() - 3600.0), // expired
                    client_id: "stored-cid".to_string(),
                    client_secret: "stored-csec".to_string(),
                    requested_scopes: vec!["read".to_string(), "write".to_string()],
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&origin, store.clone(), None, None, None, None);

        let got = transport
            .get_valid_token(&Context::default())
            .await
            .expect("getValidToken returned nil, expected refreshed token");
        assert_eq!(got.access_token, "fresh-at");
        let (cid, csec) = received.lock().unwrap().clone();
        assert_eq!(cid, "stored-cid", "token endpoint received client_id");
        assert_eq!(csec, "stored-csec", "token endpoint received client_secret");

        // Verify the refreshed token also carries the credentials forward.
        let updated = store.get_token(&origin).unwrap();
        assert_eq!(updated.client_id, "stored-cid");
        assert_eq!(updated.client_secret, "stored-csec");
        assert_eq!(
            updated.requested_scopes,
            vec!["read".to_string(), "write".to_string()],
            "RequestedScopes must survive a silent refresh unchanged"
        );
        assert!(
            updated.token_endpoint_auth_method.is_empty(),
            "a legacy token with no auth method must keep posting the secret"
        );
    }

    /// Go `TestGetValidToken_RefreshKeepsNegotiatedBasic`
    /// (oauth_test.go:210): a token negotiated client_secret_basic must
    /// keep posting the secret via the Authorization header (each
    /// credential form-url-encoded on its own, per RFC 6749 §2.3.1), and
    /// the credentials must be stripped from the form body.
    #[tokio::test]
    async fn get_valid_token_refresh_keeps_negotiated_basic() {
        let auth_header: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let ah = auth_header.clone();
        let raw_body: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let rb = raw_body.clone();
        let origin = spawn_router_with_origin(|origin| {
            let ah = ah.clone();
            let rb = rb.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let o = origin.clone();
                        async move {
                            Json(json!({
                                "issuer": o,
                                "token_endpoint": format!("{o}/token"),
                                "authorization_endpoint": format!("{o}/authorize"),
                            }))
                        }
                    }),
                )
                .route(
                    "/token",
                    post(move |headers: HeaderMap, body: Bytes| {
                        let ah = ah.clone();
                        let rb = rb.clone();
                        async move {
                            *ah.lock().unwrap() = headers
                                .get(header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string);
                            *rb.lock().unwrap() = Some(String::from_utf8_lossy(&body).into_owned());
                            Json(json!({
                                "access_token": "fresh-at",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "refresh_token": "fresh-rt",
                            }))
                        }
                    }),
                )
        })
        .await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "old-at".to_string(),
                    token_type: "Bearer".to_string(),
                    refresh_token: "old-rt".to_string(),
                    expires_at: Some(oauthflow::now_epoch_secs() - 3600.0),
                    client_id: "ci d+1".to_string(),
                    client_secret: "s@ec:ret".to_string(),
                    token_endpoint_auth_method: "client_secret_basic".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&origin, store.clone(), None, None, None, None);
        let got = transport
            .get_valid_token(&Context::default())
            .await
            .expect("refreshed token");
        assert_eq!(got.access_token, "fresh-at");

        let want = format!(
            "Basic {}",
            STANDARD.encode(format!(
                "{}:{}",
                oauthflow::query_escape("ci d+1"),
                oauthflow::query_escape("s@ec:ret")
            ))
        );
        assert_eq!(
            auth_header.lock().unwrap().clone().unwrap_or_default(),
            want
        );
        let form = parse_form(&raw_body.lock().unwrap().clone().unwrap_or_default());
        assert!(
            form.get("client_id")
                .map(String::as_str)
                .unwrap_or("")
                .is_empty(),
            "basic auth must strip client_id from the form"
        );
        assert!(
            form.get("client_secret")
                .map(String::as_str)
                .unwrap_or("")
                .is_empty(),
            "basic auth must strip client_secret from the form"
        );

        let updated = store.get_token(&origin).unwrap();
        assert_eq!(updated.token_endpoint_auth_method, "client_secret_basic");
    }

    /// Go `TestGetValidToken_UsesStoredAuthServerForRefresh`
    /// (oauth_test.go:280): silent refresh uses the discovered auth server
    /// rather than assuming the MCP server URL also hosts the OAuth
    /// metadata.
    #[tokio::test]
    async fn get_valid_token_uses_stored_auth_server_for_refresh() {
        let refresh_requests = Arc::new(AtomicI32::new(0));
        let rc = refresh_requests.clone();
        let auth_origin = spawn_router_with_origin(|origin| {
            let rc = rc.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let o = origin.clone();
                        async move {
                            Json(json!({
                                "issuer": o,
                                "token_endpoint": format!("{o}/token"),
                                "authorization_endpoint": format!("{o}/authorize"),
                            }))
                        }
                    }),
                )
                .route(
                    "/token",
                    post(move || {
                        let rc = rc.clone();
                        async move {
                            rc.fetch_add(1, Ordering::SeqCst);
                            Json(json!({
                                "access_token": "fresh-at",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "refresh_token": "fresh-rt",
                            }))
                        }
                    }),
                )
        })
        .await;

        // MCP server: everything 404s (Go http.NotFoundHandler) — refresh
        // must never touch it.
        let mcp_origin = spawn_router(axum::Router::new()).await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &mcp_origin,
                &OAuthToken {
                    access_token: "old-at".to_string(),
                    token_type: "Bearer".to_string(),
                    refresh_token: "old-rt".to_string(),
                    expires_at: Some(oauthflow::now_epoch_secs() - 3600.0),
                    auth_server: auth_origin.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&mcp_origin, store.clone(), None, None, None, None);
        let got = transport
            .get_valid_token(&Context::default())
            .await
            .expect("refreshed token");
        assert_eq!(got.access_token, "fresh-at");
        assert_eq!(got.auth_server, auth_origin);
        assert_eq!(refresh_requests.load(Ordering::SeqCst), 1);
    }

    /// Go `TestGetValidToken_DiscardsTokenWhenScopesNoLongerCovered`
    /// (oauth_test.go:718).
    #[tokio::test]
    async fn get_valid_token_discards_token_when_scopes_no_longer_covered() {
        let store = new_in_memory_token_store();
        store
            .store_token(
                "https://mcp.example.com",
                &OAuthToken {
                    access_token: "stale-at".to_string(),
                    token_type: "Bearer".to_string(),
                    requested_scopes: vec!["users:read".to_string()],
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(
            "https://mcp.example.com",
            store.clone(),
            None,
            None,
            Some(RemoteOAuthConfig {
                scopes: vec!["users:read".to_string(), "channels:history".to_string()],
                ..Default::default()
            }),
            None,
        );

        assert!(
            transport
                .get_valid_token(&Context::default())
                .await
                .is_none(),
            "expected nil when configured scopes exceed stored scopes"
        );

        // Token must have been purged so the next call doesn't keep
        // returning it.
        assert!(
            store.get_token("https://mcp.example.com").is_err(),
            "expected token to be removed from the store"
        );
    }

    /// Go `TestGetValidToken_ReturnsTokenWhenScopesSatisfied`
    /// (oauth_test.go:752).
    #[tokio::test]
    async fn get_valid_token_returns_token_when_scopes_satisfied() {
        let store = new_in_memory_token_store();
        store
            .store_token(
                "https://mcp.example.com",
                &OAuthToken {
                    access_token: "good-at".to_string(),
                    token_type: "Bearer".to_string(),
                    requested_scopes: vec![
                        "users:read".to_string(),
                        "channels:history".to_string(),
                        "extra:scope".to_string(),
                    ],
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(
            "https://mcp.example.com",
            store,
            None,
            None,
            Some(RemoteOAuthConfig {
                scopes: vec!["users:read".to_string(), "channels:history".to_string()],
                ..Default::default()
            }),
            None,
        );

        let got = transport
            .get_valid_token(&Context::default())
            .await
            .expect("stored token to be returned");
        assert_eq!(got.access_token, "good-at");
    }

    /// Go `TestGetValidToken_AcceptsDiscoveredWideScopesWhenNoneConfigured`
    /// (oauth_test.go:784): a token stamped with discovery-derived
    /// RequestedScopes is still accepted once the config declares no
    /// scopes — sufficiency stays config-only.
    #[tokio::test]
    async fn get_valid_token_accepts_discovered_wide_scopes_when_none_configured() {
        let store = new_in_memory_token_store();
        store
            .store_token(
                "https://mcp.example.com",
                &OAuthToken {
                    access_token: "good-at".to_string(),
                    token_type: "Bearer".to_string(),
                    requested_scopes: vec![
                        "repo".to_string(),
                        "profile".to_string(),
                        "admin:everything".to_string(),
                    ],
                    ..Default::default()
                },
            )
            .unwrap();

        // No oauthConfig at all (None), matching the Catalog product path.
        let transport = new_transport("https://mcp.example.com", store, None, None, None, None);

        let got = transport
            .get_valid_token(&Context::default())
            .await
            .expect("the discovered-scope token to be accepted unchanged");
        assert_eq!(got.access_token, "good-at");
    }

    /// Go `TestGetValidToken_LeavesLegacyTokenAlone` (oauth_test.go:813):
    /// tokens that predate the RequestedScopes field are treated as
    /// sufficient so an upgrade doesn't invalidate every session.
    #[tokio::test]
    async fn get_valid_token_leaves_legacy_token_alone() {
        let store = new_in_memory_token_store();
        store
            .store_token(
                "https://mcp.example.com",
                &OAuthToken {
                    access_token: "legacy-at".to_string(),
                    token_type: "Bearer".to_string(),
                    // requested_scopes intentionally empty (legacy).
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(
            "https://mcp.example.com",
            store,
            None,
            None,
            Some(RemoteOAuthConfig {
                scopes: vec!["users:read".to_string()],
                ..Default::default()
            }),
            None,
        );

        assert!(
            transport
                .get_valid_token(&Context::default())
                .await
                .is_some(),
            "legacy token without RequestedScopes should not be invalidated on scope mismatch"
        );
    }

    /// Go `TestGetValidToken_ConfiguredScopeNormalizationMatchesDCRSelection`
    /// (oauth_test.go:848): guards against a reauth loop — the coverage
    /// check must normalize the configured side exactly the way
    /// selectDCRScopes stamps the stored side.
    #[tokio::test]
    async fn get_valid_token_configured_scope_normalization_matches_dcr_selection() {
        let configured: Vec<String> = vec![
            " read ".to_string(),
            "read".to_string(),
            " write ".to_string(),
        ];

        let store = new_in_memory_token_store();
        store
            .store_token(
                "https://mcp.example.com",
                &OAuthToken {
                    access_token: "good-at".to_string(),
                    token_type: "Bearer".to_string(),
                    // What a prior successful DCR selection actually
                    // stamped: the normalized form of these same
                    // configured scopes.
                    requested_scopes: select_dcr_scopes(&configured, &[], &[])
                        .expect("normalized scopes"),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(
            "https://mcp.example.com",
            store,
            None,
            None,
            Some(RemoteOAuthConfig {
                scopes: configured,
                ..Default::default()
            }),
            None,
        );

        // Repeated preflight checks must all see the same sufficient token.
        for i in 0..3 {
            let got = transport
                .get_valid_token(&Context::default())
                .await
                .unwrap_or_else(|| panic!("preflight {i}: whitespace/duplicate configured scopes must not discard a sufficient token"));
            assert_eq!(got.access_token, "good-at");
        }
    }
    // ---- Go TestOAuthTransport_* / TestRoundTrip_* ----

    /// Go `TestOAuthTransport_DoesNotForwardBearerAcrossOrigins`
    /// (oauth_test.go:552): a 302 redirect from the MCP origin to another
    /// origin must not carry the Bearer token along. reqwest strips
    /// Authorization/Cookie when host, port, or scheme changes
    /// (src/redirect.rs:239-250) — the same observable contract.
    #[tokio::test]
    async fn does_not_forward_bearer_across_origins() {
        let redirected_authorization: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let ra = redirected_authorization.clone();
        let destination =
            spawn_router(axum::Router::new().fallback(any(move |headers: HeaderMap| {
                let ra = ra.clone();
                async move {
                    *ra.lock().unwrap() = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    StatusCode::NO_CONTENT
                }
            })))
            .await;

        let source_authorization: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let sa = source_authorization.clone();
        let source = spawn_router_with_origin(move |source| {
            let sa = sa.clone();
            let dest = destination.clone();
            let _ = source;
            axum::Router::new().fallback(any(move |headers: HeaderMap| {
                let sa = sa.clone();
                let dest = dest.clone();
                async move {
                    *sa.lock().unwrap() = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    Redirect::to(&dest)
                }
            }))
        })
        .await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &source,
                &OAuthToken {
                    access_token: "stored-at".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&source, store, None, None, None, None);

        let req = reqwest::Request::new(reqwest::Method::GET, url::Url::parse(&source).unwrap());
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);

        assert_eq!(
            source_authorization
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default(),
            "Bearer stored-at",
            "source must receive the bearer token"
        );
        assert!(
            redirected_authorization.lock().unwrap().is_none(),
            "destination must NOT receive the bearer token across origins"
        );
    }

    /// Go `TestOAuthTransport_RetryFailureExposesResponseBody`
    /// (oauth_test.go:593): when the authenticated retry after a successful
    /// OAuth flow still fails with a non-2xx status, the response body is
    /// preserved for the caller (log_error_response rebuilds it).
    #[tokio::test]
    async fn retry_failure_exposes_response_body() {
        const ERR_BODY: &str = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"insufficient_scope: missing users:read"}}"#;

        let origin = spawn_router(axum::Router::new().fallback(any(
            |headers: HeaderMap| async move {
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer stored-at")
                {
                    (
                        StatusCode::BAD_REQUEST,
                        [(header::CONTENT_TYPE, "application/json")],
                        ERR_BODY,
                    )
                        .into_response()
                } else {
                    StatusCode::UNAUTHORIZED.into_response()
                }
            },
        )))
        .await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "stored-at".to_string(),
                    token_type: "Bearer".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&origin, store, None, None, None, None);

        let req = mcp_request(&origin);
        let resp = transport
            .round_trip_impl(&Context::default(), req, true)
            .await
            .expect("round_trip with is_retry=true");

        assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);
        let body = resp.bytes().await.expect("reading body after retry");
        assert_eq!(body.as_ref(), ERR_BODY.as_bytes());
    }

    /// Go `TestOAuthTransport_NonRetryFailureExposesResponseBody`
    /// (oauth_test.go:662): when the *first* request fails with a non-2xx
    /// that cannot be retried via OAuth (e.g. 400 rather than 401 — Slack's
    /// MCP endpoint), the body is still preserved. Regression test for the
    /// "Bad Request" bubbled up with no detail.
    #[tokio::test]
    async fn non_retry_failure_exposes_response_body() {
        const ERR_BODY: &str = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"App is not enabled for Slack MCP server access."}}"#;

        let origin = spawn_router(axum::Router::new().fallback(any(|| async {
            (
                StatusCode::BAD_REQUEST,
                [(header::CONTENT_TYPE, "application/json")],
                ERR_BODY,
            )
                .into_response()
        })))
        .await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "stored-at".to_string(),
                    token_type: "Bearer".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&origin, store, None, None, None, None);

        // The exported round_trip is always called with is_retry=false.
        let req = mcp_request(&origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");

        assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);
        let body = resp.bytes().await.expect("reading body on first attempt");
        assert_eq!(body.as_ref(), ERR_BODY.as_bytes());
    }

    /// Go `TestOAuthTransport_NonInteractiveCtxSkipsElicitation`
    /// (oauth_test.go:898): a non-interactive context must surface
    /// AuthorizationRequiredError instead of blocking on an elicitation the
    /// TUI is not ready to show. The oauth client stays nil — the deferral
    /// must happen before anything dereferences it.
    #[tokio::test]
    async fn non_interactive_ctx_skips_elicitation() {
        let origin = spawn_router(
            axum::Router::new().fallback(any(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    [(
                        header::WWW_AUTHENTICATE,
                        r#"Bearer resource="https://example.test/.well-known/oauth-protected-resource""#,
                    )],
                    "",
                )
                    .into_response()
            })),
        )
        .await;

        let transport = new_transport(&origin, new_in_memory_token_store(), None, None, None, None);

        let ctx = without_interactive_prompts(&Context::default());
        let req = mcp_request(&origin);
        let resp = transport.round_trip(&ctx, req).await;

        let err = resp.expect_err("expected an error in non-interactive mode");
        assert!(
            chain_has::<AuthorizationRequiredError>(&err),
            "expected IsAuthorizationRequired(err)=true, got err={err:#}"
        );
    }

    /// Go `TestRoundTrip_ServerInvalidTokenEvictsAndRefreshes`
    /// (oauth_test.go:2414): primary regression test for #3198 — when the
    /// server rejects a non-expired stored token with invalid_token, the
    /// transport silently evicts, calls the token endpoint exactly once,
    /// and replays with the fresh bearer so the caller sees 200.
    #[tokio::test]
    async fn round_trip_server_invalid_token_evicts_and_refreshes() {
        let (origin, token_calls) = new_invalid_token_test_server().await;

        let fired = Arc::new(AtomicBool::new(false));
        let f = fired.clone();
        let on_success: Option<Arc<dyn Fn(Context) + Send + Sync>> =
            Some(Arc::new(move |_ctx: Context| {
                f.store(true, Ordering::SeqCst);
            }));

        let store = new_in_memory_token_store();
        store.store_token(&origin, &stale_token(&origin)).unwrap();
        let transport = new_transport(
            &origin,
            store.clone(),
            None,
            on_success,
            None,
            Some(allow_private()),
        );

        let req = mcp_request(&origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            1,
            "token endpoint must be called exactly once"
        );

        // The stored token must now be the freshly-obtained one.
        let stored = store.get_token(&origin).expect("stored token");
        assert_eq!(stored.access_token, "fresh-at");

        assert!(
            fired.load(Ordering::SeqCst),
            "oauthSuccess must be called after silent refresh"
        );
    }

    /// Go `TestRoundTrip_ServerInvalidToken_RefreshFails_DefersWhenNonInteractive`
    /// (oauth_test.go:2446): server rejects with invalid_token AND the
    /// token-endpoint refresh fails → non-interactive context returns
    /// AuthorizationRequired, the stale token is evicted, and the refresh
    /// backoff prevents a second token-endpoint hit.
    #[tokio::test]
    async fn round_trip_server_invalid_token_refresh_fails_defers_when_non_interactive() {
        let token_calls = Arc::new(AtomicI32::new(0));
        let tc = token_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let tc = tc.clone();
            let md_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let o = md_origin.clone();
                        async move {
                            Json(json!({
                                "issuer": o,
                                "authorization_endpoint": format!("{o}/authorize"),
                                "token_endpoint": format!("{o}/token"),
                            }))
                        }
                    }),
                )
                .route(
                    "/token",
                    post(move || {
                        let tc = tc.clone();
                        async move {
                            tc.fetch_add(1, Ordering::SeqCst);
                            (
                                StatusCode::BAD_REQUEST,
                                [(header::CONTENT_TYPE, "application/json")],
                                r#"{"error":"invalid_grant"}"#,
                            )
                        }
                    }),
                )
                .fallback(any(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        [
                            (
                                header::WWW_AUTHENTICATE,
                                r#"Bearer realm="test", error="invalid_token""#,
                            ),
                            (header::CONTENT_TYPE, "application/json"),
                        ],
                        r#"{"error":"invalid_token"}"#,
                    )
                }))
        })
        .await;

        let store = new_in_memory_token_store();
        store.store_token(&origin, &stale_token(&origin)).unwrap();
        let transport = new_transport(
            &origin,
            store.clone(),
            None,
            None,
            None,
            Some(allow_private()),
        );

        let ctx = without_interactive_prompts(&Context::default());
        let req = mcp_request(&origin);
        let resp = transport.round_trip(&ctx, req).await;

        let err = resp.expect_err("expected an error");
        assert!(
            chain_has::<AuthorizationRequiredError>(&err),
            "must return AuthorizationRequiredError; got: {err:#}"
        );

        // Stale token must have been evicted.
        assert!(
            store.get_token(&origin).is_err(),
            "stale token must be evicted from the store"
        );

        // The token endpoint was hit at most once (backoff not yet active).
        assert_eq!(token_calls.load(Ordering::SeqCst), 1);

        // A second request within the backoff window must NOT hit the token
        // endpoint again (refreshFailedAt is set).
        let req2 = mcp_request(&origin);
        // Re-populate the store with a stale token so round_trip tries to
        // attach it again.
        store.store_token(&origin, &stale_token(&origin)).unwrap();
        let resp2 = transport.round_trip(&ctx, req2).await;
        assert!(resp2.is_err(), "second request must also defer");
        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            1,
            "backoff must prevent a second token-endpoint hit"
        );
    }

    /// Go `TestRoundTrip_ServerInvalidToken_NoRefreshToken_NonInteractive`
    /// (oauth_test.go:2516): stored token has no refresh_token → a
    /// non-interactive context returns AuthorizationRequired without ever
    /// hitting the token endpoint.
    #[tokio::test]
    async fn round_trip_server_invalid_token_no_refresh_token_non_interactive() {
        let token_calls = Arc::new(AtomicI32::new(0));
        let tc = token_calls.clone();
        let origin = spawn_router(
            axum::Router::new()
                .route(
                    "/token",
                    post(move || {
                        let tc = tc.clone();
                        async move {
                            tc.fetch_add(1, Ordering::SeqCst);
                            StatusCode::BAD_REQUEST
                        }
                    }),
                )
                .fallback(any(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        [(
                            header::WWW_AUTHENTICATE,
                            r#"Bearer realm="test", error="invalid_token""#,
                        )],
                        r#"{"error":"invalid_token"}"#,
                    )
                })),
        )
        .await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "old-at".to_string(),
                    token_type: "Bearer".to_string(),
                    // No RefreshToken → refresh path must not be attempted.
                    expires_at: Some(oauthflow::now_epoch_secs() + 3600.0),
                    auth_server: origin.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(&origin, store, None, None, None, Some(allow_private()));

        let ctx = without_interactive_prompts(&Context::default());
        let req = mcp_request(&origin);
        let resp = transport.round_trip(&ctx, req).await;
        let err = resp.expect_err("expected an error");
        assert!(chain_has::<AuthorizationRequiredError>(&err));
        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            0,
            "no refresh token → token endpoint must never be hit"
        );
    }

    /// Go `TestRoundTrip_ConcurrentInvalidToken_RefreshesOnce`
    /// (oauth_test.go:2602): N concurrent round_trips all see the stale
    /// token and hit 401 + invalid_token simultaneously — exactly one
    /// refresh is issued (oauthFlowMu + AccessToken coalescing) and all N
    /// requests eventually succeed with the fresh token.
    #[tokio::test]
    async fn round_trip_concurrent_invalid_token_refreshes_once() {
        let (origin, token_calls) = new_invalid_token_test_server().await;

        let store = new_in_memory_token_store();
        store.store_token(&origin, &stale_token(&origin)).unwrap();
        let transport = Arc::new(new_transport(
            &origin,
            store,
            None,
            Some(Arc::new(|_ctx: Context| {})),
            None,
            Some(allow_private()),
        ));

        const N: usize = 6;
        let mut tasks = Vec::with_capacity(N);
        for _ in 0..N {
            let t = transport.clone();
            let url = origin.clone();
            tasks.push(tokio::spawn(async move {
                let req = mcp_request(&url);
                t.round_trip(&Context::default(), req).await.map(|_| ())
            }));
        }

        for task in tasks {
            let joined = tokio::time::timeout(Duration::from_secs(30), task)
                .await
                .expect("timeout waiting for concurrent round-trips");
            joined
                .expect("task panicked")
                .expect("all concurrent requests must eventually succeed");
        }

        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            1,
            "oauthFlowMu coalescing must ensure the token endpoint is hit exactly once"
        );
    }

    /// Go `TestRoundTrip_Bare401WithAttachedTokenUnchanged`
    /// (oauth_test.go:2650): a token WAS attached and the server returns a
    /// plain 401 (no error="invalid_token" anywhere) → return the 401
    /// as-is: no eviction, no /token call, stored credential untouched.
    #[tokio::test]
    async fn round_trip_bare_401_with_attached_token_unchanged() {
        let token_calls = Arc::new(AtomicI32::new(0));
        let tc = token_calls.clone();
        let origin = spawn_router(
            axum::Router::new()
                .route(
                    "/token",
                    post(move || {
                        let tc = tc.clone();
                        async move {
                            tc.fetch_add(1, Ordering::SeqCst);
                            StatusCode::BAD_REQUEST
                        }
                    }),
                )
                .fallback(any(|| async {
                    // Main endpoint: 401 with Bearer realm but NO error= code.
                    (
                        StatusCode::UNAUTHORIZED,
                        [(header::WWW_AUTHENTICATE, r#"Bearer realm="test""#)],
                        r#"{"message":"forbidden"}"#,
                    )
                })),
        )
        .await;

        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "good-at".to_string(),
                    token_type: "Bearer".to_string(),
                    refresh_token: "good-rt".to_string(), // has a refresh token — must NOT be used
                    expires_at: Some(oauthflow::now_epoch_secs() + 3600.0),
                    auth_server: origin.clone(),
                    client_id: "cid".to_string(),
                    client_secret: "csec".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let transport = new_transport(
            &origin,
            store.clone(),
            None,
            None,
            None,
            Some(allow_private()),
        );

        let req = mcp_request(&origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("bare 401 must be returned as a normal response, not an error");

        assert_eq!(
            resp.status(),
            reqwest::StatusCode::UNAUTHORIZED,
            "bare 401 without invalid_token must be returned unchanged"
        );
        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be called for a bare 401 without invalid_token"
        );

        // Stored token must be untouched.
        let stored = store
            .get_token(&origin)
            .expect("token must still be in the store");
        assert_eq!(
            stored.access_token, "good-at",
            "stored token must not be evicted or replaced on a bare 401"
        );
    }

    // ---- Go TestOAuthTransportAllowPrivateIPs* / TestUnmanagedRedirectURI_* /
    // ---- TestResolveClientCredentials_* ----

    /// Go `TestOAuthTransportAllowPrivateIPsControlsOAuthClient`
    /// (oauth_test.go:1017): the per-server OAuth client is built with the
    /// configured allow-private-IPs policy — the SSRF-safe client cannot
    /// reach the loopback test server (refresh fails → nil token), while
    /// the loopback-permissive client refreshes fine.
    ///
    /// Deviation (docs/port/mcp.md): Go's TestMain swaps the package default
    /// client so httptest loopback servers are reachable from the SSRF-safe
    /// default; here the safe client is exercised explicitly with
    /// `http_client_for_allow_private_ips(false)`.
    ///
    /// The auth server is addressed via the `localhost` hostname, not the
    /// `127.0.0.1` literal: the SSRF-safe client guards hostnames through
    /// its DNS resolver, while IP literals bypass the resolver by design
    /// (platform ssrf.rs:293-295 — literal callers pre-check with
    /// `guard_url`/`SsrfGuard`). Go's dial-time control covers both;
    /// documented deviation.
    #[tokio::test]
    async fn allow_private_ips_controls_oauth_client() {
        let raw_origin = spawn_router_with_origin(|origin| {
            let origin = origin.replace("127.0.0.1", "localhost");
            axum::Router::new()
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let o = origin.clone();
                        async move {
                            Json(json!({
                                "issuer": o,
                                "token_endpoint": format!("{o}/token"),
                                "authorization_endpoint": format!("{o}/authorize"),
                            }))
                        }
                    }),
                )
                .route(
                    "/token",
                    post(|| async {
                        Json(json!({
                            "access_token": "fresh-at",
                            "token_type": "Bearer",
                            "expires_in": 3600,
                        }))
                    }),
                )
        })
        .await;

        // The stored token must address the auth server by *hostname* so the
        // safe client's DNS resolver is the guard point (an IP literal would
        // bypass the resolver — see the deviation note above).
        let auth_origin = raw_origin.replace("127.0.0.1", "localhost");

        // MCP server: everything 404s (Go http.NotFoundHandler).
        let mcp_origin = spawn_router(axum::Router::new()).await;

        let mk_transport = |client: reqwest::Client| {
            let store = new_in_memory_token_store();
            store
                .store_token(
                    &mcp_origin,
                    &OAuthToken {
                        access_token: "old-at".to_string(),
                        token_type: "Bearer".to_string(),
                        refresh_token: "old-rt".to_string(),
                        expires_at: Some(oauthflow::now_epoch_secs() - 3600.0), // expired
                        auth_server: auth_origin.clone(),
                        ..Default::default()
                    },
                )
                .unwrap();
            new_transport(&mcp_origin, store, None, None, None, Some(client))
        };

        let safe_transport = mk_transport(oauthflow::http_client_for_allow_private_ips(false));
        assert!(
            safe_transport
                .get_valid_token(&Context::default())
                .await
                .is_none(),
            "getValidToken with SSRF-safe OAuth client returned a token, want nil"
        );

        let allow_transport = mk_transport(allow_private());
        let got = allow_transport
            .get_valid_token(&Context::default())
            .await
            .expect(
            "getValidToken with allow_private_ips OAuth client returned nil, want refreshed token",
        );
        assert_eq!(got.access_token, "fresh-at");
    }

    /// Go `TestUnmanagedRedirectURI_PerToolsetTakesPrecedence`
    /// (oauth_test.go:2308): per-toolset CallbackRedirectURL wins over the
    /// runtime-wide unmanaged redirect URI; with no config the global one
    /// applies; empty everywhere means empty (legacy client-driven flow).
    #[test]
    fn unmanaged_redirect_uri_per_toolset_takes_precedence() {
        let mut transport = OAuthTransport::new(
            test_client(),
            None,
            None,
            new_in_memory_token_store(),
            "https://mcp.example.test/mcp".to_string(),
            false,
            "https://global.example/cb".to_string(),
            Some(RemoteOAuthConfig {
                callback_redirect_url: "https://per-toolset.example/cb".to_string(),
                ..Default::default()
            }),
            None,
            None,
            Arc::new(NoopDriver),
        );
        assert_eq!(
            transport.unmanaged_redirect_uri(),
            "https://per-toolset.example/cb"
        );

        transport.oauth_config = None;
        assert_eq!(
            transport.unmanaged_redirect_uri(),
            "https://global.example/cb"
        );

        transport.unmanaged_oauth_redirect_uri = String::new();
        assert!(transport.unmanaged_redirect_uri().is_empty());
    }

    /// Go `TestResolveClientCredentials_NoDCR_PromptsUser`
    /// (oauth_test.go:2919): no registration endpoint → the user is asked
    /// for pre-registered client credentials via a form elicitation, and
    /// the configured scopes are preserved (never widened by the challenge
    /// scope or PRM scopes_supported).
    #[tokio::test]
    async fn resolve_client_credentials_no_dcr_prompts_user() {
        let captured: CapturedElicit = Arc::new(Mutex::new(None));
        let transport = OAuthTransport::new(
            test_client(),
            Some(client_creds_elicitation(
                captured.clone(),
                ElicitationResult {
                    action: ElicitationAction::Accept,
                    content: BTreeMap::from([
                        ("client_id".to_string(), json!("user-client-id")),
                        ("client_secret".to_string(), json!("user-secret")),
                    ]),
                },
            )),
            None,
            new_in_memory_token_store(),
            "https://mcp.example.test/mcp".to_string(),
            false,
            String::new(),
            Some(RemoteOAuthConfig {
                scopes: vec!["read".to_string(), "write".to_string()],
                ..Default::default()
            }),
            None,
            None,
            Arc::new(NoopDriver),
        );

        let challenge = vec!["challenge-scope".to_string()];
        let prm = vec!["prm-scope".to_string()];
        let (client_id, client_secret, scopes, _auth_method) = transport
            .resolve_client_credentials(
                &Context::default(),
                &AuthorizationServerMetadata::default(),
                "https://example.test/cb",
                Some(&challenge),
                &prm,
            )
            .await
            .expect("resolve_client_credentials");
        assert_eq!(client_id, "user-client-id");
        assert_eq!(client_secret, "user-secret");
        assert_eq!(
            scopes,
            Some(vec!["read".to_string(), "write".to_string()]),
            "configured scopes must be preserved, never widened by the challenge scope or PRM scopes_supported, when the user supplies the client credentials"
        );

        let captured = captured
            .lock()
            .unwrap()
            .clone()
            .expect("a client-credentials elicitation must have been sent");
        assert_eq!(
            captured
                .meta
                .as_ref()
                .and_then(|m| m.get("docker-agent/type"))
                .and_then(|v| v.as_str()),
            Some("oauth_client_credentials")
        );
        assert_eq!(
            captured
                .meta
                .as_ref()
                .and_then(|m| m.get("docker-agent/server_url"))
                .and_then(|v| v.as_str()),
            Some("https://mcp.example.test/mcp")
        );
        let schema = captured
            .requested_schema
            .expect("the elicitation must carry a form schema");
        let required = schema
            .get("required")
            .and_then(|v| v.as_array())
            .expect("form schema must declare required fields");
        assert!(
            required.contains(&json!("client_id")),
            "client_id must be a required form field"
        );
    }

    /// Go `TestResolveClientCredentials_DCRFails_PromptsUser`
    /// (oauth_test.go:2958): a failing dynamic client registration falls
    /// back to asking the user instead of aborting. With no scopes
    /// configured the scope is omitted entirely — never filled in from the
    /// challenge or PRM scopes_supported.
    #[tokio::test]
    async fn resolve_client_credentials_dcr_fails_prompts_user() {
        let register_calls = Arc::new(AtomicI32::new(0));
        let rc = register_calls.clone();
        let origin = spawn_router(axum::Router::new().fallback(any(move || {
            let rc = rc.clone();
            async move {
                rc.fetch_add(1, Ordering::SeqCst);
                StatusCode::FORBIDDEN
            }
        })))
        .await;

        let captured: CapturedElicit = Arc::new(Mutex::new(None));
        let transport = OAuthTransport::new(
            test_client(),
            Some(client_creds_elicitation(
                captured.clone(),
                ElicitationResult {
                    action: ElicitationAction::Accept,
                    content: BTreeMap::from([("client_id".to_string(), json!("user-client-id"))]),
                },
            )),
            None,
            new_in_memory_token_store(),
            "https://mcp.example.test/mcp".to_string(),
            false,
            String::new(),
            None,
            Some(OAuthHttpClient::from(allow_private())),
            None,
            Arc::new(NoopDriver),
        );

        let meta = AuthorizationServerMetadata {
            registration_endpoint: origin.clone(),
            ..Default::default()
        };
        let challenge = vec!["challenge-scope".to_string()];
        let prm = vec!["prm-scope".to_string()];
        let (client_id, client_secret, scopes, _auth_method) = transport
            .resolve_client_credentials(
                &Context::default(),
                &meta,
                "https://example.test/cb",
                Some(&challenge),
                &prm,
            )
            .await
            .expect("resolve_client_credentials");
        assert_eq!(
            register_calls.load(Ordering::SeqCst),
            1,
            "dynamic registration must be attempted first"
        );
        assert_eq!(client_id, "user-client-id");
        assert!(client_secret.is_empty(), "client_secret is optional");
        assert!(
            scopes.is_none(),
            "no scopes configured: the scope must be omitted, not filled in from the challenge or PRM scopes_supported"
        );
        let captured = captured.lock().unwrap().clone().expect("elicitation sent");
        assert_eq!(
            captured
                .meta
                .as_ref()
                .and_then(|m| m.get("docker-agent/type"))
                .and_then(|v| v.as_str()),
            Some("oauth_client_credentials")
        );
    }

    /// Go `TestResolveClientCredentials_ExplicitClientID_ConfiguredOnly`
    /// (oauth_test.go:3000): the explicit-credentials branch returns
    /// exactly the configured values and never attempts DCR — even when a
    /// registration endpoint is advertised and challenge/PRM scopes exist.
    /// Absent configured scopes come back as None (omitted).
    #[tokio::test]
    async fn resolve_client_credentials_explicit_client_id_configured_only() {
        let cases: Vec<(Vec<String>, Option<Vec<String>>)> = vec![
            (
                vec!["read".to_string(), "write".to_string()],
                Some(vec!["read".to_string(), "write".to_string()]),
            ),
            (vec![], None),
        ];
        for (configured, want_scopes) in cases {
            let register_calls = Arc::new(AtomicI32::new(0));
            let rc = register_calls.clone();
            let origin = spawn_router(axum::Router::new().fallback(any(move || {
                let rc = rc.clone();
                async move {
                    rc.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        r#"{"client_id":"should-not-be-used"}"#,
                    )
                }
            })))
            .await;

            let transport = OAuthTransport::new(
                test_client(),
                None,
                None,
                new_in_memory_token_store(),
                "https://mcp.example.test/mcp".to_string(),
                false,
                String::new(),
                Some(RemoteOAuthConfig {
                    client_id: "explicit-client-id".to_string(),
                    client_secret: "explicit-secret".to_string(),
                    scopes: configured.clone(),
                    ..Default::default()
                }),
                Some(OAuthHttpClient::from(allow_private())),
                None,
                Arc::new(NoopDriver),
            );

            let meta = AuthorizationServerMetadata {
                registration_endpoint: origin.clone(),
                ..Default::default()
            };
            let challenge = vec!["challenge-scope".to_string()];
            let prm = vec!["prm-scope".to_string()];
            let (client_id, client_secret, scopes, _auth_method) = transport
                .resolve_client_credentials(
                    &Context::default(),
                    &meta,
                    "https://example.test/cb",
                    Some(&challenge),
                    &prm,
                )
                .await
                .expect("resolve_client_credentials");
            assert_eq!(client_id, "explicit-client-id");
            assert_eq!(
                client_secret, "explicit-secret",
                "the explicit client secret must be forwarded unchanged"
            );
            assert_eq!(scopes, want_scopes);
            assert_eq!(
                register_calls.load(Ordering::SeqCst),
                0,
                "an explicit client_id must never trigger a dynamic client registration request"
            );
        }
    }

    /// Go `TestResolveClientCredentials_PromptDeclined` (oauth_test.go:3053):
    /// decline and cancel both surface the OAuthDeclinedError sentinel
    /// (wrapped, but reachable through the error chain) so the
    /// sticky-decline latch keeps working for this dialog too.
    #[tokio::test]
    async fn resolve_client_credentials_prompt_declined() {
        for action in [ElicitationAction::Decline, ElicitationAction::Cancel] {
            let captured: CapturedElicit = Arc::new(Mutex::new(None));
            let transport = OAuthTransport::new(
                test_client(),
                Some(client_creds_elicitation(
                    captured.clone(),
                    ElicitationResult {
                        action,
                        content: BTreeMap::new(),
                    },
                )),
                None,
                new_in_memory_token_store(),
                "https://mcp.example.test/mcp".to_string(),
                false,
                String::new(),
                None,
                None,
                None,
                Arc::new(NoopDriver),
            );

            let err = transport
                .resolve_client_credentials(
                    &Context::default(),
                    &AuthorizationServerMetadata::default(),
                    "https://example.test/cb",
                    None,
                    &[],
                )
                .await
                .expect_err("a declined/cancelled prompt must error");
            assert!(
                chain_has::<OAuthDeclinedError>(&err),
                "a declined/cancelled credentials prompt must surface OAuthDeclinedError; got: {err:#}"
            );
            assert!(
                format!("{err:#}").contains("dynamic client registration"),
                "the error must explain why the credentials were needed; got: {err:#}"
            );
        }
    }

    /// Go `TestResolveClientCredentials_PromptMissingClientID`
    /// (oauth_test.go:3082): an accepted reply without a usable client_id
    /// is rejected.
    #[tokio::test]
    async fn resolve_client_credentials_prompt_missing_client_id() {
        let cases: Vec<(&str, serde_json::Value)> = vec![
            ("absent", json!({})),
            ("empty", json!({"client_id": ""})),
            ("whitespace", json!({"client_id": "   "})),
        ];
        for (name, content) in cases {
            let captured: CapturedElicit = Arc::new(Mutex::new(None));
            let content_map: BTreeMap<String, serde_json::Value> =
                serde_json::from_value(content).expect("content object");
            let transport = OAuthTransport::new(
                test_client(),
                Some(client_creds_elicitation(
                    captured.clone(),
                    ElicitationResult {
                        action: ElicitationAction::Accept,
                        content: content_map,
                    },
                )),
                None,
                new_in_memory_token_store(),
                "https://mcp.example.test/mcp".to_string(),
                false,
                String::new(),
                None,
                None,
                None,
                Arc::new(NoopDriver),
            );

            let err = transport
                .resolve_client_credentials(
                    &Context::default(),
                    &AuthorizationServerMetadata::default(),
                    "https://example.test/cb",
                    None,
                    &[],
                )
                .await
                .expect_err("missing client_id must error");
            assert!(
                format!("{err:#}").contains("client_id"),
                "the error must mention the missing field ({name}); got: {err:#}"
            );
        }
    }

    /// Go `TestResolveClientCredentials_NoElicitationBridgeDefersAuth`
    /// (oauth_test.go:3117): with no elicitation callback wired up the
    /// fallback defers with the recognisable AuthorizationRequiredError
    /// (same contract as requestElicitation), so a non-interactive startup
    /// probe doesn't hard-fail.
    #[tokio::test]
    async fn resolve_client_credentials_no_elicitation_bridge_defers_auth() {
        let transport = OAuthTransport::new(
            test_client(),
            None,
            None,
            new_in_memory_token_store(),
            "https://mcp.example.test/mcp".to_string(),
            false,
            String::new(),
            None,
            None,
            None,
            Arc::new(NoopDriver),
        );

        let err = transport
            .resolve_client_credentials(
                &Context::default(),
                &AuthorizationServerMetadata::default(),
                "https://example.test/cb",
                None,
                &[],
            )
            .await
            .expect_err("expected an error");
        assert!(
            chain_has::<AuthorizationRequiredError>(&err),
            "a missing elicitation bridge must defer with AuthorizationRequiredError; got: {err:#}"
        );
    }

    /// Go `TestResolveClientCredentials_DCRSuccess_ScopeSelection`
    /// (oauth_test.go:3547): scope priority configured > challenge > PRM >
    /// absent. The DCR request must carry exactly the selected scopes (the
    /// scope field omitted entirely when none), and the returned scopes
    /// must equal what was sent.
    #[tokio::test]
    async fn resolve_client_credentials_dcr_success_scope_selection() {
        type ScopeCase<'a> = (Vec<String>, Vec<String>, Vec<String>, Option<&'a str>);
        let cases: Vec<ScopeCase> = vec![
            (
                vec!["read".to_string(), "write".to_string()],
                vec!["admin".to_string()],
                vec!["everything".to_string()],
                Some("read write"),
            ),
            (
                vec![],
                vec!["repo".to_string()],
                vec!["everything".to_string()],
                Some("repo"),
            ),
            (
                vec![],
                vec![],
                vec!["read".to_string(), "write".to_string()],
                Some("read write"),
            ),
            // scope omitted entirely when none of the three are available
            (vec![], vec![], vec![], None),
        ];
        for (configured, challenge_scopes, prm_scopes, want_scope) in cases {
            let got_body: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
            let gb = got_body.clone();
            let origin = spawn_router(axum::Router::new().fallback(any(move |body: Bytes| {
                let gb = gb.clone();
                async move {
                    *gb.lock().unwrap() = serde_json::from_slice(&body).ok();
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        r#"{"client_id":"registered-client-id"}"#,
                    )
                }
            })))
            .await;

            let oauth_config = if configured.is_empty() {
                None
            } else {
                Some(RemoteOAuthConfig {
                    scopes: configured.clone(),
                    ..Default::default()
                })
            };
            let transport = OAuthTransport::new(
                test_client(),
                None,
                None,
                new_in_memory_token_store(),
                "https://mcp.example.test/mcp".to_string(),
                false,
                String::new(),
                oauth_config,
                Some(OAuthHttpClient::from(allow_private())),
                None,
                Arc::new(NoopDriver),
            );

            let meta = AuthorizationServerMetadata {
                registration_endpoint: origin.clone(),
                ..Default::default()
            };
            let (client_id, _secret, scopes, _auth_method) = transport
                .resolve_client_credentials(
                    &Context::default(),
                    &meta,
                    "https://example.test/cb",
                    Some(&challenge_scopes),
                    &prm_scopes,
                )
                .await
                .expect("resolve_client_credentials");
            assert_eq!(client_id, "registered-client-id");

            let body = got_body.lock().unwrap().clone().expect("DCR body");
            match want_scope {
                None => {
                    assert!(
                        body.get("scope").is_none(),
                        "DCR request must omit the scope field entirely, not send it empty"
                    );
                    assert!(scopes.is_none());
                }
                Some(want) => {
                    assert_eq!(
                        body.get("scope").and_then(|v| v.as_str()),
                        Some(want),
                        "DCR request must carry the selected scopes"
                    );
                    let want_list: Vec<String> =
                        want.split_whitespace().map(str::to_string).collect();
                    assert_eq!(
                        scopes,
                        Some(want_list),
                        "resolve_client_credentials must return the exact scopes sent to the DCR request"
                    );
                }
            }
        }
    }

    // ---- Interactive flow driver tests (Go oauth_test.go + prm_test wave-2) ----

    /// Go `elicitCaptured`'s optional `replyFn` (oauth_test.go:1592): a
    /// test-supplied async responder, so handlers can block on channels,
    /// echo the elicited state, or record what they saw.
    type ElicitReplyFn = Box<
        dyn Fn(ElicitParams) -> BoxFuture<'static, ruagent_core::Result<ElicitationResult>>
            + Send
            + Sync,
    >;

    /// Go `elicitCaptured` (oauth_test.go:1585): records the elicitation
    /// request that the OAuth transport sent and lets the test reply with
    /// a chosen payload, mirroring what a real client would do.
    struct ElicitCaptured {
        req: Arc<Mutex<Option<ElicitParams>>>,
        reply: Arc<Mutex<Option<ElicitationResult>>>,
        reply_fn: Arc<Mutex<Option<ElicitReplyFn>>>,
    }

    impl ElicitCaptured {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                req: Arc::new(Mutex::new(None)),
                reply: Arc::new(Mutex::new(None)),
                reply_fn: Arc::new(Mutex::new(None)),
            })
        }

        /// The Go `capture.reply = ...` form (no `replyFn`).
        fn with_reply(reply: ElicitationResult) -> Arc<Self> {
            let c = Self::new();
            *c.reply.lock().unwrap() = Some(reply);
            c
        }

        /// Go `capture.handler`: records the request, then defers to
        /// `replyFn` when set, else answers with the fixed `reply`.
        fn handler(&self) -> ElicitationHandler {
            let req = self.req.clone();
            let reply = self.reply.clone();
            let reply_fn = self.reply_fn.clone();
            Arc::new(move |_ctx: Context, params: ElicitParams| {
                *req.lock().unwrap() = Some(params.clone());
                let custom = reply_fn.lock().unwrap().as_ref().map(|f| f(params));
                match custom {
                    Some(fut) => fut,
                    None => {
                        let result =
                            reply
                                .lock()
                                .unwrap()
                                .clone()
                                .unwrap_or_else(|| ElicitationResult {
                                    action: ElicitationAction::Decline,
                                    content: BTreeMap::new(),
                                });
                        Box::pin(async move { Ok(result) })
                    }
                }
            })
        }
    }

    /// `tools.ElicitationResult{Action: Accept, Content: ...}`.
    fn accept(content: serde_json::Value) -> ElicitationResult {
        ElicitationResult {
            action: ElicitationAction::Accept,
            content: serde_json::from_value(content).expect("content must be an object"),
        }
    }

    /// `tools.ElicitationResult{Action: Decline}`.
    fn decline() -> ElicitationResult {
        ElicitationResult {
            action: ElicitationAction::Decline,
            content: BTreeMap::new(),
        }
    }

    /// A `docker-agent/...` meta key from the elicitation payload.
    fn meta_str(params: &ElicitParams, key: &str) -> String {
        params
            .meta
            .as_ref()
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }

    fn query_param(u: &url::Url, key: &str) -> String {
        u.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    }

    /// Go `newUnmanagedTestTransport` (oauth_test.go:1607): builds an
    /// oauthTransport configured for the unmanaged flow and wires the
    /// supplied elicitation handler. Deviation: Go returns the paired
    /// *remoteMCPClient too and reads its tokenStore; here the flow driver
    /// is the production [`RuntimeFlowDriver`] (these tests exercise the
    /// drivers end-to-end) and the store is returned directly.
    fn new_unmanaged_test_transport(
        base_url: &str,
        redirect_uri: &str,
        capture: &Arc<ElicitCaptured>,
    ) -> (OAuthTransport, Arc<dyn OAuthTokenStore>) {
        let store = new_in_memory_token_store();
        let transport = OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store.clone(),
            base_url.to_string(),
            false,
            redirect_uri.to_string(),
            None,
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        );
        (transport, store)
    }

    /// Go `unmanagedOAuthTestServer` (oauth_test.go:1526): stands up a test
    /// server that emulates both the MCP server (returns 401 +
    /// WWW-Authenticate) and the authorization server (metadata + DCR +
    /// token endpoint) at known paths.
    struct UnmanagedOAuthTestServer {
        origin: String,
        token_calls: Arc<AtomicI32>,
        last_form: Arc<Mutex<Option<BTreeMap<String, String>>>>,
        last_auth: Arc<Mutex<Option<String>>>,
        prm_headers: Arc<Mutex<Option<HeaderMap>>>,
    }

    async fn new_unmanaged_oauth_test_server() -> UnmanagedOAuthTestServer {
        let token_calls = Arc::new(AtomicI32::new(0));
        let last_form = Arc::new(Mutex::new(None));
        let last_auth = Arc::new(Mutex::new(None));
        let prm_headers = Arc::new(Mutex::new(None));
        let (tc, lf, la, ph) = (
            token_calls.clone(),
            last_form.clone(),
            last_auth.clone(),
            prm_headers.clone(),
        );

        let origin = spawn_router_with_origin(move |origin| {
            let tc = tc.clone();
            let lf = lf.clone();
            let la = la.clone();
            let ph = ph.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            let mcp_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move |headers: HeaderMap| {
                        let prm_origin = prm_origin.clone();
                        let ph = ph.clone();
                        async move {
                            *ph.lock().unwrap() = Some(headers);
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                    "registration_endpoint": format!("{as_origin}/register"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/openid-configuration",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route("/register", post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "client_id": "registered-client-id",
                            "client_secret": "registered-secret",
                        })),
                    )
                }))
                .route("/token", post(move |headers: HeaderMap, body: Bytes| {
                    let tc = tc.clone();
                    let lf = lf.clone();
                    let la = la.clone();
                    async move {
                        tc.fetch_add(1, Ordering::SeqCst);
                        *lf.lock().unwrap() = Some(parse_form(&String::from_utf8_lossy(&body)));
                        *la.lock().unwrap() = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "exchanged-at",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "refresh_token": "refresh-tok",
                            })),
                        )
                    }
                }))
                // The MCP endpoint at "/" returns 401 until a Bearer header
                // is present.
                .fallback(any(move |headers: HeaderMap| {
                    let mcp_origin = mcp_origin.clone();
                    async move {
                        if headers
                            .get(header::AUTHORIZATION)
                            .is_some_and(|v| !v.as_bytes().is_empty())
                        {
                            return StatusCode::OK.into_response();
                        }
                        (
                            StatusCode::UNAUTHORIZED,
                            [
                                (
                                    header::WWW_AUTHENTICATE,
                                    format!(
                                        r#"Bearer resource="{mcp_origin}/.well-known/oauth-protected-resource""#
                                    ),
                                ),
                            ],
                            "",
                        )
                            .into_response()
                    }
                }))
        })
        .await;

        UnmanagedOAuthTestServer {
            origin,
            token_calls,
            last_form,
            last_auth,
            prm_headers,
        }
    }

    /// Go `deliverFakeCallback` (oauth_test.go:3829): simulates the browser
    /// completing the authorization consent screen and being redirected back
    /// to the local loopback callback server: it extracts redirect_uri and
    /// state from authURL and issues the callback request itself, standing
    /// in for the human + IdP round trip.
    async fn deliver_fake_callback(auth_url: &str, code: &str) {
        let parsed = url::Url::parse(auth_url).unwrap();
        let redirect_uri = query_param(&parsed, "redirect_uri");
        assert!(
            !redirect_uri.is_empty(),
            "authorize URL must carry redirect_uri"
        );
        let state = query_param(&parsed, "state");
        assert!(!state.is_empty(), "authorize URL must carry state");

        let mut cb = url::Url::parse(&redirect_uri).unwrap();
        {
            let mut q = cb.query_pairs_mut();
            q.append_pair("code", code);
            q.append_pair("state", &state);
        }

        let resp = reqwest::get(cb.as_str()).await.unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::OK,
            "fake OAuth callback must be accepted"
        );
    }

    /// Go `TestOAuthTransportCoalescesConcurrentAuthorization`
    /// (oauth_test.go:1158): concurrent first-contact round-trips must
    /// coalesce into ONE elicitation; the second request queues behind the
    /// first flow and rides the stored token.
    ///
    /// Deviation: Go's fake `roundTripFunc` base becomes a real axum
    /// stand-in for the MCP endpoint (the Rust base is a concrete
    /// reqwest::Client — house deviation), serving the same
    /// 401-then-200-on-`Bearer token` contract.
    #[tokio::test]
    async fn oauth_transport_coalesces_concurrent_authorization() {
        // The authorization server: PRM at /resource and AS metadata.
        let auth_srv = spawn_router_with_origin(|origin| {
            let prm = origin.clone();
            let as_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/resource",
                    get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": "http://mcp.example.test/mcp",
                                    "authorization_servers": [prm],
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                })),
                            )
                        }
                    }),
                )
        })
        .await;

        let elicitation_calls = Arc::new(AtomicI32::new(0));
        let unauthenticated_requests = Arc::new(AtomicI32::new(0));
        let authenticated_requests = Arc::new(AtomicI32::new(0));

        // Go's enteredElicitation/finishElicitation close-broadcasts as
        // take-once oneshot slots (each is signalled by exactly one
        // handler call / test action).
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
        let finish = Arc::new(Mutex::new(Some(finish_rx)));

        let elicitation: ElicitationHandler = {
            let ec = elicitation_calls.clone();
            let entered = entered.clone();
            let finish = finish.clone();
            Arc::new(move |_ctx: Context, _params: ElicitParams| {
                let ec = ec.clone();
                let entered = entered.clone();
                let finish = finish.clone();
                Box::pin(async move {
                    if ec.fetch_add(1, Ordering::SeqCst) == 0 {
                        let tx = entered.lock().unwrap().take();
                        if let Some(tx) = tx {
                            let _ = tx.send(());
                        }
                    }
                    // Go: <-finishElicitation — the test releases the
                    // handler by sending on the slot.
                    let rx = finish.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    Ok(accept(json!({
                        "access_token": "token",
                        "token_type": "Bearer",
                    })))
                })
            })
        };

        let ur = unauthenticated_requests.clone();
        let ar = authenticated_requests.clone();
        let mcp_app = axum::Router::new().fallback(any(move |headers: HeaderMap| {
            let ur = ur.clone();
            let ar = ar.clone();
            let auth_srv = auth_srv.clone();
            async move {
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer token")
                {
                    ar.fetch_add(1, Ordering::SeqCst);
                    return (StatusCode::OK, "ok").into_response();
                }
                ur.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::UNAUTHORIZED,
                    [(
                        header::WWW_AUTHENTICATE,
                        format!(r#"Bearer resource="{auth_srv}/resource""#),
                    )],
                    "unauthorized",
                )
                    .into_response()
            }
        }));
        let mcp_origin = spawn_router(mcp_app).await;

        let store = new_in_memory_token_store();
        let transport = Arc::new(OAuthTransport::new(
            allow_private(),
            Some(elicitation),
            None,
            store,
            mcp_origin.clone(),
            false,
            String::new(),
            None,
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        ));

        let t1 = {
            let transport = transport.clone();
            let url = mcp_origin.clone();
            tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&Context::default(), req)
                    .await
                    .map(|r| r.status())
            })
        };

        tokio::time::timeout(Duration::from_secs(1), entered_rx)
            .await
            .expect("first request did not enter OAuth elicitation")
            .expect("entered channel closed unexpectedly");

        let t2 = {
            let transport = transport.clone();
            let url = mcp_origin.clone();
            tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&Context::default(), req)
                    .await
                    .map(|r| r.status())
            })
        };

        // Go require.Eventually: the second request must reach the 401 path
        // (and queue behind the first flow) before the elicitation is
        // released.
        let deadline = Instant::now() + Duration::from_secs(1);
        while unauthenticated_requests.load(Ordering::SeqCst) < 2 {
            assert!(
                Instant::now() < deadline,
                "second request did not reach 401 path"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let _ = finish_tx.send(());

        for t in [t1, t2] {
            let status = tokio::time::timeout(Duration::from_secs(10), t)
                .await
                .expect("round-trip did not complete")
                .expect("join failed")
                .expect("RoundTrip returned an error");
            assert_eq!(status, reqwest::StatusCode::OK);
        }

        assert_eq!(
            elicitation_calls.load(Ordering::SeqCst),
            1,
            "elicitation calls = 1, want 1"
        );
        assert_eq!(
            authenticated_requests.load(Ordering::SeqCst),
            2,
            "authenticated retry requests = 2, want 2"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_ExchangesCodeForToken`
    /// (oauth_test.go:1634): the docker-agent-driven branch end-to-end —
    /// the elicitation carries authorize_url + state, the client replies
    /// {code, state}, and docker-agent exchanges the code at the token
    /// endpoint with the DCR-issued credentials (client_secret_basic).
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_exchanges_code_for_token() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let capture = ElicitCaptured::new();
        *capture.reply_fn.lock().unwrap() = Some(Box::new(|params: ElicitParams| {
            // Echo the state docker-agent sent us, simulating a real OAuth
            // callback round-trip.
            let state = meta_str(&params, "docker-agent/state");
            Box::pin(async move { Ok(accept(json!({"code": "abc", "state": state}))) })
        }));
        let (transport, store) = new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);

        let req = mcp_request(&srv.origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        // Verify the elicitation carried the new fields.
        let elicitation_req = capture
            .req
            .lock()
            .unwrap()
            .clone()
            .expect("elicitation recorded");
        let meta = elicitation_req.meta.expect("elicitation must carry meta");
        assert_eq!(
            meta.get("docker-agent/type").and_then(|v| v.as_str()),
            Some("oauth_flow")
        );
        assert_eq!(
            meta.get("docker-agent/server_url").and_then(|v| v.as_str()),
            Some(srv.origin.as_str())
        );
        let authorize_url = meta
            .get("docker-agent/authorize_url")
            .and_then(|v| v.as_str())
            .expect("drive-flow elicitation must include docker-agent/authorize_url");
        assert!(
            !authorize_url.is_empty(),
            "drive-flow elicitation must include docker-agent/authorize_url"
        );
        let authorize = url::Url::parse(authorize_url).unwrap();
        assert_eq!(
            query_param(&authorize, "redirect_uri"),
            REDIRECT_URI,
            "the authorize URL must carry the configured redirect URI"
        );
        let state = meta
            .get("docker-agent/state")
            .and_then(|v| v.as_str())
            .expect("drive-flow elicitation must include docker-agent/state");
        assert!(
            !state.is_empty(),
            "drive-flow elicitation must include docker-agent/state"
        );

        // Verify docker-agent exchanged the code (not the client).
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            1,
            "token endpoint must be hit exactly once"
        );
        let form = srv
            .last_form
            .lock()
            .unwrap()
            .clone()
            .expect("token form recorded");
        assert_eq!(
            form.get("grant_type").map(String::as_str),
            Some("authorization_code")
        );
        assert_eq!(form.get("code").map(String::as_str), Some("abc"));
        assert_eq!(
            form.get("redirect_uri").map(String::as_str),
            Some(REDIRECT_URI),
            "redirect_uri sent at /token must match the one used at /authorize per RFC 6749 §4.1.3"
        );
        assert!(
            form.get("client_id").is_none_or(String::is_empty),
            "client credentials must go in the Basic auth header, not the form"
        );
        assert!(
            form.get("client_secret").is_none_or(String::is_empty),
            "client credentials must go in the Basic auth header, not the form"
        );
        assert_eq!(
            srv.last_auth.lock().unwrap().clone(),
            Some(format!(
                "Basic {}",
                STANDARD.encode("registered-client-id:registered-secret")
            )),
            "client_secret_basic: credentials ride in the Authorization header"
        );
        assert!(
            form.get("code_verifier").is_some_and(|v| !v.is_empty()),
            "PKCE verifier must be sent at exchange"
        );

        // Verify the token landed in the store with the credentials stamped
        // on (for silent refresh later).
        let tok = store.get_token(&srv.origin).expect("stored token");
        assert_eq!(tok.access_token, "exchanged-at");
        assert_eq!(tok.refresh_token, "refresh-tok");
        assert_eq!(tok.client_id, "registered-client-id");
        assert_eq!(tok.client_secret, "registered-secret");
        assert_eq!(tok.token_endpoint_auth_method, "client_secret_basic");
        assert_eq!(tok.auth_server, srv.origin);
    }

    /// Go `TestInitialize_CustomHeadersReachOAuthDiscovery`
    /// (oauth_test.go:1706): configured custom headers must reach the
    /// protected-resource-metadata discovery request (Grafana Cloud scopes
    /// the OAuth flow to the right instance via X-Grafana-URL; issue #3148).
    ///
    /// Deviation: Go drives the real Initialize → createHTTPClient path;
    /// the Rust production wiring for custom headers on the OAuth channel
    /// (creator.rs) is still staged, so this drives round_trip against a
    /// transport whose oauth_http_client is the host-scoped header client
    /// the production wiring will use.
    #[tokio::test]
    async fn initialize_custom_headers_reach_oauth_discovery() {
        let srv = new_unmanaged_oauth_test_server().await;

        let headers: BTreeMap<String, String> = [(
            "X-Grafana-URL".to_string(),
            "https://instance.grafana.net/".to_string(),
        )]
        .into();
        let resolver: OAuthHeaderResolver = Arc::new({
            let headers = headers.clone();
            move || {
                let headers = headers.clone();
                Box::pin(async move { headers })
            }
        });
        let oauth_http = client_with_headers(&srv.origin, &headers, true, resolver);

        // Decline the OAuth elicitation: the unmanaged flow reaches the
        // protected-resource-metadata discovery request (which carries the
        // header) before the elicitation, so declining lets the round-trip
        // fail promptly while still exercising the discovery request.
        let capture = ElicitCaptured::with_reply(decline());
        let store = new_in_memory_token_store();
        let transport = OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store,
            srv.origin.clone(),
            false,
            String::new(),
            None,
            Some(oauth_http),
            None,
            Arc::new(RuntimeFlowDriver),
        );

        let req = mcp_request(&srv.origin);
        let err = transport
            .round_trip(&Context::default(), req)
            .await
            .expect_err("the round-trip should fail after the OAuth elicitation is declined");
        assert!(
            chain_has::<OAuthDeclinedError>(&err),
            "declined elicitation must surface as OAuthDeclinedError; got: {err:#}"
        );

        let prm_headers = srv
            .prm_headers
            .lock()
            .unwrap()
            .clone()
            .expect("protected-resource-metadata endpoint was never hit during the OAuth flow");
        assert_eq!(
            prm_headers
                .get("X-Grafana-URL")
                .and_then(|v| v.to_str().ok()),
            Some("https://instance.grafana.net/"),
            "the configured header must reach the protected-resource-metadata discovery request (issue #3148)"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_ElicitationDeclineReturnsSentinel`
    /// (oauth_test.go:1742): when the user dismisses the host's
    /// Authentication Request dialog (action=decline), the OAuth
    /// round-trip surfaces a recognisable OAuthDeclinedError carrying the
    /// server URL, NOT a generic error.
    #[tokio::test]
    async fn unmanaged_oauth_flow_elicitation_decline_returns_sentinel() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let capture = ElicitCaptured::with_reply(decline());
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);

        let req = mcp_request(&srv.origin);
        let rt_err = transport
            .round_trip(&Context::default(), req)
            .await
            .expect_err("a declined flow must fail the round-trip");
        assert!(
            chain_has::<OAuthDeclinedError>(&rt_err),
            "declined elicitation must surface as IsOAuthDeclined so the catalog can short-circuit the retry loop; got: {rt_err:#}"
        );
        let declined =
            chain_find::<OAuthDeclinedError>(&rt_err).expect("OAuthDeclinedError in chain");
        assert_eq!(
            declined.url, srv.origin,
            "the sentinel must carry the server URL so callers can correlate it back to a catalog entry"
        );
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit when the user declined the authorization"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_ElicitationDeclineLatchesAgainstConcurrentRoundTrips`
    /// (oauth_test.go:1789): concurrent round-trips must all surface the
    /// decline, with exactly ONE elicitation dialog — the queued requests
    /// observe the latched decline and short-circuit.
    #[tokio::test]
    async fn unmanaged_oauth_flow_elicitation_decline_latches_against_concurrent_round_trips() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        const CONCURRENT_ROUND_TRIPS: i32 = 4;

        let elicitation_count = Arc::new(AtomicI32::new(0));
        let capture = ElicitCaptured::new();
        {
            let ec = elicitation_count.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |_params: ElicitParams| {
                ec.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { Ok(decline()) })
            }));
        }
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);
        let transport = Arc::new(transport);

        let mut handles = Vec::new();
        for _ in 0..CONCURRENT_ROUND_TRIPS {
            let transport = transport.clone();
            let url = srv.origin.clone();
            handles.push(tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&Context::default(), req)
                    .await
                    .map(|r| r.status())
            }));
        }

        for handle in handles {
            let out = tokio::time::timeout(Duration::from_secs(10), handle)
                .await
                .expect("timeout waiting for concurrent OAuth round-trips to complete");
            let rt_err = out
                .expect("join failed")
                .expect_err("every concurrent roundtrip must fail after the user declined");
            assert!(
                chain_has::<OAuthDeclinedError>(&rt_err),
                "every concurrent roundtrip must surface IsOAuthDeclined after the user declined; got: {rt_err:#}"
            );
        }

        assert_eq!(
            elicitation_count.load(Ordering::SeqCst),
            1,
            "exactly one elicitation must be sent: subsequent queued roundtrips must observe the latched decline state and short-circuit before opening a new dialog"
        );
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit when the user declined"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_RejectsStateMismatch`
    /// (oauth_test.go:1851): the CSRF check — a reply whose `state` doesn't
    /// match the generated one aborts WITHOUT calling the token endpoint.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_rejects_state_mismatch() {
        let srv = new_unmanaged_oauth_test_server().await;

        let capture = ElicitCaptured::with_reply(accept(json!({
            "code": "abc",
            "state": "i-made-this-up",
        })));
        let (transport, _store) =
            new_unmanaged_test_transport(&srv.origin, "https://example.test/oauth/cb", &capture);

        let req = mcp_request(&srv.origin);
        let rt_err = transport
            .round_trip(&Context::default(), req)
            .await
            .expect_err("state mismatch must fail the round-trip");
        assert!(
            rt_err.to_string().contains("state mismatch"),
            "expected a state-mismatch error, got: {rt_err:#}"
        );
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must not be hit on state mismatch"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_AcceptsLegacyAccessTokenReply`
    /// (oauth_test.go:1886): a client that does the exchange itself anyway
    /// (returning {access_token, …}) on the driven path — the legacy reply
    /// shape is still honored; no /token request from docker-agent.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_accepts_legacy_access_token_reply() {
        let srv = new_unmanaged_oauth_test_server().await;

        let capture = ElicitCaptured::with_reply(accept(json!({
            "access_token": "client-provided-at",
            "token_type": "Bearer",
            "refresh_token": "client-provided-refresh",
        })));
        let (transport, store) =
            new_unmanaged_test_transport(&srv.origin, "https://example.test/oauth/cb", &capture);

        let req = mcp_request(&srv.origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "docker-agent must not exchange when the client supplied a ready token"
        );

        let tok = store.get_token(&srv.origin).expect("stored token");
        assert_eq!(tok.access_token, "client-provided-at");
        assert_eq!(tok.refresh_token, "client-provided-refresh");
    }

    /// Go `TestUnmanagedOAuthFlow_LegacyMode_NoAuthorizeURLInElicitation`
    /// (oauth_test.go:1925): with no redirect URI configured, the
    /// elicitation does NOT include authorize_url/state; the client returns
    /// an access token and docker-agent stores it directly.
    #[tokio::test]
    async fn unmanaged_oauth_flow_legacy_mode_no_authorize_url_in_elicitation() {
        let srv = new_unmanaged_oauth_test_server().await;

        let capture = ElicitCaptured::with_reply(accept(json!({
            "access_token": "legacy-at",
            "token_type": "Bearer",
        })));
        // Empty redirect URI → legacy client-driven mode.
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, "", &capture);

        let req = mcp_request(&srv.origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        let elicitation_req = capture
            .req
            .lock()
            .unwrap()
            .clone()
            .expect("elicitation recorded");
        let meta = elicitation_req.meta.expect("elicitation must carry meta");
        assert!(
            meta.get("docker-agent/authorize_url").is_none(),
            "legacy unmanaged flow must not include docker-agent/authorize_url"
        );
        assert!(
            meta.get("docker-agent/state").is_none(),
            "legacy unmanaged flow must not include docker-agent/state"
        );
        // resource_metadata is still surfaced so the client can do its own
        // DCR if desired.
        assert!(meta.get("resource_metadata").is_some());
    }

    /// Go `TestUnmanagedOAuthFlow_LegacyMode_RejectsCodeStateReply`
    /// (oauth_test.go:1965): a client sending {code, state} despite no
    /// authorize URL having been emitted is rejected — there is no PKCE
    /// verifier or credentials to exchange with.
    #[tokio::test]
    async fn unmanaged_oauth_flow_legacy_mode_rejects_code_state_reply() {
        let srv = new_unmanaged_oauth_test_server().await;

        let capture = ElicitCaptured::with_reply(accept(json!({
            "code": "abc",
            "state": "xyz",
        })));
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, "", &capture);

        let req = mcp_request(&srv.origin);
        let rt_err = transport
            .round_trip(&Context::default(), req)
            .await
            .expect_err("legacy mode must reject a {code, state} reply");
        assert!(
            rt_err
                .to_string()
                .contains("no redirect URI was configured"),
            "expected the no-redirect-URI error, got: {rt_err:#}"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_AcceptsDirectCallback`
    /// (oauth_test.go:2000): the out-of-band path — the elicitation never
    /// replies (the client is a thin courier); the pending-OAuth registry
    /// delivers {code, state} directly into the waiting flow, which then
    /// exchanges the code at the token endpoint.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_accepts_direct_callback() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        // Block the elicitation handler indefinitely (until the test drops
        // the sender below). This simulates an embedder that never sends a
        // ResumeElicitation -- the deeplink relay goes straight to
        // /api/mcp-oauth/callback instead.
        let (can_return_tx, can_return_rx) = tokio::sync::oneshot::channel::<()>();
        let can_return = Arc::new(Mutex::new(Some(can_return_rx)));
        let (state_tx, mut state_rx) = mpsc::channel::<String>(1);
        let capture = ElicitCaptured::new();
        {
            let state_tx = state_tx.clone();
            let can_return = can_return.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |params: ElicitParams| {
                let state_tx = state_tx.clone();
                let can_return = can_return.clone();
                Box::pin(async move {
                    let state = meta_str(&params, "docker-agent/state");
                    let _ = state_tx.send(state).await;
                    // Go: <-elicitationCanReturn — dropping the sender at
                    // test teardown releases the handler, mirroring Go's
                    // `defer close(elicitationCanReturn)`.
                    let rx = can_return.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    // This return value should be unreachable because the
                    // direct callback wins first and cancels the
                    // elicitation context. The real-world client's
                    // elicitation request returns ctx.Err() in that case;
                    // we mirror that with a decline so a bug that would
                    // otherwise consume this reply path is obvious in
                    // tests.
                    Ok(decline())
                })
            }));
        }
        let _can_return_tx = can_return_tx;
        let (transport, store) = new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);

        // Run the OAuth flow on a separate task; the main test task will
        // deliver the callback once the elicitation has been observed.
        let transport = Arc::new(transport);
        let rt_ch = {
            let transport = transport.clone();
            let url = srv.origin.clone();
            tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&Context::default(), req)
                    .await
                    .map(|r| r.status())
            })
        };

        // Wait for the elicitation to be sent (so we know the registry has
        // a waiter), then deliver the callback out of band.
        let state = tokio::time::timeout(Duration::from_secs(5), state_rx.recv())
            .await
            .expect("timeout waiting for elicitation to be sent")
            .expect("state channel closed unexpectedly");
        assert!(!state.is_empty());
        deliver_pending_oauth_callback(
            &state,
            PendingOAuthCallback {
                code: "abc".to_string(),
                error: String::new(),
                err_desc: String::new(),
            },
        )
        .expect("delivering the callback to the waiting flow");

        let status = tokio::time::timeout(Duration::from_secs(5), rt_ch)
            .await
            .expect("timeout waiting for OAuth flow to complete after direct callback")
            .expect("join failed")
            .expect("round_trip returned an error");
        assert_eq!(status, reqwest::StatusCode::OK);

        // Verify the same token-endpoint contract as the regular drive-flow.
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            1,
            "token endpoint must be hit exactly once"
        );
        let form = srv
            .last_form
            .lock()
            .unwrap()
            .clone()
            .expect("token form recorded");
        assert_eq!(form.get("code").map(String::as_str), Some("abc"));
        assert_eq!(
            form.get("redirect_uri").map(String::as_str),
            Some(REDIRECT_URI)
        );
        assert!(
            form.get("code_verifier").is_some_and(|v| !v.is_empty()),
            "PKCE verifier must be sent at exchange"
        );

        let tok = store.get_token(&srv.origin).expect("stored token");
        assert_eq!(tok.access_token, "exchanged-at");
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_DirectCallbackError`
    /// (oauth_test.go:2086): an OAuth error (user denied consent) relayed
    /// via the direct-callback path aborts the flow cleanly without hitting
    /// the token endpoint.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_direct_callback_error() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let (can_return_tx, can_return_rx) = tokio::sync::oneshot::channel::<()>();
        let can_return = Arc::new(Mutex::new(Some(can_return_rx)));
        let (state_tx, mut state_rx) = mpsc::channel::<String>(1);
        let capture = ElicitCaptured::new();
        {
            let state_tx = state_tx.clone();
            let can_return = can_return.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |params: ElicitParams| {
                let state_tx = state_tx.clone();
                let can_return = can_return.clone();
                Box::pin(async move {
                    let state = meta_str(&params, "docker-agent/state");
                    let _ = state_tx.send(state).await;
                    let rx = can_return.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    Ok(decline())
                })
            }));
        }
        let _can_return_tx = can_return_tx;
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);

        let transport = Arc::new(transport);
        let rt_ch = {
            let transport = transport.clone();
            let url = srv.origin.clone();
            tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&Context::default(), req)
                    .await
                    .map(|r| r.status())
            })
        };

        let state = tokio::time::timeout(Duration::from_secs(5), state_rx.recv())
            .await
            .expect("timeout waiting for elicitation to be sent")
            .expect("state channel closed unexpectedly");
        deliver_pending_oauth_callback(
            &state,
            PendingOAuthCallback {
                code: String::new(),
                error: "access_denied".to_string(),
                err_desc: "user declined".to_string(),
            },
        )
        .expect("delivering the callback to the waiting flow");

        let rt_err = tokio::time::timeout(Duration::from_secs(5), rt_ch)
            .await
            .expect("timeout waiting for OAuth flow to abort after direct callback error")
            .expect("join failed")
            .expect_err("a callback-carried error must fail the round-trip");
        let msg = rt_err.to_string();
        assert!(
            msg.contains("access_denied"),
            "expected access_denied, got: {msg}"
        );
        assert!(
            msg.contains("user declined"),
            "expected user declined, got: {msg}"
        );
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit when the callback carries an error"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_AbortsOnParentCtxCancellation`
    /// (oauth_test.go:2156): user-initiated cancellation of the in-progress
    /// agent run propagates through the OAuth select even though the local
    /// ctx has been detached from its parent by clientConnector.Connect's
    /// context.WithoutCancel — the flow returns the parent's cancellation
    /// error so the agent loop can complete cleanly.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_aborts_on_parent_ctx_cancellation() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let (can_return_tx, can_return_rx) = tokio::sync::oneshot::channel::<()>();
        let can_return = Arc::new(Mutex::new(Some(can_return_rx)));
        let capture = ElicitCaptured::new();
        {
            let can_return = can_return.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |_params: ElicitParams| {
                let can_return = can_return.clone();
                Box::pin(async move {
                    // Go: <-elicitationCanReturn — released when the test
                    // drops the sender at teardown.
                    let rx = can_return.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    Ok(decline())
                })
            }));
        }
        let _can_return_tx = can_return_tx;
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);

        // Mirror what clientConnector.Connect sets up: a cancellable parent
        // ctx, then a detached ctx that carries the parent as a value.
        let parent = Context::background();
        let request_ctx = with_cancellable_parent(&parent.without_cancel(), &parent);

        let transport = Arc::new(transport);
        let rt_ch = {
            let transport = transport.clone();
            let url = srv.origin.clone();
            tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&request_ctx, req)
                    .await
                    .map(|r| r.status())
            })
        };

        // Wait for the OAuth flow to enter its blocking select (i.e. the
        // elicitation is out), then cancel the parent.
        let deadline = Instant::now() + Duration::from_secs(5);
        while capture.req.lock().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "timeout waiting for elicitation to be sent"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        parent.cancel.cancel();

        let rt_err = tokio::time::timeout(Duration::from_secs(5), rt_ch)
            .await
            .expect("OAuth flow did not abort after parent ctx cancellation")
            .expect("join failed")
            .expect_err("the flow must fail after parent cancellation");
        // Go: require.ErrorIs(rtErr, context.Canceled).
        assert!(
            rt_err.chain().any(|l| l.is::<lifecycle::Error>()),
            "OAuth flow must return the parent's ctx error so the agent loop sees a cancellable error; got: {rt_err:#}"
        );
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit when the parent ctx is cancelled before any callback"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_TimesOutWhenNoReplyArrives`
    /// (oauth_test.go:2227): the per-flow deadline releases the streaming
    /// lock even when the MCP client disconnects silently and never
    /// produces an elicitation reply.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_times_out_when_no_reply_arrives() {
        let srv = new_unmanaged_oauth_test_server().await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let capture = ElicitCaptured::new();
        // Block until the test's ctx is cancelled (after the roundtrip has
        // returned). This emulates a silent client disconnect:
        // requestElicitation honors its ctx and returns when elicCtx hits
        // its deadline.
        *capture.reply_fn.lock().unwrap() = Some(Box::new(|_params: ElicitParams| {
            Box::pin(async {
                std::future::pending::<()>().await;
                Ok(decline())
            })
        }));
        let (mut transport, _store) =
            new_unmanaged_test_transport(&srv.origin, REDIRECT_URI, &capture);
        // Short per-transport wait so the timeout fires quickly; no global
        // mutation, so this test stays parallel-safe.
        transport.wait_timeout = Some(Duration::from_millis(200));

        let req = mcp_request(&srv.origin);
        let rt_err = transport
            .round_trip(&Context::default(), req)
            .await
            .expect_err("the flow must time out");
        let msg = rt_err.to_string();
        assert!(
            msg.contains("timed out") || msg.contains("context deadline exceeded"),
            "expected timeout error, got: {msg}"
        );
        assert_eq!(
            srv.token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit on timeout"
        );
    }

    /// Go `TestRoundTrip_FirstContact401Unchanged` (oauth_test.go:2567):
    /// regression guard — when no token is stored (first-contact), the
    /// transport must take the existing interactive OAuth flow unchanged;
    /// it must NOT treat the first-contact 401 as an invalid_token
    /// rejection.
    #[tokio::test]
    async fn round_trip_first_contact_401_unchanged() {
        let srv = new_unmanaged_oauth_test_server().await;

        let elicitation_calls = Arc::new(AtomicI32::new(0));
        let capture = ElicitCaptured::new();
        {
            let ec = elicitation_calls.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |_params: ElicitParams| {
                ec.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    Ok(accept(json!({
                        "access_token": "first-at",
                        "token_type": "Bearer",
                    })))
                })
            }));
        }
        let (transport, _store) = new_unmanaged_test_transport(&srv.origin, "", &capture);
        // No pre-stored token → first-contact path.

        let req = mcp_request(&srv.origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            elicitation_calls.load(Ordering::SeqCst),
            1,
            "first-contact must go through the interactive OAuth flow"
        );
        // Token endpoint was NOT hit for first-contact (client supplied the
        // token directly).
        assert_eq!(srv.token_calls.load(Ordering::SeqCst), 0);
    }

    /// Go `TestRoundTrip_ConcurrentInvalidToken_NoRefresh_StickyDecline`
    /// (oauth_test.go:2715): a stored token WITHOUT a refresh token, a
    /// server that always answers invalid_token, and a user who declines —
    /// all N concurrent round-trips must surface OAuthDeclinedError with
    /// exactly one elicitation dialog and zero token-endpoint calls.
    #[tokio::test]
    async fn round_trip_concurrent_invalid_token_no_refresh_sticky_decline() {
        let token_calls = Arc::new(AtomicI32::new(0));
        let tc = token_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let tc = tc.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        let prm_origin = prm_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/token",
                    post(move || {
                        let tc = tc.clone();
                        async move {
                            tc.fetch_add(1, Ordering::SeqCst);
                            StatusCode::BAD_REQUEST
                        }
                    }),
                )
                .fallback(any(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        [
                            (
                                header::WWW_AUTHENTICATE,
                                r#"Bearer realm="test", error="invalid_token""#,
                            ),
                            (header::CONTENT_TYPE, "application/json"),
                        ],
                        r#"{"error":"invalid_token"}"#,
                    )
                }))
        })
        .await;

        // Token without a refresh_token: no silent refresh, must fall back
        // to interactive OAuth.
        let store = new_in_memory_token_store();
        store
            .store_token(
                &origin,
                &OAuthToken {
                    access_token: "old-at".to_string(),
                    token_type: "Bearer".to_string(),
                    // No RefreshToken.
                    expires_at: Some(oauthflow::now_epoch_secs() + 3600.0),
                    auth_server: origin.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        let elicitation_count = Arc::new(AtomicI32::new(0));
        let capture = ElicitCaptured::new();
        {
            let ec = elicitation_count.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |_params: ElicitParams| {
                ec.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { Ok(decline()) })
            }));
        }

        let transport = Arc::new(OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store,
            origin.clone(),
            false,
            String::new(),
            None,
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        ));

        const N: i32 = 5;
        let mut handles = Vec::new();
        for _ in 0..N {
            let transport = transport.clone();
            let url = origin.clone();
            handles.push(tokio::spawn(async move {
                let req = mcp_request(&url);
                transport
                    .round_trip(&Context::default(), req)
                    .await
                    .map(|r| r.status())
            }));
        }

        for handle in handles {
            let out = tokio::time::timeout(Duration::from_secs(10), handle)
                .await
                .expect("timeout waiting for concurrent round-trips to complete");
            let rt_err = out
                .expect("join failed")
                .expect_err("concurrent request must fail after the decline");
            assert!(
                chain_has::<OAuthDeclinedError>(&rt_err),
                "all concurrent requests must surface OAuthDeclinedError after the user declined; got: {rt_err:#}"
            );
        }

        assert_eq!(
            elicitation_count.load(Ordering::SeqCst),
            1,
            "sticky-decline must ensure exactly one elicitation dialog is shown"
        );
        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit: no refresh token exists"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_NoDCR_UsesPromptedCredentials`
    /// (oauth_test.go:3137): with no registration endpoint advertised, the
    /// driven unmanaged flow falls back to prompting for client credentials,
    /// then completes the OAuth dance with them (form-encoded exchange).
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_no_dcr_uses_prompted_credentials() {
        let token_form = Arc::new(Mutex::new(None::<BTreeMap<String, String>>));
        let tf = token_form.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let tf = tf.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            let mcp_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        let prm_origin = prm_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                })),
                            )
                        }
                    }),
                )
                // Metadata WITHOUT a registration endpoint: DCR is
                // unsupported.
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/openid-configuration",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route("/token", post(move |body: Bytes| {
                    let tf = tf.clone();
                    async move {
                        *tf.lock().unwrap() = Some(parse_form(&String::from_utf8_lossy(&body)));
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "exchanged-at",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                            })),
                        )
                    }
                }))
                .fallback(any(move |headers: HeaderMap| {
                    let mcp_origin = mcp_origin.clone();
                    async move {
                        if headers
                            .get(header::AUTHORIZATION)
                            .is_some_and(|v| !v.as_bytes().is_empty())
                        {
                            return StatusCode::OK.into_response();
                        }
                        (
                            StatusCode::UNAUTHORIZED,
                            [
                                (
                                    header::WWW_AUTHENTICATE,
                                    format!(
                                        r#"Bearer resource="{mcp_origin}/.well-known/oauth-protected-resource""#
                                    ),
                                ),
                            ],
                            "",
                        )
                            .into_response()
                    }
                }))
        })
        .await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let capture = ElicitCaptured::new();
        let creds_prompted = Arc::new(AtomicI32::new(0));
        {
            let creds_prompted = creds_prompted.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |params: ElicitParams| {
                let creds_prompted = creds_prompted.clone();
                Box::pin(async move {
                    // First elicitation asks for client credentials, second
                    // runs the OAuth flow itself.
                    if meta_str(&params, "docker-agent/type") == "oauth_client_credentials" {
                        creds_prompted.fetch_add(1, Ordering::SeqCst);
                        return Ok(accept(json!({
                            "client_id": "user-client-id",
                            "client_secret": "user-secret",
                        })));
                    }
                    let state = meta_str(&params, "docker-agent/state");
                    let authorize_url = meta_str(&params, "docker-agent/authorize_url");
                    assert!(
                        authorize_url.contains("client_id=user-client-id"),
                        "the authorize URL must be built with the prompted client_id"
                    );
                    Ok(accept(json!({"code": "abc", "state": state})))
                })
            }));
        }
        let (transport, store) = new_unmanaged_test_transport(&origin, REDIRECT_URI, &capture);

        let req = mcp_request(&origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        assert_eq!(
            creds_prompted.load(Ordering::SeqCst),
            1,
            "the client-credentials form must be shown exactly once"
        );
        let form = token_form
            .lock()
            .unwrap()
            .clone()
            .expect("the token endpoint must have been hit");
        assert_eq!(
            form.get("client_id").map(String::as_str),
            Some("user-client-id"),
            "the token exchange must use the prompted client_id"
        );
        assert_eq!(
            form.get("client_secret").map(String::as_str),
            Some("user-secret"),
            "the token exchange must use the prompted client_secret"
        );

        let tok = store.get_token(&origin).expect("stored token");
        assert_eq!(
            tok.client_id, "user-client-id",
            "credentials must be stamped on the token for later refresh"
        );
        assert_eq!(tok.client_secret, "user-secret");
    }

    /// Go `TestManagedOAuthFlow_NoDCR_PromptsForCredentialsThenHonorsConsentDecline`
    /// (oauth_test.go:3234): the managed flow with no registration endpoint
    /// must reach the client-credentials prompt fallback, then stop with
    /// the user's decline of the subsequent authorization consent. The
    /// decline lands before RequestAuthorizationCode, so no browser is ever
    /// launched.
    #[tokio::test]
    async fn managed_oauth_flow_no_dcr_prompts_for_credentials_then_honors_consent_decline() {
        let token_calls = Arc::new(AtomicI32::new(0));
        let tc = token_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let tc = tc.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        let prm_origin = prm_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                })),
                            )
                        }
                    }),
                )
                // Metadata WITHOUT a registration endpoint: DCR is
                // unsupported, so the flow must fall back to prompting for
                // client credentials.
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/openid-configuration",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route(
                    "/token",
                    post(move || {
                        let tc = tc.clone();
                        async move {
                            tc.fetch_add(1, Ordering::SeqCst);
                            StatusCode::BAD_REQUEST
                        }
                    }),
                )
        })
        .await;

        // The flow is single-task, so plain vec appends are safe here.
        let elicit_types: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let et = elicit_types.clone();
        let capture = ElicitCaptured::new();
        {
            let et = et.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |params: ElicitParams| {
                let et = et.clone();
                Box::pin(async move {
                    let etype = meta_str(&params, "docker-agent/type");
                    et.lock().unwrap().push(etype.clone());
                    if etype == "oauth_client_credentials" {
                        return Ok(accept(json!({
                            "client_id": "user-client-id",
                            "client_secret": "user-secret",
                        })));
                    }
                    // The authorization consent that would otherwise open
                    // the browser.
                    Ok(decline())
                })
            }));
        }

        let store = new_in_memory_token_store();
        let transport = OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store.clone(),
            origin.clone(),
            true,
            String::new(),
            None,
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        );

        let err = transport
            .handle_managed_oauth_flow(&Context::default(), &origin, "")
            .await
            .expect_err("the consent decline must stop the flow");
        assert_eq!(err.to_string(), "user declined OAuth authorization");

        assert_eq!(
            *elicit_types.lock().unwrap(),
            vec![
                "oauth_client_credentials".to_string(),
                "oauth_flow".to_string()
            ],
            "the credentials fallback must run first, then the authorization consent"
        );
        assert_eq!(
            token_calls.load(Ordering::SeqCst),
            0,
            "token endpoint must NOT be hit after the consent decline"
        );
        assert!(
            store.get_token(&origin).is_err(),
            "no token must be stored after a declined consent"
        );
    }

    /// Go `TestUnmanagedOAuthFlow_DriveFlow_DCRSuccess_ScopesPropagate`
    /// (oauth_test.go:3634): the PRM scopes_supported fallback (401 challenge
    /// carries no scope) reaches every downstream consumer: the DCR request,
    /// the /authorize URL sent to the client, and the stored token's
    /// RequestedScopes.
    #[tokio::test]
    async fn unmanaged_oauth_flow_drive_flow_dcr_success_scopes_propagate() {
        let register_scope: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let rs = register_scope.clone();
        let authorize_url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let au = authorize_url.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let rs = rs.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            let mcp_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        let prm_origin = prm_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                    "scopes_supported": ["repo", "profile"],
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                    "registration_endpoint": format!("{as_origin}/register"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/openid-configuration",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route("/register", post(move |body: Bytes| {
                    let rs = rs.clone();
                    async move {
                        let parsed: serde_json::Value =
                            serde_json::from_slice(&body).unwrap_or_default();
                        if let Some(scope) = parsed.get("scope").and_then(|v| v.as_str()) {
                            *rs.lock().unwrap() = Some(scope.to_string());
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "client_id": "registered-client-id",
                                "client_secret": "registered-secret",
                            })),
                        )
                    }
                }))
                .route("/token", post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "exchanged-at",
                            "token_type": "Bearer",
                            "expires_in": 3600,
                        })),
                    )
                }))
                // The 401 challenge carries no scope parameter: the flow
                // must fall through to PRM scopes_supported rather than skip
                // scope selection.
                .fallback(any(move |headers: HeaderMap| {
                    let mcp_origin = mcp_origin.clone();
                    async move {
                        if headers
                            .get(header::AUTHORIZATION)
                            .is_some_and(|v| !v.as_bytes().is_empty())
                        {
                            return StatusCode::OK.into_response();
                        }
                        (
                            StatusCode::UNAUTHORIZED,
                            [
                                (
                                    header::WWW_AUTHENTICATE,
                                    format!(
                                        r#"Bearer resource="{mcp_origin}/.well-known/oauth-protected-resource""#
                                    ),
                                ),
                            ],
                            "",
                        )
                            .into_response()
                    }
                }))
        })
        .await;

        const REDIRECT_URI: &str = "https://example.test/oauth/cb";
        let capture = ElicitCaptured::new();
        {
            let au = au.clone();
            *capture.reply_fn.lock().unwrap() = Some(Box::new(move |params: ElicitParams| {
                let au = au.clone();
                Box::pin(async move {
                    *au.lock().unwrap() = Some(meta_str(&params, "docker-agent/authorize_url"));
                    let state = meta_str(&params, "docker-agent/state");
                    Ok(accept(json!({"code": "abc", "state": state})))
                })
            }));
        }
        let (transport, store) = new_unmanaged_test_transport(&origin, REDIRECT_URI, &capture);

        let req = mcp_request(&origin);
        let resp = transport
            .round_trip(&Context::default(), req)
            .await
            .expect("round_trip");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        let register_scope = register_scope.lock().unwrap().clone();
        assert!(
            register_scope.is_some(),
            "DCR request must carry a scope field"
        );
        assert_eq!(
            register_scope.as_deref(),
            Some("repo profile"),
            "DCR must request the PRM scopes_supported fallback"
        );

        let authorize_url = authorize_url
            .lock()
            .unwrap()
            .clone()
            .expect("authorize URL captured");
        let auth = url::Url::parse(&authorize_url).unwrap();
        assert_eq!(
            query_param(&auth, "scope"),
            "repo profile",
            "the /authorize request must carry the exact same scopes sent to DCR"
        );

        let tok = store.get_token(&origin).expect("stored token");
        assert_eq!(
            tok.requested_scopes,
            vec!["repo".to_string(), "profile".to_string()],
            "the stored token's RequestedScopes must match the scopes sent to DCR and /authorize"
        );
    }

    /// Go `TestHandleManagedOAuthFlow_DCRSuccess_ConfiguredScopesWinOverChallengeAndPRM`
    /// (oauth_test.go:3728): the browser-driven managed flow wires the
    /// challenge scope and PRM scopes_supported through correctly too, and
    /// configured scopes win the priority order. The consent dialog is
    /// declined so the flow stops right after DCR.
    #[tokio::test]
    async fn handle_managed_oauth_flow_dcr_success_configured_scopes_win_over_challenge_and_prm() {
        let register_scope: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let rs = register_scope.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let rs = rs.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        let prm_origin = prm_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                    "scopes_supported": ["prm-scope"],
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                    "registration_endpoint": format!("{as_origin}/register"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/openid-configuration",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route(
                    "/register",
                    post(move |body: Bytes| {
                        let rs = rs.clone();
                        async move {
                            let parsed: serde_json::Value =
                                serde_json::from_slice(&body).unwrap_or_default();
                            if let Some(scope) = parsed.get("scope").and_then(|v| v.as_str()) {
                                *rs.lock().unwrap() = Some(scope.to_string());
                            }
                            (
                                StatusCode::OK,
                                Json(json!({"client_id": "registered-client-id"})),
                            )
                        }
                    }),
                )
        })
        .await;

        let capture = ElicitCaptured::with_reply(decline());
        let store = new_in_memory_token_store();
        let transport = OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store,
            origin.clone(),
            true,
            String::new(),
            Some(RemoteOAuthConfig {
                scopes: vec!["configured-scope".to_string()],
                ..Default::default()
            }),
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        );

        // The challenge advertises a different scope than configured; it
        // must lose to the configured scope per the deterministic selection
        // order.
        let err = transport
            .handle_managed_oauth_flow(
                &Context::default(),
                &origin,
                r#"Bearer scope="challenge-scope""#,
            )
            .await
            .expect_err("the consent decline must stop the flow");
        assert_eq!(err.to_string(), "user declined OAuth authorization");

        let register_scope = register_scope.lock().unwrap().clone();
        assert!(
            register_scope.is_some(),
            "DCR request must carry a scope field"
        );
        assert_eq!(
            register_scope.as_deref(),
            Some("configured-scope"),
            "configured scopes must win over both the challenge scope and PRM scopes_supported"
        );
    }

    /// Go `TestHandleManagedOAuthFlow_DCRSuccess_EndToEndScopeEquality`
    /// (oauth_test.go:3860): the managed flow all the way to completion —
    /// consent accept, the (faked) browser hand-off, the loopback callback,
    /// code exchange, and token storage — with the exact same selected scope
    /// set reaching the DCR request body, the /authorize URL's scope
    /// parameter, and the stored token's RequestedScopes.
    #[tokio::test]
    async fn handle_managed_oauth_flow_dcr_success_end_to_end_scope_equality() {
        // The browser opener is process-wide (Go's fakeBrowserOpener is
        // explicitly incompatible with t.Parallel); hold crate::test_lock
        // so these swaps never interleave with another test's.
        let _lock = crate::test_lock::lock().await;

        // Go `fakeBrowserOpener` (oauth_test.go:3791): captures the
        // authorization URL instead of launching a real browser; restored
        // on drop.
        let (url_tx, mut url_rx) = mpsc::channel::<String>(1);
        let restore_opener =
            set_browser_opener_for_testing(Arc::new(move |_ctx: &Context, url: &str| {
                let url_tx = url_tx.clone();
                let url = url.to_string();
                Box::pin(async move {
                    let _ = url_tx.send(url).await;
                    Ok(())
                })
            }));
        struct RestoreOnDrop(Option<Box<dyn FnOnce()>>);
        impl Drop for RestoreOnDrop {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let _restore = RestoreOnDrop(Some(Box::new(restore_opener)));

        let register_scope: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let rs = register_scope.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let rs = rs.clone();
            let prm_origin = origin.clone();
            let as_origin = origin.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(move || {
                        let prm_origin = prm_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "resource": prm_origin,
                                    "authorization_servers": [prm_origin],
                                    "scopes_supported": ["prm-scope"],
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let as_origin = as_origin.clone();
                        async move {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "issuer": as_origin,
                                    "authorization_endpoint": format!("{as_origin}/authorize"),
                                    "token_endpoint": format!("{as_origin}/token"),
                                    "registration_endpoint": format!("{as_origin}/register"),
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/openid-configuration",
                    get(|| async { StatusCode::NOT_FOUND }),
                )
                .route(
                    "/register",
                    post(move |body: Bytes| {
                        let rs = rs.clone();
                        async move {
                            let parsed: serde_json::Value =
                                serde_json::from_slice(&body).unwrap_or_default();
                            if let Some(scope) = parsed.get("scope").and_then(|v| v.as_str()) {
                                *rs.lock().unwrap() = Some(scope.to_string());
                            }
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "client_id": "registered-client-id",
                                    "client_secret": "registered-secret",
                                })),
                            )
                        }
                    }),
                )
                .route(
                    "/token",
                    post(|| async {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "exchanged-at",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                            })),
                        )
                    }),
                )
        })
        .await;

        let capture = ElicitCaptured::with_reply(accept(json!({})));
        let store = new_in_memory_token_store();
        let transport = Arc::new(OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store.clone(),
            origin.clone(),
            true,
            String::new(),
            Some(RemoteOAuthConfig {
                scopes: vec!["configured-scope".to_string()],
                ..Default::default()
            }),
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        ));

        let err_ch = {
            let transport = transport.clone();
            let url = origin.clone();
            tokio::spawn(async move {
                // The challenge advertises a different scope than
                // configured, and PRM scopes_supported advertises a third:
                // configured scopes must still win the priority order all
                // the way through to a stored token.
                transport
                    .handle_managed_oauth_flow(
                        &Context::default(),
                        &url,
                        r#"Bearer scope="challenge-scope""#,
                    )
                    .await
            })
        };

        // Go `requireCapturedAuthorizeURL` (oauth_test.go:3807).
        let auth_url = tokio::time::timeout(Duration::from_secs(15), url_rx.recv())
            .await
            .expect("timed out waiting for the fake browser opener to receive the authorize URL")
            .expect("authorize URL channel closed");

        deliver_fake_callback(&auth_url, "test-authorization-code").await;

        err_ch
            .await
            .expect("join failed")
            .expect("handle_managed_oauth_flow");

        let register_scope = register_scope.lock().unwrap().clone();
        assert!(
            register_scope.is_some(),
            "DCR registration request must carry the selected scope"
        );
        assert_eq!(
            register_scope.as_deref(),
            Some("configured-scope"),
            "DCR registration request must carry the selected scope"
        );

        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        assert_eq!(
            query_param(&parsed_auth_url, "scope"),
            "configured-scope",
            "the /authorize URL must carry the exact same scope sent to DCR"
        );

        let tok = store.get_token(&origin).expect("stored token");
        assert_eq!(
            tok.requested_scopes,
            vec!["configured-scope".to_string()],
            "the stored token's RequestedScopes must match the scope sent to DCR and /authorize"
        );
    }

    /// Go `TestHandleManagedOAuthFlow_ProtectedResourceMetadataHardErrorStopsFlow`
    /// (protected_resource_metadata_test.go:347): a hard PRM error (non-404/
    /// non-200, or a decode failure) stops the managed OAuth flow
    /// immediately: no authorization-server discovery, DCR, browser,
    /// elicitation, or token request follows.
    #[tokio::test]
    async fn handle_managed_oauth_flow_protected_resource_metadata_hard_error_stops_flow() {
        let auth_server_calls = Arc::new(AtomicI32::new(0));
        let asc = auth_server_calls.clone();
        let origin = spawn_router_with_origin(move |_| {
            let asc = asc.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let asc = asc.clone();
                        async move {
                            asc.fetch_add(1, Ordering::SeqCst);
                            StatusCode::NOT_FOUND
                        }
                    }),
                )
        })
        .await;

        let capture = ElicitCaptured::new();
        let store = new_in_memory_token_store();
        let transport = OAuthTransport::new(
            test_client(),
            Some(capture.handler()),
            None,
            store,
            origin.clone(),
            true,
            String::new(),
            None,
            Some(allow_private().into()),
            None,
            Arc::new(RuntimeFlowDriver),
        );

        let err = transport
            .handle_managed_oauth_flow(&Context::default(), &origin, "")
            .await
            .expect_err("a hard PRM error must stop the flow");
        assert!(
            err.to_string()
                .contains("failed to fetch protected resource metadata"),
            "{err:#}"
        );
        assert_eq!(
            auth_server_calls.load(Ordering::SeqCst),
            0,
            "a hard PRM error must stop before authorization-server discovery"
        );
        assert!(
            capture.req.lock().unwrap().is_none(),
            "no elicitation must be sent after a hard PRM error"
        );
    }

    /// Go `TestHandleUnmanagedOAuthFlow_ProtectedResourceMetadataHardErrorStopsFlow`
    /// (protected_resource_metadata_test.go:379): the unmanaged counterpart
    /// of the hard-PRM-error guard above.
    #[tokio::test]
    async fn handle_unmanaged_oauth_flow_protected_resource_metadata_hard_error_stops_flow() {
        let auth_server_calls = Arc::new(AtomicI32::new(0));
        let asc = auth_server_calls.clone();
        let origin = spawn_router_with_origin(move |_| {
            let asc = asc.clone();
            axum::Router::new()
                .route(
                    "/.well-known/oauth-protected-resource",
                    get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    get(move || {
                        let asc = asc.clone();
                        async move {
                            asc.fetch_add(1, Ordering::SeqCst);
                            StatusCode::NOT_FOUND
                        }
                    }),
                )
        })
        .await;

        let capture = ElicitCaptured::new();
        let (transport, _store) = new_unmanaged_test_transport(&origin, "", &capture);

        let err = transport
            .handle_unmanaged_oauth_flow(&Context::default(), &origin, "")
            .await
            .expect_err("a hard PRM error must stop the flow");
        assert!(
            err.to_string()
                .contains("failed to fetch protected resource metadata"),
            "{err:#}"
        );
        assert_eq!(
            auth_server_calls.load(Ordering::SeqCst),
            0,
            "a hard PRM error must stop before authorization-server discovery"
        );
        assert!(
            capture.req.lock().unwrap().is_none(),
            "no elicitation must be sent after a hard PRM error"
        );
    }
}
