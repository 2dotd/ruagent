//! Port of `pkg/tools/builtin/fetch`: fetch HTTP/HTTPS URLs and return the
//! response bodies (optionally converted to text/markdown/html), honoring
//! robots.txt, domain allow/block lists, and the SSRF dial policy.
//!
//! Deviations from Go:
//!
//! - Go's `CreateToolSet` builds a `js.NewJsExpander(envProvider)` internally;
//!   the JavaScript engine is not ported, so the expander is injected by the
//!   caller (the teamloader creator wires the engine-less `EnvExpander`, the
//!   same deviation `WithExpander` documents in the loader).
//! - Go's `ExpandMap` is synchronous; ruagent environment lookups are async,
//!   so [`HeaderExpander`] is async too.
//! - Go distinguishes a nil expander (typed `*js.Expander(nil)`): `ExpandMap`
//!   only panics when expansion is actually needed (a non-nil map, even
//!   empty). The port stores `Option`; `None` panics on the non-empty-headers
//!   path. A Rust config header map is never nil, so an empty map counts as
//!   Go's nil map (no expansion, no panic).
//! - Go decorates the active OTel span with sanitized URLs
//!   (`sanitizeFetchURLs`, fetch.go:65-108); tracing decoration is not
//!   ported.
//! - Go's `http.Client.Timeout` bounds the whole redirect chain (including
//!   body reads); the port bounds each hop individually with the remaining
//!   budget (see [`redirect`]).
//! - Go's SSRF control runs in `net.Dialer.Control` (after DNS, before the
//!   TCP handshake, every hop). reqwest dials IP literals without consulting
//!   the resolver, so the port installs [`SsrfResolver`] for hostnames and
//!   checks IP-literal URLs with `guard_url` before every send.
//! - Go's `url.Parse` accepts opaque URLs (`invalid-url` parses with empty
//!   scheme/host); the Rust `url` crate rejects them. Both land on
//!   "invalid URL: missing scheme or host". Conversely Go's `URL.Host` keeps
//!   the host's original case and explicit default ports (`example.com:80`),
//!   which the Rust crate normalizes away; [`go_host`] reports the
//!   normalized form (equivalent for every host the tests and realistic
//!   configs produce).
//! - `resp.Status` is the wire's status line in Go; reqwest discards the
//!   reason phrase, so the port reports the canonical reason
//!   ([`reqwest::StatusCode::canonical_reason`]).
//! - Go's `string(body)` keeps raw bytes; the port replaces invalid UTF-8
//!   with U+FFFD (`from_utf8_lossy`).
//! - Go's stdlib strips a small sensitive-header allow-list on cross-origin
//!   redirects; fetch's `CheckRedirect` strips every expanded caller header
//!   on any cross-host redirect, which subsumes it (see [`redirect`]).

use std::any::{Any, TypeId};
use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::{Error, Result};
use ruagent_platform::httpclient::ssrf;
use ruagent_platform::useragent;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::{new_handler, result_json_with_options, JsonResultOptions};

pub mod entities;
pub mod html2text;
pub mod markdown;
pub mod redirect;
pub mod robots;

/// Go `ToolNameFetch`.
pub const TOOL_NAME_FETCH: &str = "fetch";

/// Go `category`.
const CATEGORY: &str = "fetch";

/// Go `httpclient` safe-transport dial timeout. `ssrf::DIAL_TIMEOUT` is
/// private; mirrored here (30s connect + keepalive, as the safe client).
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `fetchURL`'s response body cap: `io.LimitReader(resp.Body, 1<<20)`.
const MAX_BODY: u64 = 1 << 20;

/// Go `fetchRobots`'s robots.txt read cap: 64KB.
const MAX_ROBOTS: u64 = 64 * 1024;

/// Go `headerExpander`: resolves `${...}` templates in the configured header
/// values at call time.
///
/// Deviation: Go's method is synchronous; ruagent environment lookups are
/// async, so expansion is async here too (see the module docs).
#[async_trait]
pub trait HeaderExpander: Send + Sync {
    /// Go `ExpandMap`: expands each value without modifying the input map.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String>;
}

/// Go `ToolArgs`.
#[derive(Debug, Clone, Deserialize)]
pub struct FetchArgs {
    /// Go `URLs []string json:"urls"`.
    pub urls: Vec<String>,
    /// Go `Format string json:"format"`.
    pub format: String,
    /// Go `Timeout int json:"timeout,omitempty"` — seconds; 0 means unset.
    #[serde(default)]
    pub timeout: i64,
}

/// Go `Result` (multi-URL JSON entries). Named `FetchResult` to avoid
/// colliding with `std::result::Result` inside this module.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct FetchResult {
    /// Go `URL string json:"url"`.
    #[serde(default)]
    pub url: String,
    /// Go `StatusCode int json:"statusCode"`.
    #[serde(default, rename = "statusCode")]
    pub status_code: i32,
    /// Go `Status string json:"status"`.
    #[serde(default)]
    pub status: String,
    /// Go `ContentType string json:"contentType,omitempty"`.
    #[serde(
        default,
        rename = "contentType",
        skip_serializing_if = "String::is_empty"
    )]
    pub content_type: String,
    /// Go `ContentLength int json:"contentLength"` — set *after* conversion.
    #[serde(default, rename = "contentLength")]
    pub content_length: usize,
    /// Go `Body string json:"body,omitempty"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// Go `Error string json:"error,omitempty"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Go `fetchHandler`: the per-toolset configuration.
struct FetchState {
    timeout: Duration,
    allowed_domains: Vec<String>,
    blocked_domains: Vec<String>,
    headers: HashMap<String, String>,
    allow_private_ips: bool,
    escape_html: bool,
    expander: Option<Arc<dyn HeaderExpander>>,
}

/// Go's `New(options ...ToolOption)` plus the `With*` options, as a struct.
#[derive(Default)]
pub struct FetchOptions {
    /// Go `WithTimeout` (nil keeps `httpclient.DefaultToolHTTPTimeout`).
    pub timeout: Option<Duration>,
    /// Go `WithAllowedDomains`.
    pub allowed_domains: Vec<String>,
    /// Go `WithBlockedDomains`.
    pub blocked_domains: Vec<String>,
    /// Go `WithHeaders`.
    pub headers: HashMap<String, String>,
    /// Go `WithAllowPrivateIPs`.
    pub allow_private_ips: bool,
    /// Go `WithEscapeHTML`.
    pub escape_html: bool,
    /// Go `WithExpander`; `None` is the typed-nil `*js.Expander(nil)`.
    pub expander: Option<Arc<dyn HeaderExpander>>,
}

/// Go `ToolSet`.
pub struct FetchToolSet {
    state: Arc<FetchState>,
}

impl FetchToolSet {
    /// Go `New`: the default timeout is `httpclient.DefaultToolHTTPTimeout`
    /// and the expander starts typed-nil.
    pub fn new(options: FetchOptions) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(FetchState {
                timeout: options.timeout.unwrap_or(ssrf::DEFAULT_TOOL_HTTP_TIMEOUT),
                allowed_domains: options.allowed_domains,
                blocked_domains: options.blocked_domains,
                headers: options.headers,
                allow_private_ips: options.allow_private_ips,
                escape_html: options.escape_html,
                expander: options.expander,
            }),
        })
    }

    /// Go `CreateToolSet`. Deviation: Go builds the JS expander from the
    /// runtime config inside the constructor; the port receives the expander
    /// from the caller (see the module docs).
    pub fn create_tool_set(
        toolset: &Toolset,
        expander: Arc<dyn HeaderExpander>,
    ) -> Result<Arc<Self>> {
        Ok(Self::new(FetchOptions {
            timeout: (toolset.timeout > 0).then(|| Duration::from_secs(toolset.timeout as u64)),
            allowed_domains: toolset.allowed_domains.clone(),
            blocked_domains: toolset.blocked_domains.clone(),
            headers: toolset
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            allow_private_ips: toolset.allow_private_ips_enabled(),
            escape_html: toolset.escape_html.unwrap_or(false),
            expander: Some(expander),
        }))
    }
}

impl FetchState {
    /// Go `fetchHandler.CallTool`.
    async fn call_tool(&self, ctx: &Context, params: &FetchArgs) -> Result<ToolCallResult> {
        if params.urls.is_empty() {
            return Err(Error::Other(anyhow::anyhow!(
                "at least one URL is required"
            )));
        }
        // Go: OTel span decoration with sanitized URLs — not ported.

        let headers = self.expand_headers(ctx).await;
        let client = self.build_client()?;
        // Go: `params.Timeout` (seconds) overrides the toolset timeout for
        // this call; the whole chain shares one budget there, the port
        // bounds each hop with the remaining time (see `redirect`).
        let timeout = if params.timeout > 0 {
            Duration::from_secs(params.timeout as u64)
        } else {
            self.timeout
        };

        // Go: robots.txt parsed cache, keyed by `parsedURL.Host` (host:port).
        let mut robots_cache: HashMap<String, Option<robots::RobotsData>> = HashMap::new();
        let mut results = Vec::with_capacity(params.urls.len());
        for url_str in &params.urls {
            results.push(
                self.fetch_url(
                    ctx,
                    &client,
                    url_str,
                    &params.format,
                    &headers,
                    &mut robots_cache,
                    timeout,
                )
                .await,
            );
        }

        // Single URL: simpler format; errors stay tool-level results.
        if params.urls.len() == 1 {
            let result = &results[0];
            if !result.error.is_empty() {
                return Ok(ToolCallResult::error(format!(
                    "Error fetching {}: {}",
                    result.url, result.error
                )));
            }
            return Ok(ToolCallResult::success(format!(
                "Successfully fetched {} (Status: {}, Length: {} bytes):\n\n{}",
                result.url, result.status_code, result.content_length, result.body
            )));
        }
        Ok(result_json_with_options(
            &results,
            JsonResultOptions {
                escape_html: self.escape_html,
            },
        ))
    }

    /// Go `h.expander.ExpandMap(ctx, h.headers)`. The port's header map is
    /// never nil, so an empty map counts as Go's nil map: no expansion and
    /// no panic, even with the typed-nil expander.
    async fn expand_headers(&self, ctx: &Context) -> HashMap<String, String> {
        if self.headers.is_empty() {
            return HashMap::new();
        }
        match &self.expander {
            Some(expander) => expander.expand_map(ctx, &self.headers).await,
            None => panic!("fetch toolset has no header expander"),
        }
    }

    /// Go: `httpclient.TransportForAllowPrivateIPs` behind a per-call
    /// `http.Client`. Redirects are followed manually ([`redirect`]), so the
    /// client itself never redirects; the SSRF resolver guards hostname
    /// dials, and IP-literal URLs are guarded before each send.
    fn build_client(&self) -> Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(DIAL_TIMEOUT)
            .tcp_keepalive(DIAL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if !self.allow_private_ips {
            builder = builder.dns_resolver(Arc::new(ssrf::SsrfResolver::new()));
        }
        builder
            .build()
            .map_err(|e| Error::Other(anyhow::anyhow!("building fetch HTTP client: {e}")))
    }

    /// Go `fetchHandler.fetchURL`.
    #[allow(clippy::too_many_arguments)]
    async fn fetch_url(
        &self,
        ctx: &Context,
        client: &reqwest::Client,
        url_str: &str,
        format: &str,
        headers: &HashMap<String, String>,
        robots_cache: &mut HashMap<String, Option<robots::RobotsData>>,
        timeout: Duration,
    ) -> FetchResult {
        let mut result = FetchResult {
            url: url_str.to_string(),
            ..Default::default()
        };

        // Go: url.Parse — the Rust crate rejects what Go parses as opaque;
        // Go then rejects the empty scheme/host with the same message.
        let parsed = match url::Url::parse(url_str) {
            Ok(u) => u,
            Err(_) => {
                result.error = "invalid URL: missing scheme or host".to_string();
                return result;
            }
        };
        if parsed.scheme().is_empty() || parsed.host_str().is_none() {
            result.error = "invalid URL: missing scheme or host".to_string();
            return result;
        }
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            result.error = "only HTTP and HTTPS URLs are supported".to_string();
            return result;
        }

        // Enforce the domain allow/deny lists before any network call.
        if let Err(e) = self.check_domain_allowed(&parsed) {
            result.error = e;
            return result;
        }

        // robots.txt, cached per host (host:port).
        let host = go_host(&parsed);
        let robots = match robots_cache.get(&host) {
            Some(cached) => cached.clone(),
            None => {
                let fetched = match self
                    .fetch_robots(ctx, client, &parsed, headers, timeout)
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        result.error = format!("robots.txt check failed: {e}");
                        return result;
                    }
                };
                robots_cache.insert(host, fetched.clone());
                fetched
            }
        };
        if let Some(robots) = &robots {
            if !robots.test_agent(parsed.path(), useragent::header()) {
                result.error = "URL blocked by robots.txt".to_string();
                return result;
            }
        }

        let fmt = format_handler_for(format);

        // Go: http.NewRequestWithContext(ctx, GET, urlStr, NoBody).
        let mut request = match client.request(reqwest::Method::GET, parsed.clone()).build() {
            Ok(r) => r,
            Err(e) => {
                result.error = format!("failed to create request: {e}");
                return result;
            }
        };
        // Go: Accept first, then SetIdentity, then caller headers LAST so an
        // operator-supplied Authorization/User-Agent/Accept overrides them.
        if let Ok(v) = reqwest::header::HeaderValue::from_str(fmt.accept) {
            request.headers_mut().insert(reqwest::header::ACCEPT, v);
        }
        useragent::set_identity(&mut request, ctx).await;
        for (k, v) in headers {
            if let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) {
                request.headers_mut().insert(name, value);
            }
        }

        // Go's SSRF dial control refuses non-public IP literals at dial
        // time; reqwest dials literals without the resolver, so guard here.
        if !self.allow_private_ips {
            if let Err(e) = ssrf::guard_url(&parsed) {
                result.error = format!("request failed: Get {url_str:?}: {e}");
                return result;
            }
        }

        // The redirect policy: Go's CheckRedirect (domain lists re-checked
        // per hop) plus the SSRF guard for every hop.
        let policy = |u: &url::Url| -> std::result::Result<(), String> {
            self.check_domain_allowed(u)?;
            if !self.allow_private_ips {
                ssrf::guard_url(u)?;
            }
            Ok(())
        };
        let caller_keys: BTreeSet<String> = headers.keys().map(|k| k.to_lowercase()).collect();
        let caller_referer = redirect::caller_referer(request.headers());
        let outcome = match redirect::send_with_redirects(
            client,
            timeout,
            &request,
            &parsed,
            &caller_keys,
            caller_referer.as_deref(),
            &policy,
        )
        .await
        {
            Ok(o) => o,
            Err(e) => {
                result.error = format!("request failed: {e}");
                return result;
            }
        };
        let response = outcome.response;

        result.status_code = i32::from(response.status().as_u16());
        result.status = match response.status().canonical_reason() {
            Some(reason) => format!("{} {}", result.status_code, reason),
            None => result.status_code.to_string(),
        };
        result.content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();

        // Go: io.ReadAll(io.LimitReader(resp.Body, 1MB)).
        let body = match read_capped(response, MAX_BODY).await {
            Ok(b) => b,
            Err(e) => {
                result.error = format!("failed to read response body: {e}");
                return result;
            }
        };
        result.body = String::from_utf8_lossy(&body).into_owned();
        if let Some(convert) = fmt.convert_from_html {
            if result.content_type.contains("text/html") {
                result.body = convert(&result.body);
            }
        }
        // Go sets ContentLength *after* conversion.
        result.content_length = result.body.len();
        result
    }

    /// Go `fetchHandler.fetchRobots`: nil (allow all) when robots.txt is
    /// missing or unreachable; an error when the server returns a non-OK
    /// status or the content cannot be read/parsed. The request shares the
    /// caller's client, so it inherits the same redirect policy (domain
    /// lists + SSRF) and the same cross-host header stripping.
    async fn fetch_robots(
        &self,
        ctx: &Context,
        client: &reqwest::Client,
        target: &url::Url,
        headers: &HashMap<String, String>,
        timeout: Duration,
    ) -> std::result::Result<Option<robots::RobotsData>, String> {
        // Go: robotsURL = scheme + "://" + Host + "/robots.txt" — userinfo,
        // query and fragment dropped; clone+set_path preserves the host
        // exactly (IPv6 brackets, port).
        let mut robots_url = target.clone();
        robots_url.set_path("/robots.txt");
        robots_url.set_query(None);
        robots_url.set_fragment(None);
        // Go's Host excludes userinfo.
        let _ = robots_url.set_username("");
        let _ = robots_url.set_password(None);

        // Go: SetIdentity + caller headers (no Accept header).
        let mut request = match client
            .request(reqwest::Method::GET, robots_url.clone())
            .build()
        {
            Ok(r) => r,
            Err(_) => return Ok(None),
        };
        useragent::set_identity(&mut request, ctx).await;
        for (k, v) in headers {
            if let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) {
                request.headers_mut().insert(name, value);
            }
        }

        // Go's SSRF dial control refuses non-public IP literals; an
        // unreachable robots.txt means "allow the fetch".
        if !self.allow_private_ips && ssrf::guard_url(&robots_url).is_err() {
            return Ok(None);
        }

        let policy = |u: &url::Url| -> std::result::Result<(), String> {
            self.check_domain_allowed(u)?;
            if !self.allow_private_ips {
                ssrf::guard_url(u)?;
            }
            Ok(())
        };
        let caller_keys: BTreeSet<String> = headers.keys().map(|k| k.to_lowercase()).collect();
        let caller_referer = redirect::caller_referer(request.headers());
        let outcome = match redirect::send_with_redirects(
            client,
            timeout,
            &request,
            &robots_url,
            &caller_keys,
            caller_referer.as_deref(),
            &policy,
        )
        .await
        {
            Ok(o) => o,
            // Go: unreachable robots.txt — including a CheckRedirect policy
            // error — allows the fetch; the main request re-runs the checks.
            Err(_) => return Ok(None),
        };
        let response = outcome.response;

        // 404: no robots.txt → allow.
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        if response.status().as_u16() != 200 {
            return Err(format!("unexpected status {}", response.status().as_u16()));
        }

        // Go: io.ReadAll(io.LimitReader(resp.Body, 64KB)).
        let body = match read_capped(response, MAX_ROBOTS).await {
            Ok(b) => b,
            Err(e) => return Err(format!("failed to read robots.txt: {e}")),
        };
        match robots::RobotsData::from_bytes(&body) {
            Ok(r) => Ok(Some(r)),
            Err(e) => Err(format!("failed to parse robots.txt: {e}")),
        }
    }

    /// Go `fetchHandler.checkDomainAllowed`: nil when the host is permitted
    /// by the configured allow/block lists; a descriptive error otherwise.
    /// When neither list is configured, every URL is allowed. The block list
    /// is checked first.
    fn check_domain_allowed(&self, u: &url::Url) -> std::result::Result<(), String> {
        // Go: u.Hostname() — IPv6 brackets stripped, no port.
        let host = u
            .host_str()
            .map(|h| h.trim_matches(|c| c == '[' || c == ']'))
            .unwrap_or_default();
        if host.is_empty() {
            return Err("URL has no host".to_string());
        }
        let matches_any = |patterns: &[String]| patterns.iter().any(|p| matches_domain(host, p));
        if !self.blocked_domains.is_empty() && matches_any(&self.blocked_domains) {
            return Err(format!("URL host {host:?} is blocked by blocked_domains"));
        }
        if !self.allowed_domains.is_empty() && !matches_any(&self.allowed_domains) {
            return Err(format!("URL host {host:?} is not in allowed_domains"));
        }
        Ok(())
    }
}

impl Instructable for FetchToolSet {
    /// Go `ToolSet.Instructions`.
    fn instructions(&self) -> String {
        let mut b = String::from("## Fetch Tool\n\nFetch HTTP/HTTPS URLs; respects robots.txt.");
        if !self.state.allowed_domains.is_empty() {
            b.push_str(&format!(
                "\n\nThis tool is restricted to these domains (and any subdomain): {}. Other hosts are rejected without a network call.",
                self.state.allowed_domains.join(", ")
            ));
        }
        if !self.state.blocked_domains.is_empty() {
            b.push_str(&format!(
                "\n\nThis tool must not fetch these domains (or any subdomain): {}. They are rejected without a network call.",
                self.state.blocked_domains.join(", ")
            ));
        }
        b
    }
}

#[async_trait]
impl ToolSet for FetchToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let state = self.state.clone();
        let handler = new_handler(fetch_schema(), move |ctx: Context, args: FetchArgs| {
            let state = state.clone();
            async move { state.call_tool(&ctx, &args).await }
        });

        Ok(vec![Tool {
            name: TOOL_NAME_FETCH.into(),
            category: CATEGORY.into(),
            description: "Fetch HTTP/HTTPS URLs; return response bodies and metadata.".into(),
            parameters: fetch_schema(),
            output_schema: json!({"type": "string"}),
            handler: Some(handler),
            annotations: ToolAnnotations {
                title: "Fetch URLs".into(),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    /// Go: the set is `Instructable` only — not `Startable` (Go
    /// `TestFetchTool_StartStop` asserts the type assertion fails).
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

/// Go `tools.MustSchemaFor[ToolArgs]` with the fetch-specific tweaks in
/// `Tools()`. Property order mirrors the Go struct field order (urls,
/// format, timeout).
fn fetch_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "urls": {
                "description": "URLs to fetch",
                "items": {"type": "string"},
                "minItems": 1,
                "type": "array"
            },
            "format": {
                "description": "Output format",
                "enum": ["text", "markdown", "html"],
                "type": "string"
            },
            "timeout": {
                "description": "Request timeout in seconds (default: 30)",
                "maximum": 300,
                "minimum": 1,
                "type": "integer"
            }
        },
        "required": ["urls", "format"],
        "type": "object"
    })
}

/// Go `formatHandler`: how a fetch output format negotiates with the server
/// (`Accept` header) and post-processes an HTML response body. A nil
/// `convert_from_html` means the body is returned as-is.
struct FormatHandler {
    accept: &'static str,
    convert_from_html: Option<fn(&str) -> String>,
}

/// Go `formatHandlers` + `defaultFormatHandler` + `formatHandlerFor`.
fn format_handler_for(format: &str) -> FormatHandler {
    match format {
        "markdown" => FormatHandler {
            accept: "text/markdown;q=1.0, text/plain;q=0.9, text/html;q=0.7, */*;q=0.1",
            convert_from_html: Some(html_to_markdown),
        },
        "html" => FormatHandler {
            accept: "text/html;q=1.0, text/plain;q=0.8, */*;q=0.1",
            convert_from_html: None,
        },
        "text" => FormatHandler {
            accept: "text/plain;q=1.0, text/markdown;q=0.9, text/html;q=0.8, */*;q=0.1",
            convert_from_html: Some(html2text::html2text),
        },
        // Go: unknown/empty format keeps a safe fallback.
        _ => FormatHandler {
            accept: "text/plain;q=1.0, */*;q=0.1",
            convert_from_html: None,
        },
    }
}

/// Go `htmlToMarkdown`: conversion errors return the raw HTML.
fn html_to_markdown(html: &str) -> String {
    match markdown::convert_string(html) {
        Ok(md) => md,
        Err(_) => html.to_string(),
    }
}

/// Go `io.ReadAll(io.LimitReader(body, max))`: read at most `max` bytes.
async fn read_capped(
    response: reqwest::Response,
    max: u64,
) -> std::result::Result<Vec<u8>, String> {
    use futures::StreamExt;
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        let room = (max - body.len() as u64) as usize;
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() as u64 >= max {
            break;
        }
    }
    Ok(body)
}

/// Go `url.URL.Host`: host + explicit port. Deviation: Rust's `Url`
/// normalizes the host to lowercase and drops default ports, so this reports
/// the normalized form (Go keeps both as written).
pub fn go_host(u: &url::Url) -> String {
    let host = u.host_str().unwrap_or_default();
    match u.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// Go `matchesDomain`: reports whether `host` matches `pattern`
/// (case-insensitive).
///
/// Supported pattern shapes:
///
/// - **Bare domain** (`example.com`) matches the host exactly *or* any
///   subdomain (`docs.example.com`); it does NOT match unrelated hosts that
///   share a suffix (`badexample.com`).
/// - **Leading dot** (`.example.com`) matches strict subdomains only — the
///   apex `example.com` is excluded.
/// - **Wildcard glob** (`*.example.com`) is an alias for the leading-dot
///   form: strict subdomains only.
/// - **CIDR** (`10.0.0.0/8`, `169.254.0.0/16`, `::1/128`, `fc00::/7`)
///   matches when the host parses as an IP address inside the network.
///   Hostname hosts never match a CIDR pattern.
///
/// Trailing dots used in FQDN form (`example.com.`) are stripped from both
/// host and pattern before matching.
pub fn matches_domain(host: &str, pattern: &str) -> bool {
    let host = host.trim();
    let pattern = pattern.trim();
    if host.is_empty() || pattern.is_empty() {
        return false;
    }

    // CIDR pattern: the host must parse as an IP address inside the network.
    // CIDRs always contain '/', so detect them cheaply first.
    if pattern.contains('/') {
        if let Some(net) = parse_cidr(pattern) {
            // Go: url.Hostname() already strips IPv6 brackets; be defensive.
            let trimmed = host.trim_matches(|c| c == '[' || c == ']');
            let ip_str = trimmed.strip_suffix('.').unwrap_or(trimmed);
            if let Ok(ip) = ip_str.parse::<IpAddr>() {
                // Go normalizes with To4() before Contains; the port's
                // `GoIpNet::contains` does the same.
                return net.contains(ip);
            }
            return false;
        }
        // Malformed CIDRs are rejected at config-load time; if one slips
        // through, fall through to the string matcher, which never matches.
    }

    // Normalize IPv4-mapped IPv6 addresses to dotted-quad for string
    // comparison ("::ffff:169.254.169.254" matches "169.254.169.254").
    let mut host_norm = host.to_string();
    if let Ok(ip) = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<IpAddr>()
    {
        host_norm = normalize_ip_string(ip);
    }
    let mut pattern_norm = pattern.to_string();
    if let Ok(ip) = pattern
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<IpAddr>()
    {
        pattern_norm = normalize_ip_string(ip);
    }

    let host_norm = lowercase_trim_dot(&host_norm);
    let pattern_norm = lowercase_trim_dot(&pattern_norm);

    // Wildcard glob "*.example.com" is an alias for ".example.com".
    let pattern_norm = match pattern_norm.strip_prefix("*.") {
        Some(rest) => format!(".{rest}"),
        None => pattern_norm,
    };

    if pattern_norm.is_empty() || pattern_norm == "." {
        return false;
    }
    if pattern_norm.starts_with('.') {
        // Strict subdomain match: ".example.com" matches "x.example.com"
        // but not "example.com".
        return host_norm.ends_with(&pattern_norm);
    }
    // Apex or subdomain match.
    host_norm == pattern_norm || host_norm.ends_with(&format!(".{pattern_norm}"))
}

/// Go `strings.TrimSuffix(strings.ToLower(s), ".")`.
fn lowercase_trim_dot(s: &str) -> String {
    let lower = s.to_lowercase();
    match lower.strip_suffix('.') {
        Some(stripped) => stripped.to_string(),
        None => lower,
    }
}

/// Go `net.IP.String()` after `To4()` normalization: dotted-quad for IPv4
/// and IPv4-mapped IPv6, RFC 5952 otherwise.
fn normalize_ip_string(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
    }
}

/// Go `net.IP`'s v4-in-v6 prefix (the first 12 bytes of `::ffff:0:0/96`).
const V4_IN_V6_PREFIX: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];

/// Go `net.IP.To4()`: the 4-byte form for IPv4 or IPv4-mapped IPv6, else
/// nil.
fn to4_bytes(ip: &[u8]) -> Option<[u8; 4]> {
    match ip.len() {
        4 => Some(ip.try_into().expect("4-byte slice")),
        16 if ip[..10].iter().all(|&b| b == 0) && ip[10] == 0xff && ip[11] == 0xff => {
            Some(ip[12..16].try_into().expect("4-byte slice"))
        }
        _ => None,
    }
}

/// Go `net.CIDRMask(ones, bits)`.
fn cidr_mask(ones: u8, bits: u32) -> Vec<u8> {
    debug_assert!(bits == 32 || bits == 128);
    let len = (bits / 8) as usize;
    let mut m = vec![0u8; len];
    let mut n = ones;
    for b in m.iter_mut() {
        if n >= 8 {
            *b = 0xff;
            n -= 8;
        } else {
            *b = !(0xff >> n);
            n = 0;
        }
    }
    m
}

/// Go `net.IP.Mask` for the `ParseCIDR` shapes (16-byte address, 4- or
/// 16-byte mask): a 4-byte mask applies to the last 4 bytes of a
/// v4-mapped address; lengths must then agree.
fn mask_ip(ip: &[u8], mask: &[u8]) -> Vec<u8> {
    let mut ip = ip;
    if mask.len() == 4 && ip.len() == 16 && ip[..12] == V4_IN_V6_PREFIX {
        ip = &ip[12..];
    }
    if ip.len() != mask.len() {
        // Go returns nil; an empty net never contains anything.
        return Vec::new();
    }
    ip.iter().zip(mask.iter()).map(|(a, b)| a & b).collect()
}

/// Go `net.IPNet` — only the fields `Contains` reads.
#[derive(Debug, Clone)]
struct GoIpNet {
    /// Network address after masking: 4 bytes for v4 CIDRs, 16 for v6
    /// CIDRs (including v4-mapped ones — Go's `IP.Mask` keeps the 16-byte
    /// form when the mask is 16 bytes).
    ip: Vec<u8>,
    mask: Vec<u8>,
}

/// Go `net.ParseCIDR` — the subset `matchesDomain` relies on. `netip.ParseAddr`
/// rejects zones and leading zeros (as does Rust's `IpAddr` parse); the mask
/// must be all ASCII digits within `0..=BitLen` (32 for v4, 128 for v6 —
/// v4-mapped addresses count as v6).
fn parse_cidr(s: &str) -> Option<GoIpNet> {
    // Go: stringslite.Cut(s, "/") — first '/'.
    let (addr, mask) = s.split_once('/')?;
    let ip: IpAddr = addr.parse().ok()?;
    // Go: dtoi — all digits, no overflow (the BitLen bound catches big ones).
    if mask.is_empty() || !mask.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ones: u32 = mask.parse().ok()?;
    let bits = if ip.is_ipv4() { 32 } else { 128 };
    if ones > bits {
        return None;
    }
    let mask_bytes = cidr_mask(ones as u8, bits);
    // Go: addr16 = As16() — v4 becomes the v4-mapped 16-byte form.
    let addr16: [u8; 16] = match ip {
        IpAddr::V4(v4) => v4.to_ipv6_mapped().octets(),
        IpAddr::V6(v6) => v6.octets(),
    };
    Some(GoIpNet {
        ip: mask_ip(&addr16, &mask_bytes),
        mask: mask_bytes,
    })
}

impl GoIpNet {
    /// Go `net.IPNet.Contains` (query normalized with `To4()`), including
    /// `networkNumberAndMask`'s mask-length reconciliation.
    fn contains(&self, query: IpAddr) -> bool {
        // networkNumberAndMask: the network reduces to 4 bytes when it is
        // v4 or v4-mapped; a 16-byte mask then slices to its last 4 bytes.
        let nn: Vec<u8> = match to4_bytes(&self.ip) {
            Some(v4) => v4.to_vec(),
            None => {
                if self.ip.len() != 16 {
                    return false;
                }
                self.ip.clone()
            }
        };
        let mut m: &[u8] = &self.mask;
        match m.len() {
            4 => {
                if nn.len() != 4 {
                    return false;
                }
            }
            16 => {
                if nn.len() == 4 {
                    m = &m[12..];
                }
            }
            _ => return false,
        }
        // Go: `if x := ip.To4(); x != nil { ip = x }`.
        let q: Vec<u8> = match query {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => v4.octets().to_vec(),
                None => v6.octets().to_vec(),
            },
        };
        if q.len() != nn.len() {
            return false;
        }
        nn.iter()
            .zip(m)
            .zip(q.iter())
            .all(|((a, b), c)| a & b == c & b)
    }
}

#[cfg(test)]
#[path = "fetch_tests.rs"]
mod fetch_tests;

#[cfg(test)]
#[path = "expander_tests.rs"]
mod expander_tests;
