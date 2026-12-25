//! Port of docker-agent `pkg/upstream` (`headers.go`): utilities for
//! propagating HTTP headers from incoming API requests to outbound toolset
//! HTTP calls.
//!
//! Go delegates `${headers.NAME}` expansion to `pkg/js.ExpandMapFunc` (the
//! goja engine by default; the engine-less `expand_off.go` variant under the
//! `docker_agent_no_js_expansion` build tag). Rust has no goja here and the
//! workspace `js` module is not ported yet (see lib.rs), so the engine-less
//! algorithm (`expand_off.go` + `braces.go`) is inlined below — it passes
//! every test in `headers_test.go`. When the `js` module is ported,
//! `expand_map_func` moves there and this module delegates to it.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use ruagent_core::Context;
use url::{Host, Url};

use crate::httpclient::{HttpError, HttpResult, Middleware, Next};

/// Context carrier for the upstream headers. Go uses a private
/// `contextKey{}`; Rust keys context values by `TypeId`, and the newtype
/// keeps a bare `HeaderMap` stored by other code from colliding.
#[derive(Clone)]
struct UpstreamHeaders(HeaderMap);

/// Port of Go `WithHeaders`: returns a new context carrying the given HTTP
/// headers.
pub fn with_headers(ctx: &Context, headers: HeaderMap) -> Context {
    ctx.with_value(UpstreamHeaders(headers))
}

/// Port of Go `HeadersFromContext`: `None` if no headers are present.
pub fn headers_from_context(ctx: &Context) -> Option<HeaderMap> {
    ctx.value::<UpstreamHeaders>()
        .map(|h| h.0.clone())
}

/// Port of Go `Handler` (the echo middleware `pkg/server` installs via
/// `echo.WrapMiddleware(upstream.Handler)`): Go wraps an `http.Handler` and
/// stores a clone of the incoming request headers in the request context for
/// downstream toolset forwarding. This workspace has no `http.Handler` type
/// to wrap, so the server's request entry point calls this before dispatch.
pub fn with_request_headers(ctx: &Context, headers: &HeaderMap) -> Context {
    with_headers(ctx, headers.clone())
}

/// Port of Go `SameOrigin`: reports whether target has the same scheme,
/// host, and effective port as rawURL.
pub fn same_origin(raw_url: &str, target: &Url) -> bool {
    let origin = parse_origin(raw_url);
    !origin.is_empty() && origin == origin_of(target)
}

/// Port of Go `parseOrigin`.
fn parse_origin(raw_url: &str) -> String {
    Url::parse(raw_url)
        .map(|u| origin_of(&u))
        .unwrap_or_default()
}

/// Port of Go `requestOrigin`.
fn request_origin(req: &reqwest::Request) -> String {
    origin_of(req.url())
}

/// Port of Go `origin`.
fn origin_of(u: &Url) -> String {
    if u.scheme().is_empty() {
        return String::new();
    }
    // Go lowercases scheme and hostname; the url crate (WHATWG) already does.
    let host = match u.host() {
        Some(Host::Domain(d)) => d.to_ascii_lowercase(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        // Go: netip.ParseAddr + Unmap — an IPv4-mapped IPv6 literal collapses
        // to its v4 form so both spellings share one origin.
        Some(Host::Ipv6(ip)) => ip.to_canonical().to_string(),
        None => return String::new(),
    };
    if host.is_empty() {
        return String::new();
    }
    // Go keeps an explicit port unless it equals the scheme default; the url
    // crate already drops default ports at parse time, so Some(_) here is
    // always a non-default port.
    let host = match u.port() {
        Some(port) => join_host_port(&host, port),
        None if host.contains(':') => format!("[{host}]"),
        None => host,
    };
    format!("{}://{host}", u.scheme())
}

/// Port of Go `net.JoinHostPort`: brackets IPv6 literals.
fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Port of Go `ResolveHeaders`: resolves `${headers.NAME}` placeholders in
/// header values using upstream headers from the context. Header names in
/// the placeholder are case-insensitive, matching HTTP header convention.
///
/// For example, given the config header
/// `Authorization: ${headers.Authorization}` and an upstream request with
/// `Authorization: Bearer token`, the resolved value will be `Bearer token`.
///
/// Deviation: Go returns the input map itself when it is nil or empty; Rust
/// maps have no nil, so both cases yield an empty map.
pub fn resolve_headers(
    ctx: &Context,
    headers: &HashMap<String, String>,
) -> HashMap<String, String> {
    if headers.is_empty() {
        return headers.clone();
    }
    // Go: `upstream == nil` → placeholders are left as-is.
    let Some(upstream) = headers_from_context(ctx) else {
        return headers.clone();
    };
    expand_map_func(
        headers,
        "headers",
        &|name| {
            // Go passes `upstream.Get`: case-insensitive, "" when missing.
            upstream
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        },
        Some(&rewrite_bracket_notation),
    )
}

fn header_placeholder_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    // Go `headerPlaceholderRe`: matches `${headers.NAME}` and captures the
    // header name so we can rewrite it to bracket notation for the lookup.
    RE.get_or_init(|| regex::Regex::new(r"\$\{\s*headers\.([^}]+)\}").expect("static regex"))
}

/// Port of Go `rewriteBracketNotation`: rewrites `${headers.NAME}` to
/// `${headers["NAME"]}` so that header names containing hyphens (e.g.
/// X-Request-Id) are accessed correctly by the lookup.
fn rewrite_bracket_notation(text: &str) -> String {
    header_placeholder_re()
        .replace_all(text, |caps: &regex::Captures| {
            let name = caps[1].trim();
            // Go: `${headers["` + name + `"]}` — raw string keeps the
            // quotes and braces unambiguous.
            format!(r#"${{headers["{name}"]}}"#)
        })
        .into_owned()
}

/// Port of Go `js.ExpandMapFunc` (engine-less variant, `expand_off.go`):
/// resolves `${objName.NAME}` and `${objName["NAME"]}` /
/// `${objName['NAME']}` in map values through lookup. Each value is
/// optionally preprocessed first. Expressions the member pattern rejects
/// stay as-is; the JS-engine variant would evaluate arbitrary expressions
/// there instead (see module docs).
fn expand_map_func(
    values: &HashMap<String, String>,
    obj_name: &str,
    lookup: &(dyn Fn(&str) -> String + Sync),
    preprocess: Option<&dyn Fn(&str) -> String>,
) -> HashMap<String, String> {
    let member = regex::Regex::new(&format!(
        r#"^\s*{}(?:\.([A-Za-z_][A-Za-z0-9_]*)|\[\s*"([^"]*)"\s*\]|\[\s*'([^']*)'\s*\])\s*$"#,
        regex::escape(obj_name)
    ))
    .expect("static member pattern");

    let mut resolved = HashMap::with_capacity(values.len());
    for (k, v) in values {
        let v = match preprocess {
            Some(f) => f(v),
            None => v.clone(),
        };
        resolved.insert(
            k.clone(),
            expand(&v, &|expr| {
                let caps = member.captures(expr)?;
                // Go `cmp.Or(m[1], m[2], m[3])`: the first matched group
                // (dot, double-quoted bracket, single-quoted bracket).
                let name = caps
                    .get(1)
                    .or_else(|| caps.get(2))
                    .or_else(|| caps.get(3))
                    .map(|m| m.as_str())
                    .unwrap_or("");
                Some(lookup(name))
            }),
        );
    }
    resolved
}

/// Port of Go `expand` (shared by `expand_off.go` and the engine's
/// per-expression fallback in `expand.go`): replaces each top-level `${...}`
/// expression of text that resolve accepts. The others are kept whole,
/// placeholders nested in them included, as the engine keeps an expression
/// it fails to evaluate.
fn expand(text: &str, resolve: &(dyn Fn(&str) -> Option<String> + Sync)) -> String {
    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let Some(idx) = text[i..].find("${") else {
            result.push_str(&text[i..]);
            break;
        };
        let start = i + idx;
        result.push_str(&text[i..start]);

        let Some(end) = find_closing_brace(text, start + 2) else {
            // Unclosed expression — write the rest as-is.
            result.push_str(&text[start..]);
            break;
        };

        match resolve(&text[start + 2..end]) {
            Some(v) => result.push_str(&v),
            None => result.push_str(&text[start..end + 1]),
        }
        i = end + 1;
    }
    result
}

/// Port of Go `findClosingBrace` (`braces.go`): returns the index of the
/// closing `}` for a `${...}` expression starting at pos (which points to
/// the first character after "${`). Handles nested braces, template
/// literals, and quoted strings. `None` if no matching brace is found.
fn find_closing_brace(text: &str, pos: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut quote = 0u8;
    let mut i = pos;
    while i < bytes.len() && depth > 0 {
        let ch = bytes[i];
        if quote != 0 {
            if ch == b'\\' && i + 1 < bytes.len() {
                i += 2; // escaped char, then the loop step
                continue;
            }
            if ch == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match ch {
            b'"' | b'\'' | b'`' => quote = ch,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Port of Go `HeaderResolver`: resolves configured header values into the
/// final values to set on an outbound request. It is invoked once per
/// request with the request's context, so implementations can consult
/// dynamic sources (e.g. upstream headers stored in the context, or
/// environment providers backed by rotating credentials) without going stale
/// on long-lived connections.
pub type HeaderResolver =
    Arc<dyn Fn(&Context, &HashMap<String, String>) -> HashMap<String, String> + Send + Sync>;

/// Port of Go `http.RoundTripper`: the base transport a `HeaderTransport`
/// wraps. `reqwest::Client` implements it directly.
#[async_trait]
pub trait Transport: Send + Sync {
    async fn round_trip(&self, req: reqwest::Request) -> HttpResult;
}

#[async_trait]
impl Transport for reqwest::Client {
    async fn round_trip(&self, req: reqwest::Request) -> HttpResult {
        Ok(self.execute(req).await?)
    }
}

/// Port of Go `headerTransport`: wraps a base transport to set custom
/// headers. The first request pins the origin; redirects to another origin
/// do not receive the configured headers.
pub struct HeaderTransport {
    base: Arc<dyn Transport>,
    /// Effective origin (Go's `origin` field), pinned on the first round
    /// trip when not given at construction (Go's `originOnce`).
    origin: OnceLock<String>,
    /// Origin pinned at construction ("" = pin on first request).
    pinned: String,
    headers: HashMap<String, String>,
    resolve: HeaderResolver,
}

impl HeaderTransport {
    /// Port of Go `NewHeaderTransport`.
    pub fn new(base: Arc<dyn Transport>, headers: HashMap<String, String>) -> Self {
        Self::with_resolver_for_origin(base, "", headers, None)
    }

    /// Port of Go `NewHeaderTransportForOrigin`: pins the origin before the
    /// first request so a shared transport cannot be initialized by the
    /// wrong caller.
    pub fn for_origin(
        base: Arc<dyn Transport>,
        origin: &str,
        headers: HashMap<String, String>,
    ) -> Self {
        Self::with_resolver_for_origin(base, origin, headers, None)
    }

    /// Port of Go `NewHeaderTransportWithResolver`: resolves the header
    /// values through `resolve` on every request.
    pub fn with_resolver(
        base: Arc<dyn Transport>,
        headers: HashMap<String, String>,
        resolve: HeaderResolver,
    ) -> Self {
        Self::with_resolver_for_origin(base, "", headers, Some(resolve))
    }

    /// Port of Go `NewHeaderTransportWithResolverForOrigin`: combines
    /// per-request resolution with an explicitly pinned origin.
    pub fn with_resolver_for_origin(
        base: Arc<dyn Transport>,
        origin: &str,
        headers: HashMap<String, String>,
        resolve: Option<HeaderResolver>,
    ) -> Self {
        // Go: `if resolve == nil { resolve = ResolveHeaders }`.
        let resolve: HeaderResolver = resolve.unwrap_or_else(|| {
            Arc::new(|ctx: &Context, headers: &HashMap<String, String>| {
                resolve_headers(ctx, headers)
            })
        });
        Self {
            base,
            origin: OnceLock::new(),
            pinned: origin.to_string(),
            headers,
            resolve,
        }
    }

    /// Port of Go `headerTransport.RoundTrip`.
    ///
    /// `redirect_from` carries the URL of the request that produced the
    /// redirect response this request follows — Go reads it from
    /// `req.Response.Request.URL`, which `net/http`'s client sets on each
    /// redirect hop (`client.go`). reqwest follows redirects inside
    /// `Client::execute`, so a transport built on it only ever sees the
    /// original request; callers that need per-hop control (like Go's
    /// `http.Client` around a RoundTripper) build their client with
    /// `redirect(Policy::none())` and pass the previous hop's URL here.
    ///
    /// Deviation: Go clones the request (sharing its body); reqwest can only
    /// clone a replayable body, so a non-replayable request is an error
    /// instead of proceeding with a shared body.
    pub async fn round_trip(
        &self,
        ctx: &Context,
        req: reqwest::Request,
        redirect_from: Option<&Url>,
    ) -> HttpResult {
        self.trip(self.base.as_ref(), ctx, req, redirect_from).await
    }

    async fn trip(
        &self,
        base: &dyn Transport,
        ctx: &Context,
        req: reqwest::Request,
        redirect_from: Option<&Url>,
    ) -> HttpResult {
        // Go: refuse HTTPS-downgrade redirects. (Go redacts credentials in
        // the message via URL.Redacted; reqwest URLs are logged as-is.)
        if let Some(prev) = redirect_from {
            if prev.scheme() == "https" && req.url().scheme() != "https" {
                return Err(HttpError::Other(format!(
                    "refusing HTTPS downgrade redirect to {:?}",
                    req.url()
                )));
            }
        }

        // Pin the origin once (Go's `originOnce.Do`).
        let origin = self.origin.get_or_init(|| {
            if self.pinned.is_empty() {
                request_origin(&req)
            } else {
                self.pinned.clone()
            }
        });

        let mut req = req
            .try_clone()
            .ok_or_else(|| HttpError::Other("request body is not replayable".into()))?;

        if request_origin(&req) == *origin {
            for (key, value) in (self.resolve)(ctx, &self.headers) {
                // Go's Header.Set accepts any key/value at Set time and only
                // fails on the wire; reqwest validates eagerly, so skip what
                // it would reject.
                let Ok(name) = HeaderName::from_bytes(key.as_bytes()) else {
                    tracing::debug!(header = %key, "upstream: skipping invalid header name");
                    continue;
                };
                let Ok(value) = HeaderValue::from_str(&value) else {
                    tracing::debug!(header = %key, "upstream: skipping invalid header value");
                    continue;
                };
                req.headers_mut().insert(name, value);
            }
        }
        base.round_trip(req).await
    }
}

/// Bridges the middleware chain into [`Transport`] so a `HeaderTransport`
/// can serve as an `httpclient::Middleware` (the workspace's analog of Go's
/// `http.Client{Transport: NewHeaderTransport(...)}`); the chain then is the
/// base transport and the `base` field is unused in that mode.
struct ChainTransport<'a> {
    ctx: &'a Context,
    next: Next<'a>,
}

#[async_trait]
impl Transport for ChainTransport<'_> {
    async fn round_trip(&self, req: reqwest::Request) -> HttpResult {
        // `Next` is `Copy`; run consumes it.
        self.next.run(self.ctx, req).await
    }
}

#[async_trait]
impl Middleware for HeaderTransport {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let base = ChainTransport { ctx, next };
        self.trip(&base, ctx, req, None).await
    }
}

#[cfg(test)]
mod tests;