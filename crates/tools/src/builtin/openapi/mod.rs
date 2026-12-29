//! Port of `pkg/tools/builtin/openapi`: generates HTTP tools from an
//! OpenAPI 3.x specification fetched at toolset-creation time. Each
//! operation becomes one tool whose handler classifies call arguments into
//! path placeholders, query parameters, and `body_`-prefixed JSON-body
//! fields, then executes the HTTP request.
//!
//! Source: `openapi.go` (450), `spec.go` (1032, see [`spec`]), `limit.go`
//! (22), `creator.go` (17). Deviations from Go:
//!
//! - Go's `CreateToolSet` builds a `js.NewJsExpander(envProvider)`
//!   internally; the JavaScript engine is not ported, so the expander is
//!   injected by the caller (the teamloader creator wires the engine-less
//!   `EnvExpander`, the same deviation `WithExpander` documents in the
//!   loader). Go expands the spec URL once inside `CreateToolSet`; the
//!   async [`HeaderExpander`] makes [`OpenApiToolSet::create_tool_set`]
//!   async for the same step.
//! - Go's `headerExpander` interface declares only `ExpandMap` (the URL
//!   expansion uses the concrete `*js.Expander`); the port's trait declares
//!   both `expand` and `expand_map`.
//! - Go distinguishes a nil expander (typed `*js.Expander(nil)`) and a nil
//!   headers map: `ExpandMap(nil)` returns nil without panicking, while any
//!   non-nil map — even empty — panics on the nil receiver. The port stores
//!   `Option` and a `BTreeMap` (never nil): `None` panics only when
//!   expansion is actually needed (non-empty headers), and an empty map
//!   counts as Go's nil map.
//! - Go's `setHeaders` runs `upstream.ResolveHeaders` for legacy
//!   `${headers.NAME}` templates; neither that resolver nor the JS engine
//!   is ported, so custom headers are set as-is (same as the api slice).
//! - SSRF: Go dials through a guarded transport, so every hop — including
//!   redirect targets — is filtered at dial time. The port guards
//!   IP-literal URLs before sending (like the api port) and resolves
//!   hostnames through [`ssrf::SsrfResolver`]; an IP-literal *redirect
//!   target* is the one path Go would catch and reqwest would not.
//! - Go's `json.Marshal` of the body map sorts keys; the port's
//!   `preserve_order` serde_json keeps insertion order. Servers parse the
//!   JSON, so only byte-level diffs differ.
//! - Go's `mergedPairs` cache shares merged substructure through
//!   `yaml.MapSlice` slice headers, so a 29-level pure-ref diamond costs
//!   O(levels). Owned `serde_yaml::Value`s materialize every node, so the
//!   port caps each merge result at `MERGE_MATERIALIZE_BUDGET` nodes
//!   (subtrees past the budget are dropped). Ordinary specs stay far
//!   under the budget; see the `spec` module.
//! - Go's `fmt.Sprintf("%v", value)` renders float64 with Go's rules
//!   (`1e+21`); the port uses Rust's shortest round-trip form (`1e21`).
//!   Only extreme exponents differ; no Go test covers them. JSON `null`
//!   formats as Go's `<nil>`.
//! - Go's `Tools(ctx)` threads the context into the spec fetch for
//!   cancellation; the port uses `ctx` only for the identity headers (the
//!   reqwest client timeout bounds the request, like Go's
//!   `http.Client.Timeout`).
//! - `output_schema`: Go leaves it unset; the port keeps the `Tool`
//!   default.

mod spec;

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet,
};
use ruagent_core::{Error, Result};
use ruagent_platform::httpclient::ssrf;
use ruagent_platform::useragent;
use serde_json::{json, Map, Value};

use crate::capabilities::Instructable;
use crate::handler::unmarshal_tool_arguments;

use spec::{parse_openapi_spec, OpenApiDocument, OpenApiOperation};

/// Go `httpclient` safe-transport dial timeout. `ssrf::DIAL_TIMEOUT` is
/// private; mirrored here (30s connect + keepalive, as the safe client).
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `openapi.go`'s generated-call body read cap: `io.LimitReader(body,
/// 1<<20)`.
const MAX_BODY: u64 = 1 << 20;

/// Go `fetchSpec`'s spec read cap: `io.LimitReader(body, 10<<20)`.
const SPEC_MAX_BYTES: u64 = 10 << 20;

/// Go `limit.go` `maxOutputSize`.
const MAX_OUTPUT_SIZE: i64 = 30_000;

/// Go `headerExpander` (plus the `Expand` that `CreateToolSet` uses for the
/// spec URL): resolves `${...}` templates in the configured header values
/// at call time.
///
/// Deviation: Go's methods are synchronous; ruagent environment lookups are
/// async, so expansion is async here too (see the module docs).
#[async_trait]
pub trait HeaderExpander: Send + Sync {
    /// Go `js.Expander.Expand` (used by `CreateToolSet` for the spec URL).
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String;

    /// Go `ExpandMap`: expands each value without modifying the input map.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String>;
}

/// Go's `With*` options as a struct.
#[derive(Default)]
pub struct OpenApiOptions {
    /// Go `WithTimeout` (unset keeps `httpclient.DefaultToolHTTPTimeout`).
    pub timeout: Option<Duration>,
    /// Go `WithMaxOutputBytes`: limits the returned text; zero disables the
    /// cutoff. The HTTP response still has a separate 1 MiB read limit.
    /// (unset keeps `maxOutputSize`).
    pub max_output_bytes: Option<i64>,
    /// Go `WithAllowPrivateIPs`: disables SSRF dial-time protection on both
    /// the spec fetch and the generated tools' HTTP calls. Operators opt in
    /// via `allow_private_ips: true`; tests use it to talk to local mock
    /// servers.
    pub allow_private_ips: bool,
    /// Go `WithExpander`; `None` is the typed-nil `*js.Expander(nil)`.
    pub expander: Option<Arc<dyn HeaderExpander>>,
}

/// Go `ToolSet` state.
struct OpenApiState {
    spec_url: String,
    headers: BTreeMap<String, String>,
    timeout: Duration,
    max_output_bytes: i64,
    allow_private_ips: bool,
    expander: Option<Arc<dyn HeaderExpander>>,
}

/// Go `ToolSet`: generates HTTP tools from an OpenAPI specification.
pub struct OpenApiToolSet {
    state: Arc<OpenApiState>,
}

impl OpenApiToolSet {
    /// Go `New`: the default timeout is `httpclient.DefaultToolHTTPTimeout`
    /// and the default output limit is `maxOutputSize`. Go's nil headers map
    /// is the port's empty map (see module docs).
    pub fn new(spec_url: &str, headers: BTreeMap<String, String>, options: OpenApiOptions) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(OpenApiState {
                spec_url: spec_url.to_string(),
                headers,
                timeout: options
                    .timeout
                    .unwrap_or(ssrf::DEFAULT_TOOL_HTTP_TIMEOUT),
                max_output_bytes: options.max_output_bytes.unwrap_or(MAX_OUTPUT_SIZE),
                allow_private_ips: options.allow_private_ips,
                expander: options.expander,
            }),
        })
    }

    /// Go `CreateToolSet`. Deviation: Go builds the JS expander from the
    /// runtime config inside the constructor; the port receives the expander
    /// from the caller and expands the spec URL through it (the async step
    /// Go's synchronous `expander.Expand` performs).
    pub async fn create_tool_set(
        ctx: &Context,
        toolset: &Toolset,
        expander: Arc<dyn HeaderExpander>,
    ) -> std::result::Result<Arc<Self>, String> {
        let spec_url = expander.expand(ctx, &toolset.url, &HashMap::new()).await;

        let mut options = OpenApiOptions::default();
        if toolset.timeout > 0 {
            options.timeout = Some(Duration::from_secs(toolset.timeout as u64));
        }
        if let Some(max) = toolset.max_output_bytes {
            options.max_output_bytes = Some(max);
        }
        if toolset.allow_private_ips_enabled() {
            options.allow_private_ips = true;
        }
        options.expander = Some(expander);

        Ok(Self::new(&spec_url, toolset.headers.clone(), options))
    }

    /// Go `(*ToolSet).Instructions`.
    pub fn instructions_text(&self) -> String {
        format!(
            "## OpenAPI tools\n\nThese tools were generated from the OpenAPI specification at {}.\nEach tool corresponds to an API endpoint. Use the tool parameters as described.",
            self.state.spec_url
        )
    }

    /// Go `(*ToolSet).fetchSpec`: retrieves and parses the specification.
    async fn fetch_spec(&self, ctx: &Context) -> Result<OpenApiDocument> {
        // Go `http.NewRequestWithContext`: the URL is validated here.
        let parsed = url::Url::parse(&self.state.spec_url)
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to create request: {e}")))?;

        // Go's SSRF dial control refuses non-public IP literals at dial
        // time; reqwest dials literals without the resolver, so guard here.
        if !self.state.allow_private_ips {
            if let Err(e) = ssrf::guard_url(&parsed) {
                return Err(Error::Other(anyhow::anyhow!("request failed: {e}")));
            }
        }

        let client = self.build_client()?;
        let mut request = client
            .get(parsed.clone())
            .header("Accept", "application/json")
            .build()
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to create request: {e}")))?;
        // Go `setHeaders(req, t.headers)`: identity first, then the
        // operator-supplied headers. The spec fetch does not expand them.
        useragent::set_identity(&mut request, ctx).await;
        apply_custom_headers(&mut request, self.state.headers.clone());

        let response = client
            .execute(request)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("request failed: {e}")))?;

        if response.status() != 200 {
            return Err(Error::Other(anyhow::anyhow!(
                "unexpected status code {}",
                response.status().as_u16()
            )));
        }

        let body = read_capped(response, SPEC_MAX_BYTES)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to read response: {e}")))?;
        if body.len() as u64 >= SPEC_MAX_BYTES {
            return Err(Error::Other(anyhow::anyhow!(
                "OpenAPI spec exceeds 10MB size limit"
            )));
        }

        parse_openapi_spec(&body).map_err(|e| Error::Other(anyhow::anyhow!("{e}")))
    }

    /// Go `(*ToolSet).buildTools`.
    fn build_tools(&self, spec: &OpenApiDocument) -> Result<Vec<Tool>> {
        let base_url = self.resolve_base_url(spec)?;

        let mut result = Vec::new();
        for path_item in &spec.paths {
            for op in &path_item.operations {
                result.push(self.operation_to_tool(
                    &base_url,
                    &path_item.path,
                    &op.method,
                    &op.operation,
                ));
            }
        }

        Ok(result)
    }

    /// Go `(*ToolSet).resolveBaseURL`.
    fn resolve_base_url(&self, spec: &OpenApiDocument) -> Result<String> {
        if let Some(server) = spec.servers.first() {
            if !server.url.is_empty() {
                let mut server_url = server.url.clone();

                // Resolve relative server URLs against the spec URL.
                if !server_url.starts_with("http://") && !server_url.starts_with("https://") {
                    let spec_parsed = url::Url::parse(&self.state.spec_url).map_err(|e| {
                        Error::Other(anyhow::anyhow!("failed to parse spec URL: {e}"))
                    })?;
                    let resolved = spec_parsed.join(&server_url).map_err(|e| {
                        Error::Other(anyhow::anyhow!("failed to resolve server URL: {e}"))
                    })?;
                    server_url = resolved.as_str().to_string();
                }

                return Ok(server_url.trim_end_matches('/').to_string());
            }
        }

        // Fall back to the spec URL's origin. Go's `url.URL.Host` keeps an
        // explicit port (`host:port`); Rust's `host_str()` does not.
        let spec_parsed = url::Url::parse(&self.state.spec_url).map_err(|e| {
            Error::Other(anyhow::anyhow!("failed to parse spec URL: {e}"))
        })?;
        let port = spec_parsed
            .port()
            .map(|p| format!(":{p}"))
            .unwrap_or_default();
        Ok(format!(
            "{}://{}{}",
            spec_parsed.scheme(),
            spec_parsed.host_str().unwrap_or_default(),
            port
        ))
    }

    /// Go `(*ToolSet).operationToTool`.
    fn operation_to_tool(
        &self,
        base_url: &str,
        path: &str,
        method: &str,
        op: &OpenApiOperation,
    ) -> Tool {
        let name = operation_tool_name(path, method, op);
        let desc = operation_description(path, method, op);
        let schema = operation_schema(op);

        let read_only = matches!(method, "GET" | "HEAD" | "OPTIONS");

        Tool {
            name,
            category: "openapi".into(),
            description: desc.clone(),
            parameters: schema.clone(),
            handler: Some(Arc::new(OpenApiCallHandler {
                schema,
                handler: OpenApiHandler {
                    base_url: base_url.to_string(),
                    path: path.to_string(),
                    method: method.to_string(),
                    headers: self.state.headers.clone(),
                    timeout: self.state.timeout,
                    max_output_bytes: self.state.max_output_bytes,
                    allow_private_ips: self.state.allow_private_ips,
                    expander: self.state.expander.clone(),
                },
            })),
            annotations: ToolAnnotations {
                read_only_hint: Some(read_only),
                title: desc,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Go: `httpclient.ClientForAllowPrivateIPs` behind a per-call
    /// `http.Client` (the timeout bounds the whole request, like Go's
    /// `http.Client.Timeout`).
    fn build_client(&self) -> Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(DIAL_TIMEOUT)
            .tcp_keepalive(DIAL_TIMEOUT)
            .timeout(self.state.timeout);
        if !self.state.allow_private_ips {
            builder = builder.dns_resolver(Arc::new(ssrf::SsrfResolver::new()));
        }
        builder
            .build()
            .map_err(|e| Error::Other(anyhow::anyhow!("building openapi HTTP client: {e}")))
    }
}

/// Go `openAPIHandler`: executes HTTP requests for an OpenAPI operation.
struct OpenApiHandler {
    base_url: String,
    path: String,
    method: String,
    headers: BTreeMap<String, String>,

    timeout: Duration,
    max_output_bytes: i64,
    allow_private_ips: bool,
    expander: Option<Arc<dyn HeaderExpander>>,
}

impl OpenApiHandler {
    /// Go `(*openAPIHandler).callTool`. `params` is the unmarshalled
    /// `openAPICallArgs` (Go's `map[string]any`).
    async fn call_tool(
        &self,
        ctx: &Context,
        params: HashMap<String, Value>,
    ) -> Result<ToolCallResult> {
        let (resolved_path, query_params, body_params) = self.classify_params(&params);

        let mut full_url = self.base_url.clone();
        full_url.push_str(&resolved_path);
        if !query_params.is_empty() {
            // Go `url.Values.Encode()` sorts keys; form_urlencoded does not.
            full_url.push('?');
            full_url.push_str(&encode_query(&query_params));
        }

        let body: Option<Vec<u8>> = if !body_params.is_empty() {
            Some(
                serde_json::to_string(&body_params)
                    .map_err(|e| {
                        Error::Other(anyhow::anyhow!("failed to marshal request body: {e}"))
                    })?
                    .into_bytes(),
            )
        } else {
            None
        };

        let method = reqwest::Method::from_bytes(self.method.as_bytes())
            .map_err(|e| create_request_error(&e))?;
        let parsed =
            url::Url::parse(&full_url).map_err(|e| create_request_error(&e))?;
        let client = self.build_client()?;
        let mut builder = client.request(method, parsed.clone());
        if let Some(body) = body {
            builder = builder.body(body);
        }
        let mut request = builder.build().map_err(|e| create_request_error(&e))?;

        if !body_params.is_empty() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str("application/json") {
                request
                    .headers_mut()
                    .insert(reqwest::header::CONTENT_TYPE, v);
            }
        }
        if let Ok(v) = reqwest::header::HeaderValue::from_str("application/json") {
            request.headers_mut().insert(reqwest::header::ACCEPT, v);
        }

        let headers = self.expand_headers(ctx).await;
        // Go `setHeaders`: identity first, then the expanded custom headers.
        useragent::set_identity(&mut request, ctx).await;
        apply_custom_headers(&mut request, headers);

        // Go's SSRF dial control refuses non-public IP literals at dial
        // time; reqwest dials literals without the resolver, so guard here.
        if !self.allow_private_ips {
            if let Err(e) = ssrf::guard_url(&parsed) {
                return Err(Error::Other(anyhow::anyhow!("request failed: {e}")));
            }
        }

        let response = client
            .execute(request)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("request failed: {e}")))?;
        let status = response.status();

        let mut body = read_capped(response, MAX_BODY)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to read response: {e}")))?;

        let body_truncated = body.len() as u64 >= MAX_BODY;
        if body_truncated {
            // Trim a trailing partial rune so the output stays valid UTF-8.
            let mut start = body.len() - 1;
            while start > 0 && !is_rune_start(body[start]) {
                start -= 1;
            }
            if std::str::from_utf8(&body[start..]).is_err() {
                body.truncate(start);
            }
        }
        let mut output = limit_output(&String::from_utf8_lossy(&body), self.max_output_bytes);
        if body_truncated {
            output = format!("[WARNING: Response truncated at 1MB limit]\n{output}");
        }

        if status.as_u16() >= 400 {
            return Ok(ToolCallResult::error(format!(
                "HTTP {}: {}",
                status.as_u16(),
                output
            )));
        }

        Ok(ToolCallResult::success(output))
    }

    /// Go `(*openAPIHandler).classifyParams`: splits call arguments into
    /// path replacements, query parameters, and `body_`-prefixed body
    /// fields. Go iterates a map (random order); the classification is
    /// order-independent (placeholders and keys are unique per argument).
    fn classify_params(
        &self,
        params: &HashMap<String, Value>,
    ) -> (String, Vec<(String, String)>, Map<String, Value>) {
        let mut resolved_path = self.path.clone();
        let mut query_params: Vec<(String, String)> = Vec::new();
        let mut body_params = Map::new();

        for (key, value) in params {
            // Path parameter?
            let placeholder = format!("{{{key}}}");
            if self.path.contains(&placeholder) {
                resolved_path = resolved_path.replace(
                    &placeholder,
                    &go_path_escape(&format_go_value(value)),
                );
                continue;
            }

            // Body parameter? (prefixed with "body_")
            if let Some(after) = key.strip_prefix("body_") {
                body_params.insert(after.to_string(), value.clone());
                continue;
            }

            // Otherwise it's a query parameter.
            query_params.push((key.clone(), format_go_value(value)));
        }

        (resolved_path, query_params, body_params)
    }

    /// Go `h.expander.ExpandMap(ctx, h.headers)`. The port's header map is
    /// never nil, so an empty map counts as Go's nil map: no expansion and
    /// no panic, even with the typed-nil expander (see module docs).
    async fn expand_headers(&self, ctx: &Context) -> HashMap<String, String> {
        if self.headers.is_empty() {
            return HashMap::new();
        }
        match &self.expander {
            Some(expander) => expander.expand_map(ctx, &to_string_map(&self.headers)).await,
            None => panic!("openapi toolset has no header expander"),
        }
    }

    /// The toolset's client builder (shared shape with the spec fetch).
    fn build_client(&self) -> Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(DIAL_TIMEOUT)
            .tcp_keepalive(DIAL_TIMEOUT)
            .timeout(self.timeout);
        if !self.allow_private_ips {
            builder = builder.dns_resolver(Arc::new(ssrf::SsrfResolver::new()));
        }
        builder
            .build()
            .map_err(|e| Error::Other(anyhow::anyhow!("building openapi HTTP client: {e}")))
    }
}

fn create_request_error(e: &dyn std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("failed to create request: {e}"))
}

/// Go `limit.go` `limitOutput`: cuts at `limit` bytes, backing off to a
/// rune boundary. Go's `maxOutputSize` (30000) gets the "character limit"
/// wording; custom limits report bytes.
fn limit_output(output: &str, limit: i64) -> String {
    let bytes = output.as_bytes();
    if limit <= 0 || bytes.len() as i64 <= limit {
        return output.to_string();
    }
    let limit = limit as usize;
    let mut end = limit;
    while end > 0 && !is_rune_start(bytes[end]) {
        end -= 1;
    }
    if limit == MAX_OUTPUT_SIZE as usize {
        format!(
            "{}\n\n[Output truncated: exceeded 30,000 character limit]",
            &output[..end]
        )
    } else {
        format!(
            "{}\n\n[Output truncated: exceeded {limit} byte limit]",
            &output[..end]
        )
    }
}

/// Go `utf8.RuneStart`.
fn is_rune_start(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// Go `io.ReadAll(io.LimitReader(body, max))`: read at most `max` bytes
/// (mirrors the api port's helper).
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

/// Go `url.Values.Encode()`: form-encodes with keys sorted.
fn encode_query(params: &[(String, String)]) -> String {
    let mut sorted = params.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (k, v) in sorted {
        serializer.append_pair(&k, &v);
    }
    serializer.finish()
}

/// Go `url.PathEscape` (`encodePathSegment`): unreserved characters plus
/// `$&+=:@` pass through; everything else — including `/ ; , ?` — is
/// percent-escaped with uppercase hex.
pub(crate) fn go_path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if matches!(
            b,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'$' | b'&'
                | b'+' | b':' | b'=' | b'@'
        ) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Go `fmt.Sprintf("%v", value)` for a JSON-derived `any` (see module docs
/// for the float-exponent deviation).
fn format_go_value(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                n.as_f64().map(|f| f.to_string()).unwrap_or_default()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(format_go_value).collect();
            format!("[{}]", parts.join(" "))
        }
        Value::Object(map) => {
            // Go's fmt sorts map keys.
            let mut parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k}:{}", format_go_value(v)))
                .collect();
            parts.sort();
            format!("map[{}]", parts.join(" "))
        }
    }
}

/// `BTreeMap` → `HashMap` (Go's single map type).
fn to_string_map(map: &BTreeMap<String, String>) -> HashMap<String, String> {
    map.iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Go `setHeaders`' custom-header loop: identity headers (User-Agent,
/// X-Docker-Agent-Version, X-Docker-Desktop-Version) are set by
/// [`useragent::set_identity`]; Go additionally resolves legacy
/// `${headers.NAME}` templates through `upstream.ResolveHeaders`, which is
/// not ported (see module docs).
fn apply_custom_headers(
    request: &mut reqwest::Request,
    headers: impl IntoIterator<Item = (String, String)>,
) {
    for (k, v) in headers {
        if let (Ok(name), Ok(value)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            reqwest::header::HeaderValue::from_str(&v),
        ) {
            request.headers_mut().insert(name, value);
        }
    }
}

/// Go `operationToolName`.
fn operation_tool_name(path: &str, method: &str, op: &OpenApiOperation) -> String {
    if !op.operation_id.is_empty() {
        return sanitize_tool_name(&op.operation_id);
    }
    sanitize_tool_name(&format!("{}_{}", method.to_lowercase(), path))
}

/// Go `operationDescription`.
fn operation_description(path: &str, method: &str, op: &OpenApiOperation) -> String {
    if !op.summary.is_empty() {
        return op.summary.clone();
    }
    if !op.description.is_empty() {
        let chars: Vec<char> = op.description.chars().collect();
        if chars.len() > 200 {
            return format!("{}...", chars[..200].iter().collect::<String>());
        }
        return op.description.clone();
    }
    format!("{method} {path}")
}

/// Go `operationSchema`: builds the tool's JSON-Schema parameters object.
fn operation_schema(op: &OpenApiOperation) -> Value {
    let mut properties = Map::new();
    let mut required: Vec<Value> = Vec::new();

    // Path and query parameters.
    for p in &op.parameters {
        let mut prop = match &p.schema {
            Value::Object(obj) => obj.clone(),
            _ => Map::new(),
        };
        if !p.description.is_empty() {
            prop.insert("description".into(), json!(p.description));
        }
        properties.insert(p.name.clone(), Value::Object(prop));
        if p.required {
            required.push(json!(p.name));
        }
    }

    // JSON request body properties (prefixed with "body_").
    if let Some(rb) = &op.request_body {
        for prop in &rb.properties {
            properties.insert(format!("body_{}", prop.name), prop.schema.clone());
        }
        for req in &rb.required {
            required.push(json!(format!("body_{req}")));
        }
    }

    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), Value::Array(required));
    }
    Value::Object(schema)
}

/// Go `sanitizeToolName`.
fn sanitize_tool_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '/' | '-' | '.' => out.push('_'),
            '{' | '}' => {}
            _ => out.push(c),
        }
    }

    let mut name = out.trim_matches('_').to_string();

    // Collapse multiple underscores.
    while name.contains("__") {
        name = name.replace("__", "_");
    }

    name
}

/// Go `tools.NewHandler((&openAPIHandler{...}).callTool)` bound with the
/// repair prior built in `operation_to_tool`.
struct OpenApiCallHandler {
    handler: OpenApiHandler,
    schema: Value,
}

#[async_trait]
impl ToolHandler for OpenApiCallHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        // Go `openAPICallArgs = map[string]any`.
        let params: HashMap<String, Value> = unmarshal_tool_arguments(call, &self.schema)?;
        self.handler.call_tool(ctx, params).await
    }
}

impl Instructable for OpenApiToolSet {
    /// Go `(*ToolSet).Instructions`.
    fn instructions(&self) -> String {
        self.instructions_text()
    }
}

#[async_trait]
impl ToolSet for OpenApiToolSet {
    /// Go `(*ToolSet).Tools`.
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let spec = self.fetch_spec(ctx).await.map_err(|e| {
            Error::Other(anyhow::anyhow!(
                "failed to fetch OpenAPI spec from {}: {e}",
                self.state.spec_url
            ))
        })?;
        self.build_tools(&spec)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "openapi_tests.rs"]
mod openapi_tests;