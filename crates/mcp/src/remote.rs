//! Port of `pkg/tools/mcp/remote.go` (streamable HTTP transport via rmcp).

use std::any::Any;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use futures::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientJsonRpcMessage, GetPromptRequestParams,
    GetPromptResult, InitializeResult, Prompt, Tool,
};
use rmcp::transport::streamable_http_client::{
    SseError, StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
    StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use rmcp::transport::StreamableHttpClientTransport;
use ruagent_config::latest::RemoteOAuthConfig;
use ruagent_core::Context;
use ruagent_platform::environment::Provider;
use ruagent_support::modelerrors::{parse_retry_after_header, StatusError};
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::interactive::{AuthorizationRequiredError, OAuthDeclinedError};
use ruagent_tools::lifecycle;
use sse_stream::Sse;

use crate::client::{McpClient, NotificationHandler};
use crate::oauth::{OAuthTransport, RuntimeFlowDriver, UnauthorizedOutcome};
use crate::oauth_http::{client_with_headers, OAuthHeaderResolver};
use crate::oauthflow::OAuthToken;
use crate::session_client::SessionClient;
use crate::tokenstore::{new_keyring_token_store, OAuthTokenStore};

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
    token_store: Option<Arc<dyn OAuthTokenStore>>,
    allow_private_ips: bool,
    opts: RwLock<RemoteOpts>,
    /// Go `oauthConfig`: the toolset's `remote.oauth` settings.
    oauth_config: RwLock<Option<RemoteOAuthConfig>>,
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
        token_store: Option<Arc<dyn OAuthTokenStore>>,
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
            token_store,
            allow_private_ips,
            opts: RwLock::default(),
            oauth_config: RwLock::new(None),
        }
    }

    /// Go `newRemoteClient`'s `oauthConfig` argument.
    pub fn set_oauth_config(&self, config: Option<RemoteOAuthConfig>) {
        *self.oauth_config.write().unwrap() = config;
    }

    pub fn oauth_config(&self) -> Option<RemoteOAuthConfig> {
        self.oauth_config.read().unwrap().clone()
    }

    /// The OAuth half of Go `createHTTPClient`: the transport that attaches
    /// bearer tokens and drives re-authorization, reporting elicitations and
    /// OAuth successes through this client's session.
    fn create_oauth_transport(&self, base: reqwest::Client) -> Arc<OAuthTransport> {
        let session = self.session.clone();
        let request_elicitation: ElicitationHandler = Arc::new(move |ctx, params| {
            let session = session.clone();
            Box::pin(async move { session.request_elicitation(&ctx, params).await })
        });
        let session = self.session.clone();
        let on_oauth_success: Arc<dyn Fn(Context) + Send + Sync> =
            Arc::new(move |ctx: Context| session.oauth_success(&ctx));
        let headers = self.headers.clone();
        let env = self.env.clone();
        let resolve: OAuthHeaderResolver = Arc::new(move || {
            let headers = headers.clone();
            let env = env.clone();
            Box::pin(async move {
                let mut out = BTreeMap::new();
                for (k, v) in headers {
                    let v = match &env {
                        Some(env) => {
                            expand_env_placeholders(&Context::background(), &v, env.as_ref()).await
                        }
                        None => v,
                    };
                    out.insert(k, v);
                }
                out
            })
        });
        let (managed, redirect_uri) = {
            let opts = self.opts.read().unwrap();
            (opts.managed, opts.unmanaged_redirect_uri.clone())
        };
        Arc::new(OAuthTransport::new(
            base,
            Some(request_elicitation),
            Some(on_oauth_success),
            self.token_store(),
            self.url.clone(),
            managed,
            redirect_uri,
            self.oauth_config(),
            Some(client_with_headers(
                &self.url,
                &self.headers,
                self.allow_private_ips,
                resolve,
            )),
            None,
            Arc::new(RuntimeFlowDriver),
        ))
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

    /// The store this client keeps its OAuth tokens in. Go resolves the nil
    /// override eagerly at toolset construction (`newRemoteToolset`,
    /// mcp.go:342); Rust resolves the process-wide default lazily here so
    /// connections that never touch OAuth do not build it (deviation,
    /// docs/port/mcp.md). Instance identity is identical either way.
    pub fn token_store(&self) -> Arc<dyn OAuthTokenStore> {
        self.token_store
            .clone()
            .unwrap_or_else(new_keyring_token_store)
    }

    /// Go `createHTTPClient`: the cookie jar keeps sticky-session cookies set
    /// by the server alive across every request of one connection.
    fn create_http_client(&self) -> lifecycle::Result<reqwest::Client> {
        reqwest::Client::builder()
            .cookie_store(true)
            .build()
            .map_err(|e| {
                lifecycle::Error::context("creating HTTP client", lifecycle::Error::foreign(e))
            })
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

    /// Runs the MCP handshake over `transport`, aborting on ctx cancellation.
    async fn connect<C: StreamableHttpClient>(
        session: &SessionClient,
        ctx: &Context,
        client: C,
        config: StreamableHttpClientTransportConfig,
    ) -> lifecycle::Result<InitializeResult> {
        let transport = StreamableHttpClientTransport::with_client(client, config);
        let res = tokio::select! {
            r = session.connect(transport) => r,
            _ = ctx.cancelled() => Err(lifecycle::Error::canceled()),
        };
        res
    }
}

/// Go `enrichConnectError` (remote.go:233): the connect failure with the
/// transport's own diagnosis. A decline or deferred authorization becomes a
/// clean sentinel callers can match; a captured server rejection is wrapped
/// in a `StatusError` (with its Retry-After) carrying the server's message,
/// since the transport error alone is only the status text.
pub(crate) fn enrich_connect_error(err: lifecycle::Error, t: &OAuthTransport) -> lifecycle::Error {
    if err.is(lifecycle::Sentinel::Canceled) {
        return err;
    }
    // Order matters: a decline implies the interactive OAuth flow actually
    // ran, so it wins over the deferred-authorization flag.
    if t.oauth_declined() {
        return lifecycle::Error::foreign(OAuthDeclinedError {
            url: t.base_url().to_string(),
        });
    }
    if t.authorization_required() {
        return lifecycle::Error::foreign(AuthorizationRequiredError {
            url: t.base_url().to_string(),
        });
    }
    // Wrap on status alone: rate-limit / load-balancer 429s and 503s often
    // carry an empty body, and the StatusError arms the toolset backoff.
    let (status, msg, retry_after) = t.last_server_error_snapshot();
    if status != 0 {
        let enriched = ConnectError {
            message: if msg.is_empty() {
                format!("failed to connect to MCP server: {err}")
            } else {
                format!("failed to connect to MCP server: {err} (server responded {status}: {msg})")
            },
            cause: err,
        };
        let mut status_err = StatusError::new(status, enriched);
        if !retry_after.is_empty() {
            status_err = status_err.with_retry_after(parse_retry_after_header(&retry_after));
        }
        return lifecycle::Error::foreign(status_err);
    }
    lifecycle::Error::context("failed to connect to MCP server", err)
}

/// Go's `fmt.Errorf("failed to connect to MCP server: %w (…)", err)`.
#[derive(Debug)]
struct ConnectError {
    message: String,
    cause: lifecycle::Error,
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConnectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

/// Go's `http.Client{Transport: oauthTransport}` under the streamable-HTTP
/// transport: rmcp builds the requests, so the OAuth transport's
/// `roundTrip` runs around each one — attach the bearer token, and on a
/// challenged 401 recover once (refresh or authorize) and replay. Server
/// rejections are recorded for [`enrich_connect_error`].
///
/// Deviation: Go's transport reads each request's own context; rmcp gives
/// the client none, so the connect context (minus its cancellation, which
/// ends with the handshake) stands in for every request on the connection.
#[derive(Clone)]
struct OAuthStreamClient<C> {
    inner: C,
    oauth: Arc<OAuthTransport>,
    ctx: Context,
}

impl<C> OAuthStreamClient<C> {
    fn new(inner: C, oauth: Arc<OAuthTransport>, ctx: &Context) -> Self {
        Self {
            inner,
            oauth,
            ctx: ctx.without_cancel(),
        }
    }

    async fn bearer(
        &self,
        uri: &str,
        fallback: Option<String>,
    ) -> (Option<OAuthToken>, Option<String>) {
        let Ok(url) = reqwest::Url::parse(uri) else {
            return (None, fallback);
        };
        match self.oauth.bearer_for(&self.ctx, &url).await {
            Some(token) => {
                let header = Some(token.access_token.clone());
                (Some(token), header)
            }
            None => (None, fallback),
        }
    }

    /// Whether to replay after `err`, recording what `logErrorResponse`
    /// would have.
    async fn recover(
        &self,
        uri: &str,
        attached: Option<&OAuthToken>,
        err: &StreamableHttpError<reqwest::Error>,
    ) -> Result<bool, StreamableHttpError<reqwest::Error>> {
        match err {
            StreamableHttpError::AuthRequired(auth) if !auth.www_authenticate_header.is_empty() => {
                let Ok(url) = reqwest::Url::parse(uri) else {
                    return Ok(false);
                };
                match self
                    .oauth
                    .handle_unauthorized(
                        &self.ctx,
                        &url,
                        attached,
                        &auth.www_authenticate_header,
                        "",
                    )
                    .await
                {
                    Ok(UnauthorizedOutcome::Retry) => Ok(true),
                    Ok(UnauthorizedOutcome::PassThrough) => Ok(false),
                    Err(e) => Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
                        format!("{e:#}"),
                    ))),
                }
            }
            StreamableHttpError::HttpStatus(status) => {
                self.oauth.record_server_error(
                    status.status,
                    Vec::new(),
                    status.retry_after.clone().unwrap_or_default(),
                );
                Ok(false)
            }
            StreamableHttpError::UnexpectedServerResponse(msg) => {
                // rmcp's "HTTP {status}: {body}" for non-JSON-RPC failures.
                if let Some(rest) = msg.strip_prefix("HTTP ") {
                    let code: String = rest.chars().take_while(char::is_ascii_digit).collect();
                    if let Ok(status) = code.parse::<u16>() {
                        let body = rest.split_once(": ").map(|(_, b)| b).unwrap_or_default();
                        self.oauth.record_server_error(
                            status,
                            body.as_bytes().to_vec(),
                            String::new(),
                        );
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }
}

impl<C> StreamableHttpClient for OAuthStreamClient<C>
where
    C: StreamableHttpClient<Error = reqwest::Error> + Sync,
{
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            StreamableHttpResponseLimits::default(),
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let mut retried = false;
        loop {
            let (attached, auth) = self.bearer(&uri, auth_header.clone()).await;
            let result = self
                .inner
                .post_message_with_response_limits(
                    Arc::clone(&uri),
                    message.clone(),
                    session_id.clone(),
                    auth,
                    custom_headers.clone(),
                    limits,
                )
                .await;
            let Err(err) = result else {
                return result;
            };
            if !retried && self.recover(&uri, attached.as_ref(), &err).await? {
                retried = true;
                continue;
            }
            return Err(err);
        }
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        let (_, auth) = self.bearer(&uri, auth_header).await;
        self.inner
            .delete_session(uri, session_id, auth, custom_headers)
            .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, StreamableHttpError<Self::Error>> {
        let mut retried = false;
        loop {
            let (attached, auth) = self.bearer(&uri, auth_header.clone()).await;
            let result = self
                .inner
                .get_stream(
                    Arc::clone(&uri),
                    session_id.clone(),
                    last_event_id.clone(),
                    auth,
                    custom_headers.clone(),
                )
                .await;
            let Err(err) = result else {
                return result;
            };
            if !retried && self.recover(&uri, attached.as_ref(), &err).await? {
                retried = true;
                continue;
            }
            return Err(err);
        }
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
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_private_ip(IpAddr::V4(v4)))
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

/// Go `oauthHTTPClientWithHeaders`' per-request header resolution, env-only
/// subset: `${env.X}` templates are re-expanded on *every* HTTP request of a
/// live connection, so a value rotated in the env provider is picked up
/// without a reconnect (Go `TestRemoteClient_ExpandsEnvHeadersPerRequest`).
///
/// Deviations: expansion runs against a background context (rmcp's trait
/// carries no request context), `${headers.X}` upstream placeholders are not
/// resolved (wave-4), and header-build failures surface as
/// `UnexpectedServerResponse` because the error enum has no client-side
/// variant. The response byte limits the built-in reqwest client enforces are
/// not re-applied through this wrapper.
#[derive(Clone)]
struct PerRequestEnvClient {
    inner: reqwest::Client,
    /// Raw (unexpanded) header templates, keyed as configured.
    templates: BTreeMap<String, String>,
    env: Arc<dyn Provider>,
}

impl PerRequestEnvClient {
    async fn expand_into(
        &self,
        headers: &mut HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<reqwest::Error>> {
        for (name, template) in &self.templates {
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
                StreamableHttpError::UnexpectedServerResponse(Cow::from(format!(
                    "invalid header name {name:?}: {e}"
                )))
            })?;
            let value =
                expand_env_placeholders(&Context::background(), template, self.env.as_ref()).await;
            let header_value = HeaderValue::from_str(&value).map_err(|e| {
                StreamableHttpError::UnexpectedServerResponse(Cow::from(format!(
                    "invalid value for header {name:?}: {e}"
                )))
            })?;
            headers.insert(header_name, header_value);
        }
        Ok(())
    }
}

impl StreamableHttpClient for PerRequestEnvClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        mut custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.expand_into(&mut custom_headers).await?;
        <reqwest::Client as StreamableHttpClient>::post_message(
            &self.inner,
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
        )
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        mut custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        self.expand_into(&mut custom_headers).await?;
        <reqwest::Client as StreamableHttpClient>::delete_session(
            &self.inner,
            uri,
            session_id,
            auth_header,
            custom_headers,
        )
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        mut custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, StreamableHttpError<Self::Error>> {
        self.expand_into(&mut custom_headers).await?;
        <reqwest::Client as StreamableHttpClient>::get_stream(
            &self.inner,
            uri,
            session_id,
            last_event_id,
            auth_header,
            custom_headers,
        )
        .await
    }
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

        let mut custom = HashMap::new();
        for (k, v) in self.expand_headers(ctx).await {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| lifecycle::Error::msg(format!("invalid header name {k:?}: {e}")))?;
            let value = HeaderValue::from_str(&v).map_err(|e| {
                lifecycle::Error::msg(format!("invalid value for header {k:?}: {e}"))
            })?;
            custom.insert(name, value);
        }
        let http = self.create_http_client()?;
        let oauth = self.create_oauth_transport(http.clone());
        let config =
            StreamableHttpClientTransportConfig::with_uri(self.url.as_str()).custom_headers(custom);
        // Env-backed `${env.X}` header templates are re-expanded per request
        // when an env provider is configured (Go per-request resolution).
        let result = match self.env.clone() {
            Some(env) if !self.headers.is_empty() => {
                let inner = PerRequestEnvClient {
                    inner: http,
                    templates: self.headers.clone(),
                    env,
                };
                Self::connect(
                    &self.session,
                    ctx,
                    OAuthStreamClient::new(inner, Arc::clone(&oauth), ctx),
                    config,
                )
                .await
            }
            _ => {
                Self::connect(
                    &self.session,
                    ctx,
                    OAuthStreamClient::new(http, Arc::clone(&oauth), ctx),
                    config,
                )
                .await
            }
        };
        result.map_err(|e| enrich_connect_error(e, &oauth))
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

    fn session_client(&self) -> Option<&SessionClient> {
        Some(&self.session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::Mutex;

    use rmcp::model::{
        CallToolResponse, ContentBlock, ListToolsResult, PaginatedRequestParams,
        ServerCapabilities, ServerConfig,
    };
    use rmcp::service::{RequestContext, RoleServer};
    use rmcp::ErrorData;
    use ruagent_tools::elicitation::{
        ElicitParams, ElicitationAction, ElicitationHandler, ElicitationResult,
    };
    use ruagent_tools::lifecycle::{Policy, State};
    use serde_json::{json, Value};

    // Port of TestSanitizeRemoteAddress.
    #[test]
    fn sanitize_remote_address_rows() {
        let rows = [
            ("plain", "https://example.com/mcp", "example.com"),
            (
                "host with port",
                "https://example.com:8443/mcp",
                "example.com:8443",
            ),
            (
                "userinfo stripped",
                "https://alice:s3cret@example.com/mcp",
                "example.com",
            ),
            (
                "query stripped",
                "https://example.com/mcp?api_key=s3cret",
                "example.com",
            ),
            (
                "userinfo and query stripped",
                "https://alice:s3cret@example.com:8443/mcp?api_key=x",
                "example.com:8443",
            ),
            (
                "fragment stripped",
                "https://example.com/mcp#frag",
                "example.com",
            ),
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
            sanitize_url_for_log(
                "https://alice:s3cret@example.com:8443/mcp?api_key=secret#fragment"
            ),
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
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "0.0.0.0",
        ] {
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
        assert_eq!(
            expand_env_placeholders(&ctx, "Bearer ${env.TOKEN}", &Env).await,
            "Bearer t0k"
        );
        assert_eq!(
            expand_env_placeholders(&ctx, "${ env.TOKEN }/${env.NOPE}/${headers.X}", &Env).await,
            "t0k/${env.NOPE}/${headers.X}"
        );
        assert_eq!(
            expand_env_placeholders(&ctx, "no ${ close", &Env).await,
            "no ${ close"
        );
        assert_eq!(
            expand_env_placeholders(&ctx, "ünï ${env.TOKEN}", &Env).await,
            "ünï t0k"
        );
    }

    #[tokio::test]
    async fn rejects_private_ips_by_default() {
        let c = RemoteMcpClient::new(
            "http://127.0.0.1:1/mcp",
            "streamable",
            BTreeMap::new(),
            false,
            None,
            None,
        );
        let e = c.initialize(&Context::background()).await.unwrap_err();
        assert!(e.to_string().contains("private address"), "{e}");
    }

    #[tokio::test]
    async fn unsupported_transports_error() {
        for t in ["sse", "websocket"] {
            let c = RemoteMcpClient::new(
                "https://example.com/mcp",
                t,
                BTreeMap::new(),
                false,
                None,
                None,
            );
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
        headers.insert(
            "Authorization".to_string(),
            "Bearer ${env.TOKEN}".to_string(),
        );
        let c = RemoteMcpClient::new(
            &server.uri(),
            "streamable",
            headers,
            true,
            Some(Arc::new(Env)),
            None,
        );
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            c.initialize(&Context::background()),
        )
        .await;
        let reqs = server.received_requests().await.unwrap();
        assert!(!reqs.is_empty(), "server received no request");
        assert_eq!(
            reqs[0].headers.get("x-custom-auth").unwrap(),
            "custom-auth-value"
        );
        assert_eq!(reqs[0].headers.get("authorization").unwrap(), "Bearer t0k");
    }

    // ---- e2e test support (Go uses httptest + gomcp.NewStreamableHTTPHandler) ----

    /// Go `mutableEnvProvider`: values can change between two requests on the
    /// same live connection.
    #[derive(Default)]
    struct MutableEnv {
        vals: RwLock<BTreeMap<String, String>>,
    }

    impl MutableEnv {
        fn new(pairs: &[(&str, &str)]) -> Self {
            Self {
                vals: RwLock::new(
                    pairs
                        .iter()
                        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                        .collect(),
                ),
            }
        }
        fn set(&self, k: &str, v: &str) {
            self.vals
                .write()
                .unwrap()
                .insert(k.to_string(), v.to_string());
        }
    }

    #[async_trait]
    impl Provider for MutableEnv {
        async fn get(&self, _: &Context, name: &str) -> Option<String> {
            self.vals.read().unwrap().get(name).cloned()
        }
    }

    /// Binds an ephemeral loopback port and serves `app` for the test's
    /// lifetime (dropped when the test runtime shuts down).
    async fn spawn_router(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://127.0.0.1:{}/mcp", addr.port())
    }

    fn tool_def(name: &str) -> Tool {
        serde_json::from_value(serde_json::json!({
            "name": name, "description": "d", "inputSchema": {"type": "object"}
        }))
        .unwrap()
    }

    /// A real rmcp streamable-HTTP server (session manager + default config),
    /// mirroring Go's `gomcp.NewStreamableHTTPHandler`.
    fn mcp_service<S>(
        handler: S,
    ) -> rmcp::transport::streamable_http_server::tower::StreamableHttpService<
        S,
        rmcp::transport::streamable_http_server::session::local::LocalSessionManager,
    >
    where
        S: rmcp::ServerHandler + Send + Clone + 'static,
    {
        rmcp::transport::streamable_http_server::tower::StreamableHttpService::new(
            move || Ok(handler.clone()),
            Arc::new(
                rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default(),
            ),
            rmcp::transport::streamable_http_server::tower::StreamableHttpServerConfig::default(),
        )
    }

    // ---- Port of TestRemoteClientNoHeaders ----
    // 🔁 Go exercises the legacy "sse" transport; rmcp 3 has no legacy SSE
    // client, so the port runs "streamable" against wiremock and asserts the
    // request still reaches the server with no custom headers attached.
    #[tokio::test]
    async fn no_headers_client_reaches_server() {
        reaches_server_without_headers(BTreeMap::new()).await;
    }

    // ---- Port of TestRemoteClientEmptyHeaders ----
    #[tokio::test]
    async fn empty_headers_client_reaches_server() {
        reaches_server_without_headers(BTreeMap::new()).await;
    }

    async fn reaches_server_without_headers(headers: BTreeMap<String, String>) {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&server)
            .await;
        let c = RemoteMcpClient::new(&server.uri(), "streamable", headers, true, None, None);
        // The handshake itself is expected to fail against "{}"; what matters
        // is that the initialize request was actually sent.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            c.initialize(&Context::background()),
        )
        .await;
        let reqs = server.received_requests().await.unwrap();
        assert!(
            !reqs.is_empty(),
            "server did not receive request within timeout"
        );
        assert!(
            reqs[0].headers.get("authorization").is_none(),
            "no credentials should be attached without configuration"
        );
    }

    // ---- Port of TestInitialize_SurfacesServerErrorInReturnedError ----
    // A 400 carrying a JSON-RPC error body must surface the server's own
    // explanation. Deviation: rmcp surfaces the JSON-RPC message but drops
    // the HTTP status metadata for parseable error bodies, so only the
    // message (not "400") is asserted.
    #[tokio::test]
    async fn initialize_surfaces_server_error() {
        const MSG: &str = "App is not enabled for Slack MCP server access.";
        let app = axum::Router::new().fallback_service(axum::routing::post(|| async {
            axum::response::Response::builder()
                .status(400)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(format!(
                    r#"{{"jsonrpc":"2.0","id":null,"error":{{"code":-32600,"message":{MSG:?}}}}}"#
                )))
                .unwrap()
        }));
        let url = spawn_router(app).await;
        let c = RemoteMcpClient::new(&url, "streamable", BTreeMap::new(), true, None, None);
        let e = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            c.initialize(&Context::background()),
        )
        .await
        .expect("initialize hung")
        .unwrap_err();
        assert!(
            e.to_string().contains(MSG),
            "error must carry the server message: {e}"
        );
    }

    // ---- Port of TestCreateHTTPClient_PersistsCookies ----
    #[tokio::test]
    async fn create_http_client_persists_cookies() {
        #[derive(Clone)]
        struct CookieSrv {
            count: Arc<AtomicUsize>,
            first_had_cookie: Arc<AtomicBool>,
            second_saw_cookie: Arc<AtomicBool>,
        }
        let srv = CookieSrv {
            count: Arc::new(AtomicUsize::new(0)),
            first_had_cookie: Arc::new(AtomicBool::new(false)),
            second_saw_cookie: Arc::new(AtomicBool::new(false)),
        };
        let expect = srv.clone();

        // Serve on every method with request-count branching, recording
        // whether each request carried the sticky-session cookie.
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let srv = srv.clone();
            async move {
                let n = srv.count.fetch_add(1, SeqCst) + 1;
                let cookie = req
                    .headers()
                    .get("cookie")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .contains("mcp_session=abc123");
                let mut res = axum::response::Response::builder().status(200);
                if n == 1 {
                    srv.first_had_cookie.store(cookie, SeqCst);
                    res = res.header("set-cookie", "mcp_session=abc123; Path=/");
                } else {
                    srv.second_saw_cookie.store(cookie, SeqCst);
                }
                res.body(axum::body::Body::empty()).unwrap()
            }
        });
        let url = spawn_router(app).await;

        let c = RemoteMcpClient::new(&url, "streamable", BTreeMap::new(), true, None, None);
        let http = c.create_http_client().unwrap();
        http.get(&url).send().await.unwrap();
        http.get(&url).send().await.unwrap();

        assert_eq!(
            expect.count.load(SeqCst),
            2,
            "handler should have served both requests"
        );
        assert!(
            !expect.first_had_cookie.load(SeqCst),
            "first request must not carry mcp_session cookie"
        );
        assert!(
            expect.second_saw_cookie.load(SeqCst),
            "subsequent request must carry mcp_session=abc123 (cookie jar must persist)"
        );
    }

    // ---- Port of TestRemoteClientAllowsPrivateIPsWhenConfigured ----
    // 🔁 Go drives `headerTransport` directly; rmcp has no transport-level
    // SSRF gate, so the port exercises the initialize-level check: with
    // allow_private_ips the loopback connection is attempted (and fails on
    // the handshake, not on the address policy).
    #[tokio::test]
    async fn allows_private_ips_when_configured() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let c = RemoteMcpClient::new(
            &server.uri(),
            "streamable",
            BTreeMap::new(),
            true,
            None,
            None,
        );
        let e = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            c.initialize(&Context::background()),
        )
        .await
        .expect("initialize hung against loopback")
        .unwrap_err();
        assert!(
            !e.to_string().contains("private address"),
            "allow_private_ips must lift the SSRF gate: {e}"
        );
    }

    // ---- Port of TestNewRemoteToolsetWithAllowPrivateIPsPropagatesToClient ----
    #[test]
    fn allow_private_ips_propagates_to_client() {
        let ts = crate::toolset::Toolset::new_remote(
            "internal",
            "https://mcp.example.com/mcp",
            "streamable",
            BTreeMap::new(),
            true,
            None,
            None,
            None,
        );
        let client = ts
            .client()
            .as_any()
            .downcast_ref::<RemoteMcpClient>()
            .unwrap();
        assert!(
            client.allow_private_ips(),
            "allow_private_ips should be stored on remote client"
        );
    }

    // ---- Port of TestRemoteClientCallToolAbortsOnContextCancellation ----
    /// Server whose `hang` tool blocks until the request is cancelled or the
    /// test releases it. `cancelled_observed` records the rmcp cancellation
    /// token firing; `dropped` records the handler future being dropped
    /// without either (connection abort), which is also a server-side
    /// cancellation observation.
    #[derive(Clone)]
    struct HangServer {
        started: Arc<AtomicBool>,
        cancelled_observed: Arc<AtomicBool>,
        dropped: Arc<AtomicBool>,
        release: Arc<tokio::sync::Notify>,
    }

    struct ObsGuard {
        observed: Arc<AtomicBool>,
        dropped: Arc<AtomicBool>,
    }
    impl Drop for ObsGuard {
        fn drop(&mut self) {
            if !self.observed.load(SeqCst) {
                self.dropped.store(true, SeqCst);
            }
        }
    }

    impl rmcp::ServerHandler for HangServer {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        }
        async fn list_tools(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListToolsResult, ErrorData> {
            Ok(ListToolsResult::with_all_items(vec![tool_def("hang")]))
        }
        async fn call_tool(
            &self,
            req: CallToolRequestParams,
            ctx: RequestContext<RoleServer>,
        ) -> Result<CallToolResponse, ErrorData> {
            if req.name.as_ref() != "hang" {
                return Err(ErrorData::internal_error("unknown tool", None));
            }
            self.started.store(true, SeqCst);
            let _guard = ObsGuard {
                observed: self.cancelled_observed.clone(),
                dropped: self.dropped.clone(),
            };
            tokio::select! {
                _ = ctx.ct.cancelled() => {
                    self.cancelled_observed.store(true, SeqCst);
                    Err(ErrorData::internal_error("cancelled", None))
                }
                _ = self.release.notified() => Err(ErrorData::internal_error("released", None)),
            }
        }
    }

    async fn wait_for_flag(flag: &AtomicBool, what: &str) {
        for _ in 0..100 {
            if flag.load(SeqCst) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{what} never observed within 5s");
    }

    #[tokio::test]
    async fn call_tool_aborts_on_context_cancellation() {
        let srv = HangServer {
            started: Arc::new(AtomicBool::new(false)),
            cancelled_observed: Arc::new(AtomicBool::new(false)),
            dropped: Arc::new(AtomicBool::new(false)),
            release: Arc::new(tokio::sync::Notify::new()),
        };
        let url =
            spawn_router(axum::Router::new().fallback_service(mcp_service(srv.clone()))).await;
        let c = Arc::new(RemoteMcpClient::new(
            &url,
            "streamable",
            BTreeMap::new(),
            true,
            None,
            None,
        ));
        let ctx = Context::background();
        c.initialize(&ctx).await.expect("initialize");
        // Unblock cleanup even if cancellation delivery is what failed.
        let release = srv.release.clone();

        let cancel = ctx.cancel.clone();
        let client = c.clone();
        let call = tokio::spawn(async move {
            client
                .call_tool(&ctx, CallToolRequestParams::new("hang"))
                .await
                .map_err(|e| e.to_string())
        });
        wait_for_flag(&srv.started, "server-side tool handler").await;
        cancel.cancel();

        let err = tokio::time::timeout(std::time::Duration::from_secs(5), call)
            .await
            .expect("CallTool did not abort after context cancellation")
            .unwrap()
            .expect_err("call must fail after cancellation");
        assert!(
            err.contains("context canceled") || err.contains("cancel"),
            "expected a cancellation error, got: {err}"
        );
        // The handler observed cancellation either via the rmcp cancellation
        // token or by being dropped when the POST was aborted; poll for
        // either for up to 5s (Go selects on the observation channels).
        let mut observed = false;
        for _ in 0..100 {
            if srv.cancelled_observed.load(SeqCst) || srv.dropped.load(SeqCst) {
                observed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            observed,
            "server-side tool handler never observed context cancellation"
        );
        release.notify_waiters();
        c.close(&Context::background()).await.ok();
    }

    // ---- Port of TestRemoteClientCallToolMRTRElicitation ----
    // 🔁 Deviation: Go runs this against a real mark3labs StreamableHTTP
    // server (Stateless: true), which emits `input_required` regardless of
    // protocol version. rmcp's server refuses `InputRequired` unless the
    // negotiated version is ≥ 2026-07-28, and the legacy `initialize`
    // handshake can never negotiate that (rmcp caps it at 2025-11-25).
    // The unit under test is the client-side MRT loop (session_client.rs),
    // so this hand-rolls the JSON-RPC server emitting exactly the wire
    // shapes mark3labs produces.
    #[derive(Clone, Default)]
    struct MrtSrv {
        tool_calls: Arc<AtomicUsize>,
        retry_request_state: Arc<Mutex<Option<String>>>,
        retry_response: Arc<Mutex<Option<Value>>>,
        retry_seen: Arc<AtomicBool>,
    }

    async fn mrt_handler(
        axum::extract::State(s): axum::extract::State<MrtSrv>,
        req: axum::extract::Request,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        if req.method() != axum::http::Method::POST {
            return axum::response::Response::builder()
                .status(405)
                .body(axum::body::Body::empty())
                .unwrap();
        }
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        if id.is_null() {
            // Notification (notifications/initialized): no response expected.
            return axum::response::Response::builder()
                .status(202)
                .body(axum::body::Body::empty())
                .unwrap();
        }
        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        let reply = match method {
            "initialize" => axum::Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {"listChanged": true}},
                    "serverInfo": {"name": "mrt-stub", "version": "0.0.1"}
                }
            }))
            .into_response(),
            "tools/call" => {
                s.tool_calls.fetch_add(1, SeqCst);
                let responses = params.get("inputResponses").filter(|r| !r.is_null());
                if responses.is_none_or(Value::is_null) {
                    // Round 1: input_required with an elicitation + opaque state.
                    axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "resultType": "input_required",
                            "inputRequests": {
                                "confirm": {
                                    "method": "elicitation/create",
                                    "params": {
                                        "message": "Deploy to production?",
                                        "requestedSchema": {"type": "object", "properties": {}}
                                    }
                                }
                            },
                            "requestState": "deploy-state-42"
                        }
                    }))
                    .into_response()
                } else {
                    // Round 2: retry carrying the keyed response + echoed state.
                    *s.retry_request_state.lock().unwrap() = params
                        .get("requestState")
                        .and_then(Value::as_str)
                        .map(String::from);
                    *s.retry_response.lock().unwrap() =
                        responses.and_then(|r| r.get("confirm").cloned());
                    s.retry_seen.store(true, SeqCst);
                    axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{"type": "text", "text": "deployed"}],
                            "isError": false
                        }
                    }))
                    .into_response()
                }
            }
            _ => (
                axum::http::StatusCode::NOT_FOUND,
                axum::Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32601, "message": format!("method not found: {method:?}")}
                })),
            )
                .into_response(),
        };
        reply
    }

    #[tokio::test]
    async fn call_tool_mrt_elicitation() {
        let srv = MrtSrv::default();
        let url = spawn_router(
            axum::Router::new()
                .fallback(axum::routing::post(mrt_handler))
                .with_state(srv.clone()),
        )
        .await;
        let c = RemoteMcpClient::new(&url, "streamable", BTreeMap::new(), true, None, None);
        let ctx = Context::background();
        c.initialize(&ctx).await.expect("initialize");

        let elicit_calls = Arc::new(AtomicUsize::new(0));
        let elicit_messages: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
        let handler: ElicitationHandler = Arc::new({
            let (calls, messages) = (elicit_calls.clone(), elicit_messages.clone());
            move |_: Context, p: ElicitParams| {
                let (calls, messages) = (calls.clone(), messages.clone());
                Box::pin(async move {
                    calls.fetch_add(1, SeqCst);
                    messages.lock().unwrap().push(p.message.clone());
                    Ok(ElicitationResult {
                        action: ElicitationAction::Accept,
                        content: [("confirmed".to_string(), json!(true))]
                            .into_iter()
                            .collect(),
                    })
                })
            }
        });
        c.set_elicitation_handler(Some(handler));

        let result = c
            .call_tool(&ctx, CallToolRequestParams::new("deploy"))
            .await
            .expect("MRT call must complete");

        assert_eq!(
            elicit_calls.load(SeqCst),
            1,
            "elicitation handler must run exactly once"
        );
        assert_eq!(
            *elicit_messages.lock().unwrap(),
            vec!["Deploy to production?".to_string()],
            "handler must receive the server's elicitation message"
        );
        assert_eq!(
            srv.tool_calls.load(SeqCst),
            2,
            "tool handler must run exactly twice: initial call + middleware retry"
        );
        assert!(
            srv.retry_seen.load(SeqCst),
            "server never observed the retry"
        );
        assert_eq!(
            srv.retry_request_state.lock().unwrap().as_deref(),
            Some("deploy-state-42"),
            "retry must echo the exact request state of the input-required result"
        );
        let resp = srv
            .retry_response
            .lock()
            .unwrap()
            .clone()
            .expect("keyed response");
        assert_eq!(resp["action"], "accept");
        assert_eq!(resp["content"], json!({"confirmed": true}));

        let text: Vec<_> = result
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text(t) => Some(t.text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(text, vec!["deployed".to_string()]);
        assert!(
            result.is_error.is_none_or(|e| !e),
            "final result must not be an error"
        );
        c.close(&ctx).await.ok();
    }

    // ---- Port of TestRemoteClient_ExpandsEnvHeadersPerRequest ----
    /// Records the headers of every request the server serves (Go
    /// `headerCaptureMCPServer`).
    #[derive(Clone, Default)]
    struct Capture {
        headers: Arc<Mutex<Vec<axum::http::HeaderMap>>>,
    }

    async fn capture_mw(
        axum::extract::State(cap): axum::extract::State<Capture>,
        req: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        cap.headers.lock().unwrap().push(req.headers().clone());
        next.run(req).await
    }

    fn values_since(cap: &Capture, from: usize, header: &str) -> Vec<String> {
        cap.headers.lock().unwrap()[from..]
            .iter()
            .map(|h| {
                h.get(header)
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default()
            })
            .collect()
    }

    #[derive(Clone, Default)]
    struct PingServer;

    impl rmcp::ServerHandler for PingServer {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        }
        async fn list_tools(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListToolsResult, ErrorData> {
            Ok(ListToolsResult::with_all_items(vec![tool_def("ping")]))
        }
        async fn call_tool(
            &self,
            _: CallToolRequestParams,
            _: RequestContext<RoleServer>,
        ) -> Result<CallToolResponse, ErrorData> {
            Ok(CallToolResult::success(vec![ContentBlock::text("pong")]).into())
        }
    }

    #[tokio::test]
    async fn expands_env_headers_per_request() {
        let cap = Capture::default();
        let app = axum::Router::new()
            .fallback_service(mcp_service(PingServer))
            .layer(axum::middleware::from_fn_with_state(
                cap.clone(),
                capture_mw,
            ));
        let url = spawn_router(app).await;

        let env = Arc::new(MutableEnv::new(&[("TOKEN", "token-1")]));
        let env_provider: Arc<dyn Provider> = env.clone();
        let mut headers = BTreeMap::new();
        headers.insert("X-Env-Token".to_string(), "${env.TOKEN}".to_string());
        let c = RemoteMcpClient::new(&url, "streamable", headers, true, Some(env_provider), None);
        let ctx = Context::background();
        c.initialize(&ctx).await.expect("initialize");

        let list = || async { c.list_tools(&ctx).await.expect("tools/list") };
        list().await;
        let before = cap.headers.lock().unwrap().len();
        assert!(
            before > 0,
            "server should have seen the initialize + tools/list requests"
        );
        for v in values_since(&cap, 0, "x-env-token") {
            assert_eq!(
                v, "token-1",
                "every request before the rotation must carry the initial env value"
            );
        }

        // Rotate the env-backed value; the SAME live connection must pick it up.
        env.set("TOKEN", "token-2");
        list().await;
        let values = values_since(&cap, before, "x-env-token");
        assert!(
            !values.is_empty(),
            "second tools/list must reach the server"
        );
        for v in values {
            assert_eq!(
                v, "token-2",
                "requests after the env rotation must carry the fresh value, not the stale one"
            );
        }
        c.close(&ctx).await.ok();
    }

    // ---- Port of TestRemoteToolset_SurvivesSubscriptionsListenRejection ----
    /// Hand-rolled GitHub-style JSON-RPC server (Go `githubStyleMCPServer`):
    /// rejects unknown methods — including `subscriptions/listen` — with
    /// 404 + -32601.
    #[derive(Clone, Default)]
    struct GhStyle {
        initializes: Arc<AtomicUsize>,
        tools_lists: Arc<AtomicUsize>,
        listens: Arc<AtomicUsize>,
    }

    async fn gh_handler(
        axum::extract::State(s): axum::extract::State<GhStyle>,
        req: axum::extract::Request,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        if req.method() != axum::http::Method::POST {
            return axum::response::Response::builder()
                .status(405)
                .body(axum::body::Body::empty())
                .unwrap();
        }
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        if id.is_null() {
            // Notification: no response expected.
            return axum::response::Response::builder()
                .status(202)
                .body(axum::body::Body::empty())
                .unwrap();
        }
        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        let reply = match method {
            "initialize" => {
                s.initializes.fetch_add(1, SeqCst);
                // 🔁 Always answer 2025-11-25: a real server negotiates the
                // client's 2026-07-28 initialize request down to the newest
                // version with a handshake; echoing 2026-07-28 would push the
                // legacy client into per-request-metadata mode.
                axum::Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {"listChanged": true}},
                        "serverInfo": {"name": "github-mcp-stub", "version": "0.0.1"}
                    }
                }))
                .into_response()
            }
            "tools/list" => {
                s.tools_lists.fetch_add(1, SeqCst);
                axum::Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": [{"name": "issue_read", "description": "Read a GitHub issue", "inputSchema": {"type": "object"}}]}
                }))
                .into_response()
            }
            _ => {
                if method == "subscriptions/listen" {
                    s.listens.fetch_add(1, SeqCst);
                }
                (
                    axum::http::StatusCode::NOT_FOUND,
                    axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32601, "message": format!("method not found: {method:?}")}
                    })),
                )
                    .into_response()
            }
        };
        reply
    }

    #[tokio::test]
    async fn survives_subscriptions_listen_rejection() {
        let srv = GhStyle::default();
        let app = axum::Router::new()
            .fallback(axum::routing::post(gh_handler))
            .with_state(srv.clone());
        let url = spawn_router(app).await;

        let client: Arc<dyn McpClient> = Arc::new(RemoteMcpClient::new(
            &url,
            "streamable",
            BTreeMap::new(),
            true,
            None,
            None,
        ));
        let policy = crate::toolset::remote_policy(Policy {
            backoff: ruagent_tools::lifecycle::Backoff {
                initial: std::time::Duration::from_millis(10),
                max: std::time::Duration::from_millis(40),
                ..Default::default()
            },
            ..Default::default()
        });
        let ts = crate::toolset::Toolset::with_client(
            "github",
            &sanitize_remote_address(&url),
            "",
            client,
            policy,
        );

        let ctx = Context::background();
        ts.start(&ctx)
            .await
            .expect("Start must succeed against a GitHub-style MCP endpoint");
        let tools = ts
            .list_tools(&ctx)
            .await
            .expect("Tools must succeed after Start");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "github_issue_read");
        assert!(
            srv.tools_lists.load(SeqCst) > 0,
            "tools/list must actually reach the server"
        );

        // 🔁 The supervisor's restart channel is private; assert the
        // no-restart behaviour instead: the toolset stays Ready and the
        // handshake ran at most once through the observation window.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(
            ts.state().state,
            State::READY,
            "toolset must stay Ready through the observation window"
        );
        assert!(
            srv.initializes.load(SeqCst) <= 1,
            "handshake must run at most once, got {}",
            srv.initializes.load(SeqCst)
        );
        // Deviation: the rmcp client never sends subscriptions/listen (it
        // uses the GET SSE stream for server-initiated messages), so Go's
        // "probe ran exactly once" becomes "never sent".
        assert_eq!(srv.listens.load(SeqCst), 0);
        ts.stop(&ctx).await.ok();
    }
}
