//! Port of docker-agent `pkg/a2a/server.go`: the server-side helpers for the
//! A2A endpoint — [`routable_addr`], the CORS and bearer middleware,
//! [`RunOptions`] / [`TaskDeps`], [`recover_interrupted_tasks`], the
//! abandoned-task handler, the agent-card builder and [`new_server`].
//!
//! The JSON-RPC dispatch on POST `/invoke` (Go's `a2asrv.NewJSONRPCHandler`)
//! and the `Run` listener lifecycle land with the a2asrv handler slice; the
//! router built here serves the agent card behind the same security
//! middleware stack.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use axum::Json;
use axum::Router;
use tokio_util::sync::CancellationToken;
use tower_http::cors::{AllowOrigin, CorsLayer};

use ruagent_runtime::session::store::Store as SessionStore;
use ruagent_runtime::session::SafetyPolicy;
use ruagent_runtime::team::Team;
use ruagent_teamloader::servesafety::Resolved;

use crate::adapter::DockerAgentAdapter;
use crate::approval::{tool_approval_extension, AbandonHandler, ApprovalRegistry, PausedRun};
use crate::ctx::Ctxt;
use crate::pushsender;
use crate::seam::httpsec;
use crate::types::{
    new_agent_interface, AgentCapabilities, AgentCard, AgentSkill, Message, MessageRole, Part,
    StreamResponse, Task, TaskState, TaskStatusUpdateEvent, TRANSPORT_PROTOCOL_JSONRPC,
};

use crate::a2astore;
use crate::a2astore::tasks;

/// Replaces wildcard listen addresses (like "0.0.0.0" or "::") with
/// "localhost" so the agent card URL is actually usable by clients.
pub(crate) fn routable_addr(addr: &str) -> String {
    match split_host_port(addr) {
        Some((host, port)) if host.is_empty() || host == "0.0.0.0" || host == "::" => {
            format!("localhost:{port}")
        }
        _ => addr.to_string(),
    }
}

/// Mirrors Go's `net.SplitHostPort`:
/// - `"[ipv6]:port"` — colons inside the brackets belong to the host
/// - `"host:port"` / `":port"` — exactly one colon; empty host allowed
///
/// Returns `None` when the port is missing or extra colons appear
/// without brackets; callers then treat the address as opaque.
fn split_host_port(addr: &str) -> Option<(&str, &str)> {
    if let Some(rest) = addr.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let port = rest[close + 1..].strip_prefix(':')?;
        if host.is_empty() {
            return None;
        }
        return Some((host, port));
    }
    let mut parts = addr.splitn(2, ':');
    let host = parts.next().unwrap_or_default();
    let port = parts.next()?;
    if port.contains(':') {
        return None;
    }
    Some((host, port))
}

/// Port of Go's `corsMiddlewareConfig`: builds the CORS policy from a
/// comma-separated spec of literal origins and `~`-prefixed regex patterns
/// (validated by `httpsec::parse_origins`). Echo's `middleware.CORSConfig`
/// becomes a tower-http `CorsLayer` with the same methods, headers and
/// 86400s max age.
pub(crate) fn cors_middleware_config(spec: &str) -> Result<CorsLayer, String> {
    let origins = httpsec::parse_origins(spec)?;
    let layer = CorsLayer::new()
        .allow_methods([Method::POST, Method::OPTIONS])
        .allow_headers([
            // Go configures "Authorization", "Content-Type", "Accept" and
            // a2a.SvcParamExtensions ("A2A-Extensions"); the http crate stores
            // HeaderName lower-cased, so the Allow-Headers response value is
            // lower-cased too (deviation, docs/port/a2a.md — header-name
            // matching is case-insensitive per Fetch, so behaviour is equal).
            HeaderName::from_static("authorization"),
            HeaderName::from_static("content-type"),
            HeaderName::from_static("accept"),
            HeaderName::from_static("a2a-extensions"),
        ])
        .max_age(Duration::from_secs(86_400));
    let layer = if origins.has_patterns() {
        // tower-http, like Echo, ignores the literal origin list once a
        // predicate is set, so the predicate must also cover the literal
        // origins and the "*" wildcard (Go regression #5086).
        let matcher = Arc::new(origins);
        layer.allow_origin(AllowOrigin::predicate(move |origin, _| {
            origin.to_str().is_ok_and(|value| matcher.matches(value))
        }))
    } else if origins.literals().iter().any(|literal| literal == "*") {
        layer.allow_origin(AllowOrigin::any())
    } else {
        let mut literals = Vec::with_capacity(origins.literals().len());
        for literal in origins.literals() {
            literals.push(
                HeaderValue::from_str(literal)
                    .map_err(|err| format!("invalid CORS origin {literal:?}: {err}"))?,
            );
        }
        layer.allow_origin(AllowOrigin::list(literals))
    };
    Ok(layer)
}

/// Port of Go's `bearerAuthMiddleware(token)` (applied by `newServer` when
/// `options.AuthToken != ""`): wraps the router so every non-OPTIONS request
/// must carry the static bearer token.
pub(crate) fn bearer_auth_middleware<S>(router: Router<S>, token: &str) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.layer(axum::middleware::from_fn_with_state(
        token.to_owned(),
        bearer_auth_guard,
    ))
}

/// The middleware body behind [`bearer_auth_middleware`]: CORS preflight
/// (OPTIONS) passes through unauthenticated (Go's early return); everything
/// else is checked with `httpsec::request_authorized` (constant-time token
/// compare) and rejected with Go's `401` + `WWW-Authenticate: Bearer` shape.
async fn bearer_auth_guard(
    State(token): State<String>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::OPTIONS {
        return next.run(req).await;
    }
    if !httpsec::request_authorized(req.headers(), &token) {
        return httpsec::unauthorized_response();
    }
    next.run(req).await
}

/// Go `RunOptions`.
#[derive(Default)]
pub(crate) struct RunOptions {
    /// Go `CLISafety`: read by `Run` (deferred slice).
    #[allow(dead_code)]
    pub cli_safety: SafetyPolicy,
    /// Go `OnSafetyPolicy`: read by `Run` (deferred slice).
    #[allow(dead_code)]
    pub on_safety_policy: Option<Arc<dyn Fn(Resolved) + Send + Sync>>,
    pub auth_token: String,
    pub cors_origin: String,
    /// Go `PushAllowPrivateNetworks`: read by `Run` (deferred slice).
    #[allow(dead_code)]
    pub push_allow_private_networks: bool,
    pub tool_approval: bool,
    /// Go's unexported `approvals` field: tests override the registry.
    pub approvals: Option<ApprovalRegistry>,
}

/// Go `taskDeps`: the task store, push-config store and push sender shared by
/// startup recovery, the abandon handler and (with the a2asrv slice) the
/// JSON-RPC dispatch.
pub(crate) struct TaskDeps {
    pub tasks: tasks::TaskStore,
    pub push_configs: Arc<a2astore::Store>,
    pub push_sender: pushsender::Sender,
}

/// Go `interruptedReason`: the status message of tasks failed on startup.
const INTERRUPTED_REASON: &str = "Task interrupted by an A2A server restart";

/// Go `recoverInterruptedTasks`: fails the tasks a previous process was still
/// running and notifies their webhooks: nothing would ever complete them.
/// Deviations: rusqlite is synchronous, so there is no context (see
/// `a2astore`); Go logs per-`SendPush` errors, while the Rust sender logs
/// delivery failures internally.
// Wired by `Run` (deferred slice); unused until then.
#[allow(dead_code)]
pub(crate) fn recover_interrupted_tasks(
    store: &a2astore::Store,
    sender: &pushsender::Sender,
) -> Result<(), anyhow::Error> {
    let tasks = store.fail_interrupted(INTERRUPTED_REASON)?;
    for task in tasks {
        tracing::info!(task_id = %task.id, "Failed A2A task interrupted by restart");
        let configs = store.list(&task.id)?;
        // Go builds the event from the failed task's own status.
        let event = StreamResponse::StatusUpdate(Box::new(TaskStatusUpdateEvent {
            task_id: task.id,
            context_id: task.context_id,
            status: task.status,
            ..Default::default()
        }));
        for config in configs {
            sender.send_push(&config, event.clone());
        }
    }
    Ok(())
}

/// Go `failAbandonedTask`: the [`AbandonHandler`] installed by `newServer`;
/// moves the task of a parked run dropped without an answer to `state` and
/// notifies its webhooks: nothing would ever resume it.
struct FailAbandonedTask {
    deps: TaskDeps,
}

#[async_trait]
impl AbandonHandler for FailAbandonedTask {
    /// Go's `abandonFunc` body. The task store resolves the owner from the
    /// call context (crate convention: `Ctxt::call_user` ≙ `PausedRun::user`).
    async fn abandon(&self, run: &PausedRun, state: TaskState, reason: &str) -> Option<Arc<Task>> {
        let mut ctx = Ctxt::new();
        if let Some(user) = &run.user {
            ctx.call_user = Some(user.clone());
        }
        let stored = match self.deps.tasks.get(&ctx, &run.task_id) {
            Ok(stored) => stored,
            Err(err) => {
                tracing::warn!(
                    task_id = %run.task_id,
                    error = %err,
                    "Failed to load abandoned A2A task"
                );
                return None;
            }
        };
        if stored.task.status.state != TaskState::InputRequired {
            return None;
        }
        let mut task = stored.task;
        let msg = (!reason.is_empty()).then(|| {
            Message::for_task(MessageRole::Agent, &task.task_info(), vec![Part::text(reason)])
        });
        let event = TaskStatusUpdateEvent::new_event(&task.task_info(), state, msg);
        task.status = event.status.clone();
        // Go's UpdateRequest also carries Event and PrevTask; the Rust store
        // never reads them (tasks.rs deviation note).
        if let Err(err) = self.deps.tasks.update(
            &ctx,
            &tasks::UpdateRequest {
                task: task.clone(),
                prev_version: stored.version,
            },
        ) {
            // A concurrent reply already moved the task on.
            tracing::warn!(
                task_id = %run.task_id,
                error = %err,
                "Failed to update abandoned A2A task"
            );
            return None;
        }
        tracing::info!(
            task_id = %run.task_id,
            state = state.as_str(),
            "Ended A2A task with an abandoned tool approval"
        );
        let configs = match self.deps.push_configs.list(&run.task_id) {
            Ok(configs) => configs,
            Err(err) => {
                tracing::warn!(
                    task_id = %run.task_id,
                    error = %err,
                    "Failed to list push configs of abandoned task"
                );
                return Some(Arc::new(task));
            }
        };
        for config in configs {
            self.deps
                .push_sender
                .send_push(&config, StreamResponse::StatusUpdate(Box::new(event.clone())));
        }
        Some(Arc::new(task))
    }
}

/// Go `strings.TrimSuffix(filepath.Base(agentFilename), filepath.Ext(agentFilename))`
/// in `newServer`: the agent card name is the configuration file's stem.
fn agent_card_name(agent_filename: &str) -> String {
    let base = agent_filename.rsplit('/').next().unwrap_or(agent_filename);
    match base.rfind('.') {
        Some(dot) => base[..dot].to_string(),
        None => base.to_string(),
    }
}

/// Go's inline agent-card build in `newServer` (served by the a2asrv SDK's
/// `NewStaticAgentCardHandler`).
fn agent_card(
    name: &str,
    agent_name: &str,
    description: &str,
    listen_addr: &str,
    approvals: &ApprovalRegistry,
) -> AgentCard {
    // Go: baseURL.JoinPath(agentPath) with baseURL.Host = routableAddr(...).
    let invoke_url = format!("http://{}/invoke", routable_addr(listen_addr));
    let mut card = AgentCard {
        name: name.to_string(),
        description: description.to_string(),
        skills: vec![AgentSkill {
            id: format!("{name}_{agent_name}"),
            name: agent_name.to_string(),
            description: description.to_string(),
            tags: vec!["llm".to_string(), "docker agent".to_string()],
            ..Default::default()
        }],
        supported_interfaces: vec![new_agent_interface(
            invoke_url,
            TRANSPORT_PROTOCOL_JSONRPC.to_string(),
        )],
        capabilities: AgentCapabilities {
            streaming: true,
            push_notifications: true,
            ..Default::default()
        },
        version: ruagent_support::version::VERSION.to_string(),
        default_input_modes: Vec::new(),
        default_output_modes: Vec::new(),
        ..Default::default()
    };
    if approvals.tool_approval() {
        card.capabilities.extensions = vec![tool_approval_extension()];
    }
    card
}

/// Go `newServer`: builds the approval registry, the abandoned-task handler,
/// the agent adapter and the agent card, then wires them into the HTTP server
/// (Echo → axum `Router`). Middleware order matches Echo's registration
/// order — CORS outermost, bearer auth inside — so a preflight
/// short-circuits before auth and routing.
///
/// Deviations: the JSON-RPC dispatch on POST `/invoke` (Go's
/// `a2asrv.NewJSONRPCHandler`) lands with the a2asrv handler slice — this
/// router serves the agent card and the security middleware only. Echo's
/// request logger and the otelhttp instrumentation have no counterpart (the
/// tracing subscriber covers them; docs/port/a2a.md).
// Wired by `Run` (deferred slice); unused until then.
#[allow(dead_code)]
// Mirrors Go `newServer`'s ten parameters one-for-one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn new_server(
    // Go's `ctx` parameter: the server lifetime bounding detached runs.
    server_token: CancellationToken,
    team: Arc<Team>,
    agent_filename: &str,
    agent_name: &str,
    sess_store: Arc<dyn SessionStore>,
    deps: TaskDeps,
    safety: Resolved,
    working_dir: &str,
    listen_addr: &str,
    options: RunOptions,
) -> Result<Router, anyhow::Error> {
    // The registry keeps runtimes alive between the request that parks on a
    // tool confirmation and the request that answers it; a caller-supplied
    // registry (Go's `options.approvals`, tests) wins.
    let approvals = options
        .approvals
        .unwrap_or_else(|| ApprovalRegistry::new(server_token, options.tool_approval));
    approvals.set_abandon_handler(Arc::new(FailAbandonedTask { deps }));

    // The adapter feeds the card description here; the dispatch slice wraps
    // it in the executor for POST /invoke.
    let adapter = DockerAgentAdapter::new(
        team,
        agent_name,
        sess_store,
        safety,
        working_dir,
        approvals.clone(),
    )
    .map_err(|err| err.into_anyhow())?;

    let card = agent_card(
        &agent_card_name(agent_filename),
        agent_name,
        adapter.description(),
        listen_addr,
        &approvals,
    );

    // Go: e.GET(a2asrv.WellKnownAgentCardPath, ...).
    let mut router = Router::new().route(
        "/.well-known/agent-card.json",
        get(move || {
            let card = card.clone();
            async move { Json(card) }
        }),
    );
    // Go registers CORS first (outermost) then bearer auth; axum applies the
    // last .layer outermost, so bearer goes first here.
    if !options.auth_token.is_empty() {
        router = bearer_auth_middleware(router, &options.auth_token);
    }
    if !options.cors_origin.is_empty() {
        let cors = cors_middleware_config(&options.cors_origin)
            .map_err(|err| anyhow::anyhow!("invalid CORS origin: {err}"))?;
        router = router.layer(cors);
    }
    // Go: e.POST(agentPath, ...) — the JSON-RPC dispatch lands with the
    // a2asrv handler slice.
    Ok(router)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::{
        agent_card_name, new_server, recover_interrupted_tasks, routable_addr,
        cors_middleware_config, RunOptions, TaskDeps, INTERRUPTED_REASON,
    };
    use axum::body::Bytes;
    use axum::extract::State as AxumState;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use ruagent_runtime::session::store::InMemorySessionStore;
    use ruagent_runtime::session::SafetyPolicy;
    use ruagent_runtime::agent::Agent;
    use ruagent_runtime::team::Team;
    use ruagent_teamloader::servesafety::{Resolved, Source};
    use tokio_util::sync::CancellationToken;

    use crate::a2astore;
    use crate::approval::tool_approval_extension;
    use crate::ctx::Ctxt;
    use crate::pushsender;
    use crate::types::{PushConfig, Task, TaskState, TaskStatus};

    #[test]
    fn routable_addr_ipv6_wildcard() {
        assert_eq!(routable_addr("[::]:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_ipv4_wildcard() {
        assert_eq!(routable_addr("0.0.0.0:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_empty_host() {
        assert_eq!(routable_addr(":8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_localhost_unchanged() {
        assert_eq!(routable_addr("localhost:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_loopback_unchanged() {
        assert_eq!(routable_addr("127.0.0.1:8080"), "127.0.0.1:8080");
    }

    #[test]
    fn routable_addr_private_ip_unchanged() {
        assert_eq!(routable_addr("192.168.1.1:9090"), "192.168.1.1:9090");
    }

    #[test]
    fn routable_addr_hostname_unchanged() {
        assert_eq!(routable_addr("my-host:8080"), "my-host:8080");
    }

    #[test]
    fn routable_addr_no_port_unchanged() {
        assert_eq!(routable_addr("not-a-host-port"), "not-a-host-port");
    }

    #[test]
    fn routable_addr_empty_string() {
        assert_eq!(routable_addr(""), "");
    }

    #[test]
    fn routable_addr_ipv6_loopback_unchanged() {
        assert_eq!(routable_addr("[::1]:80"), "[::1]:80");
    }

    // -----------------------------------------------------------------------
    // Go `server_test.go` / `server_invoke_test.go` harnesses (`newTestTaskDeps`,
    // `serveTeam`) driving the real `newServer` over a live loopback server.
    // -----------------------------------------------------------------------

    /// Go `corsMiddlewareConfig` rejection: a spec that parses as no origin.
    #[test]
    fn cors_middleware_config_rejects_invalid_origin() {
        assert!(cors_middleware_config("not an origin").is_err());
    }

    /// Go `testWorkspaceRoot` (adapter_run_test.go).
    const TEST_WORKSPACE_ROOT: &str = "/srv/a2a-workspace";

    /// Go `a2asrv.NewTaskStoreAuthenticator`: the task owner is the
    /// call-context user (`Ctxt::call_user`), missing means unauthenticated.
    fn test_auth() -> a2astore::tasks::Authenticator {
        Arc::new(|ctx: &Ctxt| {
            ctx.call_user
                .clone()
                .filter(|user| !user.is_empty())
                .ok_or_else(|| anyhow::anyhow!("unauthenticated"))
        })
    }

    /// Go `newTestTaskDeps`: a real sender allowed to reach loopback
    /// webhooks. The Rust task/push stores are SQLite-backed and need a
    /// directory, so the returned `TempDir` must outlive the deps.
    fn test_task_deps() -> (tempfile::TempDir, TaskDeps) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(a2astore::Store::new(dir.path()).expect("a2a store"));
        let sender = pushsender::Sender::new(pushsender::Config {
            allow_private_networks: true,
            ..Default::default()
        });
        (
            dir,
            TaskDeps {
                tasks: store.tasks(Some(test_auth())),
                push_configs: store,
                push_sender: sender,
            },
        )
    }

    /// Go `serveTeam`'s `newServer` call minus the listener: test team,
    /// in-memory session store and the deferred-`Run` options defaulted. The
    /// returned `TempDir` must outlive the router's deps.
    fn build_server(
        token: &str,
        cors_spec: &str,
        tool_approval: bool,
        listen_addr: &str,
    ) -> (Router, tempfile::TempDir) {
        let (dir, deps) = test_task_deps();
        let router = new_server(
            CancellationToken::new(),
            Arc::new(Team::new(vec![Agent::new("root", "test")])),
            "test.yaml",
            "root",
            Arc::new(InMemorySessionStore::new()),
            deps,
            Resolved {
                // Go `servesafety.Resolved{}`: zero policy.
                policy: SafetyPolicy::Legacy,
                source: Source::Default,
            },
            TEST_WORKSPACE_ROOT,
            listen_addr,
            RunOptions {
                auth_token: token.to_string(),
                cors_origin: cors_spec.to_string(),
                tool_approval,
                ..Default::default()
            },
        )
        .expect("new_server");
        (router, dir)
    }

    /// httptest.NewServer equivalent: axum on an ephemeral loopback port
    /// (same pattern as `pushsender::tests::spawn_server`).
    async fn spawn_server(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("a2a test server");
        });
        format!("http://{addr}")
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client")
    }

    /// Go `TestCorsMiddlewareConfigMixedLiteralAndPattern` — a spec mixing a
    /// literal origin and a wildcard pattern must allow both. tower-http (like
    /// Echo) ignores the literal list once the origin predicate is set, so the
    /// literal origin is dropped unless the predicate also matches literals
    /// (regression for docker-agent #5086). Go drives the real `newServer`;
    /// the POST /invoke JSON-RPC dispatch is deferred (no route yet → 404
    /// instead of Go's 200) — Go asserts only the CORS header on it, which
    /// the outermost CORS layer still sets.
    #[tokio::test]
    async fn cors_middleware_config_mixed_literal_and_pattern() {
        let (router, _dir) = build_server(
            "secret",
            "https://app.example.com,~^https://[a-z]+\\.preview\\.example\\.com$",
            false,
            "127.0.0.1:0",
        );
        let url = spawn_server(router).await;
        let client = test_client();
        for origin in ["https://app.example.com", "https://staging.preview.example.com"] {
            // Go asserts 204 for the preflight; tower-http's CORS layer
            // answers preflight with 200 (deviation, docs/port/a2a.md).
            let preflight = client
                .request(reqwest::Method::OPTIONS, format!("{url}/invoke"))
                .header("Origin", origin)
                .header("Access-Control-Request-Method", "POST")
                .send()
                .await
                .unwrap();
            assert_eq!(
                preflight.status(),
                StatusCode::OK,
                "preflight for {origin}"
            );
            assert_eq!(
                preflight
                    .headers()
                    .get("access-control-allow-origin")
                    .unwrap(),
                origin,
                "preflight for {origin}"
            );

            let actual = client
                .post(format!("{url}/invoke"))
                .header("Origin", origin)
                .header("Authorization", "Bearer secret")
                .send()
                .await
                .unwrap();
            assert_eq!(
                actual.headers().get("access-control-allow-origin").unwrap(),
                origin,
                "actual response for {origin}"
            );
        }
    }

    /// Go `TestServerSecurity` — driven through the real `newServer`:
    /// unauthenticated GETs on both endpoints get 401 +
    /// `WWW-Authenticate: Bearer`, the right token gets through, and the
    /// CORS preflight bypasses auth entirely.
    #[tokio::test]
    async fn server_security_unauthenticated_and_preflight() {
        let (router, _dir) =
            build_server("secret", "https://app.example.com", false, "127.0.0.1:0");
        let url = spawn_server(router).await;
        let client = test_client();

        for path in ["/.well-known/agent-card.json", "/invoke"] {
            let response = client.get(format!("{url}{path}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "GET {path}");
            assert_eq!(
                response.headers().get("www-authenticate").unwrap(),
                "Bearer",
                "GET {path}"
            );
        }

        let response = client
            .get(format!("{url}/.well-known/agent-card.json"))
            .header("Authorization", "Bearer secret")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = client
            .request(
                reqwest::Method::OPTIONS,
                format!("{url}/invoke"),
            )
            .header("Origin", "https://app.example.com")
            .header("Access-Control-Request-Method", "POST")
            .header(
                "Access-Control-Request-Headers",
                "authorization,content-type,a2a-extensions",
            )
            .send()
            .await
            .unwrap();
        // Go asserts 204; tower-http preflight answers 200 (deviation).
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("access-control-allow-origin")
                .unwrap(),
            "https://app.example.com"
        );
        let allow_headers = response
            .headers()
            .get("access-control-allow-headers")
            .unwrap()
            .to_str()
            .unwrap()
            .to_lowercase();
        // Go asserts Contains("Authorization") / Contains("A2A-Extensions");
        // the http crate lower-cases HeaderName, so compare lower-cased
        // (deviation, docs/port/a2a.md).
        assert!(allow_headers.contains("authorization"), "{allow_headers}");
        assert!(allow_headers.contains("a2a-extensions"), "{allow_headers}");
    }

    /// Go `bearerAuthMiddleware`'s OPTIONS passthrough without CORS configured
    /// (Go: `options.CORSOrigin == ""` → no CORS layer, OPTIONS still skips
    /// auth and reaches routing; Go's Echo answers 405 because POST /invoke
    /// is registered). The deferred dispatch slice registers /invoke, until
    /// then routing answers 404 — the assertion is that OPTIONS is not
    /// rejected by auth (not 401).
    #[tokio::test]
    async fn options_skips_auth_without_cors_layer() {
        let (router, _dir) = build_server("secret", "", false, "127.0.0.1:0");
        let url = spawn_server(router).await;
        let response = test_client()
            .request(reqwest::Method::OPTIONS, format!("{url}/invoke"))
            .send()
            .await
            .unwrap();
        // No CORS layer: the preflight is not short-circuited and reaches
        // routing, so the bearer guard never sees it (Go: 405 here).
        assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    /// Go `strings.TrimSuffix(filepath.Base(agentFilename),
    /// filepath.Ext(agentFilename))`: the card name is the config file's
    /// stem, extensions stripped, no-dot names kept whole.
    #[test]
    fn agent_card_name_is_file_stem() {
        assert_eq!(agent_card_name("test.yaml"), "test");
        assert_eq!(agent_card_name("/etc/agents/root.agent.yaml"), "root.agent");
        assert_eq!(agent_card_name("noext"), "noext");
    }

    /// Extra test (Go covers the card only implicitly through
    /// `TestServerSecurity`'s 200): the card `newServer` builds carries the
    /// config file's stem, the adapter description, the skill, the
    /// streaming/push capabilities and the invoke URL on the routable form
    /// of the listen address.
    #[tokio::test]
    async fn agent_card_contents() {
        let (router, _dir) = build_server("secret", "", false, "0.0.0.0:8080");
        let url = spawn_server(router).await;
        let response = test_client()
            .get(format!("{url}/.well-known/agent-card.json"))
            .header("Authorization", "Bearer secret")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let card: serde_json::Value = response.json().await.unwrap();
        assert_eq!(card["name"], "test");
        // Go `cmp.Or(a.Description(), "Agent "+agentName)`: the test agent
        // has no description.
        assert_eq!(card["description"], "Agent root");
        assert_eq!(card["version"], ruagent_support::version::VERSION);
        assert_eq!(card["capabilities"]["streaming"], true);
        assert_eq!(card["capabilities"]["pushNotifications"], true);
        assert_eq!(card["skills"][0]["id"], "test_root");
        assert_eq!(card["skills"][0]["name"], "root");
        assert_eq!(card["supportedInterfaces"][0]["url"], "http://localhost:8080/invoke");
        assert_eq!(card["supportedInterfaces"][0]["protocolBinding"], "JSONRPC");
        // No tool approval: no extensions advertised.
        assert!(card["capabilities"]["extensions"].is_null());
    }

    /// Go `newServer`: with tool approval enabled the card advertises the
    /// approval extension.
    #[tokio::test]
    async fn agent_card_advertises_tool_approval_extension() {
        let (router, _dir) = build_server("secret", "", true, "127.0.0.1:0");
        let url = spawn_server(router).await;
        let response = test_client()
            .get(format!("{url}/.well-known/agent-card.json"))
            .header("Authorization", "Bearer secret")
            .send()
            .await
            .unwrap();
        let card: serde_json::Value = response.json().await.unwrap();
        let extensions = card["capabilities"]["extensions"].as_array().unwrap();
        assert_eq!(extensions.len(), 1);
        assert_eq!(
            extensions[0]["uri"],
            tool_approval_extension().uri,
            "approval extension URI"
        );
    }

    /// Adapted from Go `TestServer_InFlightTaskFailedAfterRestart`
    /// (server_invoke_test.go:411), which drives the whole server; here
    /// `recoverInterruptedTasks` is called directly at unit level: a task
    /// left in flight by a dead process is failed with the restart reason
    /// and its webhook receives the failed status.
    #[tokio::test]
    async fn recover_interrupted_tasks_fails_in_flight_and_notifies() {
        // Webhook receiver: records every delivered event body.
        let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        async fn record(
            AxumState(state): AxumState<Arc<Mutex<Vec<String>>>>,
            body: Bytes,
        ) -> StatusCode {
            state
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&body).into_owned());
            StatusCode::OK
        }
        let webhook = Router::new()
            .route("/", post(record))
            .with_state(received.clone());
        let webhook_url = spawn_server(webhook).await;

        let dir = tempfile::tempdir().unwrap();
        {
            let store = a2astore::Store::new(dir.path()).unwrap();
            let mut ctx = Ctxt::new();
            ctx.call_user = Some("alice".to_string());
            let task = Task {
                id: "t1".to_string(),
                context_id: "c1".to_string(),
                status: TaskStatus {
                    state: TaskState::Working,
                    ..Default::default()
                },
                ..Default::default()
            };
            store.tasks(Some(test_auth())).create(&ctx, &task).unwrap();
            store
                .save(
                    "t1",
                    Some(&PushConfig {
                        url: format!("{webhook_url}/"),
                        ..Default::default()
                    }),
                )
                .unwrap();
            // Go: the process dies and the OS releases the store lock —
            // dropping the Store does the same (tasks and store die here).
        }

        let store = a2astore::Store::new(dir.path()).unwrap();
        let sender = pushsender::Sender::new(pushsender::Config {
            allow_private_networks: true,
            ..Default::default()
        });
        recover_interrupted_tasks(&store, &sender).unwrap();
        // Go asserts the webhook delivery with waitPushState; closing the
        // sender drains the queues, so the delivery is complete after it.
        sender.close(Duration::from_secs(30)).await.unwrap();

        let mut ctx = Ctxt::new();
        ctx.call_user = Some("alice".to_string());
        let got = store.tasks(Some(test_auth())).get(&ctx, "t1").unwrap();
        assert_eq!(got.task.status.state, TaskState::Failed);
        let message = got.task.status.message.expect("failure reason message");
        assert!(
            message.parts.iter().any(
                |part| matches!(
                    &part.content,
                    crate::types::PartContent::Text(text) if text == INTERRUPTED_REASON
                )
            ),
            "reason part: {message:?}"
        );

        let bodies = received.lock().unwrap();
        assert_eq!(bodies.len(), 1, "webhook deliveries: {bodies:?}");
        assert!(
            bodies[0].contains("TASK_STATE_FAILED"),
            "pushed event: {}",
            bodies[0]
        );
    }
}
