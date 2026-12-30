//! Port of the `Toolset` half of `pkg/tools/mcp/mcp.go`: an MCP server
//! exposed as a `ToolSet`, its connection driven by a lifecycle supervisor.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use rmcp::model::{CallToolRequestParams, GetPromptRequestParams, GetPromptResult};
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet,
};
use ruagent_core::{Context, Error, Result};
use ruagent_platform::environment::Provider;
use ruagent_tools::capabilities::{
    ChangeSubscriber, ChangeSubscribers, Describer, Elicitable, Instructable, Kinder, Named,
    OAuthCapable, OAuthSuccessHandler, Restartable, StartReporter, Startable, Unsubscribe,
};
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::interactive::{
    without_interactive_prompts, AuthorizationRequiredError, OAuthDeclinedError,
};
use ruagent_tools::lifecycle::{
    self, classify, is_background_reconnect, BoxFuture, Connector, Policy, Restart, Sentinel,
    Session, ShutdownFn, StateInfo, Supervisor,
};
use ruagent_tools::status::Statable;

use crate::apps::{visible_to, AppPolicy};
use crate::cancellable_parent::with_cancellable_parent;
use crate::client::McpClient;
use crate::content::process_mcp_content;
use crate::prompts::PromptInfo;
use crate::remote::{header_names, sanitize_remote_address, RemoteMcpClient};
use crate::session_remote::SessionRemoteClient;
use crate::skills_protocol::rpc_error_code;
use crate::stdio::StdioMcpClient;
use crate::tasks::is_task_execution_error;
use crate::tokenstore::OAuthTokenStore;

/// Go `sessionMissingRetryTimeout`: max wait for the supervisor to restart
/// the server after a connection error during a call.
pub const SESSION_MISSING_RETRY_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Default)]
struct CacheState {
    instructions: String,
    // Belongs to the current connection, not the triggering request.
    refresh_ctx: Option<Context>,
    cached_tools: Option<Vec<Tool>>,
    cached_prompts: Option<Vec<PromptInfo>>,
    /// Go `appTools`: every listed server tool by name, model-hidden ones
    /// included; only populated when MCP apps are enabled.
    app_tools: Option<HashMap<String, rmcp::model::Tool>>,
    cache_gen: u64,
}

/// JSON-RPC `-32601`.
const CODE_METHOD_NOT_FOUND: i32 = -32601;

impl CacheState {
    /// Go `invalidateCache`.
    fn invalidate(&mut self) {
        self.cached_tools = None;
        self.app_tools = None;
        self.cached_prompts = None;
        self.cache_gen += 1;
    }
}

/// Go `Toolset`.
pub struct Toolset {
    name: String,
    client: Arc<dyn McpClient>,
    log_id: String,
    description: String,
    call_timeout: Duration,
    supervisor: Arc<Supervisor>,
    st: Mutex<CacheState>,
    tools_changed: ChangeSubscribers,
    me: Weak<Toolset>,
    /// Go `sessionOwned`: the connection is explicitly replaced, never
    /// auto-reconnected (mcp.go:215). Set only by the session-owned (stdio, remote)
    /// constructor; drives the shutdown hook, refresh skip, retry skip and
    /// stop error passthrough.
    session_owned: bool,
    /// Go `apps`.
    apps: AppPolicy,
}

impl Toolset {
    /// Go `NewToolsetCommand`. `None` policy = Go zero value (supervisor defaults).
    pub fn new_command(
        name: &str,
        command: &str,
        args: Vec<String>,
        env: Vec<String>,
        cwd: &str,
        policy: Option<Policy>,
    ) -> Arc<Self> {
        tracing::debug!(command, ?args, "Creating Stdio MCP toolset");
        let desc = build_stdio_description(command, &args);
        let policy = policy.unwrap_or_default();
        let client = Arc::new(StdioMcpClient::new(command, args, env, cwd));
        Self::with_client(name, command, &desc, client, policy)
    }

    /// Go `NewSessionToolsetCommand` (mcp.go:283-297): an explicitly owned
    /// stdio connection with cancellable setup — never restarted, replaced
    /// by its owner instead.
    pub fn new_session_command(
        name: &str,
        command: &str,
        args: Vec<String>,
        env: Vec<String>,
        cwd: &str,
    ) -> Arc<Self> {
        let desc = build_stdio_description(command, &args);
        let client = Arc::new(StdioMcpClient::new_session_owned(command, args, env, cwd));
        Self::with_owned_client(
            name,
            command,
            &desc,
            client,
            Policy {
                restart: Restart::Never,
                ..Default::default()
            },
        )
    }

    /// Go `NewRemoteToolset` / `NewRemoteToolsetWithAllowPrivateIPs`.
    /// `token_store` is Go `newRemoteToolset`'s `tokenStore` parameter (the
    /// per-context OAuth token store); `None` selects the process-wide
    /// default, which the client resolves lazily. The OAuth transport itself
    /// lands in wave-1b-3. Go's signature is wider still (9 params incl.
    /// `oauthConfig`); the argument count is faithful, not an accident.
    #[allow(clippy::too_many_arguments)]
    pub fn new_remote(
        name: &str,
        url: &str,
        transport: &str,
        headers: BTreeMap<String, String>,
        allow_private_ips: bool,
        env: Option<Arc<dyn Provider>>,
        token_store: Option<Arc<dyn OAuthTokenStore>>,
        policy: Option<Policy>,
    ) -> Arc<Self> {
        tracing::debug!(
            server = %sanitize_remote_address(url),
            transport,
            header_names = ?header_names(&headers),
            allow_private_ips,
            "Creating Remote MCP toolset"
        );
        let desc = build_remote_description(url, transport);
        let client = Arc::new(RemoteMcpClient::new(
            url,
            transport,
            headers,
            allow_private_ips,
            env,
            token_store,
        ));
        Self::with_client(
            name,
            &sanitize_remote_address(url),
            &desc,
            client,
            remote_policy(policy.unwrap_or_default()),
        )
    }

    /// Go `NewSessionRemoteToolset` (session_remote.go:22): an owned,
    /// public-network-only connection using literal headers. Authentication
    /// and replacement belong to the caller, not OAuth.
    pub fn new_session_remote(
        name: &str,
        endpoint: &str,
        transport: &str,
        headers: BTreeMap<String, String>,
    ) -> Arc<Self> {
        Self::new_session_remote_inner(name, endpoint, transport, headers, true)
    }

    /// Go's `localSessionRemote` test seam (session_remote_test.go:26-32):
    /// swaps the SSRF-safe base transport for a plain one so tests can reach
    /// a local (private) server. `guarded = false` drops the pre-dial
    /// private-address check and the SSRF DNS resolver.
    #[cfg(test)]
    pub(crate) fn new_session_remote_unguarded(
        name: &str,
        endpoint: &str,
        transport: &str,
        headers: BTreeMap<String, String>,
    ) -> Arc<Self> {
        Self::new_session_remote_inner(name, endpoint, transport, headers, false)
    }

    fn new_session_remote_inner(
        name: &str,
        endpoint: &str,
        transport: &str,
        headers: BTreeMap<String, String>,
        guarded: bool,
    ) -> Arc<Self> {
        tracing::debug!(
            server = %sanitize_remote_address(endpoint),
            transport,
            header_names = ?header_names(&headers),
            "Creating session remote MCP toolset"
        );
        let desc = build_remote_description(endpoint, transport);
        let client = Arc::new(SessionRemoteClient::new(
            endpoint, transport, headers, guarded,
        ));
        // Go: lifecycle.Policy{Restart: lifecycle.RestartNever} — no OAuth, no
        // reconnect (session_remote.go:28); not `remote_policy`.
        Self::with_owned_client(
            name,
            &sanitize_remote_address(endpoint),
            &desc,
            client,
            Policy {
                restart: Restart::Never,
                ..Default::default()
            },
        )
    }

    /// Wires a toolset to any client; Go `newTestToolset` + constructors.
    pub fn with_client(
        name: &str,
        log_id: &str,
        description: &str,
        client: Arc<dyn McpClient>,
        policy: Policy,
    ) -> Arc<Self> {
        Self::with_client_inner(name, log_id, description, client, policy, false)
    }

    /// Go `NewSessionRemoteToolset`'s constructor path: `sessionOwned: true`
    /// installs the shutdown hook (mcp.go:401) and flips the owned-session
    /// behaviours at mcp.go:669/681/957 + `Toolset.Stop`.
    pub(crate) fn with_owned_client(
        name: &str,
        log_id: &str,
        description: &str,
        client: Arc<dyn McpClient>,
        policy: Policy,
    ) -> Arc<Self> {
        Self::with_client_inner(name, log_id, description, client, policy, true)
    }

    fn with_client_inner(
        name: &str,
        log_id: &str,
        description: &str,
        client: Arc<dyn McpClient>,
        policy: Policy,
        session_owned: bool,
    ) -> Arc<Self> {
        let call_timeout = policy.call_timeout;
        Arc::new_cyclic(|me: &Weak<Toolset>| {
            let supervisor = new_supervisor(me.clone(), log_id, policy, session_owned);
            Toolset {
                name: name.to_string(),
                client,
                log_id: log_id.to_string(),
                description: description.to_string(),
                call_timeout,
                supervisor,
                st: Mutex::new(CacheState::default()),
                tools_changed: ChangeSubscribers::default(),
                me: me.clone(),
                session_owned,
                apps: AppPolicy::default(),
            }
        })
    }

    /// The YAML name (empty when unnamed), without Go `Name`'s fallback.
    pub(crate) fn toolset_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn me(&self) -> &Weak<Toolset> {
        &self.me
    }

    pub(crate) fn apps(&self) -> &AppPolicy {
        &self.apps
    }

    /// The cached server tool `name` (`appTools[name]`).
    pub(crate) fn app_tool(&self, name: &str) -> Option<rmcp::model::Tool> {
        self.st
            .lock()
            .unwrap()
            .app_tools
            .as_ref()
            .and_then(|m| m.get(name).cloned())
    }

    /// Go `SetExperimentalEvents`: configure before the toolset starts.
    pub fn set_experimental_events(&self, enabled: bool) {
        if let Some(c) = self.client.session_client() {
            c.set_experimental_events(enabled);
        }
    }

    /// Go `SetExperimentalTasks`: configure before the toolset starts.
    pub fn set_experimental_tasks(&self, enabled: bool) {
        if let Some(c) = self.client.session_client() {
            c.set_experimental_tasks(enabled);
        }
    }

    pub fn client(&self) -> &Arc<dyn McpClient> {
        &self.client
    }

    pub fn supervisor(&self) -> &Arc<Supervisor> {
        &self.supervisor
    }

    pub fn call_timeout(&self) -> Duration {
        self.call_timeout
    }

    pub fn log_id(&self) -> &str {
        &self.log_id
    }

    /// Go `WorkingDir` (testing only): the stdio cwd, "" for remote.
    pub fn working_dir(&self) -> String {
        self.client
            .as_any()
            .downcast_ref::<StdioMcpClient>()
            .map(|c| c.cwd.clone())
            .unwrap_or_default()
    }

    /// Go `SetStandaloneSSE`; no-op for stdio.
    pub fn set_standalone_sse(&self, enable: bool) {
        if let Some(c) = self.client.as_any().downcast_ref::<RemoteMcpClient>() {
            c.set_standalone_sse(enable);
        }
    }

    pub fn is_started(&self) -> bool {
        self.supervisor.is_ready()
    }

    pub fn state(&self) -> StateInfo {
        self.supervisor.state()
    }

    /// Test hook: Ready without connecting (Go `markStartedForTesting`).
    pub fn mark_started_for_testing(&self) {
        self.supervisor.mark_ready_for_testing();
    }

    pub fn instructions(&self) -> String {
        self.st.lock().unwrap().instructions.clone()
    }

    fn exposed_name(&self, server_name: &str) -> String {
        if self.name.is_empty() {
            server_name.to_string()
        } else {
            format!("{}_{server_name}", self.name)
        }
    }

    /// Go `Start`: on error the toolset stays Stopped and the caller retries.
    pub async fn start(&self, ctx: &Context) -> Result<()> {
        self.supervisor.start(ctx).await.map_err(Into::into)
    }

    /// Go `Stop`. Idempotent.
    pub async fn stop(&self, ctx: &Context) -> Result<()> {
        tracing::debug!(server = %self.log_id, "Stopping MCP toolset");
        if self.session_owned {
            // Go `Toolset.Stop`: owned connections surface the supervisor
            // error verbatim — no swallow, no log.
            return self.supervisor.stop(ctx).await.map_err(Into::into);
        }
        match self.supervisor.stop(ctx).await {
            Err(e) if !ctx.is_cancelled() => {
                tracing::error!(server = %self.log_id, error = %e, "Failed to stop MCP toolset");
                Err(e.into())
            }
            _ => Ok(()),
        }
    }

    /// Go `Restart`: terminal supervisors recover via Start.
    pub async fn restart(&self, ctx: &Context) -> Result<()> {
        if self.supervisor.state().state.is_terminal() {
            return self.supervisor.start(ctx).await.map_err(Into::into);
        }
        self.supervisor
            .restart_and_wait(ctx, SESSION_MISSING_RETRY_TIMEOUT)
            .await
            .map_err(Into::into)
    }

    /// Go `Tools`: cached; a fetch that raced an invalidation is not cached.
    pub async fn list_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        if !self.is_started() {
            return Err(lifecycle::Error::sentinel(Sentinel::NotStarted).into());
        }
        let gen = {
            let st = self.st.lock().unwrap();
            if let Some(t) = &st.cached_tools {
                return Ok(t.clone());
            }
            st.cache_gen
        };
        tracing::debug!(server = %self.log_id, "Listing MCP tools (cache miss)");
        let event_tools = self.event_tools();
        let listed = match self.client.list_tools(ctx).await {
            Ok(l) => l,
            // A skills- or events-only server may not implement tools/list.
            Err(e)
                if (!event_tools.is_empty() || self.supports_mcp_skills())
                    && rpc_error_code(&e) == Some(CODE_METHOD_NOT_FOUND) =>
            {
                Vec::new()
            }
            Err(e) => return Err(e.into()),
        };
        let mut app_tools = self
            .apps
            .enabled
            .load(std::sync::atomic::Ordering::SeqCst)
            .then(HashMap::new);
        let mut tools: Vec<Tool> = Vec::with_capacity(listed.len() + event_tools.len());
        for t in &listed {
            if let Some(apps) = app_tools.as_mut() {
                apps.insert(t.name.to_string(), t.clone());
                if !visible_to(t, "model") {
                    continue;
                }
            }
            tools.push(self.definition(t));
        }
        tools.extend(event_tools);
        tracing::debug!(count = tools.len(), server = %self.log_id, "Listed MCP tools");
        let mut st = self.st.lock().unwrap();
        if st.cache_gen == gen {
            if !tools.is_empty() {
                st.cached_tools = Some(tools.clone());
            }
            st.app_tools = app_tools;
        }
        Ok(tools)
    }

    /// Go `eventTools` wrapped with the `call_timeout` budget.
    fn event_tools(&self) -> Vec<Tool> {
        let Some(c) = self.client.session_client() else {
            return Vec::new();
        };
        let mut tools = c.event_tools(&self.name);
        if !self.call_timeout.is_zero() {
            for t in &mut tools {
                if let Some(inner) = t.handler.take() {
                    t.handler = Some(Arc::new(TimeoutHandler {
                        inner,
                        timeout: self.call_timeout,
                    }));
                }
            }
        }
        tools
    }

    pub(crate) fn definition_of(&self, t: &rmcp::model::Tool) -> Tool {
        self.definition(t)
    }

    fn definition(&self, t: &rmcp::model::Tool) -> Tool {
        let annotations = t
            .annotations
            .as_ref()
            .map(|a| ToolAnnotations {
                title: a.title.clone().unwrap_or_default(),
                read_only_hint: a.read_only_hint,
                destructive_hint: a.destructive_hint,
                idempotent_hint: a.idempotent_hint,
                open_world_hint: a.open_world_hint,
            })
            .unwrap_or_default();
        Tool {
            name: self.exposed_name(&t.name),
            category: "mcp".into(),
            description: t.description.as_deref().unwrap_or_default().to_string(),
            parameters: serde_json::Value::Object((*t.input_schema).clone()),
            output_schema: t
                .output_schema
                .as_ref()
                .map(|s| serde_json::Value::Object((**s).clone()))
                .unwrap_or_default(),
            annotations,
            handler: Some(Arc::new(CallHandler(self.me.clone()))),
            ..Default::default()
        }
    }

    /// Go `refreshToolCache`: warm the cache, then notify subscribers.
    pub async fn refresh_tool_cache(&self, ctx: &Context) {
        if let Err(e) = self.list_tools(ctx).await {
            tracing::warn!(server = %self.log_id, error = %e, "Failed to refresh tools after notification");
            return;
        }
        self.tools_changed.notify();
    }

    pub async fn refresh_prompt_cache(&self, ctx: &Context) {
        if let Err(e) = self.list_prompts(ctx).await {
            tracing::warn!(server = %self.log_id, error = %e, "Failed to refresh prompts after notification");
        }
    }

    /// Go `ListPrompts`.
    pub async fn list_prompts(&self, ctx: &Context) -> Result<Vec<PromptInfo>> {
        if !self.is_started() {
            return Err(lifecycle::Error::sentinel(Sentinel::NotStarted).into());
        }
        let gen = {
            let st = self.st.lock().unwrap();
            if let Some(p) = &st.cached_prompts {
                return Ok(p.clone());
            }
            st.cache_gen
        };
        let prompts: Vec<PromptInfo> = self
            .client
            .list_prompts(ctx)
            .await?
            .iter()
            .map(PromptInfo::from)
            .collect();
        let mut st = self.st.lock().unwrap();
        if st.cache_gen == gen && !prompts.is_empty() {
            st.cached_prompts = Some(prompts.clone());
        }
        Ok(prompts)
    }

    /// Go `GetPrompt`.
    pub async fn get_prompt(
        &self,
        ctx: &Context,
        name: &str,
        arguments: BTreeMap<String, String>,
    ) -> Result<GetPromptResult> {
        if !self.is_started() {
            return Err(lifecycle::Error::sentinel(Sentinel::NotStarted).into());
        }
        let mut params = GetPromptRequestParams::new(name);
        params.arguments = Some(
            arguments
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect(),
        );
        self.client.get_prompt(ctx, params).await.map_err(|e| {
            tracing::error!(prompt = name, error = %e, "Failed to get MCP prompt");
            lifecycle::Error::context(format!("failed to get prompt {name}"), e).into()
        })
    }

    /// Go `callTool`.
    pub async fn call_tool(&self, ctx: &Context, call: &ToolCall) -> Result<ToolCallResult> {
        let args = parse_tool_arguments(&call.function.arguments)?;
        let server_name = if self.name.is_empty() {
            call.function.name.as_str()
        } else {
            call.function
                .name
                .strip_prefix(&format!("{}_", self.name))
                .unwrap_or(&call.function.name)
        };
        let params = CallToolRequestParams::new(server_name.to_string()).with_arguments(args);

        // The call budget (retry included) is a child of ctx; the connection
        // itself is detached in the connector and never bounded here.
        let call_ctx = ctx.child();
        let run = self.call_with_retry(&call_ctx, call, params);
        let res = if self.call_timeout.is_zero() {
            run.await
        } else {
            match tokio::time::timeout(self.call_timeout, run).await {
                Ok(r) => r,
                Err(_) => {
                    call_ctx.cancel.cancel();
                    if ctx.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    tracing::warn!(tool = %call.function.name, server = %self.log_id, call_timeout = ?self.call_timeout, "MCP tool call timed out");
                    return Err(Error::CallTimeout(go_duration(self.call_timeout)));
                }
            }
        };
        match res {
            Ok(r) => Ok(process_mcp_content(&r)),
            Err(e) if e.is(Sentinel::Canceled) || ctx.is_cancelled() => Err(Error::Cancelled),
            Err(e) => {
                tracing::error!(tool = %call.function.name, error = %e, "Failed to call MCP tool");
                Err(lifecycle::Error::context("failed to call tool", e).into())
            }
        }
    }

    async fn call_with_retry(
        &self,
        call_ctx: &Context,
        call: &ToolCall,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<rmcp::model::CallToolResult> {
        match self.client.call_tool(call_ctx, params.clone()).await {
            // Go mcp.go:957 — owned sessions are explicitly replaced, never
            // reconnected behind a failed call.
            // A created task is never re-issued: the call may not be idempotent.
            Err(e)
                if is_connection_error(&e)
                    && !is_task_execution_error(&e)
                    && !call_ctx.is_cancelled()
                    && !self.session_owned =>
            {
                tracing::warn!(tool = %call.function.name, server = %self.log_id, error = %e, "MCP call failed, forcing reconnect and retrying");
                self.supervisor
                    .restart_and_wait(call_ctx, SESSION_MISSING_RETRY_TIMEOUT)
                    .await
                    .map_err(|w| {
                        lifecycle::Error::context("failed to reconnect after call failure", w)
                    })?;
                self.client.call_tool(call_ctx, params).await
            }
            other => other,
        }
    }

    pub fn subscribe_tools_changed(&self, h: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        self.tools_changed.subscribe(Some(h))
    }
}

/// Go `callTool` argument parsing: one JSON object, nulls dropped.
fn parse_tool_arguments(raw: &str) -> Result<serde_json::Map<String, serde_json::Value>> {
    let raw = if raw.is_empty() { "{}" } else { raw };
    let fail = |m: String| -> Error {
        Error::Other(anyhow::anyhow!("failed to parse tool arguments: {m}"))
    };
    let mut stream = serde_json::Deserializer::from_str(raw).into_iter::<serde_json::Value>();
    let first = match stream.next() {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Err(fail(e.to_string())),
        None => return Err(fail("unexpected end of JSON input".into())),
    };
    match stream.next() {
        None => {}
        Some(Ok(_)) => return Err(fail("unexpected trailing data after JSON object".into())),
        Some(Err(e)) => return Err(fail(e.to_string())),
    }
    let serde_json::Value::Object(mut map) = first else {
        return Err(fail("expected a JSON object".into()));
    };
    // Some models send explicit null for optional params; servers may reject it.
    map.retain(|_, v| !v.is_null());
    Ok(map)
}

/// Go `time.Duration.String` for the common cases.
pub(crate) fn go_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if d < Duration::from_secs(1) {
        if d.subsec_nanos().is_multiple_of(1_000_000) {
            return format!("{ms}ms");
        }
        return format!("{}µs", d.as_micros());
    }
    let secs = d.as_secs_f64();
    let (h, m) = (d.as_secs() / 3600, (d.as_secs() % 3600) / 60);
    let s = secs - (h * 3600 + m * 60) as f64;
    let s = if s.fract() == 0.0 {
        format!("{}s", s as u64)
    } else {
        format!("{s}s")
    };
    match (h, m) {
        (0, 0) => s,
        (0, m) => format!("{m}m{s}"),
        (h, m) => format!("{h}h{m}m{s}"),
    }
}

/// Go `isConnectionError`.
pub(crate) fn is_connection_error(e: &lifecycle::Error) -> bool {
    if e.is(Sentinel::SessionMissing) || e.io_kind() == Some(std::io::ErrorKind::UnexpectedEof) {
        return true;
    }
    let c = classify(e);
    c.is(Sentinel::Transport) || c.is(Sentinel::SessionMissing) || c.is(Sentinel::ServerUnavailable)
}

/// Go `buildStdioDescription`.
pub fn build_stdio_description(command: &str, args: &[String]) -> String {
    if args.is_empty() {
        format!("mcp(stdio cmd={command})")
    } else {
        format!("mcp(stdio cmd={command} args_len={})", args.len())
    }
}

/// Go `buildRemoteDescription`: only host[:port] is exposed.
pub fn build_remote_description(raw: &str, transport: &str) -> String {
    let host = sanitize_remote_address(raw);
    if host.is_empty() {
        format!("mcp(remote transport={transport})")
    } else {
        format!("mcp(remote host={host} transport={transport})")
    }
}

/// Go `remotePolicy`: idle streams close cleanly, so on_failure → always.
pub fn remote_policy(mut base: Policy) -> Policy {
    if base.restart == Restart::OnFailure {
        base.restart = Restart::Always;
    }
    base
}

/// Go `mergeChildEnv`: host env first so configured values win.
pub fn merge_child_env(configured: Vec<String>) -> Vec<String> {
    let mut env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    env.extend(configured);
    env
}

fn new_supervisor(
    ts: Weak<Toolset>,
    log_id: &str,
    base: Policy,
    session_owned: bool,
) -> Arc<Supervisor> {
    let mut policy = base;
    // Go `newSupervisor`: owned connections keep transport cleanup inside the
    // supervisor's stop barrier; everything else uses the default teardown.
    policy.shutdown = if session_owned {
        Some(session_shutdown(ts.clone()))
    } else {
        None
    };
    policy.logger = Some(format!("mcp.supervisor server={log_id}"));
    let w = ts.clone();
    let policy = policy
        .with_on_disconnect(move |_| {
            if let Some(ts) = w.upgrade() {
                ts.st.lock().unwrap().invalidate();
            }
            async {}
        })
        .with_on_restart({
            let w = ts.clone();
            move |_| {
                let w = w.clone();
                async move {
                    let Some(ts) = w.upgrade() else { return };
                    let Some(refresh) = ts.st.lock().unwrap().refresh_ctx.clone() else {
                        return;
                    };
                    // The new server may expose different tools; notifications
                    // won't fire for the ones that disappeared.
                    ts.refresh_tool_cache(&refresh).await;
                    ts.refresh_prompt_cache(&refresh).await;
                }
            }
        });
    Supervisor::new(log_id, Arc::new(ClientConnector { ts }), policy)
}

/// Go `Toolset.shutdown`, installed only for session-owned toolsets:
/// force-close when the stop context completes, run the supervisor's teardown,
/// then finalize (client close + guard drain). Deviation: the first non-nil
/// error is returned instead of Go's `errors.Join` aggregate — the supervisor
/// only checks nil-ness, and cancellation still wins when nothing else failed.
fn session_shutdown(ts: Weak<Toolset>) -> ShutdownFn {
    Arc::new(
        move |ctx: Context, teardown: BoxFuture<lifecycle::Result<()>>| {
            let ts = ts.clone();
            Box::pin(async move {
                let Some(ts) = ts.upgrade() else {
                    return teardown.await;
                };
                let client = ts.client.clone();
                // Go `context.AfterFunc(ctx, forceClose)`: a stuck teardown is
                // unblocked by force-closing the connection.
                let watching = client.clone();
                let watch_ctx = ctx.clone();
                let watcher = tokio::spawn(async move {
                    watch_ctx.cancelled().await;
                    watching.force_close();
                });
                let teardown = teardown.await;
                let finalize = client.close(&ctx).await;
                watcher.abort();
                client.force_close();
                let mut err = teardown.err();
                if err.is_none() {
                    err = finalize.err();
                }
                if err.is_none() && ctx.is_cancelled() {
                    err = Some(lifecycle::Error::canceled());
                }
                match err {
                    Some(e) => Err(e),
                    None => Ok(()),
                }
            })
        },
    )
}

/// Go `clientConnector`: owns the initialize handshake.
pub(crate) struct ClientConnector {
    ts: Weak<Toolset>,
}

#[async_trait]
impl Connector for ClientConnector {
    async fn connect(&self, ctx: Context) -> lifecycle::Result<Arc<dyn Session>> {
        let ts = self
            .ts
            .upgrade()
            .ok_or_else(|| lifecycle::Error::sentinel(Sentinel::NotStarted))?;
        // Background reconnects must not block on interactive flows (OAuth).
        let ctx = if is_background_reconnect(&ctx) {
            without_interactive_prompts(&ctx)
        } else {
            ctx
        };
        // The connection outlives the request that created it, but user-facing
        // flows can still observe the caller's cancellation.
        let parent = ctx.clone();
        let ctx = with_cancellable_parent(&ctx.without_cancel(), &parent);
        let refresh = ctx.child();

        let (w, r) = (self.ts.clone(), refresh.clone());
        ts.client.set_tool_list_changed_handler(Some(Arc::new(move || {
            if r.is_cancelled() {
                return;
            }
            let Some(ts) = w.upgrade() else { return };
            ts.st.lock().unwrap().invalidate();
            if ts.session_owned {
                // Go mcp.go:669 — owned sessions invalidate but never refresh
                // behind a notification (there is no auto-reconnect to catch up).
                return;
            }
            tracing::debug!(server = %ts.log_id, "MCP server notified tool list changed, refreshing");
            let r = r.clone();
            tokio::spawn(async move { ts.refresh_tool_cache(&r).await });
        })));
        let (w, r) = (self.ts.clone(), refresh.clone());
        ts.client
            .set_prompt_list_changed_handler(Some(Arc::new(move || {
                if r.is_cancelled() {
                    return;
                }
                let Some(ts) = w.upgrade() else { return };
                ts.st.lock().unwrap().invalidate();
                if ts.session_owned {
                    // Go mcp.go:681 — see the tool-list handler above.
                    return;
                }
                let r = r.clone();
                tokio::spawn(async move { ts.refresh_prompt_cache(&r).await });
            })));

        let result = match ts.client.initialize(&ctx).await {
            Ok(r) => r,
            Err(e) => {
                refresh.cancel.cancel();
                return Err(init_failure(&ts.log_id, e));
            }
        };
        tracing::debug!(server = %ts.log_id, "Started MCP toolset successfully");
        {
            let mut st = ts.st.lock().unwrap();
            st.invalidate();
            st.instructions = result.instructions.clone().unwrap_or_default();
            st.refresh_ctx = Some(refresh.clone());
        }
        Ok(Arc::new(ClientSession {
            client: ts.client.clone(),
            cancel: refresh.cancel,
        }))
    }
}

fn init_failure(log_id: &str, e: lifecycle::Error) -> lifecycle::Error {
    let classified = classify(&e);
    if classified.is(Sentinel::ServerUnavailable) {
        tracing::debug!(server = log_id, error = %e, "MCP client unavailable, will retry on next conversation turn");
        return Sentinel::ServerUnavailable.into();
    }
    if e.find::<AuthorizationRequiredError>().is_some()
        || e.find::<OAuthDeclinedError>().is_some()
        || classified.is(Sentinel::AuthRequired)
    {
        return lifecycle::Error::wrap(Sentinel::AuthRequired, e);
    }
    tracing::error!(error = %e, "Failed to initialize MCP client");
    lifecycle::Error::context("failed to initialize MCP client", e)
}

/// Go `clientSession`.
struct ClientSession {
    client: Arc<dyn McpClient>,
    cancel: tokio_util::sync::CancellationToken,
}

#[async_trait]
impl Session for ClientSession {
    async fn wait(&self) -> Option<lifecycle::Error> {
        let err = self.client.wait().await;
        self.cancel.cancel();
        err
    }

    async fn close(&self, ctx: &Context) -> lifecycle::Result<()> {
        self.cancel.cancel();
        self.client.close(ctx).await
    }
}

struct CallHandler(Weak<Toolset>);

/// Bounds an event tool by the toolset's `call_timeout` (Go wraps each
/// event tool handler in `Tools`).
struct TimeoutHandler {
    inner: Arc<dyn ToolHandler>,
    timeout: Duration,
}

#[async_trait]
impl ToolHandler for TimeoutHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let call_ctx = ctx.child();
        match tokio::time::timeout(self.timeout, self.inner.call(&call_ctx, call, rt)).await {
            Ok(r) => r,
            Err(_) => {
                call_ctx.cancel.cancel();
                if ctx.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                Err(Error::CallTimeout(go_duration(self.timeout)))
            }
        }
    }
}

#[async_trait]
impl ToolHandler for CallHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let ts = self
            .0
            .upgrade()
            .ok_or_else(|| Error::from(lifecycle::Error::sentinel(Sentinel::NotStarted)))?;
        ts.call_tool(ctx, call).await
    }
}

#[async_trait]
impl ToolSet for Toolset {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.list_tools(ctx).await
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn StartReporter,
            dyn Restartable,
            dyn Describer,
            dyn Named,
            dyn Kinder,
            dyn Instructable,
            dyn Elicitable,
            dyn OAuthCapable,
            dyn ChangeSubscriber,
            dyn Statable,
            dyn ruagent_tools::skills::mcp::McpSkillProvider,
            Self
        )
    }
}

#[async_trait]
impl Startable for Toolset {
    async fn start(&self, ctx: &Context) -> Result<()> {
        Toolset::start(self, ctx).await
    }
    async fn stop(&self, ctx: &Context) -> Result<()> {
        Toolset::stop(self, ctx).await
    }
}

#[async_trait]
impl StartReporter for Toolset {
    async fn is_started(&self) -> bool {
        Toolset::is_started(self)
    }
}

#[async_trait]
impl Restartable for Toolset {
    async fn restart(&self, ctx: &Context) -> Result<()> {
        Toolset::restart(self, ctx).await
    }
}

impl Describer for Toolset {
    fn describe(&self) -> String {
        self.description.clone()
    }
}

/// Go `Name`: the YAML name wins, else the description.
impl Named for Toolset {
    fn name(&self) -> String {
        if self.name.is_empty() {
            self.description.clone()
        } else {
            self.name.clone()
        }
    }
}

impl Kinder for Toolset {
    fn kind(&self) -> String {
        if self.client.as_any().is::<RemoteMcpClient>() {
            "Remote MCP".into()
        } else {
            "MCP".into()
        }
    }
}

impl Instructable for Toolset {
    fn instructions(&self) -> String {
        Toolset::instructions(self)
    }
}

impl Elicitable for Toolset {
    fn set_elicitation_handler(&self, h: Option<ElicitationHandler>) {
        self.client.set_elicitation_handler(h);
    }
}

impl OAuthCapable for Toolset {
    fn set_oauth_success_handler(&self, h: Option<OAuthSuccessHandler>) {
        self.client.set_oauth_success_handler(h);
    }
    fn set_managed_oauth(&self, managed: bool) {
        self.client.set_managed_oauth(managed);
    }
    fn set_unmanaged_oauth_redirect_uri(&self, uri: &str) {
        self.client.set_unmanaged_oauth_redirect_uri(uri);
    }
}

impl ChangeSubscriber for Toolset {
    fn subscribe_tools_changed(&self, h: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        Toolset::subscribe_tools_changed(self, h)
    }
}

impl Statable for Toolset {
    fn state(&self) -> StateInfo {
        Toolset::state(self)
    }
}

#[cfg(test)]
#[path = "toolset_tests.rs"]
mod tests;
