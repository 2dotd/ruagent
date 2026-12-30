//! Port of `pkg/tools/mcp/session_client.go`: session management shared by
//! the stdio and remote clients. The rmcp `RunningService` replaces the
//! go-sdk `ClientSession`; its handler forwards notifications and
//! elicitation requests to the handlers registered here.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientCapabilities, ClientConfig,
    CustomNotification, ElicitRequestParams, ElicitResult, ElicitationAction as WireAction,
    ElicitationCapability, FormElicitationCapability, GetPromptRequestParams, GetPromptResult,
    Implementation, InitializeResult, InputRequest, InputRequests, InputResponses, Prompt,
    ProtocolVersion, Tool, UrlElicitationCapability, DEFAULT_MRTR_MAX_ROUNDS,
};
use rmcp::service::{
    serve_client_with_lifecycle_and_ct, ClientInitializeError, ClientLifecycleMode,
    NotificationContext, RequestContext, RoleClient, RunningServiceCancellationToken,
};
use rmcp::transport::IntoTransport;
use rmcp::{ClientHandler, ErrorData, Peer, ServiceError};
use ruagent_core::Context;
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::{
    handler_scope_from, has_handler_scope, notify_scoped_oauth_success, with_handler_scope,
    without_handler_scope, ElicitParams, ElicitationAction, ElicitationHandler, HandlerScope,
};
use ruagent_tools::interactive::AuthorizationRequiredError;
use ruagent_tools::lifecycle::{self, classify, Sentinel};
use tokio_util::sync::CancellationToken;

use crate::apps::{McpAppUnavailable, APPS_EXTENSION, APP_MIME_TYPE};
use crate::client::NotificationHandler;
use crate::events::{is_event_notification, EventClient, EVENTS_EXTENSION};
use crate::skills::SkillClient;
use crate::skills_protocol::{parse_skills_extension, SkillRpc};
use crate::tasks::{TaskClient, TaskData, TASKS_EXTENSION};

/// Client identity advertised on `initialize` (Go `clientCapabilities`).
pub fn client_config() -> ClientConfig {
    let mut caps = ClientCapabilities::default();
    caps.elicitation = Some(
        ElicitationCapability::new()
            .with_form(FormElicitationCapability::new())
            .with_url(UrlElicitationCapability::new()),
    );
    ClientConfig::new(caps, Implementation::new("docker agent", "1.0.0"))
}

#[derive(Default)]
struct Handlers {
    tool_list_changed: Option<NotificationHandler>,
    prompt_list_changed: Option<NotificationHandler>,
    elicitation: Option<ElicitationHandler>,
    oauth_success: Option<OAuthSuccessHandler>,
}

struct InflightCall {
    scope: HandlerScope,
    ctx: Context,
}

#[derive(Default)]
struct Inflight {
    calls: HashMap<u64, InflightCall>,
    next: u64,
}

/// One live connection.
struct Session {
    peer: Peer<RoleClient>,
    cancel: Mutex<Option<RunningServiceCancellationToken>>,
    done: CancellationToken,
    closed_by_us: std::sync::atomic::AtomicBool,
    /// Identity of this connection (Go compares `*ClientSession` pointers).
    generation: u64,
    /// Go `setSessionWithTasks`: in-flight calls keep their connection's
    /// task client across reconnects.
    tasks: Option<Arc<TaskClient>>,
}

/// Go `experimentalEvents` / `experimentalSkills` / `experimentalTasks`.
#[derive(Default, Clone, Copy)]
struct Experimental {
    events: bool,
    skills: bool,
    tasks: bool,
}

#[derive(Default)]
pub(crate) struct Shared {
    server_address: String,
    handlers: RwLock<Handlers>,
    session: Mutex<Option<Arc<Session>>>,
    inflight: Mutex<Inflight>,
    experimental: RwLock<Experimental>,
    /// Advertise the MCP apps extension (Go `ts.apps.enabled`).
    apps: AtomicBool,
    skills: Mutex<Option<Arc<SkillClient>>>,
    events: Mutex<Option<Arc<EventClient>>>,
    /// Go `nextEventID`: subscription ids stay unique across reconnects.
    next_event_id: Arc<AtomicU64>,
    next_generation: AtomicU64,
}

/// Go `sessionClient`.
#[derive(Clone, Default)]
pub struct SessionClient {
    shared: Arc<Shared>,
}

/// rmcp handler bound to a [`SessionClient`].
struct Handler(Arc<Shared>);

impl ClientHandler for Handler {
    fn get_info(&self) -> ClientConfig {
        let mut cfg = client_config();
        let exp = *self.0.experimental.read().unwrap();
        let mut ext = rmcp::model::ExtensionCapabilities::new();
        if self.0.apps.load(Ordering::SeqCst) {
            let mut apps = serde_json::Map::new();
            apps.insert("mimeTypes".into(), serde_json::json!([APP_MIME_TYPE]));
            ext.insert(APPS_EXTENSION.into(), apps);
        }
        if exp.events {
            ext.insert(EVENTS_EXTENSION.into(), Default::default());
        }
        if exp.tasks {
            ext.insert(TASKS_EXTENSION.into(), Default::default());
        }
        if !ext.is_empty() {
            cfg.capabilities.extensions = Some(ext);
        }
        cfg
    }

    /// Go `eventConnection.Read`: diverts `notifications/events/*` to the
    /// event client.
    async fn on_custom_notification(
        &self,
        n: CustomNotification,
        _: NotificationContext<RoleClient>,
    ) {
        if !is_event_notification(&n.method) {
            return;
        }
        let events = self.0.events.lock().unwrap().clone();
        if let Some(events) = events {
            events.receive(&n.method, n.params.unwrap_or_default());
        }
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        let mut fallback = Context::background();
        fallback.cancel = context.ct.clone();
        let client = SessionClient {
            shared: self.0.clone(),
        };
        let (ctx, release) = client.elicitation_context(&fallback);
        let res = client
            .invoke_elicitation_handler(&ctx, elicit_params(&request))
            .await;
        release();
        res.map_err(|e| ErrorData::internal_error(e.to_string(), None))
    }

    async fn on_tool_list_changed(&self, _: NotificationContext<RoleClient>) {
        let h = self.0.handlers.read().unwrap().tool_list_changed.clone();
        if let Some(h) = h {
            h();
        }
    }

    async fn on_prompt_list_changed(&self, _: NotificationContext<RoleClient>) {
        let h = self.0.handlers.read().unwrap().prompt_list_changed.clone();
        if let Some(h) = h {
            h();
        }
    }
}

/// Wire → core elicitation params (same JSON field names).
pub(crate) fn elicit_params(req: &ElicitRequestParams) -> ElicitParams {
    let mut p: ElicitParams = serde_json::to_value(req)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if p.mode.is_none() {
        p.mode = Some(
            match req {
                ElicitRequestParams::UrlElicitationParams { .. } => "url",
                _ => "form",
            }
            .into(),
        );
    }
    p
}

fn session_not_initialized() -> lifecycle::Error {
    lifecycle::Error::msg("session not initialized")
}

/// Paces state-only MRTR rounds (server load shedding), mirroring rmcp's own
/// `sleep_state_only_round`: 50ms doubling per consecutive round, capped 250ms.
fn state_only_backoff(rounds: usize) -> std::time::Duration {
    std::time::Duration::from_millis((50u64.saturating_mul(1u64 << rounds.min(3))).min(250))
}

/// Maps an rmcp request error onto the lifecycle vocabulary.
pub(crate) fn service_error(e: ServiceError) -> lifecycle::Error {
    match e {
        ServiceError::TransportClosed | ServiceError::TransportSend(_) => {
            lifecycle::Error::wrap(Sentinel::Transport, lifecycle::Error::foreign(e))
        }
        ServiceError::Cancelled { .. } => lifecycle::Error::canceled(),
        other => classify(&lifecycle::Error::foreign(other)),
    }
}

/// Maps an rmcp initialize error; a connection closed before the handshake
/// completes is Go's `io.EOF` (server unavailable).
pub(crate) fn init_error(e: ClientInitializeError) -> lifecycle::Error {
    match e {
        ClientInitializeError::ConnectionClosed(msg) => lifecycle::Error::context(
            "initialize",
            std::io::Error::new(std::io::ErrorKind::UnexpectedEof, msg).into(),
        ),
        ClientInitializeError::Cancelled => lifecycle::Error::canceled(),
        other => classify(&lifecycle::Error::foreign(other)),
    }
}

impl SessionClient {
    pub fn new(server_address: impl Into<String>) -> Self {
        Self {
            shared: Arc::new(Shared {
                server_address: server_address.into(),
                ..Default::default()
            }),
        }
    }

    pub fn server_address(&self) -> String {
        self.shared.server_address.clone()
    }

    /// Runs the MCP handshake over `transport` and installs the new session.
    pub async fn connect<T, E, A>(&self, transport: T) -> lifecycle::Result<InitializeResult>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        self.connect_with_ct(transport, CancellationToken::new())
            .await
    }

    /// [`connect`](Self::connect) with an explicit lifecycle token: cancelling
    /// `ct` interrupts the handshake (`ClientInitializeError::Cancelled`), and
    /// once the handshake completed it is the running service's cancellation
    /// token. Pass a *child* of any longer-lived lifetime token when the
    /// transport's own cleanup traffic (e.g. the streamable client's
    /// session-deletion DELETE) must outlive a graceful close — see
    /// `SessionRemoteClient::initialize`. Go `client.Connect(lifetime, ...)`
    /// (session_remote.go:115).
    pub async fn connect_with_ct<T, E, A>(
        &self,
        transport: T,
        ct: CancellationToken,
    ) -> lifecycle::Result<InitializeResult>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let exp = *self.shared.experimental.read().unwrap();
        // go-sdk always tries SEP-2575 `server/discover` before `initialize`;
        // only the experimental extensions need the 2026-07-28 protocol, so
        // the probe runs only when one of them is enabled.
        let lifecycle_mode = if exp.events || exp.skills || exp.tasks {
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: None,
            }
        } else {
            ClientLifecycleMode::Initialize
        };
        let running = serve_client_with_lifecycle_and_ct(
            Handler(self.shared.clone()),
            transport,
            lifecycle_mode,
            ct,
        )
        .await
        .map_err(init_error)?;
        let info = running
            .peer_info()
            .ok_or_else(|| lifecycle::Error::msg("initialize returned no server info"))?;
        let mut result = InitializeResult::new(info.capabilities.clone())
            .with_protocol_version(info.protocol_version.clone());
        if let Some(s) = &info.server_info {
            result = result.with_server_info(s.clone());
        }
        result.instructions = info.instructions.clone();
        // Go `enableSkills` / `newEventClient` / `newTaskClient`: fresh
        // per-connection state for each opted-in extension.
        if exp.skills {
            *self.shared.skills.lock().unwrap() = Some(Arc::new(SkillClient::new()));
        }
        if exp.events {
            let events = EventClient::new(self.shared.next_event_id.clone());
            *self.shared.events.lock().unwrap() = Some(Arc::new(events));
        }
        let session = Arc::new(Session {
            peer: running.peer().clone(),
            cancel: Mutex::new(Some(running.cancellation_token())),
            done: CancellationToken::new(),
            closed_by_us: Default::default(),
            generation: self.shared.next_generation.fetch_add(1, Ordering::SeqCst) + 1,
            tasks: exp.tasks.then(|| Arc::new(TaskClient::new())),
        });
        let done = session.done.clone();
        // Go `watchEventConnection`: subscriptions end with their connection.
        let events = self.events().filter(|_| exp.events);
        tokio::spawn(async move {
            let _ = running.waiting().await;
            if let Some(events) = events {
                events.close();
            }
            done.cancel();
        });
        *self.shared.session.lock().unwrap() = Some(session);
        Ok(result)
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.shared.session.lock().unwrap().clone()
    }

    pub fn set_tool_list_changed_handler(&self, h: Option<NotificationHandler>) {
        self.shared.handlers.write().unwrap().tool_list_changed = h;
    }

    pub fn set_prompt_list_changed_handler(&self, h: Option<NotificationHandler>) {
        self.shared.handlers.write().unwrap().prompt_list_changed = h;
    }

    pub fn set_elicitation_handler(&self, h: Option<ElicitationHandler>) {
        self.shared.handlers.write().unwrap().elicitation = h;
    }

    pub fn set_oauth_success_handler(&self, h: Option<OAuthSuccessHandler>) {
        self.shared.handlers.write().unwrap().oauth_success = h;
    }

    /// Go `Wait`: `None` when we closed it (graceful); a server-side close
    /// is reported as a transport error so the supervisor reconnects.
    pub async fn wait(&self) -> Option<lifecycle::Error> {
        let s = self.session()?;
        s.done.cancelled().await;
        if s.closed_by_us.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(lifecycle::Error::wrap(
            Sentinel::Transport,
            lifecycle::Error::msg("connection closed by server"),
        ))
    }

    pub async fn close(&self) -> lifecycle::Result<()> {
        self.close_events();
        self.close_skills();
        if let Some(s) = self.session() {
            s.closed_by_us
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let token = s.cancel.lock().unwrap().take();
            if let Some(t) = token {
                t.cancel();
            }
            s.done.cancelled().await;
        }
        Ok(())
    }

    /// Go `sessionRemoteClient.forceClose`'s session half: mark the session
    /// closed-by-us and cancel the running service, returning without waiting
    /// for it to finish (fire-and-forget, like go-sdk `conn.Close()`'s ignored
    /// error). The events/skills/tasks counterparts of `forceClose` have no
    /// counterpart in this port (docs/port/mcp.md).
    pub(crate) fn force_close_session(&self) {
        if let Some(s) = self.session() {
            s.closed_by_us
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(t) = s.cancel.lock().unwrap().take() {
                t.cancel();
            }
        }
    }

    async fn with_ctx<T>(
        ctx: &Context,
        fut: impl std::future::Future<Output = Result<T, ServiceError>>,
    ) -> lifecycle::Result<T> {
        tokio::select! {
            r = fut => r.map_err(service_error),
            _ = ctx.cancelled() => Err(lifecycle::Error::canceled()),
        }
    }

    pub async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<Tool>> {
        let s = self.session().ok_or_else(session_not_initialized)?;
        Self::with_ctx(ctx, s.peer.list_all_tools()).await
    }

    pub async fn call_tool(
        &self,
        ctx: &Context,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        self.call_on_session(ctx, None, params).await
    }

    /// Go `callOnSession`: with `expected`, the call is refused unless that
    /// connection is still the current one (MCP apps pin their view to it).
    pub(crate) async fn call_on_session(
        &self,
        ctx: &Context,
        expected: Option<u64>,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        let s = self.session();
        if expected.is_some() && s.as_ref().map(|s| s.generation) != expected {
            return Err(lifecycle::Error::foreign(McpAppUnavailable));
        }
        let s = s.ok_or_else(session_not_initialized)?;
        let id = self.register_call_context(ctx);
        let res = tokio::select! {
            r = self.call_tool_rounds(&s, ctx, params) => r,
            _ = ctx.cancelled() => Err(lifecycle::Error::canceled()),
        };
        self.unregister_call_context(id);
        res
    }

    /// SEP-2322 multi-round-trip retry loop (Go's MRTR middleware in
    /// `sessionClient.CallTool`): fulfil `input_required` rounds through the
    /// registered elicitation handler and retry with the responses plus the
    /// echoed request state, until the server completes the call.
    ///
    /// Deviation: only elicitation input requests are fulfilled; sampling and
    /// roots requests are not wired (they surface as errors). State-only
    /// rounds (load shedding) are paced like rmcp's own loop.
    async fn call_tool_rounds(
        &self,
        s: &Session,
        ctx: &Context,
        mut params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        let mut state_only_rounds = 0usize;
        for round in 0..DEFAULT_MRTR_MAX_ROUNDS {
            let resp = s
                .peer
                .call_tool_once(params.clone())
                .await
                .map_err(service_error)?;
            match resp {
                CallToolResponse::Complete(result) => return Ok(result),
                CallToolResponse::InputRequired(ir) => {
                    let had_requests = ir.input_requests.as_ref().is_some_and(|r| !r.is_empty());
                    if !had_requests && ir.request_state.is_none() {
                        return Err(lifecycle::Error::msg(
                            "server returned input_required without requests or state",
                        ));
                    }
                    if round + 1 == DEFAULT_MRTR_MAX_ROUNDS {
                        return Err(lifecycle::Error::msg(
                            "server did not complete the tool call within the elicitation round limit",
                        ));
                    }
                    let responses = match ir.input_requests {
                        Some(requests) => Some(self.fulfill_input_requests(ctx, requests).await?),
                        None => None,
                    };
                    if had_requests {
                        state_only_rounds = 0;
                    } else {
                        tokio::time::sleep(state_only_backoff(state_only_rounds)).await;
                        state_only_rounds += 1;
                    }
                    params.input_responses = responses.filter(|r| !r.is_empty());
                    params.request_state = ir.request_state;
                }
                // SEP-2663: only a connection that opted in drives the task.
                CallToolResponse::Task(created) => {
                    let Some(tasks) = s.tasks.clone() else {
                        return Err(lifecycle::Error::msg(
                            "tool call materialized a task; the tasks extension is not supported",
                        ));
                    };
                    let initial = TaskData::from_create(&created);
                    return tasks
                        .wait_for_task(ctx, &s.peer, initial, |c, p| async move {
                            self.invoke_elicitation_handler(&c, p).await
                        })
                        .await;
                }
                _ => {
                    return Err(lifecycle::Error::msg("unexpected tools/call response"));
                }
            }
        }
        Err(lifecycle::Error::msg(
            "server did not complete the tool call within the elicitation round limit",
        ))
    }

    /// Fulfils one round of server-initiated input requests. Elicitations run
    /// in the owning call's handler scope (Go `elicitationContext`); the wire
    /// `ElicitResult` becomes the opaque JSON response value.
    async fn fulfill_input_requests(
        &self,
        ctx: &Context,
        requests: InputRequests,
    ) -> lifecycle::Result<InputResponses> {
        let mut responses = InputResponses::new();
        for (key, request) in requests {
            let InputRequest::Elicitation(elicit) = request else {
                return Err(lifecycle::Error::msg(
                    "only elicitation input requests are supported (sampling/roots are not wired)",
                ));
            };
            let (ectx, release) = self.elicitation_context(ctx);
            let wire = self
                .invoke_elicitation_handler(&ectx, elicit_params(&elicit.params))
                .await;
            release();
            let value = serde_json::to_value(wire.map_err(|e| {
                lifecycle::Error::context("elicitation", lifecycle::Error::msg(e.to_string()))
            })?)
            .map_err(lifecycle::Error::foreign)?;
            responses.insert(key, value);
        }
        Ok(responses)
    }

    pub async fn list_prompts(&self, ctx: &Context) -> lifecycle::Result<Vec<Prompt>> {
        let s = self.session().ok_or_else(session_not_initialized)?;
        Self::with_ctx(ctx, s.peer.list_all_prompts()).await
    }

    pub async fn get_prompt(
        &self,
        ctx: &Context,
        params: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult> {
        let s = self.session().ok_or_else(session_not_initialized)?;
        Self::with_ctx(ctx, s.peer.get_prompt(params)).await
    }

    /// Tracks a scoped call so a server elicitation during it can be routed
    /// to the call's handler scope. Returns 0 for unscoped calls.
    pub(crate) fn register_call_context(&self, ctx: &Context) -> u64 {
        let Some(scope) = handler_scope_from(ctx) else {
            return 0;
        };
        let mut inf = self.shared.inflight.lock().unwrap();
        inf.next += 1;
        let id = inf.next;
        inf.calls.insert(
            id,
            InflightCall {
                scope,
                ctx: ctx.child(),
            },
        );
        id
    }

    pub(crate) fn unregister_call_context(&self, id: u64) {
        if id == 0 {
            return;
        }
        if let Some(call) = self.shared.inflight.lock().unwrap().calls.remove(&id) {
            call.ctx.cancel.cancel();
        }
    }

    /// Go `elicitationContext`: with exactly one in-flight scoped call, the
    /// elicitation runs in that call's scope and ends with it; otherwise the
    /// scope is stripped so it can't be misrouted.
    pub(crate) fn elicitation_context(
        &self,
        fallback: &Context,
    ) -> (Context, Box<dyn FnOnce() + Send>) {
        let inf = self.shared.inflight.lock().unwrap();
        if inf.calls.len() == 1 {
            let call = inf.calls.values().next().unwrap();
            let ctx = with_handler_scope(fallback, call.scope.clone()).child();
            let (owner, mine) = (call.ctx.cancel.clone(), ctx.cancel.clone());
            let watcher = tokio::spawn(async move {
                owner.cancelled().await;
                mine.cancel();
            });
            let mine = ctx.cancel.clone();
            return (
                ctx,
                Box::new(move || {
                    watcher.abort();
                    mine.cancel();
                }),
            );
        }
        (without_handler_scope(fallback), Box::new(|| {}))
    }

    /// Go `invokeElicitationHandler`.
    pub(crate) async fn invoke_elicitation_handler(
        &self,
        ctx: &Context,
        params: ElicitParams,
    ) -> ruagent_core::Result<ElicitResult> {
        tracing::debug!(message = %params.message, "Received elicitation request from MCP server");
        let handler = self.shared.handlers.read().unwrap().elicitation.clone();
        let Some(handler) = handler else {
            return Err(anyhow::anyhow!("no elicitation handler configured").into());
        };
        let res = handler(ctx.clone(), params)
            .await
            .map_err(|e| anyhow::anyhow!("elicitation failed: {e}"))?;
        let action = match res.action {
            ElicitationAction::Accept => WireAction::Accept,
            ElicitationAction::Decline => WireAction::Decline,
            ElicitationAction::Cancel => WireAction::Cancel,
        };
        let mut out = ElicitResult::new(action);
        if !res.content.is_empty() {
            out = out.with_content(serde_json::to_value(res.content)?);
        }
        Ok(out)
    }

    /// Go `requestElicitation`: used by the OAuth flow. No handler yet means
    /// "not ready": surface `AuthorizationRequiredError` so the toolset retries.
    pub async fn request_elicitation(
        &self,
        ctx: &Context,
        req: ElicitParams,
    ) -> ruagent_core::Result<ruagent_tools::elicitation::ElicitationResult> {
        let handler = self.shared.handlers.read().unwrap().elicitation.clone();
        match handler {
            Some(h) => h(ctx.clone(), req).await,
            None => Err(AuthorizationRequiredError::default().into()),
        }
    }

    /// Go `oauthSuccess`: the request-scoped callback wins over the default.
    pub fn oauth_success(&self, ctx: &Context) {
        if has_handler_scope(ctx) {
            notify_scoped_oauth_success(ctx);
            return;
        }
        let h = self.shared.handlers.read().unwrap().oauth_success.clone();
        if let Some(h) = h {
            h();
        }
    }
}

/// Experimental extensions (events, skills, tasks) and MCP apps.
impl SessionClient {
    /// Go `setExperimentalEvents`.
    pub fn set_experimental_events(&self, enabled: bool) {
        self.shared.experimental.write().unwrap().events = enabled;
    }

    /// Go `eventsEnabled`.
    pub fn events_enabled(&self) -> bool {
        self.shared.experimental.read().unwrap().events
    }

    /// Go `setExperimentalSkills`.
    pub fn set_experimental_skills(&self, enabled: bool) {
        self.shared.experimental.write().unwrap().skills = enabled;
    }

    /// Go `skillsEnabled`.
    pub fn skills_enabled(&self) -> bool {
        self.shared.experimental.read().unwrap().skills
    }

    /// Go `setExperimentalTasks`.
    pub fn set_experimental_tasks(&self, enabled: bool) {
        self.shared.experimental.write().unwrap().tasks = enabled;
    }

    /// Go `tasksEnabled`.
    pub fn tasks_enabled(&self) -> bool {
        self.shared.experimental.read().unwrap().tasks
    }

    /// Advertise the MCP apps extension on the next connection.
    pub(crate) fn set_apps_enabled(&self, enabled: bool) {
        self.shared.apps.store(enabled, Ordering::SeqCst);
    }

    /// Go `getSession`: the current connection's peer.
    pub(crate) fn peer(&self) -> Option<Peer<RoleClient>> {
        self.session().map(|s| s.peer.clone())
    }

    /// The current connection's identity and peer.
    pub(crate) fn session_handle(&self) -> Option<(u64, Peer<RoleClient>)> {
        self.session().map(|s| (s.generation, s.peer.clone()))
    }

    pub(crate) fn events(&self) -> Option<Arc<EventClient>> {
        self.shared.events.lock().unwrap().clone()
    }

    /// Go `closeEvents`.
    pub(crate) fn close_events(&self) {
        if let Some(e) = self.events() {
            e.close();
        }
    }

    /// Go `closeSkills`.
    pub(crate) fn close_skills(&self) {
        let sc = self.shared.skills.lock().unwrap().take();
        if let Some(sc) = sc {
            sc.reset();
        }
    }

    /// Go `currentSkills`.
    pub(crate) fn current_skills(&self) -> lifecycle::Result<(SkillRpc, Arc<SkillClient>)> {
        let sc = self.shared.skills.lock().unwrap().clone();
        match (self.peer(), sc) {
            (Some(peer), Some(sc)) => Ok((SkillRpc { peer }, sc)),
            _ => Err(lifecycle::Error::msg("MCP skills session not initialized")),
        }
    }

    /// Go `supportsSkills`: `(supported, directoryRead)`.
    pub(crate) fn supports_skills(&self) -> (bool, bool) {
        if !self.skills_enabled() {
            return (false, false);
        }
        match self.current_skills() {
            Ok((rpc, _)) => parse_skills_extension(rpc.peer.peer_info().as_deref()),
            Err(_) => (false, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scoped() -> Context {
        with_handler_scope(&Context::background(), HandlerScope::default())
    }

    // Port of TestElicitationContextUsesOwningCallCancellation.
    #[tokio::test]
    async fn elicitation_context_uses_owning_call_cancellation() {
        for end in ["cancel", "unregister", "peer"] {
            let client = SessionClient::default();
            let owner = scoped().child();
            let peer = Context::background().child();
            let id = client.register_call_context(&owner);
            let (ctx, release) = client.elicitation_context(&peer);
            assert!(has_handler_scope(&ctx), "{end}");
            match end {
                "cancel" => owner.cancel.cancel(),
                "unregister" => client.unregister_call_context(id),
                _ => peer.cancel.cancel(),
            }
            tokio::time::timeout(std::time::Duration::from_secs(1), ctx.cancelled())
                .await
                .unwrap_or_else(|_| panic!("{end}: ctx not cancelled"));
            release();
            client.unregister_call_context(id);
        }
    }

    // Port of TestElicitationContextAmbiguityDoesNotSelectAnOwner.
    #[tokio::test]
    async fn elicitation_context_ambiguity_does_not_select_an_owner() {
        let client = SessionClient::default();
        let owner = scoped();
        let a = client.register_call_context(&owner);
        let b = client.register_call_context(&owner);
        let (ctx, release) = client.elicitation_context(&owner);
        assert!(!has_handler_scope(&ctx));
        release();
        client.unregister_call_context(a);
        client.unregister_call_context(b);
    }

    #[test]
    fn unscoped_calls_are_not_tracked() {
        let client = SessionClient::default();
        assert_eq!(client.register_call_context(&Context::background()), 0);
        client.unregister_call_context(0);
    }

    #[tokio::test]
    async fn calls_without_session_fail() {
        let c = SessionClient::new("x");
        let e = c.list_tools(&Context::background()).await.unwrap_err();
        assert_eq!(e.to_string(), "session not initialized");
        assert!(c.wait().await.is_none());
        c.close().await.unwrap();
    }

    #[tokio::test]
    async fn request_elicitation_without_handler_defers_auth() {
        let c = SessionClient::default();
        let e = c
            .request_elicitation(&Context::background(), ElicitParams::default())
            .await
            .unwrap_err();
        assert!(ruagent_tools::interactive::is_authorization_required(&e));
    }

    #[tokio::test]
    async fn invoke_without_handler_errors() {
        let c = SessionClient::default();
        let e = c
            .invoke_elicitation_handler(&Context::background(), ElicitParams::default())
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "no elicitation handler configured");
    }

    #[test]
    fn oauth_success_prefers_scoped_callback() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let c = SessionClient::default();
        let default_hits = Arc::new(AtomicUsize::new(0));
        let d = default_hits.clone();
        c.set_oauth_success_handler(Some(Arc::new(move || {
            d.fetch_add(1, Ordering::SeqCst);
        })));
        let scoped_hits = Arc::new(AtomicUsize::new(0));
        let s = scoped_hits.clone();
        let ctx = with_handler_scope(
            &Context::background(),
            HandlerScope {
                oauth_success: Some(Arc::new(move || {
                    s.fetch_add(1, Ordering::SeqCst);
                })),
                ..Default::default()
            },
        );
        c.oauth_success(&ctx);
        c.oauth_success(&Context::background());
        assert_eq!(scoped_hits.load(Ordering::SeqCst), 1);
        assert_eq!(default_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn elicit_params_convert_from_wire() {
        let req: ElicitRequestParams = serde_json::from_value(serde_json::json!({
            "mode": "url", "message": "Sign in", "url": "https://x", "elicitationId": "e1"
        }))
        .unwrap();
        let p = elicit_params(&req);
        assert_eq!(p.message, "Sign in");
        assert_eq!(p.url.as_deref(), Some("https://x"));
        assert_eq!(p.mode.as_deref(), Some("url"));
    }
}
