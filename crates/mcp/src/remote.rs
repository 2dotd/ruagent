//! Port of `pkg/tools/mcp/remote.go` (streamable HTTP transport via rmcp).

use std::any::Any;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, GetPromptResult,
    InitializeResult, Prompt, Tool,
};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use ruagent_core::Context;
use ruagent_platform::environment::Provider;
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::lifecycle;

use crate::client::{McpClient, NotificationHandler};
use crate::session_client::SessionClient;

/// Go `sanitizeRemoteAddress`: host[:port] only, never credentials.
pub fn sanitize_remote_address(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) if u.host_str().is_some_and(|h| !h.is_empty()) => host_port(&u),
        _ => String::new(),
    }
}

fn host_port(u: &url::Url) -> String {
    let host = u.host_str().unwrap_or_default();
    match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    }
}

/// Go `sanitizeURLForLog`: drops userinfo, query and fragment.
pub fn sanitize_url_for_log(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut u) if u.host_str().is_some_and(|h| !h.is_empty()) => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        _ => String::new(),
    }
}

/// Go `unixSocketPath`.
pub fn unix_socket_path(raw: &str) -> Option<&str> {
    raw.strip_prefix("unix://")
}

/// Sorted header names, for logs (values may be secrets).
pub fn header_names(headers: &BTreeMap<String, String>) -> Vec<String> {
    headers.keys().cloned().collect()
}

/// Go `remoteMCPClient`.
pub struct RemoteMcpClient {
    session: SessionClient,
    url: String,
    pub(crate) transport_type: String,
    headers: BTreeMap<String, String>,
    env: Option<Arc<dyn Provider>>,
    allow_private_ips: bool,
    opts: RwLock<RemoteOpts>,
}

#[derive(Default)]
struct RemoteOpts {
    managed: bool,
    unmanaged_redirect_uri: String,
    standalone_sse: bool,
}

impl RemoteMcpClient {
    pub fn new(
        url: &str,
        transport_type: &str,
        headers: BTreeMap<String, String>,
        allow_private_ips: bool,
        env: Option<Arc<dyn Provider>>,
    ) -> Self {
        tracing::debug!(
            server = %sanitize_remote_address(url),
            transport = transport_type,
            header_names = ?header_names(&headers),
            allow_private_ips,
            "Creating remote MCP client"
        );
        Self {
            session: SessionClient::new(sanitize_remote_address(url)),
            url: url.to_string(),
            transport_type: transport_type.to_string(),
            headers,
            env,
            allow_private_ips,
            opts: RwLock::default(),
        }
    }

    pub fn allow_private_ips(&self) -> bool {
        self.allow_private_ips
    }

    pub fn session(&self) -> &SessionClient {
        &self.session
    }

    /// Go `SetStandaloneSSE`. Deviation: rmcp's streamable client always
    /// manages its own GET stream; the flag is kept for config parity.
    pub fn set_standalone_sse(&self, enable: bool) {
        self.opts.write().unwrap().standalone_sse = enable;
    }

    pub fn standalone_sse(&self) -> bool {
        self.opts.read().unwrap().standalone_sse
    }

    pub fn managed_oauth(&self) -> bool {
        self.opts.read().unwrap().managed
    }

    pub fn unmanaged_oauth_redirect_uri(&self) -> String {
        self.opts.read().unwrap().unmanaged_redirect_uri.clone()
    }

    /// Go `expandHeaders`: `${env.X}` placeholders are resolved through the
    /// toolset env provider; unresolvable ones are left as-is. Deviation: Go
    /// resolves per HTTP request (and `${headers.X}` from upstream request
    /// headers); rmcp takes static headers, so this runs once per connect.
    pub async fn expand_headers(&self, ctx: &Context) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (k, v) in &self.headers {
            let v = match &self.env {
                Some(env) => expand_env_placeholders(ctx, v, env.as_ref()).await,
                None => v.clone(),
            };
            out.insert(k.clone(), v);
        }
        out
    }

    fn check_private_ip(&self) -> lifecycle::Result<()> {
        if self.allow_private_ips {
            return Ok(());
        }
        let host = url::Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let private = host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(is_private_ip);
        if private {
            return Err(lifecycle::Error::msg(format!(
                "failed to connect to MCP server: refusing to connect to private address {host} (set allow_private_ips to permit)"
            )));
        }
        Ok(())
    }
}

/// Non-public addresses the SSRF guard refuses (Go `httpclient` dialer).
pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(|v4| is_private_ip(IpAddr::V4(v4)))
        }
    }
}

/// Replaces `${env.NAME}` (and `${ env.NAME }`) when the provider knows NAME.
pub async fn expand_env_placeholders(ctx: &Context, value: &str, env: &dyn Provider) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = after[..end].trim();
        let resolved = match inner.strip_prefix("env.") {
            Some(name) if !name.is_empty() => env.get(ctx, name).await,
            _ => None,
        };
        match resolved {
            Some(v) => out.push_str(&v),
            None => out.push_str(&rest[start..start + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[async_trait]
impl McpClient for RemoteMcpClient {
    async fn initialize(&self, ctx: &Context) -> lifecycle::Result<InitializeResult> {
        match self.transport_type.as_str() {
            "streamable" | "streamable-http" => {}
            // Deviation: rmcp 3 has no legacy SSE client transport.
            "sse" => {
                return Err(lifecycle::Error::msg(
                    "unsupported transport type: sse (legacy SSE is not supported; use streamable)",
                ))
            }
            other => {
                return Err(lifecycle::Error::msg(format!(
                    "unsupported transport type: {other}"
                )))
            }
        }
        if unix_socket_path(&self.url).is_some() {
            return Err(lifecycle::Error::msg(
                "unix:// MCP endpoints are not supported yet",
            ));
        }
        self.check_private_ip()?;

        let mut custom = std::collections::HashMap::new();
        for (k, v) in self.expand_headers(ctx).await {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| lifecycle::Error::msg(format!("invalid header name {k:?}: {e}")))?;
            let value = HeaderValue::from_str(&v)
                .map_err(|e| lifecycle::Error::msg(format!("invalid value for header {k:?}: {e}")))?;
            custom.insert(name, value);
        }
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| lifecycle::Error::context("creating HTTP client", lifecycle::Error::foreign(e)))?;
        let config = StreamableHttpClientTransportConfig::with_uri(self.url.as_str()).custom_headers(custom);
        let transport = StreamableHttpClientTransport::with_client(http, config);
        let res = tokio::select! {
            r = self.session.connect(transport) => r,
            _ = ctx.cancelled() => Err(lifecycle::Error::canceled()),
        };
        res.map_err(|e| {
            if e.is(lifecycle::Sentinel::Canceled) {
                e
            } else {
                lifecycle::Error::context("failed to connect to MCP server", e)
            }
        })
    }

    async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<Tool>> {
        self.session.list_tools(ctx).await
    }

    async fn call_tool(
        &self,
        ctx: &Context,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        self.session.call_tool(ctx, params).await
    }

    async fn list_prompts(&self, ctx: &Context) -> lifecycle::Result<Vec<Prompt>> {
        self.session.list_prompts(ctx).await
    }

    async fn get_prompt(
        &self,
        ctx: &Context,
        params: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult> {
        self.session.get_prompt(ctx, params).await
    }

    fn set_elicitation_handler(&self, h: Option<ElicitationHandler>) {
        self.session.set_elicitation_handler(h);
    }

    fn set_oauth_success_handler(&self, h: Option<OAuthSuccessHandler>) {
        self.session.set_oauth_success_handler(h);
    }

    fn set_managed_oauth(&self, managed: bool) {
        self.opts.write().unwrap().managed = managed;
    }

    fn set_unmanaged_oauth_redirect_uri(&self, uri: &str) {
        self.opts.write().unwrap().unmanaged_redirect_uri = uri.to_string();
    }

    fn set_tool_list_changed_handler(&self, h: Option<NotificationHandler>) {
        self.session.set_tool_list_changed_handler(h);
    }

    fn set_prompt_list_changed_handler(&self, h: Option<NotificationHandler>) {
        self.session.set_prompt_list_changed_handler(h);
    }

    fn server_address(&self) -> String {
        self.session.server_address()
    }

    async fn wait(&self) -> Option<lifecycle::Error> {
        self.session.wait().await
    }

    async fn close(&self, _ctx: &Context) -> lifecycle::Result<()> {
        self.session.close().await
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of TestSanitizeRemoteAddress.
    #[test]
    fn sanitize_remote_address_rows() {
        let rows = [
            ("plain", "https://example.com/mcp", "example.com"),
            ("host with port", "https://example.com:8443/mcp", "example.com:8443"),
            ("userinfo stripped", "https://alice:s3cret@example.com/mcp", "example.com"),
            ("query stripped", "https://example.com/mcp?api_key=s3cret", "example.com"),
            (
                "userinfo and query stripped",
                "https://alice:s3cret@example.com:8443/mcp?api_key=x",
                "example.com:8443",
            ),
            ("fragment stripped", "https://example.com/mcp#frag", "example.com"),
            ("hostless empty fallback", "not-a-url", ""),
            ("empty input", "", ""),
        ];
        for (name, url, want) in rows {
            assert_eq!(sanitize_remote_address(url), want, "{name}");
        }
    }

    // Port of TestSanitizeURLForLog.
    #[test]
    fn sanitize_url_for_log_strips_secrets() {
        assert_eq!(
            sanitize_url_for_log("https://alice:s3cret@example.com:8443/mcp?api_key=secret#fragment"),
            "https://example.com:8443/mcp"
        );
        assert_eq!(sanitize_url_for_log("not-a-url"), "");
    }

    #[test]
    fn unix_socket_path_strips_scheme() {
        assert_eq!(unix_socket_path("unix:///tmp/x.sock"), Some("/tmp/x.sock"));
        assert_eq!(unix_socket_path("http://x"), None);
    }

    #[test]
    fn private_ip_classification() {
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.0.1", "169.254.1.1", "100.64.0.1", "::1", "fc00::1", "fe80::1", "::ffff:10.0.0.1", "0.0.0.0"] {
            assert!(is_private_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700::1111"] {
            assert!(!is_private_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    struct Env;
    #[async_trait]
    impl Provider for Env {
        async fn get(&self, _: &Context, name: &str) -> Option<String> {
            (name == "TOKEN").then(|| "t0k".to_string())
        }
    }

    #[tokio::test]
    async fn env_placeholders_expand_and_keep_unknown() {
        let ctx = Context::background();
        assert_eq!(expand_env_placeholders(&ctx, "Bearer ${env.TOKEN}", &Env).await, "Bearer t0k");
        assert_eq!(expand_env_placeholders(&ctx, "${ env.TOKEN }/${env.NOPE}/${headers.X}", &Env).await, "t0k/${env.NOPE}/${headers.X}");
        assert_eq!(expand_env_placeholders(&ctx, "no ${ close", &Env).await, "no ${ close");
        assert_eq!(expand_env_placeholders(&ctx, "ünï ${env.TOKEN}", &Env).await, "ünï t0k");
    }

    #[tokio::test]
    async fn rejects_private_ips_by_default() {
        let c = RemoteMcpClient::new("http://127.0.0.1:1/mcp", "streamable", BTreeMap::new(), false, None);
        let e = c.initialize(&Context::background()).await.unwrap_err();
        assert!(e.to_string().contains("private address"), "{e}");
    }

    #[tokio::test]
    async fn unsupported_transports_error() {
        for t in ["sse", "websocket"] {
            let c = RemoteMcpClient::new("https://example.com/mcp", t, BTreeMap::new(), false, None);
            let e = c.initialize(&Context::background()).await.unwrap_err();
            assert!(e.to_string().contains("unsupported transport type"), "{e}");
        }
    }

    // Port of TestRemoteClientHeadersWithStreamable (wiremock stands in for httptest).
    #[tokio::test]
    async fn custom_headers_sent_with_streamable() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let mut headers = BTreeMap::new();
        headers.insert("X-Custom-Auth".to_string(), "custom-auth-value".to_string());
        headers.insert("Authorization".to_string(), "Bearer ${env.TOKEN}".to_string());
        let c = RemoteMcpClient::new(&server.uri(), "streamable", headers, true, Some(Arc::new(Env)));
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            c.initialize(&Context::background()),
        )
        .await;
        let reqs = server.received_requests().await.unwrap();
        assert!(!reqs.is_empty(), "server received no request");
        assert_eq!(reqs[0].headers.get("x-custom-auth").unwrap(), "custom-auth-value");
        assert_eq!(reqs[0].headers.get("authorization").unwrap(), "Bearer t0k");
    }
}
