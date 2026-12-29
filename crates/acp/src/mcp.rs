//! Port of the pure validation helpers of `pkg/acp/mcp.go` (client-side MCP
//! server specs): [`validate_client_mcp_servers`] (mcp.go:36),
//! [`reserved_client_mcp_header`] (mcp.go:115), [`client_mcp_tool_name`]
//! (mcp.go:193), plus the Go-stdlib semantics they ride on:
//!
//! - `net/url` parse — a focused replica of the validator's decision surface
//!   ([`go_url_parse`]; see deviations below),
//! - `http.CanonicalHeaderKey` = `textproto.CanonicalMIMEHeaderKey`
//!   ([`canonical_header_key`]),
//! - `golang.org/x/net/http/httpguts.ValidHeaderFieldName` /
//!   `ValidHeaderFieldValue` ([`valid_header_field_name`] /
//!   [`valid_header_field_value`], x/net v0.63.0 httplex.go).
//!
//! The session lifecycle half (mcp.go:127-295): [`ClientMCPTools`] (the
//! stable per-session view every agent lists), [`ClientMCPGeneration`] and
//! [`prepare_client_mcp`]. Deviation: Go's `SetExperimentalEvents/Tasks`
//! and `ConfigureHandlers(ScopedElicitationHandler)` are not applied — the
//! Rust MCP toolset has no such switches and ACP elicitation is unported.
//!
//! # Deviations (documented for the ledger)
//!
//! - Go counts the independent optional pointers of `acp.McpServer` and
//!   rejects anything but exactly one transport (`variants != 1 || Acp`).
//!   The Rust union enum has exactly one variant by construction, so only
//!   the Acp rejection is representable; the Go zero value (`{}`) is
//!   rejected at union-decode time instead (`McpServer::from_value` errors),
//!   and a multi-transport struct is unrepresentable.
//! - The `net/url` replica covers the five validator checks (scheme,
//!   hostname, userinfo, fragment, opaque). IP-literal contents are
//!   structure-, port- and escape-checked but not run through
//!   `netip.ParseAddr` (Go also rejects IPv4 in brackets); the hostname is
//!   kept percent-encoded because only its emptiness is inspected, which
//!   decoding preserves. Zone-identifier (`%25`) nuances in the bracket
//!   branch are simplified, the `postgres` multi-colon exception and the
//!   `GO_URLSTRICTCOLONS` env knob are skipped (http/https validators never
//!   benefit; the validator outcome is identical), and the raw-URL `"*"`
//!   special case only sets `Path`, which the validator never inspects.
//! - Go's `ForceQuery` distinction (trailing single `?` vs cut at first `?`)
//!   is collapsed: both leave the same remainder for the checks.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::{Context, Result as CoreResult};
use ruagent_mcp::toolset::{merge_child_env, Toolset};
use ruagent_tools::capabilities::Instructable;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::filesystem::is_abs;
use crate::sdk::types_gen::{HttpHeader, McpServer, McpServerStdio};
use crate::sdk::RequestError;

/// Go `clientMCPServer` (mcp.go:29): the validated, immutable spec of one
/// client-provided MCP server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientMCPServer {
    /// Go `stdio *acp.McpServerStdio` — a clone with `_meta` dropped
    /// (Go: `s.Meta = nil` after `slices.Clone` of args/env).
    pub stdio: Option<McpServerStdio>,
    pub url: String,
    /// Go `transport`: `"streamable"` (http) or `"sse"`; empty for stdio.
    pub transport: String,
    /// Go `headers`: canonical-key → value snapshot taken at validation
    /// time (mutating the input afterwards does not leak in).
    pub headers: HashMap<String, String>,
}

fn invalid_params(msg: String) -> RequestError {
    // Go: acp.NewInvalidParams(fmt.Sprintf(...)) — data is the plain string.
    RequestError::invalid_params(Some(json!(msg)))
}

/// Go `validateClientMCPServers` (mcp.go:36).
pub fn validate_client_mcp_servers(
    servers: &[McpServer],
) -> Result<Vec<ClientMCPServer>, RequestError> {
    let mut result = Vec::with_capacity(servers.len());
    let mut seen: HashSet<String> = HashSet::new();
    for (i, server) in servers.iter().enumerate() {
        let mut spec = ClientMCPServer::default();
        let name;
        let mut headers: Vec<HttpHeader> = Vec::new();
        // Go: variants != 1 || server.Acp != nil → the enum keeps exactly
        // one variant, so only the Acp rejection is representable (the
        // zero-value / multi-transport cases are decode-time rejections;
        // see module docs).
        if matches!(server, McpServer::Acp(_)) {
            return Err(invalid_params(format!(
                "MCP server {i}: expected one stdio, http, or sse transport"
            )));
        }
        match server {
            McpServer::Stdio(stdio) => {
                let mut s = stdio.clone();
                name = s.name.clone();
                if !is_abs(&s.command) || s.command.contains('\0') {
                    return Err(invalid_params(format!(
                        "MCP server {i}: command must be an absolute executable path"
                    )));
                }
                for arg in &s.args {
                    if arg.contains('\0') {
                        return Err(invalid_params(format!(
                            "MCP server {i}: arguments must not contain NUL"
                        )));
                    }
                }
                for env in &s.env {
                    if env.name.is_empty()
                        || env.name.contains('=')
                        || env.name.contains('\0')
                        || env.value.contains('\0')
                    {
                        return Err(invalid_params(format!(
                            "MCP server {i}: invalid environment variable"
                        )));
                    }
                }
                // Go: s.Args, s.Env, s.Meta = slices.Clone(...), nil.
                s.meta = None;
                spec.stdio = Some(s);
            }
            McpServer::Http(http) => {
                if http.r#type != "http" {
                    return Err(invalid_params(format!(
                        "MCP server {i}: invalid http discriminator"
                    )));
                }
                name = http.name.clone();
                spec.url = http.url.clone();
                spec.transport = "streamable".to_string();
                headers = http.headers.clone();
            }
            McpServer::Sse(sse) => {
                if sse.r#type != "sse" {
                    return Err(invalid_params(format!(
                        "MCP server {i}: invalid sse discriminator"
                    )));
                }
                name = sse.name.clone();
                spec.url = sse.url.clone();
                spec.transport = "sse".to_string();
                headers = sse.headers.clone();
            }
            McpServer::Acp(_) => unreachable!("Acp rejected above"),
        }
        if name.trim().is_empty() || seen.contains(&name) {
            return Err(invalid_params(format!(
                "MCP server {i}: name must be nonempty and unique"
            )));
        }
        seen.insert(name);
        if spec.stdio.is_none() {
            let parsed = go_url_parse(&spec.url).map_err(|_| {
                invalid_params(format!(
                    "MCP server {i}: expected an absolute HTTP(S) URL without userinfo or fragment"
                ))
            })?;
            if (parsed.scheme != "http" && parsed.scheme != "https")
                || parsed.hostname.is_empty()
                || parsed.has_userinfo
                || spec.url.contains('#')
                || !parsed.opaque.is_empty()
            {
                return Err(invalid_params(format!(
                    "MCP server {i}: expected an absolute HTTP(S) URL without userinfo or fragment"
                )));
            }
            let mut map = HashMap::with_capacity(headers.len());
            for header in &headers {
                // Go order: canonicalize first, then validity/duplicate/
                // reserved checks against the canonical key.
                let key = canonical_header_key(&header.name);
                let duplicate = map.contains_key(&key);
                if !valid_header_field_name(&header.name)
                    || !valid_header_field_value(&header.value)
                    || duplicate
                    || reserved_client_mcp_header(&key)
                {
                    return Err(invalid_params(format!(
                        "MCP server {i}: invalid, duplicate, or reserved HTTP header"
                    )));
                }
                map.insert(key, header.value.clone());
            }
            spec.headers = map;
        }
        result.push(spec);
    }
    Ok(result)
}

/// Go `reservedClientMCPHeader` (mcp.go:115). Case-sensitive: the `Mcp-` /
/// `Proxy-` prefixes and the switch list apply to the *canonical* header
/// key.
pub fn reserved_client_mcp_header(name: &str) -> bool {
    if name.starts_with("Mcp-") || name.starts_with("Proxy-") {
        return true;
    }
    matches!(
        name,
        "Host"
            | "Connection"
            | "Keep-Alive"
            | "Transfer-Encoding"
            | "Te"
            | "Trailer"
            | "Upgrade"
            | "Content-Length"
            | "Content-Type"
            | "Content-Encoding"
            | "Accept"
            | "Accept-Encoding"
            | "Expect"
            | "Last-Event-Id"
            | "Idempotency-Key"
            | "X-Idempotency-Key"
    )
}

/// Go `clientMCPToolName` (mcp.go:193): `"acp_"` + lowercase hex of the
/// first 24 bytes of `sha256(namespace NUL name)`.
pub fn client_mcp_tool_name(namespace: &str, name: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update([0u8]);
    hasher.update(name.as_bytes());
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::from("acp_");
    for b in &digest[..24] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

/// Go `clientMCPSetupTimeout`.
const CLIENT_MCP_SETUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `clientMCPTools`: a stable toolset view shared by all agents in one
/// ACP session. Reconnects replace its generation without rebuilding the
/// team or runtime.
#[derive(Default)]
pub(crate) struct ClientMCPTools {
    current: Mutex<Option<Arc<ClientMCPGeneration>>>,
}

impl ClientMCPTools {
    pub(crate) fn generation(&self) -> Option<Arc<ClientMCPGeneration>> {
        self.current.lock().unwrap().clone()
    }

    /// Go `(*clientMCPTools).swap`: retirement happens while publication is
    /// serialized so a cached handler cannot acquire the old generation
    /// after the replacement becomes visible.
    pub(crate) fn swap(
        &self,
        next: Option<Arc<ClientMCPGeneration>>,
    ) -> Option<Arc<ClientMCPGeneration>> {
        let mut current = self.current.lock().unwrap();
        if let Some(previous) = current.as_ref() {
            previous.retire();
        }
        std::mem::replace(&mut *current, next)
    }
}

#[async_trait]
impl ToolSet for ClientMCPTools {
    async fn tools(&self, ctx: &Context) -> CoreResult<Vec<Tool>> {
        let Some(generation) = self.generation() else {
            return Ok(Vec::new());
        };
        let (call_ctx, _call) = generation.acquire(ctx)?;
        let mut result = Vec::new();
        for server in generation.servers() {
            let available = server.list_tools(&call_ctx).await?;
            for mut tool in available {
                let original_name = tool.name.clone();
                tool.name = client_mcp_tool_name(&generation.namespace, &original_name);
                if let Some(handler) = tool.handler.take() {
                    tool.handler = Some(Arc::new(ClientMCPHandler {
                        generation: Arc::clone(&generation),
                        original_name,
                        handler,
                    }));
                }
                result.push(tool);
            }
        }
        Ok(result)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

impl Instructable for ClientMCPTools {
    fn instructions(&self) -> String {
        self.generation()
            .map(|generation| generation.instructions())
            .unwrap_or_default()
    }
}

struct ClientMCPHandler {
    generation: Arc<ClientMCPGeneration>,
    original_name: String,
    handler: Arc<dyn ToolHandler>,
}

#[async_trait]
impl ToolHandler for ClientMCPHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        runtime: &dyn ToolRuntime,
    ) -> CoreResult<ToolCallResult> {
        let (ctx, _call) = match self.generation.acquire(ctx) {
            Ok(acquired) => acquired,
            Err(_) => {
                return Ok(ToolCallResult::error(
                    "MCP server configuration was replaced; retry with the current tools",
                ));
            }
        };
        let mut call = call.clone();
        call.function.name.clone_from(&self.original_name);
        self.handler.call(&ctx, &call, runtime).await
    }
}

#[derive(Default)]
struct GenerationState {
    retired: bool,
    calls: usize,
    closing: bool,
    closed: bool,
    close_error: Option<String>,
}

/// Go `clientMCPGeneration`: owns one immutable set of session MCP
/// transports. Calls admitted before retirement drain before close returns.
pub(crate) struct ClientMCPGeneration {
    namespace: String,
    servers: Mutex<Vec<Arc<Toolset>>>,
    instructions: Mutex<String>,
    lifetime: tokio_util::sync::CancellationToken,
    state: Mutex<GenerationState>,
    changed: tokio::sync::Notify,
}

impl ClientMCPGeneration {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            namespace: uuid::Uuid::new_v4().to_string(),
            servers: Mutex::new(Vec::new()),
            instructions: Mutex::new(String::new()),
            lifetime: tokio_util::sync::CancellationToken::new(),
            state: Mutex::new(GenerationState::default()),
            changed: tokio::sync::Notify::new(),
        })
    }

    fn servers(&self) -> Vec<Arc<Toolset>> {
        self.servers.lock().unwrap().clone()
    }

    fn instructions(&self) -> String {
        self.instructions.lock().unwrap().clone()
    }

    fn acquire(self: &Arc<Self>, ctx: &Context) -> CoreResult<(Context, ClientMCPCall)> {
        {
            let mut state = self.state.lock().unwrap();
            if state.retired {
                return Err(ruagent_core::Error::Other(anyhow::anyhow!(
                    "MCP generation retired"
                )));
            }
            state.calls += 1;
        }
        let call_ctx = ctx.child();
        let cancellation = call_ctx.cancel.clone();
        let lifetime = self.lifetime.clone();
        let watcher = tokio::spawn(async move {
            lifetime.cancelled().await;
            cancellation.cancel();
        });
        Ok((
            call_ctx.clone(),
            ClientMCPCall {
                generation: Arc::clone(self),
                context: call_ctx,
                watcher,
            },
        ))
    }

    pub(crate) fn retire(&self) {
        let mut state = self.state.lock().unwrap();
        state.retired = true;
        self.lifetime.cancel();
    }

    /// Go `(*clientMCPGeneration).close`: exactly-once shutdown, then wait
    /// for admitted calls. Toolset Stop starts before the join so blocked
    /// stdio writes are force-closed by their owned-session shutdown hook.
    pub(crate) async fn close(self: &Arc<Self>, ctx: &Context) -> Result<(), String> {
        let leader = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return match &state.close_error {
                    Some(err) => Err(err.clone()),
                    None => Ok(()),
                };
            }
            if state.closing {
                false
            } else {
                state.closing = true;
                true
            }
        };
        if !leader {
            loop {
                let changed = self.changed.notified();
                if self.state.lock().unwrap().closed {
                    let state = self.state.lock().unwrap();
                    return match &state.close_error {
                        Some(err) => Err(err.clone()),
                        None => Ok(()),
                    };
                }
                changed.await;
            }
        }

        self.retire();
        let cleanup_ctx = ctx.without_cancel();
        let timer_ctx = cleanup_ctx.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(CLIENT_MCP_SETUP_TIMEOUT).await;
            timer_ctx.cancel.cancel();
        });
        let mut stops = tokio::task::JoinSet::new();
        for server in self.servers() {
            let cleanup_ctx = cleanup_ctx.clone();
            stops.spawn(async move { server.stop(&cleanup_ctx).await.map_err(|e| e.to_string()) });
        }
        let mut errors = Vec::new();
        while let Some(result) = stops.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) => errors.push(err),
                Err(err) => errors.push(err.to_string()),
            }
        }
        loop {
            let changed = self.changed.notified();
            if self.state.lock().unwrap().calls == 0 {
                break;
            }
            changed.await;
        }
        timer.abort();
        let close_error = (!errors.is_empty()).then(|| errors.join("; "));
        {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.close_error.clone_from(&close_error);
        }
        self.changed.notify_waiters();
        match close_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

struct ClientMCPCall {
    generation: Arc<ClientMCPGeneration>,
    context: Context,
    watcher: tokio::task::JoinHandle<()>,
}

impl Drop for ClientMCPCall {
    fn drop(&mut self) {
        self.watcher.abort();
        self.context.cancel.cancel();
        let mut state = self.generation.state.lock().unwrap();
        state.calls -= 1;
        if state.calls == 0 {
            self.generation.changed.notify_waiters();
        }
    }
}

/// Go `prepareClientMCP`. The generation is returned even on failure so the
/// caller can stop any servers that started before a later setup error.
pub(crate) async fn prepare_client_mcp(
    ctx: &Context,
    specs: &[ClientMCPServer],
    working_dir: &str,
) -> (Arc<ClientMCPGeneration>, Result<(), String>) {
    let generation = ClientMCPGeneration::new();
    let setup_ctx = ctx.child();
    let timer_ctx = setup_ctx.clone();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(CLIENT_MCP_SETUP_TIMEOUT).await;
        timer_ctx.cancel.cancel();
    });
    let prefix = format!("acp_{}", uuid::Uuid::new_v4().simple());
    let prefix = &prefix[..20];
    let mut instructions = Vec::new();
    for (index, spec) in specs.iter().enumerate() {
        let name = format!("{prefix}_{index}");
        let server = if let Some(stdio) = &spec.stdio {
            let configured = stdio
                .env
                .iter()
                .map(|variable| format!("{}={}", variable.name, variable.value))
                .collect();
            Toolset::new_session_command(
                &name,
                &stdio.command,
                stdio.args.clone(),
                merge_child_env(configured),
                working_dir,
            )
        } else {
            Toolset::new_session_remote(
                &name,
                &spec.url,
                &spec.transport,
                spec.headers
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<BTreeMap<_, _>>(),
            )
        };
        generation.servers.lock().unwrap().push(Arc::clone(&server));
        if let Err(err) = server.start(&setup_ctx).await {
            timer.abort();
            return (
                generation,
                Err(format!("starting client MCP server {index}: {err}")),
            );
        }
        if let Err(err) = server.list_tools(&setup_ctx).await {
            timer.abort();
            return (
                generation,
                Err(format!("listing client MCP server {index} tools: {err}")),
            );
        }
        let instruction = server.instructions();
        if !instruction.is_empty() {
            instructions.push(instruction);
        }
    }
    timer.abort();
    if setup_ctx.is_cancelled() || ctx.is_cancelled() {
        return (generation, Err("client MCP setup canceled".to_string()));
    }
    *generation.instructions.lock().unwrap() = instructions.join("\n\n");
    (generation, Ok(()))
}

/// Go `http.CanonicalHeaderKey` (= `textproto.CanonicalMIMEHeaderKey`):
/// uppercase the first byte of each dash-separated segment and lowercase
/// the rest — but only when every byte is a valid header-field byte;
/// otherwise the input is returned unchanged.
pub fn canonical_header_key(name: &str) -> String {
    if !name.bytes().all(valid_header_field_byte) {
        return name.to_string();
    }
    let mut out = name.as_bytes().to_vec();
    let mut upper = true;
    for c in out.iter_mut() {
        let v = *c;
        if upper && v.is_ascii_lowercase() {
            *c = v.to_ascii_uppercase();
        } else if !upper && v.is_ascii_uppercase() {
            *c = v.to_ascii_lowercase();
        }
        upper = v == b'-';
    }
    String::from_utf8(out).expect("token bytes are ASCII")
}

/// Go `httpguts.ValidHeaderFieldName` (httplex.go:196): non-empty RFC 7230
/// token.
pub fn valid_header_field_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(valid_header_field_byte)
}

/// RFC 7230 tchar (httpguts isTokenTable / textproto validHeaderFieldByte).
fn valid_header_field_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Go `httpguts.ValidHeaderFieldValue` (httplex.go:303): every byte must
/// not be a CTL unless it is LWS (SP/HT). Obs-text (≥ 0x80) is allowed.
pub fn valid_header_field_value(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b == b'\t' || (b >= 0x20 && b != 0x7f))
}

// ---------------------------------------------------------------------------
// Go `net/url` parse replica (validator decision surface)
// ---------------------------------------------------------------------------

/// What the MCP URL validator inspects after `url.Parse` (mcp.go): scheme,
/// hostname, userinfo presence, opaque.
struct GoUrl {
    scheme: String,
    opaque: String,
    hostname: String,
    has_userinfo: bool,
}

/// Focused replica of Go `net/url` `parse` for the five validator checks.
/// Deviations: see the module docs (IP-literal contents, encoded hostname,
/// zones, ForceQuery, `"*"`).
fn go_url_parse(raw: &str) -> Result<GoUrl, String> {
    // stringContainsCTLByte (url.go).
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("net/url: invalid control character in URL".to_string());
    }
    let (scheme, rest) = get_scheme(raw)?;
    // Go lowercases the scheme after getScheme.
    let scheme = scheme.to_lowercase();
    // RawQuery cut. Go distinguishes a trailing single `?` (ForceQuery)
    // from a cut at the first `?`; both leave the same remainder.
    let rest = match rest.find('?') {
        Some(i) => &rest[..i],
        None => rest,
    };
    if !rest.starts_with('/') {
        if !scheme.is_empty() {
            // Rootless paths are opaque; setPath is not run on them.
            return Ok(GoUrl {
                scheme,
                opaque: rest.to_string(),
                hostname: String::new(),
                has_userinfo: false,
            });
        }
        // Scheme-less relative reference: the first path segment must not
        // contain a colon (issue #16822).
        let first = rest.split('/').next().unwrap_or(rest);
        if first.contains(':') {
            return Err("first path segment in URL cannot contain colon".to_string());
        }
        check_percent_escapes(rest)?;
        return Ok(GoUrl {
            scheme,
            opaque: String::new(),
            hostname: String::new(),
            has_userinfo: false,
        });
    }
    // Authority branch condition:
    // (scheme != "" || !rest.starts_with("///")) && rest.starts_with("//")
    if rest.starts_with("//") && (!scheme.is_empty() || !rest.starts_with("///")) {
        let after = &rest[2..];
        let (authority, path) = match after.find('/') {
            Some(i) => (&after[..i], &after[i..]),
            None => (after, ""),
        };
        let (has_userinfo, host) = parse_authority(authority)?;
        check_percent_escapes(path)?;
        return Ok(GoUrl {
            scheme,
            opaque: String::new(),
            hostname: split_host_port(&host).to_string(),
            has_userinfo,
        });
    }
    // else if scheme != "" && rest.starts_with('/'): OmitHost — the host
    // stays empty. setPath(rest) either way.
    check_percent_escapes(rest)?;
    Ok(GoUrl {
        scheme,
        opaque: String::new(),
        hostname: String::new(),
        has_userinfo: false,
    })
}

/// Go `getScheme` (url.go): a leading alpha run, then digits/`+`/`-`/`.`
/// (a digit at position 0 means "no scheme"), terminated by `:`. Any other
/// byte before `:` means "no scheme" with the whole input as the remainder.
fn get_scheme(raw: &str) -> Result<(&str, &str), String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() {
            // keep scanning
        } else if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok(("", raw));
            }
        } else if c == b':' {
            if i == 0 {
                return Err("missing protocol scheme".to_string());
            }
            return Ok((&raw[..i], &raw[i + 1..]));
        } else {
            return Ok(("", raw));
        }
        i += 1;
    }
    Ok(("", raw))
}

/// Go `parseAuthority` (url.go): split at the LAST `@`; the host part is
/// parsed first (its errors win), then the userinfo is validated.
fn parse_authority(authority: &str) -> Result<(bool, String), String> {
    let (userinfo, host_part) = match authority.rfind('@') {
        Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
        None => (None, authority),
    };
    let host = parse_host(host_part)?;
    match userinfo {
        None => Ok((false, host)),
        Some(ui) => {
            if !valid_userinfo(ui) {
                return Err("net/url: invalid userinfo".to_string());
            }
            // unescape(userinfo, encodeUserPassword): well-formed escapes
            // only (no raw-byte rule outside host/zone modes).
            check_percent_escapes(ui)?;
            // Go sets User even for empty userinfo ("https://@host/").
            Ok((true, host))
        }
    }
}

/// Go `validUserinfo` (url.go:1269): alphanumerics plus
/// `-._~!$&'()*+,;=%:@` (iterated as runes; everything else rejects).
fn valid_userinfo(userinfo: &str) -> bool {
    userinfo.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '-' | '.'
                    | '_'
                    | '~'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '%'
                    | ':'
                    | '@'
            )
    })
}

/// Go `parseHost` (url.go): bracket structure, port validity, then host
/// escapes. The `postgres` multi-colon exception and the
/// `GO_URLSTRICTCOLONS` knob are skipped (see module docs); IP-literal
/// contents are not run through `netip.ParseAddr` (the IPv4-in-brackets
/// rejection is approximated).
fn parse_host(host: &str) -> Result<String, String> {
    match host.rfind('[') {
        Some(idx) if idx > 0 => return Err("invalid IP-literal".to_string()),
        Some(0) => {
            let close = host.rfind(']').ok_or("missing ']' in host")?;
            let colon_port = &host[close + 1..];
            if !valid_optional_port(colon_port) {
                return Err(format!("invalid port {colon_port:?} after host"));
            }
            check_host_escapes(colon_port)?;
            let inner = &host[1..close];
            check_host_escapes(inner)?;
            // Go: netip.ParseAddr must succeed and must not be IPv4
            // ("[1.2.3.4]" → invalid IP-literal). Approximated: a bracket
            // host with dots but no colons is the dotted-quad form.
            if !inner.contains(':') && inner.contains('.') {
                return Err("invalid IP-literal".to_string());
            }
            // Go returns "[unescaped-host]" + colon-port; the hostname is
            // only inspected for emptiness, so the encoded form is kept.
            return Ok(format!("[{inner}]{colon_port}"));
        }
        _ => {}
    }
    if let Some(first_colon) = host.find(':') {
        let colon_port = &host[first_colon..];
        if !valid_optional_port(colon_port) {
            return Err(format!("invalid port {colon_port:?} after host"));
        }
    }
    check_host_escapes(host)?;
    Ok(host.to_string())
}

/// `unescape(s, encodeHost)` well-formedness (url.go:106): every `%XX`
/// needs two hex digits, and host %-encoding may only represent non-ASCII
/// bytes (first hex digit ≥ 8) except `%25`. Raw bytes < 0x80 must be
/// host-legal; bytes ≥ 0x80 pass through.
fn check_host_escapes(s: &str) -> Result<(), String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len()
                    || !bytes[i + 1].is_ascii_hexdigit()
                    || !bytes[i + 2].is_ascii_hexdigit()
                {
                    return Err("invalid URL escape".to_string());
                }
                let first = (bytes[i + 1] as char)
                    .to_digit(16)
                    .expect("hex digit checked above");
                if first < 8 && &s[i..i + 3] != "%25" {
                    return Err("invalid URL escape".to_string());
                }
                i += 3;
            }
            c if c < 0x80 && !host_byte_allowed(c) => {
                return Err("invalid host character".to_string());
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// `shouldEscape(c, encodeHost) == false` (gen_encoding_table.go): alnum,
/// sub-delims, `:[]<>"`, and the marks `-_.~`.
fn host_byte_allowed(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
        )
}

/// `unescape(s, encodePath / encodeUserPassword)` well-formedness: these
/// modes only require `%XX` to be well-formed (no raw-byte rule).
fn check_percent_escapes(s: &str) -> Result<(), String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err("invalid URL escape".to_string());
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Go `validOptionalPort` (url.go): empty, or `:` followed by digits only.
fn valid_optional_port(port: &str) -> bool {
    if port.is_empty() {
        return true;
    }
    let bytes = port.as_bytes();
    bytes[0] == b':' && bytes[1..].iter().all(u8::is_ascii_digit)
}

/// Go `splitHostPort` (via `URL.Hostname`): strip a valid optional port
/// after the last colon, then IPv6 brackets.
fn split_host_port(host_port: &str) -> &str {
    let mut host = host_port;
    if let Some(colon) = host_port.rfind(':') {
        if valid_optional_port(&host_port[colon..]) {
            host = &host_port[..colon];
        }
    }
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        host = &host[1..host.len() - 1];
    }
    host
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod mcp_tests;
