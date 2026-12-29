//! Port of `pkg/tools/builtin/api` + `pkg/tools/builtin/api/client`: HTTP
//! API tools with caller-supplied template expansion. The Go `api` package
//! is a thin wrapper that injects `js.NewJsExpander` and
//! `upstream.ResolveHeaders`; the port mirrors the `client` package and the
//! teamloader creator adapts the engine-less `EnvExpander` (the same
//! deviation the fetch/webhook creators document).
//!
//! Source: `client.go` (199 LOC), `creator.go` (36), `limit.go` (10); the
//! `api` wrapper adds no logic. Deviations from Go:
//!
//! - Go's `Expander` interface is synchronous (the environment provider is);
//!   ruagent environment lookups are async, so [`ApiExpander`] is async too.
//! - Go's `WithHeaderResolver` → [`ApiOptions::header_resolver`]; the
//!   `api` package's registry constructor ([`ApiToolSet::create_tool_set`])
//!   installs [`upstream_header_resolver`] (`upstream.ResolveHeaders`, the
//!   engine-less `${headers.X}` variant `ruagent_platform::upstream` ports).
//! - Go's `Creator` takes a `newExpander` factory so an invalid declaration
//!   fails *before* the expander is built; the port receives a ready
//!   expander and validates the declaration first anyway — the observable
//!   behaviour (error, no toolset) is identical.
//! - Go's `New`/`CreateToolSet` return `*ToolSet`; the port returns
//!   `Arc<Self>` so the concrete type is findable through `provide`.
//! - SSRF: Go dials through a guarded transport (`httpclient`), so every
//!   hop — including redirect targets — is filtered at dial time. The port
//!   guards IP-literal URLs before sending (like the webhook port) and
//!   resolves hostnames through [`ssrf::SsrfResolver`]; an IP-literal
//!   *redirect target* is the one path Go would catch and reqwest would
//!   not.
//! - Go's `limitOutput` slices raw bytes, which can split a UTF-8 rune; the
//!   port replaces the split rune instead.
//! - `output_schema`: Go distinguishes a nil map (default string schema)
//!   from an empty one (`{}`); the port's `BTreeMap` has no nil, so an
//!   empty map also yields the default string schema.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::{APIToolConfig, Toolset};
use ruagent_core::context::Context;
use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet,
};
use ruagent_core::{Error, Result};
use ruagent_platform::httpclient::ssrf;
use ruagent_platform::useragent;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::unmarshal_tool_arguments;

/// Go `httpclient` safe-transport dial timeout. `ssrf::DIAL_TIMEOUT` is
/// private; mirrored here (30s connect + keepalive, as the safe client).
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `client.callTool`'s body read cap: `io.LimitReader(resp.Body, 1<<20)`.
const MAX_BODY: u64 = 1 << 20;

/// Go `limit.go` `maxOutputSize`.
const MAX_OUTPUT_SIZE: usize = 30_000;

/// Go `client.Expander`: resolves endpoint and header templates at request
/// time. Both the JS expander and `teamloader`'s `EnvExpander` satisfy it.
///
/// Deviation: Go's methods are synchronous; ruagent environment lookups are
/// async, so expansion is async here too.
#[async_trait]
pub trait ApiExpander: Send + Sync {
    /// Go `Expand`: `values` holds the bound `${name}` values (Go's nil map
    /// maps to an empty map here — lookups fail either way).
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String;

    /// Go `ExpandMap`: expands each value without modifying the input map.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String>;
}

/// Go's `WithHeaderResolver` callback: rewrites the expanded headers on
/// every request, reading request-scoped values from the context.
pub type HeaderResolver =
    Arc<dyn Fn(&Context, &HashMap<String, String>) -> HashMap<String, String> + Send + Sync>;

/// Go `upstream.ResolveHeaders`, as the resolver the `api` package passes.
pub fn upstream_header_resolver() -> HeaderResolver {
    Arc::new(|ctx: &Context, headers: &HashMap<String, String>| {
        ruagent_platform::upstream::resolve_headers(ctx, headers)
    })
}

/// Go's `New(apiConfig, expander, opts...)` plus the `With*` options, as a
/// struct.
#[derive(Default)]
pub struct ApiOptions {
    /// Go `WithTimeout` (unset keeps `httpclient.DefaultToolHTTPTimeout`).
    pub timeout: Option<Duration>,
    /// Go `WithAllowPrivateIPs`: disables SSRF dial-time protection so the
    /// tool may dial loopback / RFC1918 / link-local addresses. Operators
    /// opt in via `allow_private_ips: true`; tests use it to talk to local
    /// mock servers.
    pub allow_private_ips: bool,
    /// Go `WithHeaderResolver`: applied after template expansion.
    pub header_resolver: Option<HeaderResolver>,
}

/// Go `client.ToolSet` state.
struct ApiState {
    config: APIToolConfig,
    expander: Arc<dyn ApiExpander>,
    timeout: Duration,
    allow_private_ips: bool,
    header_resolver: Option<HeaderResolver>,
}

/// Go `client.ToolSet`: an HTTP API tool with template-expanded endpoint
/// and headers.
pub struct ApiToolSet {
    state: Arc<ApiState>,
}

impl ApiToolSet {
    /// Go `New`: the default timeout is `httpclient.DefaultToolHTTPTimeout`.
    pub fn new(
        config: APIToolConfig,
        expander: Arc<dyn ApiExpander>,
        options: ApiOptions,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(ApiState {
                config,
                expander,
                timeout: options.timeout.unwrap_or(ssrf::DEFAULT_TOOL_HTTP_TIMEOUT),
                allow_private_ips: options.allow_private_ips,
                header_resolver: options.header_resolver,
            }),
        })
    }

    /// Go `api.CreateToolSet` (the registry constructor): `client.CreateToolSet`
    /// plus `WithHeaderResolver(upstream.ResolveHeaders)`. Deviation: Go
    /// builds the expander from a factory inside the constructor; the port
    /// receives it from the caller and validates first (see module docs).
    pub fn create_tool_set(
        toolset: &Toolset,
        expander: Arc<dyn ApiExpander>,
    ) -> std::result::Result<Arc<Self>, String> {
        if toolset.api_config.endpoint.is_empty() {
            return Err("api tool requires an endpoint in api_config".into());
        }
        Ok(Self::new(
            toolset.api_config.clone(),
            expander,
            ApiOptions {
                timeout: (toolset.timeout > 0).then(|| Duration::from_secs(toolset.timeout as u64)),
                allow_private_ips: toolset.allow_private_ips_enabled(),
                header_resolver: Some(upstream_header_resolver()),
            },
        ))
    }

    /// Go `(*ToolSet).Instructions`.
    pub fn instructions_text(&self) -> String {
        self.state.config.instruction.clone()
    }

    /// Go `(*ToolSet).Tools`' input schema (`SchemaToMap` of the declared
    /// args). Shared by the tool definition and the argument-repair prior.
    fn input_schema(&self) -> Result<Value> {
        let map = schema_to_map(&json!({
            "type": "object",
            "properties": self.state.config.args,
            "required": self.state.config.required,
        }))
        .map_err(|e| Error::Other(anyhow::anyhow!("invalid schema: {e}")))?;
        Ok(Value::Object(map))
    }
}

impl ApiState {
    /// Go `(*ToolSet).callTool`. `schema` is the tool's parameters — the
    /// repair prior for [`unmarshal_tool_arguments`], exactly what Go's
    /// `tools.UnmarshalToolArguments` derives from the call.
    async fn call_tool(
        &self,
        ctx: &Context,
        call: &ToolCall,
        schema: &Value,
    ) -> Result<ToolCallResult> {
        let config = &self.config;
        let mut endpoint = self
            .expander
            .expand(ctx, &config.endpoint, &HashMap::new())
            .await;
        let mut headers = self
            .expander
            .expand_map(ctx, &to_string_map(&config.headers))
            .await;
        if let Some(resolve) = &self.header_resolver {
            headers = resolve(ctx, &headers);
        }

        let client = self.build_client()?;

        let body: Option<Vec<u8>> = match config.method.as_str() {
            "GET" => {
                if !call.function.arguments.is_empty() {
                    let params: HashMap<String, String> = unmarshal_tool_arguments(call, schema)
                        .map_err(|e| invalid_arguments(&e))?;
                    endpoint = self.expander.expand(ctx, &endpoint, &params).await;
                }
                None
            }
            "POST" => {
                let params: Value =
                    unmarshal_tool_arguments(call, schema).map_err(|e| invalid_arguments(&e))?;
                let json_data = serde_json::to_string(&params).map_err(|e| {
                    Error::Other(anyhow::anyhow!("failed to marshal request body: {e}"))
                })?;
                Some(json_data.into_bytes())
            }
            _ => None,
        };

        // Go `http.NewRequestWithContext`: an empty method means GET, and
        // both the method token and the URL are validated here.
        let method = if config.method.is_empty() {
            reqwest::Method::GET
        } else {
            reqwest::Method::from_bytes(config.method.as_bytes())
                .map_err(|e| create_request_error(&e))?
        };
        let parsed = url::Url::parse(&endpoint).map_err(|e| create_request_error(&e))?;
        let mut builder = client.request(method, parsed.clone());
        if let Some(body) = body {
            builder = builder.body(body);
        }
        let mut request = builder.build().map_err(|e| create_request_error(&e))?;

        // Go `setHeaders`: identity first, then the (resolver-processed)
        // configured headers — operator values win.
        useragent::set_identity(&mut request, ctx).await;
        for (k, v) in &headers {
            if let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) {
                request.headers_mut().insert(name, value);
            }
        }
        if config.method == "POST" {
            if let Ok(v) = reqwest::header::HeaderValue::from_str("application/json") {
                request
                    .headers_mut()
                    .insert(reqwest::header::CONTENT_TYPE, v);
            }
        }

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

        let body = read_capped(response, MAX_BODY)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to read response body: {e}")))?;
        let body = String::from_utf8_lossy(&body);

        if status.as_u16() >= 400 {
            return Ok(ToolCallResult::error(format!(
                "API request failed with status {} {}: {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or_default(),
                limit_output(&body)
            )));
        }

        Ok(ToolCallResult::success(limit_output(&body)))
    }

    /// Go: `httpclient.ClientForAllowPrivateIPs` behind a per-call
    /// `http.Client` (the timeout bounds the whole request, like Go's
    /// `http.Client.Timeout`).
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
            .map_err(|e| Error::Other(anyhow::anyhow!("building api HTTP client: {e}")))
    }
}

fn invalid_arguments(e: &serde_json::Error) -> Error {
    Error::Other(anyhow::anyhow!("invalid arguments: {e}"))
}

fn create_request_error(e: &dyn std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("failed to create request: {e}"))
}

/// Go `limit.go` `limitOutput`.
fn limit_output(output: &str) -> String {
    let bytes = output.as_bytes();
    if bytes.len() > MAX_OUTPUT_SIZE {
        // Go slices raw bytes and can split a UTF-8 rune; the port
        // replaces the split remainder instead.
        format!(
            "{}\n\n[Output truncated: exceeded 30,000 character limit]",
            String::from_utf8_lossy(&bytes[..MAX_OUTPUT_SIZE])
        )
    } else {
        output.to_string()
    }
}

/// Go `io.ReadAll(io.LimitReader(body, max))`: read at most `max` bytes
/// (mirrors the fetch port's helper).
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

/// `BTreeMap` → `HashMap` (Go's single map type).
fn to_string_map(map: &BTreeMap<String, String>) -> HashMap<String, String> {
    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// Go `MustSchemaFor[string]()` (mirrors the webhook port's helper).
fn string_schema() -> Value {
    json!({"type": "string"})
}

/// Go `(*ToolSet).callTool` bound as the tool handler; carries the repair
/// prior built in `Tools`.
struct CallToolHandler {
    state: Arc<ApiState>,
    schema: Value,
}

#[async_trait]
impl ToolHandler for CallToolHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        self.state.call_tool(ctx, call, &self.schema).await
    }
}

impl Instructable for ApiToolSet {
    /// Go `(*ToolSet).Instructions`.
    fn instructions(&self) -> String {
        self.instructions_text()
    }
}

#[async_trait]
impl ToolSet for ApiToolSet {
    /// Go `(*ToolSet).Tools`.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let input_schema = self.input_schema()?;

        let parsed = url::Url::parse(&self.state.config.endpoint)
            .map_err(|e| Error::Other(anyhow::anyhow!("invalid URL: {e}")))?;
        // Go: url.Parse is lenient; the url crate already rejects most
        // malformed forms, so this arm mainly pins the message for the
        // forms both accept but with an empty scheme/host.
        if parsed.scheme().is_empty() || parsed.host_str().is_none() {
            return Err(Error::Other(anyhow::anyhow!(
                "invalid URL: missing scheme or host"
            )));
        }
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(Error::Other(anyhow::anyhow!(
                "only HTTP and HTTPS URLs are supported"
            )));
        }

        let output_schema = if self.state.config.output_schema.is_empty() {
            string_schema()
        } else {
            let schema = serde_json::to_value(&self.state.config.output_schema)
                .map_err(|e| Error::Other(anyhow::anyhow!("invalid output_schema: {e}")))?;
            Value::Object(
                schema_to_map(&schema)
                    .map_err(|e| Error::Other(anyhow::anyhow!("invalid output_schema: {e}")))?,
            )
        };

        Ok(vec![Tool {
            name: self.state.config.name.clone(),
            category: "api".into(),
            description: self.state.config.instruction.clone(),
            parameters: input_schema.clone(),
            output_schema,
            handler: Some(Arc::new(CallToolHandler {
                state: Arc::clone(&self.state),
                schema: input_schema,
            })),
            annotations: ToolAnnotations {
                read_only_hint: Some(self.state.config.method == "GET"),
                title: if self.state.config.name.is_empty() {
                    "Query API".into()
                } else {
                    self.state.config.name.clone()
                },
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod api_tests;
