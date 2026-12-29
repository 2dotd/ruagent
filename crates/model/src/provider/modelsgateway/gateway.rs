//! Port of `pkg/model/provider/base/gateway.go`: Docker AI Gateway auth and
//! the per-request HTTP client shared by gateway-mode provider clients.
//!
//! Go expresses the gateway request behaviour as `httpclient.Opt` values
//! consumed by its transport; the Rust httpclient has no Opt system, so the
//! same effects are expressed as [`Middleware`] implementations.

use std::sync::Arc;

use async_trait::async_trait;
use http::header::HeaderValue;
use reqwest::Url;
use ruagent_core::{Context, Error};
use ruagent_platform::environment::{
    is_docker_domain_url, is_trusted_docker_url, DOCKER_DESKTOP_TOKEN_ENV,
};

use crate::config::{environment, ModelConfig};
use crate::httpclient::{HttpClient, HttpError, HttpResult, Middleware, Next};
use crate::provider::options::ModelOptions;
use crate::provider::NO_DESKTOP_TOKEN_ERROR_MESSAGE;

/// Go `httpclient.EncryptedConfigBodyField`: the top-level key under which
/// the encrypted agent config rides in gateway-bound JSON request bodies.
pub const ENCRYPTED_CONFIG_BODY_FIELD: &str = "encrypted_agent_config";

/// Go `VerifyDockerGatewayAuth`: fails fast when the gateway targets a
/// Docker domain but Docker Desktop's auth token is unavailable. Provider
/// clients call it at construction time so a missing sign-in surfaces
/// before the first request. Loopback and non-Docker gateways need no
/// Desktop token and always pass.
///
/// Go threads a `context.Context` through `env.Get`; the model crate's
/// environment mirror has no ctx, so it is dropped here.
pub async fn verify_docker_gateway_auth(
    env: Option<&Arc<dyn environment::Provider>>,
    gateway: &str,
) -> Result<(), Error> {
    if !is_docker_domain_url(gateway) {
        return Ok(());
    }
    if env_token(env).await.is_empty() {
        return Err(Error::Provider(
            "sorry, you first need to sign in Docker Desktop to use the Docker AI Gateway".into(),
        ));
    }
    Ok(())
}

/// Go `GatewayAuthToken`: returns a fresh Docker Desktop auth token for
/// trusted gateways. Docker domains require a token; loopback gateways may
/// proceed without one. Other gateways receive no Docker token.
///
/// Go's nil interface env would panic on a trusted URL; Rust treats `None`
/// like an env without the token (safer, and unreachable in practice).
pub async fn gateway_auth_token(
    env: Option<&Arc<dyn environment::Provider>>,
    gateway: &str,
) -> Result<String, Error> {
    if !is_trusted_docker_url(gateway) {
        return Ok(String::new());
    }
    let token = env_token(env).await;
    if token.is_empty() && is_docker_domain_url(gateway) {
        return Err(Error::Provider(NO_DESKTOP_TOKEN_ERROR_MESSAGE.into()));
    }
    Ok(token)
}

async fn env_token(env: Option<&Arc<dyn environment::Provider>>) -> String {
    match env {
        Some(env) => env.get(DOCKER_DESKTOP_TOKEN_ENV).await.unwrap_or_default(),
        None => String::new(),
    }
}

/// Go `GatewayAuthRetry`: lets a client recover from a gateway that rejects
/// the Docker token it presented — the request is replayed once with a fresh
/// token. `None` for gateways that don't authenticate with a Docker login.
/// When the token comes from a static source the refresh hands back the same
/// rejected token, and the replay is skipped (an explicitly set DOCKER_TOKEN
/// can't be refreshed and must not be second-guessed).
///
/// Go returns `[]httpclient.Opt{WithUnauthorizedRetry(...)}`; the Rust
/// httpclient has no Opt system, so this is the middleware itself. The
/// rejected token is forgotten (`desktop.InvalidateToken`) before
/// re-authenticating.
pub fn gateway_auth_retry(
    env: Option<&Arc<dyn environment::Provider>>,
    gateway: &str,
) -> Option<Arc<dyn Middleware>> {
    if !is_trusted_docker_url(gateway) {
        return None;
    }
    Some(Arc::new(AuthRetryMiddleware {
        env: env.map(Arc::clone),
        gateway: gateway.to_owned(),
    }))
}

/// Auth headers our gateway clients present a token in (Go `authHeaders`):
/// OpenAI and Anthropic use Authorization (and x-api-key), Gemini
/// x-goog-api-key. `HeaderName` values so both `get` and `set` accept them.
const AUTH_HEADERS: [http::header::HeaderName; 3] = [
    http::header::HeaderName::from_static("authorization"),
    http::header::HeaderName::from_static("x-api-key"),
    http::header::HeaderName::from_static("x-goog-api-key"),
];

/// Port of `httpclient.authRetryTransport`: re-authenticates once when the
/// server rejects the token a request presented. Docker's gateway tokens are
/// short-lived and can be revoked or rotated at any time, and only the
/// gateway knows for sure whether the one we hold still works.
struct AuthRetryMiddleware {
    env: Option<Arc<dyn environment::Provider>>,
    gateway: String,
}

#[async_trait]
impl Middleware for AuthRetryMiddleware {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
        // Keep a replayable copy: the inner layers consume `req`.
        let attempt = req
            .try_clone()
            .ok_or_else(|| HttpError::Other("request body is not replayable".into()))?;
        let resp = next.run(ctx, req).await?;
        if resp.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(resp);
        }

        let Some(rejected) = presented_token(attempt.headers()) else {
            return Ok(resp);
        };
        tracing::warn!("The Docker AI gateway rejected our token, re-authenticating");
        ruagent_platform::desktop::invalidate_token(&rejected);
        let fresh = gateway_auth_token(self.env.as_ref(), &self.gateway)
            .await
            .unwrap_or_default();
        if fresh.is_empty() || fresh == rejected {
            return Ok(resp);
        }

        let mut replay = attempt;
        replace_token(replay.headers_mut(), &rejected, &fresh);
        // Straight through the inner layers: one retry, never a loop.
        next.run(ctx, replay).await
    }
}

/// Go `presentedToken`: returns the token a request authenticated with.
fn presented_token(headers: &http::HeaderMap) -> Option<String> {
    for name in &AUTH_HEADERS {
        if let Some(value) = headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
        {
            return Some(value.strip_prefix("Bearer ").unwrap_or(value).to_owned());
        }
    }
    None
}

/// Go `replaceToken`: swaps rejected for fresh in every header carrying it,
/// keeping whatever scheme prefix the client used.
fn replace_token(headers: &mut http::HeaderMap, rejected: &str, fresh: &str) {
    for name in &AUTH_HEADERS {
        let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
        else {
            continue;
        };
        if value.is_empty() || !value.contains(rejected) {
            continue;
        }
        if let Ok(replaced) = HeaderValue::from_str(&value.replacen(rejected, fresh, 1)) {
            headers.insert(name, replaced);
        }
    }
}

/// Port of the gateway slice of `httpclient.userAgentTransport`: copies the
/// X-Cagent-* identity headers, merges the gateway's query parameters into
/// the request URL, and injects the encrypted agent config into JSON request
/// bodies. Go builds this layer from the whole `HTTPOptions`; here the
/// gateway-specific options arrive ready-made from [`gateway_http_options`].
struct GatewayRequestLayer {
    headers: Vec<(http::header::HeaderName, HeaderValue)>,
    query: Vec<(String, String)>,
    encrypted_config: Option<String>,
}

#[async_trait]
impl Middleware for GatewayRequestLayer {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let mut req = req;
        for (name, value) in &self.headers {
            req.headers_mut().insert(name.clone(), value.clone());
        }
        if !self.query.is_empty() {
            // Go re-encodes the merged query sorted (`url.Values.Encode`);
            // reqwest preserves insertion order instead.
            let mut pairs = req.url_mut().query_pairs_mut();
            for (key, value) in &self.query {
                pairs.append_pair(key, value);
            }
        }
        if let Some(enc) = &self.encrypted_config {
            // Go gates body injection on X-Cagent-Forward (gateway-bound
            // only); this layer only exists for gateway clients, so the gate
            // is structural.
            if let Err(e) = inject_encrypted_config(&mut req, enc) {
                tracing::warn!(
                    "failed to inject encrypted agent config into request body; proceeding without it: {e}"
                );
            }
        }
        next.run(ctx, req).await
    }
}

/// Go `injectEncryptedConfigBody`: rewrites a JSON request body to carry the
/// encrypted agent config under [`ENCRYPTED_CONFIG_BODY_FIELD`]. A no-op for
/// non-JSON or bodyless requests; a streaming body (no buffered bytes) is
/// left untouched — reqwest only exposes buffered bodies.
fn inject_encrypted_config(req: &mut reqwest::Request, enc: &str) -> Result<(), String> {
    let content_type = req
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !content_type.to_lowercase().starts_with("application/json") {
        return Ok(());
    }
    let Some(raw) = req.body().and_then(|b| b.as_bytes()) else {
        return Ok(());
    };

    match serde_json::from_slice::<serde_json::Value>(raw) {
        // Go decodes into map[string]json.RawMessage: `null` yields a nil
        // map and is left as-is; other non-objects fail to decode.
        Ok(serde_json::Value::Null) => Ok(()),
        Ok(serde_json::Value::Object(mut payload)) => {
            payload.insert(
                ENCRYPTED_CONFIG_BODY_FIELD.to_owned(),
                serde_json::Value::String(enc.to_owned()),
            );
            let rewritten =
                serde_json::to_vec(&payload).map_err(|e| format!("encode JSON body: {e}"))?;
            *req.body_mut() = Some(reqwest::Body::from(rewritten));
            Ok(())
        }
        Ok(_) => Err("decode JSON body: not a JSON object".into()),
        Err(e) => Err(format!("decode JSON body: {e}")),
    }
}

/// Port of `GatewayHTTPOptions`: builds the middleware layer shared by all
/// gateway-mode provider clients — the proxied base URL (the provider's
/// public endpoint unless the model overrides base_url), provider/model
/// identity, the gateway's query parameters, and the title-generation /
/// compaction markers. `None` model options are treated as zero options (no
/// markers). Go returns `[]httpclient.Opt`; the Rust httpclient has no Opt
/// system, so one request layer carries the same effects.
///
/// The encrypted agent config rides in the JSON body (not a header) to avoid
/// header-size limits, and is forwarded to trusted Docker gateways only —
/// never leaked to third-party gateways.
pub fn gateway_http_options(
    gateway_url: &Url,
    default_base_url: &str,
    cfg: &ModelConfig,
    model_opts: Option<&ModelOptions>,
) -> Arc<dyn Middleware> {
    let forward = if cfg.base_url.is_empty() {
        default_base_url
    } else {
        &cfg.base_url
    };
    let mut headers = vec![
        (
            http::header::HeaderName::from_static("x-cagent-forward"),
            header_value(forward),
        ),
        (
            http::header::HeaderName::from_static("x-cagent-provider"),
            header_value(&cfg.provider),
        ),
        (
            http::header::HeaderName::from_static("x-cagent-model"),
            header_value(&cfg.model),
        ),
    ];
    // Go `WithModelName` skips an empty name.
    if !cfg.name.is_empty() {
        if let Some(value) = header_checked(&cfg.name) {
            headers.push((
                http::header::HeaderName::from_static("x-cagent-model-name"),
                value,
            ));
        }
    }

    let query = gateway_url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let encrypted_config = model_opts.and_then(|o| {
        let enc = o.encrypted_config();
        if enc.is_empty() {
            return None;
        }
        if is_trusted_docker_url(gateway_url.as_str()) {
            Some(enc.to_owned())
        } else {
            tracing::debug!("not forwarding encrypted agent config: gateway is not a trusted Docker URL");
            None
        }
    });

    if model_opts.is_some_and(ModelOptions::generating_title) {
        headers.push((
            http::header::HeaderName::from_static("x-cagent-generating-title"),
            header_value("1"),
        ));
    }
    if model_opts.is_some_and(ModelOptions::compacting) {
        headers.push((
            http::header::HeaderName::from_static("x-cagent-compacting"),
            header_value("1"),
        ));
    }

    Arc::new(GatewayRequestLayer {
        headers,
        query,
        encrypted_config,
    })
}

fn header_value(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn header_checked(value: &str) -> Option<HeaderValue> {
    HeaderValue::from_str(value).ok()
}

/// Go `GatewayClient`: holds the per-request HTTP client and SDK connection
/// settings. Each provider remains responsible for applying AuthToken to its
/// SDK.
pub struct GatewayClient {
    pub http_client: HttpClient,
    pub base_url: String,
    pub auth_token: String,
}

/// Port of `NewGatewayClient`: refreshes gateway auth and builds a transport
/// for one SDK call. Call it inside the provider's clientFn, not at provider
/// construction time.
///
/// Go's `extra ...httpclient.Opt` merge into the shared HTTPOptions; the
/// Rust httpclient has no Opt system, so extras are middleware registered
/// inside the gateway layer — they observe the X-Cagent-* headers already
/// applied. Go threads `ctx` through `NewHTTPClient`/`WrapTransport`; the
/// Rust equivalents take no ctx.
pub async fn new_gateway_client(
    env: Option<Arc<dyn environment::Provider>>,
    gateway: &str,
    default_base_url: &str,
    path_suffix: &str,
    cfg: &ModelConfig,
    model_opts: Option<&ModelOptions>,
    extra: Vec<Arc<dyn Middleware>>,
) -> Result<GatewayClient, Error> {
    let auth_token = gateway_auth_token(env.as_ref(), gateway).await?;
    let gateway_url = match Url::parse(gateway) {
        Ok(u) => u,
        Err(_) if !gateway.contains("://") => {
            // Go's url.Parse accepts scheme-less references ("models") and
            // the absolute-URL check below rejects them.
            return Err(Error::Provider(
                "gateway must be an absolute HTTP(S) URL".into(),
            ));
        }
        Err(e) => {
            return Err(Error::Provider(format!("invalid gateway URL: {e}")));
        }
    };
    if !matches!(gateway_url.scheme(), "http" | "https")
        || gateway_url.host_str().is_none_or(str::is_empty)
    {
        return Err(Error::Provider(
            "gateway must be an absolute HTTP(S) URL".into(),
        ));
    }
    // Preserve escaped routing prefixes and repeated slashes without
    // interpreting delimiters: the raw (escaped) suffix is appended verbatim,
    // exactly as Go builds RawPath = EscapedPath + pathSuffix. The unescaped
    // suffix only feeds Go's Path field, which String() overrides with
    // RawPath, so it is validated here but not used.
    path_unescape(path_suffix)
        .map_err(|e| Error::Provider(format!("invalid gateway path: {e}")))?;

    let mut base_url = format!("{}://{}", gateway_url.scheme(), host_with_port(&gateway_url));
    // url() keeps the percent-escapes, matching Go's EscapedPath(). Go's
    // url.Parse leaves Path empty for a bare host ("http://host"); the url
    // crate normalises it to "/", which would double the join below.
    let path = gateway_url.path();
    if path != "/" {
        base_url.push_str(path);
    }
    base_url.push_str(path_suffix);

    let generating_title = model_opts.is_some_and(ModelOptions::generating_title);
    let mut http = HttpClient::new();
    // Go composes authRetry *outside* the user-agent layer, so a replay
    // re-enters it; register it before the gateway layer (first registered =
    // outermost).
    if !generating_title {
        if let Some(mw) = gateway_auth_retry(env.as_ref(), gateway) {
            http = http.with_middleware(mw);
        }
    }
    http = http.with_middleware(gateway_http_options(
        &gateway_url,
        default_base_url,
        cfg,
        model_opts,
    ));
    for mw in extra {
        http = http.with_middleware(mw);
    }
    if let Some(o) = model_opts {
        http = o.wrap_transport(http);
    }

    Ok(GatewayClient {
        http_client: http,
        base_url,
        auth_token,
    })
}

/// Go `url.URL.Host`: host with port; IPv6 stays bracketed. An explicit
/// default port ("https://host:443") is dropped — the url crate normalizes
/// it away — which is behaviourally identical on the wire.
pub(crate) fn host_with_port(u: &Url) -> String {
    let host = u.host_str().unwrap_or_default();
    match u.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Port of `url.PathUnescape`: percent-decodes a path suffix. '+' is not
/// treated as a space (that is QueryUnescape, which Go does not use here).
pub(crate) fn path_unescape(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("invalid URL escape".into());
            }
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            match (hi, lo) {
                (Some(h), Some(l)) => {
                    out.push(h as u8 * 16 + l as u8);
                    i += 3;
                }
                _ => return Err("invalid URL escape".into()),
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| format!("invalid UTF-8: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{environment::MapEnvProvider, ModelConfigExt};
    use crate::httpclient::RetryPolicy;
    use crate::provider::options;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new(
            pairs.iter().map(|(k, v)| (*k, *v)),
        ))
    }

    fn header_of(req: &Request, name: &str) -> Option<String> {
        req.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    }

    #[tokio::test]
    async fn test_verify_docker_gateway_auth() {
        // Non-Docker gateways need no token.
        assert!(
            verify_docker_gateway_auth(None, "https://gateway.example.com")
                .await
                .is_ok()
        );
        // Loopback gateways need no token.
        assert!(
            verify_docker_gateway_auth(None, "http://localhost:8080")
                .await
                .is_ok()
        );
        // Trusted Docker gateways with a token.
        let e = env(&[(DOCKER_DESKTOP_TOKEN_ENV, "jwt")]);
        assert!(
            verify_docker_gateway_auth(Some(&e), "https://api.docker.com/models")
                .await
                .is_ok()
        );
        // Trusted Docker gateways without a token.
        let err = verify_docker_gateway_auth(None, "https://api.docker.com/models")
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "provider: sorry, you first need to sign in Docker Desktop to use the Docker AI Gateway"
        );
    }

    #[tokio::test]
    async fn test_gateway_auth_token() {
        // Non-Docker gateways return an empty token.
        let token = gateway_auth_token(None, "https://gateway.example.com")
            .await
            .unwrap();
        assert!(token.is_empty());
        // Loopback gateways return an empty token.
        let token = gateway_auth_token(None, "http://127.0.0.1:8080").await.unwrap();
        assert!(token.is_empty());
        // Trusted Docker gateways return a fresh token.
        let e = env(&[(DOCKER_DESKTOP_TOKEN_ENV, "jwt")]);
        let token = gateway_auth_token(Some(&e), "https://api.docker.com/models")
            .await
            .unwrap();
        assert_eq!(token, "jwt");
        // Trusted Docker gateways without a token.
        let err = gateway_auth_token(None, "https://api.docker.com/models")
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), format!("provider: {NO_DESKTOP_TOKEN_ERROR_MESSAGE}"));
    }

    /// Sends one POST through `layer` to `srv` and returns the captured
    /// request (the Rust harness for Go's HTTPOptions assertions).
    async fn apply_layer(srv: &MockServer, layer: Arc<dyn Middleware>, body: &str) -> Request {
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(srv)
            .await;
        let http = HttpClient::new().with_middleware(layer);
        let req = http
            .inner()
            .post(srv.uri())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body.to_owned())
            .build()
            .unwrap();
        http.send(&Context::background(), req, RetryPolicy::none())
            .await
            .unwrap();
        srv.received_requests().await.unwrap().pop().unwrap()
    }

    #[tokio::test]
    async fn test_gateway_http_options() {
        let gateway_url = Url::parse("https://api.docker.com/models?tier=pro").unwrap();

        // Default base URL and identity headers.
        let srv = MockServer::start().await;
        let mut cfg = ModelConfig::new("openai", "gpt-4o");
        cfg.name = "smart".into();
        let layer = gateway_http_options(&gateway_url, "https://api.openai.com/v1", &cfg, None);
        let req = apply_layer(&srv, layer, r#"{"messages":[]}"#).await;
        assert_eq!(header_of(&req, "x-cagent-forward").unwrap(), "https://api.openai.com/v1");
        assert_eq!(header_of(&req, "x-cagent-provider").unwrap(), "openai");
        assert_eq!(header_of(&req, "x-cagent-model").unwrap(), "gpt-4o");
        assert_eq!(header_of(&req, "x-cagent-model-name").unwrap(), "smart");
        assert!(req.url.query().is_some_and(|q| q.contains("tier=pro")));
        assert!(header_of(&req, "x-cagent-generating-title").is_none());
        assert!(header_of(&req, "x-cagent-compacting").is_none());

        // Model base_url overrides the default.
        let srv = MockServer::start().await;
        let mut cfg = ModelConfig::new("openai", "gpt-4o");
        cfg.base_url = "https://example.com/v1".into();
        let layer = gateway_http_options(&gateway_url, "https://api.openai.com/v1", &cfg, None);
        let req = apply_layer(&srv, layer, r#"{"messages":[]}"#).await;
        assert_eq!(header_of(&req, "x-cagent-forward").unwrap(), "https://example.com/v1");

        // Title generation marker.
        let srv = MockServer::start().await;
        let cfg = ModelConfig::new("openai", "gpt-4o");
        let opts = options::apply(&[options::with_generating_title()]);
        let layer = gateway_http_options(&gateway_url, "https://api.openai.com/v1", &cfg, Some(&opts));
        let req = apply_layer(&srv, layer, r#"{"messages":[]}"#).await;
        assert_eq!(header_of(&req, "x-cagent-generating-title").unwrap(), "1");
        assert!(header_of(&req, "x-cagent-compacting").is_none());

        // Compaction marker.
        let srv = MockServer::start().await;
        let cfg = ModelConfig::new("openai", "gpt-4o");
        let opts = options::apply(&[options::with_compacting()]);
        let layer = gateway_http_options(&gateway_url, "https://api.openai.com/v1", &cfg, Some(&opts));
        let req = apply_layer(&srv, layer, r#"{"messages":[]}"#).await;
        assert_eq!(header_of(&req, "x-cagent-compacting").unwrap(), "1");
        assert!(header_of(&req, "x-cagent-generating-title").is_none());

        // Nil model options add no markers.
        let srv = MockServer::start().await;
        let cfg = ModelConfig::new("openai", "gpt-4o");
        let layer = gateway_http_options(&gateway_url, "https://api.openai.com/v1", &cfg, None);
        let req = apply_layer(&srv, layer, r#"{"messages":[]}"#).await;
        assert_eq!(header_of(&req, "x-cagent-forward").unwrap(), "https://api.openai.com/v1");
        assert!(header_of(&req, "x-cagent-generating-title").is_none());
        assert!(header_of(&req, "x-cagent-compacting").is_none());

        // Encrypted config forwarded to a trusted Docker gateway sets the
        // body option, not a header.
        let srv = MockServer::start().await;
        let cfg = ModelConfig::new("openai", "gpt-4o");
        let opts = options::apply(&[options::with_encrypted_config("ENC-BLOB")]);
        let layer = gateway_http_options(&gateway_url, "https://api.openai.com/v1", &cfg, Some(&opts));
        let req = apply_layer(&srv, layer, r#"{"model":"gpt-4o"}"#).await;
        assert!(
            header_of(&req, "x-cagent-encrypted-config").is_none(),
            "encrypted config must not travel as a header"
        );
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            body["encrypted_agent_config"], "ENC-BLOB",
            "encrypted config must be set as the body option"
        );

        // Encrypted config is not forwarded to an untrusted gateway.
        let srv = MockServer::start().await;
        let untrusted = Url::parse("https://gateway.example.com/v1").unwrap();
        let cfg = ModelConfig::new("openai", "gpt-4o");
        let opts = options::apply(&[options::with_encrypted_config("ENC-BLOB")]);
        let layer = gateway_http_options(&untrusted, "https://api.openai.com/v1", &cfg, Some(&opts));
        let req = apply_layer(&srv, layer, r#"{"model":"gpt-4o"}"#).await;
        assert!(header_of(&req, "x-cagent-encrypted-config").is_none());
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        assert!(
            body.get("encrypted_agent_config").is_none(),
            "untrusted gateway must not receive the encrypted config"
        );
    }

    #[tokio::test]
    async fn test_new_gateway_client_base_url() {
        for (name, gateway, suffix, want) in [
            (
                "openai",
                "https://gateway.example.com/models?tier=pro#fragment",
                "/v1/",
                "https://gateway.example.com/models/v1/",
            ),
            (
                // Go's url.Parse yields an empty Path for a bare host; the
                // e2e replay gateway is exactly this shape.
                "bare host",
                "https://gateway.example.com",
                "/v1/",
                "https://gateway.example.com/v1/",
            ),
            (
                "anthropic and gemini",
                "https://gateway.example.com/models",
                "/",
                "https://gateway.example.com/models/",
            ),
            (
                "trailing slash",
                "https://gateway.example.com/models/",
                "/v1/",
                "https://gateway.example.com/models//v1/",
            ),
            (
                "escaped path",
                "https://gateway.example.com/a%2Fb",
                "/",
                "https://gateway.example.com/a%2Fb/",
            ),
            (
                "escaped delimiters",
                "https://gateway.example.com/a%3Fb%25c",
                "/v1/decisions",
                "https://gateway.example.com/a%3Fb%25c/v1/decisions",
            ),
            (
                "escaped suffix",
                "https://gateway.example.com/tenant",
                "/a%2Fb",
                "https://gateway.example.com/tenant/a%2Fb",
            ),
        ] {
            // Go also asserts the transport is non-nil; a Rust HttpClient is
            // an owned value that is always present.
            let conn = new_gateway_client(
                None,
                gateway,
                "https://api.example.com",
                suffix,
                &ModelConfig::default(),
                None,
                vec![],
            )
            .await
            .unwrap();
            assert_eq!(conn.base_url, want, "{name}");
            assert!(conn.auth_token.is_empty());
        }
    }

    /// Captures the gateway identity headers an extra middleware observes.
    struct ObserveMiddleware {
        observed: Arc<Mutex<Vec<(String, String)>>>,
    }

    #[async_trait]
    impl Middleware for ObserveMiddleware {
        async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
            for name in ["x-cagent-forward", "x-cagent-provider"] {
                if let Some(value) = req.headers().get(name).and_then(|v| v.to_str().ok()) {
                    self.observed
                        .lock()
                        .unwrap()
                        .push((name.to_owned(), value.to_owned()));
                }
            }
            next.run(ctx, req).await
        }
    }

    /// Counts wraps; a passthrough (Go's nil-returning wrapper preserves the
    /// gateway transport).
    struct CountMiddleware(Arc<AtomicUsize>);

    #[async_trait]
    impl Middleware for CountMiddleware {
        async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
            self.0.fetch_add(1, Ordering::SeqCst);
            next.run(ctx, req).await
        }
    }

    #[tokio::test]
    async fn test_new_gateway_client_extra_options() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&srv)
            .await;

        let observed: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let extra: Arc<dyn Middleware> = Arc::new(ObserveMiddleware {
            observed: observed.clone(),
        });
        let wraps = Arc::new(AtomicUsize::new(0));
        let wrapper: Arc<dyn Middleware> = Arc::new(CountMiddleware(wraps.clone()));
        let opts = options::apply(&[options::with_http_transport_wrapper(wrapper)]);
        let cfg = ModelConfig {
            provider: "openai".into(),
            base_url: "https://custom.example.com".into(),
            ..Default::default()
        };
        // Go's test passes suffix "/"; with a path-less mock URI that hits
        // the documented path-less-join deviation, so use "" here — the join
        // itself is covered by test_new_gateway_client_base_url.
        let conn = new_gateway_client(
            None,
            &srv.uri(),
            "https://api.example.com",
            "",
            &cfg,
            Some(&opts),
            vec![extra],
        )
        .await
        .unwrap();

        let req = conn
            .http_client
            .inner()
            .get(conn.base_url.clone())
            .build()
            .unwrap();
        conn.http_client
            .send(&Context::background(), req, RetryPolicy::none())
            .await
            .unwrap();

        assert_eq!(
            *observed.lock().unwrap(),
            vec![
                (
                    "x-cagent-forward".to_owned(),
                    "https://custom.example.com".to_owned()
                ),
                ("x-cagent-provider".to_owned(), "openai".to_owned()),
            ]
        );
        assert_eq!(
            wraps.load(Ordering::SeqCst),
            1,
            "a nil wrapper result must preserve the gateway transport"
        );
    }

    /// Go `gatewayTokenEnv`: hands out a fresh token on every lookup.
    #[derive(Default)]
    struct TokenEnv {
        calls: AtomicUsize,
    }

    impl TokenEnv {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl environment::Provider for TokenEnv {
        async fn get(&self, name: &str) -> Option<String> {
            if name != DOCKER_DESKTOP_TOKEN_ENV {
                return None;
            }
            Some(format!("token-{}", self.calls.fetch_add(1, Ordering::SeqCst) + 1))
        }
    }

    #[tokio::test]
    async fn test_new_gateway_client_auth_retry() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(header("authorization", "Bearer token-1"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&srv)
            .await;

        let env = Arc::new(TokenEnv::default());
        let conn = new_gateway_client(
            Some(env.clone()),
            &srv.uri(),
            "https://api.example.com",
            // Go passes "/"; see test_new_gateway_client_extra_options.
            "",
            &ModelConfig::default(),
            None,
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(conn.auth_token, "token-1");

        let mut req = conn.http_client.inner().get(conn.base_url.clone()).build().unwrap();
        req.headers_mut().insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", conn.auth_token)).unwrap(),
        );
        let resp = conn
            .http_client
            .send(&Context::background(), req, RetryPolicy::none())
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(header_of(&reqs[0], "authorization").unwrap(), "Bearer token-1");
        assert_eq!(header_of(&reqs[1], "authorization").unwrap(), "Bearer token-2");
        assert_eq!(env.calls(), 2);
    }

    #[tokio::test]
    async fn test_new_gateway_client_generating_title_skips_auth_retry() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&srv)
            .await;

        let env = Arc::new(TokenEnv::default());
        let opts = options::apply(&[options::with_generating_title()]);
        let conn = new_gateway_client(
            Some(env),
            &srv.uri(),
            "https://api.example.com",
            "",
            &ModelConfig::default(),
            Some(&opts),
            vec![],
        )
        .await
        .unwrap();

        let req = conn.http_client.inner().get(conn.base_url.clone()).build().unwrap();
        let resp = conn
            .http_client
            .send(&Context::background(), req, RetryPolicy::none())
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
        assert_eq!(srv.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_new_gateway_client_rejects_relative_url() {
        let result = new_gateway_client(
            None,
            "models",
            "https://api.example.com",
            "/",
            &ModelConfig::default(),
            None,
            vec![],
        )
        .await;
        let Err(err) = result else {
            panic!("relative gateway URL must be rejected");
        };
        assert!(err.to_string().contains("absolute HTTP(S)"));
    }

    #[tokio::test]
    async fn test_new_gateway_client_invalid_path_suffix() {
        // New edge case Go lacks: a malformed escape in the suffix fails the
        // PathUnescape validation instead of joining.
        let result = new_gateway_client(
            None,
            "https://gateway.example.com/models",
            "https://api.example.com",
            "/%2",
            &ModelConfig::default(),
            None,
            vec![],
        )
        .await;
        let Err(err) = result else {
            panic!("invalid path suffix must be rejected");
        };
        assert!(err.to_string().contains("invalid gateway path"));
    }

    #[test]
    fn test_path_unescape() {
        assert_eq!(path_unescape("/v1/decisions").unwrap(), "/v1/decisions");
        assert_eq!(path_unescape("/a%2Fb").unwrap(), "/a/b");
        assert_eq!(path_unescape("/a%3Fb%25c").unwrap(), "/a?b%c");
        assert!(path_unescape("/%2").is_err());
        assert!(path_unescape("/%zz").is_err());
        // '+' stays a plus sign (Go PathUnescape, not QueryUnescape).
        assert_eq!(path_unescape("/a+b").unwrap(), "/a+b");
    }
}