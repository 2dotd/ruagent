//! Port of `pkg/tools/mcp/oauth.go` — the OAuth helper surface shared by
//! the runtime-managed and docker-agent-driven unmanaged flows: RFC 7235
//! WWW-Authenticate parsing, RFC 9728 protected-resource metadata, RFC 8414
//! authorization-server discovery, and scope selection. The
//! `oauthTransport` itself (RoundTrip, getValidToken, the flow drivers)
//! lands in wave-1b-3; the `oauth_login.go` / `pending_oauth.go` config
//! accessors land in wave-1b-4.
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

// Staged port: the whole helper surface is only wired into production code
// by wave-1b-3 (oauthTransport) / 1b-4 (login flows). Until then most items
// are reachable only from tests, which trips dead_code on the non-test lib
// build (house pattern: teamloader/src/loader.rs staged items).
#![allow(dead_code)]

use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use ruagent_config::latest::RemoteOAuthConfig;

use crate::oauthflow::AuthorizationServerMetadata;
use crate::remote::sanitize_url_for_log;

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
    client: &reqwest::Client,
    resource_url: &str,
    auth_server: &str,
    opts: &ProtectedResourceMetadataOptions,
) -> Result<ProtectedResourceMetadata> {
    let mut candidates = vec![resource_url.to_string()];
    candidates.extend(opts.fallback_candidate_urls.iter().cloned());

    let mut metadata = ProtectedResourceMetadata::default();
    for candidate_url in &candidates {
        let resp = client.get(candidate_url).send().await?;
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
/// Production constructs it per flow with the transport's OAuth client
/// (oauth.go:1072,1266,1521; oauth_login.go:98); that client lands with
/// wave-1b-3.
pub(crate) struct OAuth {
    client: reqwest::Client,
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
    pub(crate) fn new(client: reqwest::Client) -> Self {
        Self { client }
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
            .get(metadata_url)
            .header("Accept", "application/json")
            .build()
        {
            Ok(req) => req,
            Err(err) => {
                return FetchAttempt::Failed(anyhow!("creating metadata request for {safe_url}: {err}"));
            }
        };
        let resp = match self.client.execute(req).await {
            Ok(resp) => resp,
            // Go drops the underlying detail here ("request failed").
            Err(_) => {
                return FetchAttempt::Failed(anyhow!("fetching metadata from {safe_url}: request failed"));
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
        metadata.grant_types_supported = vec!["authorization_code".to_string(), "implicit".to_string()];
    }
    if metadata.token_endpoint_auth_methods_supported.is_empty() {
        // RFC 8414: omitting token_endpoint_auth_methods_supported means
        // only client_secret_basic is supported.
        metadata.token_endpoint_auth_methods_supported = vec!["client_secret_basic".to_string()];
    }
    if metadata.revocation_endpoint_auth_methods_supported.is_empty() {
        metadata.revocation_endpoint_auth_methods_supported = vec!["client_secret_basic".to_string()];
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
        assert_eq!(super::metadata_discovery_urls(explicit).unwrap(), vec![explicit]);

        // Query string is rejected: RFC 8414 §2 forbids query components on
        // issuer URLs. Multi-tenant Keycloak installations sometimes
        // advertise query-bearing URLs anyway; surface the misconfiguration
        // instead of silently building wrong discovery URLs.
        let err = super::metadata_discovery_urls("https://auth.example.com/realms/r?x=1").unwrap_err();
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
            ("unquoted single scope", "Bearer scope=read", Some(vec!["read"])),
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
            ("parameter name is case-insensitive", r#"Bearer SCOPE="read write""#, Some(vec!["read", "write"])),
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
            let want: Option<Vec<String>> = want.clone().map(|v| v.into_iter().map(String::from).collect());
            assert_eq!(&super::challenge_scopes_from_www_auth(www_auth), &want, "case {name}");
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
        const HEADER: &str = r#"Bearer resource="https://mcp.example.test/.well-known/oauth-protected-resource""#;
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
            assert_eq!(resource_metadata_from_www_auth(www_auth), *want, "case {name}");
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
            smap(&[("realm", "corp"), ("resource_metadata", "https://real.test/prm")])
        );
        assert_eq!(resource_metadata_from_www_auth(www_auth), "https://real.test/prm");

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
        assert_eq!(resource_metadata_from_www_auth(www_auth), "https://real.test/prm");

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
        assert!(
            got.get("ywxhzgrpbjpvcgvuc2vzyw1l").map(String::as_str).unwrap_or("").is_empty()
        );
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
        assert_eq!(md.authorization_endpoint, format!("{origin}/oauth/authorize"));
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
        assert_eq!(md.authorization_endpoint, format!("{origin}/tenant/authorize"));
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
        assert_eq!(md.authorization_endpoint, format!("{origin}/tenant/authorize"));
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
        let origin = spawn_router(axum::Router::new().fallback(|| async { StatusCode::NOT_FOUND })).await;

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
                        async move {
                            (
                                StatusCode::from_u16(status).unwrap(),
                                Body::from(body),
                            )
                        }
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
            let body =
                format!(r#"{{"resource":"{origin}","authorization_servers":["https://as.example.test"]}}"#);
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
                fallback_candidate_urls: vec![format!("{origin}/fallback1"), format!("{origin}/fallback2")],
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
        assert_eq!(result.authorization_servers, vec!["https://as.example.test"]);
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
            let slots: Vec<Arc<Slot>> =
                (0..NUM_CANDIDATE_SLOTS).map(|_| Arc::new(Slot::default())).collect();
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
                                slot.methods.lock().unwrap().push(method.as_str().to_string());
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

            let fallbacks: Vec<String> = (1..NUM_CANDIDATE_SLOTS).map(|i| format!("{origin}/c{i}")).collect();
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
                assert_eq!(got.authorization_servers, case.want_servers.unwrap(), "case {}", case.name);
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
        assert!(err.contains("failed to fetch protected resource metadata"), "{err}");
        assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            fallback_calls.load(Ordering::SeqCst),
            0,
            "not_found_is_hard_error must stop before any fallback candidate is tried"
        );
    }
}