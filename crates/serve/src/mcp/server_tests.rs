//! 1:1 port of docker-agent `pkg/mcp/server_test.go`.
//!
//! Wire-level mappings:
//! - Go `httptest.NewServer(handler)` → the production axum router driven
//!   in-memory with `tower::ServiceExt::oneshot`. The sandbox blocks TCP
//!   loopback (`tcp connect ... Operation not permitted`) and the assignment
//!   rule is NO real network, so no test binds a socket; every request is a
//!   real `axum::http::Request` through the real middleware + handler stack,
//!   responses (status, headers, JSON/SSE bodies) are byte-identical to what
//!   the TCP path would produce.
//! - Go go-sdk client (`mcp.NewClient` + `StreamableClientTransport`) →
//!   hand-crafted JSON-RPC requests. Deviation: the rmcp *client* needs a
//!   TCP connection, so client-SDK-side properties (peer negotiation via
//!   `server/discover`, "never falls back to initialize") are asserted as
//!   wire facts instead: `server/discover` is served and offers the
//!   2026-07-28 revision, and the recorder sees exactly the methods sent.
//! - Go `recordingRoundTripper` (records the JSON-RPC method of every
//!   outgoing request and any `Mcp-Session-Id` response header) → a
//!   server-side axum middleware recording the same two facts. Deviation:
//!   rmcp's reqwest client (0.13) is not nameable from this crate (workspace
//!   reqwest is 0.12), so a client-side wrapper cannot be typed; the
//!   server-side recorder observes the identical wire exchange and keeps the
//!   assertions unchanged.
//! - `TestHTTPBearerAuth` drives the production middleware, so it ports here
//!   (through `ruagent_support::httpsec::bearer_auth`) rather than as a
//!   predicate-only test.
//! - `main_test.go`'s `TestMain` is setup, not a test; nothing to port.
//!
//! The Go tests set `OPENAI_API_KEY=DUMMY` because the real teamloader builds
//! providers; `ConfigTeamLoader` builds no models, so the env var has no
//! Rust counterpart.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::Request;
use axum::http::StatusCode;
use http_body_util::BodyExt;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Context;
use ruagent_core::tools::{Tool as CoreTool, ToolAnnotations as CoreAnnotations};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::session::SafetyPolicy;
use tower::ServiceExt;

use ruagent_support::httpsec;
use crate::mcp::server::{
    HTTPOptions, create_mcp_server, new_streamable_http_handler, start_http_server,
};
// Aliased because the test functions keep the Go names (TestAgentToolAnnotations,
// TestNewToolCallSession) and would otherwise collide with the functions under test.
use crate::mcp::server::agent_tool_annotations as compute_agent_tool_annotations;
use crate::mcp::server::new_tool_call_session as build_tool_call_session;
use crate::mcp::test_loader::ConfigTeamLoader;

/// Go `testdata/...` is package-relative; tests run from the crate root.
fn testdata(name: &str) -> String {
    format!("{}/src/mcp/testdata/{name}", env!("CARGO_MANIFEST_DIR"))
}

// ---------------------------------------------------------------------------
// Go TestStartHTTPServer_RejectsAutonomousYAMLSafety
// ---------------------------------------------------------------------------

#[tokio::test]
async fn start_http_server_rejects_autonomous_yaml_safety() {
    let ctx = Context::background();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();

    let err = start_http_server(
        &ctx,
        &testdata("autonomous.yaml"),
        "root",
        &RuntimeConfig::default(),
        listener,
        HTTPOptions::default(),
        &ConfigTeamLoader,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("--safety autonomous"), "{err}");
}

// ---------------------------------------------------------------------------
// Go TestStartHTTPServer_RejectsKeepAlive
// ---------------------------------------------------------------------------

#[tokio::test]
async fn start_http_server_rejects_keep_alive() {
    let ctx = Context::background();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();

    // A nonexistent agent file proves the guard fires before config and team
    // loading: reaching them would fail with a different error.
    let mut run_config = RuntimeConfig::default();
    run_config.config.mcp_keep_alive = Duration::from_secs(30);
    let err = start_http_server(
        &ctx,
        &testdata("does-not-exist.yaml"),
        "root",
        &run_config,
        listener,
        HTTPOptions::default(),
        &ConfigTeamLoader,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("keep-alive"), "{err}");
    assert!(err.contains("stdio transport"), "{err}");
}

// ---------------------------------------------------------------------------
// Go TestCreateMCPServer_AcceptsAutonomousYAMLSafetyForStdio
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_mcp_server_accepts_autonomous_yaml_safety_for_stdio() {
    let ctx = Context::background();
    let (server, mut loaded) = create_mcp_server(
        &ctx,
        &testdata("autonomous.yaml"),
        "root",
        &RuntimeConfig::default(),
        &ConfigTeamLoader,
    )
    .await
    .expect("stdio path serves the autonomous policy without CLI resolution");
    // Go t.Cleanup(cleanup) stops toolsets; the test loader has none.
    loaded.stop(&ctx);
    let _ = server;
}

// ---------------------------------------------------------------------------
// Go TestHTTPBearerAuth (3 subcases) — through the production middleware.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn http_bearer_auth() {
    let app = axum::Router::new()
        .fallback(|| async { StatusCode::NO_CONTENT })
        .layer(httpsec::bearer_auth("secret"));

    for (name, header, want) in [
        ("missing", None, StatusCode::UNAUTHORIZED),
        ("wrong", Some("Bearer wrong"), StatusCode::UNAUTHORIZED),
        ("correct", Some("Bearer secret"), StatusCode::NO_CONTENT),
    ] {
        let mut builder = Request::builder()
            .method(axum::http::Method::POST)
            .uri("http://localhost/mcp");
        if let Some(header) = header {
            builder = builder.header(axum::http::header::AUTHORIZATION, header);
        }
        let req = builder.body(axum::body::Body::empty()).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), want, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Go TestAgentToolAnnotations (7 subcases)
// ---------------------------------------------------------------------------

/// Go `annot` — shorthand for building tool annotations in tests. Go's plain
/// `ReadOnlyHint`/`IdempotentHint` bools become `Some(_)`; the `*bool` hints
/// map to `Option<bool>` directly (None = spec default).
fn annot(
    read_only: bool,
    idempotent: bool,
    destructive: Option<bool>,
    open_world: Option<bool>,
) -> CoreAnnotations {
    CoreAnnotations {
        title: String::new(),
        read_only_hint: Some(read_only),
        destructive_hint: destructive,
        idempotent_hint: Some(idempotent),
        open_world_hint: open_world,
    }
}

fn tool(name: &str, annotations: CoreAnnotations, delegation: bool) -> CoreTool {
    CoreTool {
        name: name.to_string(),
        annotations,
        delegation,
        ..CoreTool::default()
    }
}

struct AnnotationCase {
    name: &'static str,
    tools: Vec<CoreTool>,
    want_read_only: bool,
    /// None means the spec default (true): the hint stays unset on the wire.
    want_destructive: Option<bool>,
    want_idempotent: bool,
    want_open_world: Option<bool>,
}

#[tokio::test]
async fn agent_tool_annotations() {
    let p_false = Some(false);
    let p_true = Some(true);
    let tests = vec![
        AnnotationCase {
            name: "no tools yields most conservative defaults",
            tools: vec![],
            want_read_only: true,
            want_destructive: p_false,
            want_idempotent: true,
            want_open_world: p_false,
        },
        AnnotationCase {
            name: "all read-only tools",
            tools: vec![
                tool("a", annot(true, true, p_false, p_false), false),
                tool("b", annot(true, true, p_false, p_false), false),
            ],
            want_read_only: true,
            want_destructive: p_false,
            want_idempotent: true,
            want_open_world: p_false,
        },
        AnnotationCase {
            name: "mixed read-only",
            tools: vec![
                tool("reader", annot(true, false, p_false, p_false), false),
                tool("writer", annot(false, false, p_true, p_false), false),
            ],
            want_read_only: false,
            // wantDestructive None → at least one destructive tool
            want_destructive: None,
            want_idempotent: false,
            want_open_world: p_false,
        },
        AnnotationCase {
            name: "nil destructive hint treated as destructive",
            tools: vec![tool("tool", annot(false, false, None, p_false), false)],
            // wantDestructive None → nil DestructiveHint defaults to true
            want_destructive: None,
            want_read_only: false,
            want_idempotent: false,
            want_open_world: p_false,
        },
        AnnotationCase {
            name: "nil open world hint treated as open world",
            tools: vec![tool("tool", annot(false, false, p_false, None), false)],
            want_read_only: false,
            want_destructive: p_false,
            want_idempotent: false,
            // wantOpenWorld None → nil OpenWorldHint defaults to true
            want_open_world: None,
        },
        AnnotationCase {
            name: "open world tool makes agent open world",
            tools: vec![
                tool("closed", annot(true, false, p_false, p_false), false),
                tool("web", annot(true, false, p_false, p_true), false),
            ],
            want_read_only: true,
            want_destructive: p_false,
            want_idempotent: false,
            // wantOpenWorld None → open world
            want_open_world: None,
        },
        AnnotationCase {
            name: "all idempotent",
            tools: vec![
                tool("a", annot(false, true, p_false, p_false), false),
                tool("b", annot(false, true, p_false, p_false), false),
            ],
            want_read_only: false,
            want_destructive: p_false,
            want_idempotent: true,
            want_open_world: p_false,
        },
    ];

    for tt in tests {
        let ctx = Context::background();
        let ag = Agent::builder("test", "test agent")
            .with_tools(tt.tools)
            .build();
        let got = compute_agent_tool_annotations(&ctx, &ag)
            .await
            .expect("annotations compute");

        assert_eq!(
            got.read_only_hint,
            Some(tt.want_read_only),
            "{} ReadOnlyHint",
            tt.name
        );
        assert_eq!(got.destructive_hint, tt.want_destructive, "{} DestructiveHint", tt.name);
        assert_eq!(
            got.idempotent_hint,
            Some(tt.want_idempotent),
            "{} IdempotentHint",
            tt.name
        );
        assert_eq!(got.open_world_hint, tt.want_open_world, "{} OpenWorldHint", tt.name);
    }
}

// ---------------------------------------------------------------------------
// Go TestCreateMCPServer_ToolNameRejectsMultipleAgents
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_mcp_server_tool_name_rejects_multiple_agents() {
    let ctx = Context::background();
    let mut run_config = RuntimeConfig::default();
    run_config.config.mcp_tool_name = "my-alias".to_string();

    let err = create_mcp_server(
        &ctx,
        &testdata("multi.yaml"),
        "",
        &run_config,
        &ConfigTeamLoader,
    )
    .await
    .unwrap_err()
    .to_string();

    assert!(err.contains("--tool-name"), "{err}");
    assert!(err.contains("exactly one agent"), "{err}");
}

// ---------------------------------------------------------------------------
// Test-server harness (Go newTestHTTPHandler + httptest.NewServer).
// ---------------------------------------------------------------------------

/// Records the JSON-RPC method of every request the server receives and any
/// `Mcp-Session-Id` response header it emits — the server-side counterpart of
/// Go's `recordingRoundTripper`.
#[derive(Default)]
struct Recorder {
    methods: Mutex<Vec<String>>,
    session_ids: Mutex<Vec<String>>,
}

impl Recorder {
    fn methods(&self) -> Vec<String> {
        self.methods.lock().unwrap().clone()
    }

    fn session_ids(&self) -> Vec<String> {
        self.session_ids.lock().unwrap().clone()
    }
}

/// The recording middleware: buffers the request body (the JSON-RPC method
/// lives inside it), forwards it unchanged, and notes any session header the
/// handler sets.
async fn record_middleware(
    axum::extract::State(recorder): axum::extract::State<Arc<Recorder>>,
    req: Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    let bytes = match body.collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => axum::body::Bytes::new(),
    };
    if parts.method == axum::http::Method::POST {
        if let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if let Some(method) = msg.get("method").and_then(serde_json::Value::as_str) {
                recorder.methods.lock().unwrap().push(method.to_string());
            }
        }
    }
    let req = Request::from_parts(parts, axum::body::Body::from(bytes));
    let resp = next.run(req).await;
    if resp.headers().contains_key("mcp-session-id") {
        let id = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        recorder.session_ids.lock().unwrap().push(id);
    }
    resp
}

/// The production stateless handler around a server created through the
/// production config-loading path (Go `newTestHTTPHandler`), driven
/// in-memory. The sandbox blocks TCP loopback, so the Go `httptest.NewServer`
/// becomes `tower::ServiceExt::oneshot` against cloned routers — the same
/// middleware + handler stack, no socket.
struct TestHttpApp {
    router: axum::Router,
    recorder: Arc<Recorder>,
}

async fn test_http_app() -> TestHttpApp {
    let ctx = Context::background();
    let (server, _loaded) = create_mcp_server(
        &ctx,
        &testdata("autonomous.yaml"),
        "root",
        &RuntimeConfig::default(),
        &ConfigTeamLoader,
    )
    .await
    .expect("test server builds");
    // Go t.Cleanup(cleanup) stops toolsets; the test loader has none, so
    // dropping _loaded is the equivalent.

    let recorder = Arc::new(Recorder::default());
    let router = new_streamable_http_handler(server)
        .layer(axum::middleware::from_fn_with_state(
            recorder.clone(),
            record_middleware,
        ));
    TestHttpApp { router, recorder }
}

// ---------------------------------------------------------------------------
// Go TestStreamableHTTPHandler_StatelessNegotiates20260728: the production
// HTTP handler serves the sessionless MCP 2026-07-28 revision: `server/
// discover` answers with the modern revision among the supported versions,
// tool listing succeeds, and no response ever carries an Mcp-Session-Id
// header. Deviation (header note): the rmcp *client* cannot run without TCP,
// so the client-SDK negotiation loop is replaced by the wire fact it drives —
// discover offers 2026-07-28 — and the Go "must not fall back to initialize"
// recorder assertion is unobservable when the test *is* the client.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stateless_negotiates_2026_07_28() {
    let app = test_http_app().await;

    // SEP-2567/SEP-2243 wire: discover carries the preferred revision in the
    // `MCP-Protocol-Version` header, the method in `Mcp-Method`, and the
    // required `_meta` keys (the handler rejects a bare discover with 400
    // otherwise — a real SDK client always sends all of these).
    let discover = post_jsonrpc_inner(
        &app.router,
        r#"{"jsonrpc":"2.0","id":0,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        Some("2026-07-28"),
        Some("server/discover"),
    )
    .await;
    assert!(
        discover.rpc_error.is_none(),
        "unexpected JSON-RPC error: {:?}",
        discover.rpc_error
    );
    let supported: Vec<String> = discover
        .result
        .expect("discover result")
        .get("supportedVersions")
        .and_then(serde_json::Value::as_array)
        .map(|versions| {
            versions
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    assert!(
        supported.contains(&"2026-07-28".to_string()),
        "the stateless handler must offer the 2026-07-28 revision: {supported:?}"
    );
    assert!(
        discover.header.get("mcp-session-id").is_none(),
        "stateless discover must not assign a session"
    );

    let tools = post_jsonrpc(
        &app.router,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
    )
    .await;
    let tools_result: ListToolsWire =
        serde_json::from_value(tools.result.expect("tools/list result")).unwrap();
    assert_eq!(tools_result.tools.len(), 1);
    assert_eq!(tools_result.tools[0].name, "root");

    let methods = app.recorder.methods();
    assert!(
        methods.contains(&"server/discover".to_string()),
        "the handler must serve server/discover: {methods:?}"
    );
    assert!(
        app.recorder.session_ids().is_empty(),
        "stateless responses must not carry an Mcp-Session-Id header"
    );
}

// ---------------------------------------------------------------------------
// Go TestStreamableHTTPHandler_StatelessRejectsGETAndDELETE
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stateless_rejects_get_and_delete() {
    let app = test_http_app().await;

    for (name, method) in [
        ("GET", axum::http::Method::GET),
        ("DELETE", axum::http::Method::DELETE),
    ] {
        let req = Request::builder()
            .method(method)
            .uri("http://localhost/mcp")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED, "{name}");
        assert_eq!(resp.headers().get("allow").unwrap(), "POST", "{name}");
    }
}

// ---------------------------------------------------------------------------
// Go TestStreamableHTTPHandler_LegacyInitializeStillAccepted + the
// doJSONRPCRequest / postJSONRPC helpers.
// ---------------------------------------------------------------------------

struct JsonRpcResponse {
    header: axum::http::HeaderMap,
    result: Option<serde_json::Value>,
    rpc_error: Option<serde_json::Value>,
}

/// Go `doJSONRPCRequest`: POST the raw message with the JSON + SSE Accept —
/// in-memory through the router (no TCP in this sandbox).
async fn do_jsonrpc_request(app: &axum::Router, body: &str) -> axum::response::Response {
    do_jsonrpc_request_inner(app, body, None, None).await
}

/// Same, plus the SEP-2567 `MCP-Protocol-Version` header and the SEP-2243
/// `Mcp-Method` header a modern SDK client attaches to every request. The
/// 2026-07-28 handler *requires* both for `server/discover` (with a matching
/// `_meta.io.modelcontextprotocol/protocolVersion` + `clientCapabilities` in
/// the body): a bare discover POST is rejected with HTTP 400.
async fn do_jsonrpc_request_inner(
    app: &axum::Router,
    body: &str,
    protocol_version: Option<&str>,
    mcp_method: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(axum::http::Method::POST)
        .uri("http://localhost/mcp")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::ACCEPT,
            "application/json, text/event-stream",
        );
    if let Some(version) = protocol_version {
        builder = builder.header("MCP-Protocol-Version", version);
    }
    if let Some(method) = mcp_method {
        builder = builder.header("Mcp-Method", method);
    }
    let req = builder
        .body(axum::body::Body::from(body.to_string()))
        .expect("request builds");
    app.clone().oneshot(req).await.expect("request sends")
}

/// Go `postJSONRPC`: send a raw JSON-RPC request and decode the single
/// response message, which the handler delivers as JSON or as an SSE stream.
async fn post_jsonrpc(app: &axum::Router, body: &str) -> JsonRpcResponse {
    post_jsonrpc_inner(app, body, None, None).await
}

async fn post_jsonrpc_inner(
    app: &axum::Router,
    body: &str,
    protocol_version: Option<&str>,
    mcp_method: Option<&str>,
) -> JsonRpcResponse {
    let resp = do_jsonrpc_request_inner(app, body, protocol_version, mcp_method).await;
    let status = resp.status();
    let header = resp.headers().clone();
    assert_eq!(status, StatusCode::OK);

    let content_type = header
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let payload: Vec<u8> = if content_type.starts_with("text/event-stream") {
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("SSE body reads")
            .to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        let mut payload = None;
        for line in text.lines() {
            if let Some(data) = line
                .strip_prefix("data: ")
                .or_else(|| line.strip_prefix("data:"))
            {
                payload = Some(data.as_bytes().to_vec());
                break;
            }
        }
        payload.expect("no JSON-RPC message in SSE response")
    } else if content_type.starts_with("application/json") {
        resp.into_body()
            .collect()
            .await
            .expect("JSON body reads")
            .to_bytes()
            .to_vec()
    } else {
        panic!("unexpected Content-Type {content_type:?}");
    };
    assert!(!payload.is_empty(), "no JSON-RPC message in response");

    let msg: serde_json::Value = serde_json::from_slice(&payload).expect("JSON-RPC decodes");
    JsonRpcResponse {
        header,
        result: msg.get("result").cloned(),
        rpc_error: msg.get("error").cloned(),
    }
}

#[derive(serde::Deserialize)]
struct InitializeResult {
    #[serde(rename = "protocolVersion")]
    protocol_version: String,
}

#[derive(serde::Deserialize)]
struct ListToolsWire {
    #[serde(default)]
    tools: Vec<WireTool>,
}

#[derive(Debug, serde::Deserialize)]
struct WireTool {
    name: String,
}

#[tokio::test]
async fn legacy_initialize_still_accepted() {
    let app = test_http_app().await;

    let init = post_jsonrpc(
        &app.router,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"legacy-client","version":"0.0.1"}}}"#,
    )
    .await;
    assert!(
        init.rpc_error.is_none(),
        "unexpected JSON-RPC error: {:?}",
        init.rpc_error
    );
    assert!(
        init.header.get("mcp-session-id").is_none(),
        "stateless initialize must not assign a session"
    );
    let init_result: InitializeResult =
        serde_json::from_value(init.result.expect("initialize result")).unwrap();
    assert_eq!(
        init_result.protocol_version, "2025-06-18",
        "legacy initialize must keep the client's protocol revision"
    );

    // notifications/initialized has no id; a 202 acknowledges it.
    let notif = do_jsonrpc_request(
        &app.router,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    assert_eq!(notif.status(), StatusCode::ACCEPTED);

    let list = post_jsonrpc(
        &app.router,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
    )
    .await;
    assert!(
        list.rpc_error.is_none(),
        "unexpected JSON-RPC error: {:?}",
        list.rpc_error
    );
    let list_result: ListToolsWire =
        serde_json::from_value(list.result.expect("tools/list result")).unwrap();
    assert_eq!(
        list_result.tools.len(),
        1,
        "tools/list without a session ID must be served with synthesized state"
    );
    assert_eq!(list_result.tools[0].name, "root");
}

// ---------------------------------------------------------------------------
// Go TestStreamableHTTPHandler_StatelessToolsCallInvalidInput
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct CallToolWire {
    #[serde(rename = "isError", default)]
    is_error: bool,
    #[serde(default)]
    content: Vec<WireContent>,
}

#[derive(serde::Deserialize)]
struct WireContent {
    #[serde(default)]
    text: String,
}

#[tokio::test]
async fn stateless_tools_call_invalid_input() {
    let app = test_http_app().await;

    let resp = post_jsonrpc(
        &app.router,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"root","arguments":{"message":123}}}"#,
    )
    .await;
    assert!(
        resp.rpc_error.is_none(),
        "input validation failures must surface as a tool error result, not a protocol error: {:?}",
        resp.rpc_error
    );
    assert!(
        resp.header.get("mcp-session-id").is_none(),
        "stateless tools/call must not assign a session"
    );

    let call_result: CallToolWire =
        serde_json::from_value(resp.result.expect("tools/call result")).unwrap();
    assert!(call_result.is_error);
    assert!(!call_result.content.is_empty());
    assert!(call_result.content[0].text.contains("validating \"arguments\""));
}

// ---------------------------------------------------------------------------
// Go TestStreamableHTTPHandler_ConcurrentStatelessClients
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_stateless_clients() {
    let app = test_http_app().await;

    // Go spawned 8 real SDK clients; here 8 concurrent in-memory requests
    // through cloned routers exercise the same stateless-handler concurrency
    // (no TCP in this sandbox — see the header note).
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let router = app.router.clone();
        tasks.push(tokio::spawn(async move {
            let resp = post_jsonrpc(
                &router,
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
            )
            .await;
            let res: ListToolsWire =
                serde_json::from_value(resp.result.expect("tools/list")).unwrap();
            assert_eq!(res.tools.len(), 1, "unexpected tools: {:?}", res.tools);
            assert_eq!(res.tools[0].name, "root");
        }));
    }
    for task in tasks {
        task.await.expect("client task");
    }
}

// ---------------------------------------------------------------------------
// Go TestAgentToolAnnotationsJSONKeepsFalseHints
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_tool_annotations_json_keeps_false_hints() {
    let ctx = Context::background();
    let ag = Agent::builder("test", "test agent")
        .with_tools(vec![tool("writer", annot(false, false, None, None), false)])
        .build();
    let annotations = compute_agent_tool_annotations(&ctx, &ag)
        .await
        .expect("annotations compute");
    assert_eq!(annotations.read_only_hint, Some(false));
    assert_eq!(annotations.idempotent_hint, Some(false));

    let data = serde_json::to_string(&annotations).unwrap();
    assert!(data.contains("\"readOnlyHint\":false"), "{data}");
    assert!(data.contains("\"idempotentHint\":false"), "{data}");
}

// ---------------------------------------------------------------------------
// Go TestAgentToolAnnotationsDelegationIsNotReadOnly
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_tool_annotations_delegation_is_not_read_only() {
    let ctx = Context::background();
    let p_false = Some(false);
    let ag = Agent::builder("test", "test agent")
        .with_tools(vec![
            tool("read_file", annot(true, true, p_false, p_false), false),
            tool("run_skill", annot(true, true, p_false, p_false), true),
        ])
        .build();
    let annotations = compute_agent_tool_annotations(&ctx, &ag)
        .await
        .expect("annotations compute");
    assert_eq!(annotations.read_only_hint, Some(false));
    assert_eq!(annotations.idempotent_hint, Some(false));
}

// ---------------------------------------------------------------------------
// Go TestNewToolCallSession
// ---------------------------------------------------------------------------

#[test]
fn new_tool_call_session() {
    let ag = Agent::builder("root", "test agent").with_max_iterations(7).build();
    let sess = build_tool_call_session(&ag, "hello", SafetyPolicy::Autonomous, "/srv/workspace");

    let s = sess.read().unwrap();
    assert_eq!(s.title, "MCP tool call");
    assert_eq!(s.max_iterations, 7);
    assert!(s.tools_approved);
    assert!(s.non_interactive);
    assert_eq!(s.safety_policy, SafetyPolicy::Autonomous);
    assert_eq!(s.get_last_user_message_content(), "hello");
    assert_eq!(s.working_dir, "/srv/workspace");
}

// ---------------------------------------------------------------------------
// Go TestNewToolCallSessionIsNotPinned: a session pinned to an agent never
// routes, so tool calls must stay unpinned.
// ---------------------------------------------------------------------------

#[test]
fn new_tool_call_session_is_not_pinned() {
    let ag = Agent::builder("root", "test agent").build();
    let sess = build_tool_call_session(&ag, "hello", SafetyPolicy::Autonomous, "/srv/workspace");

    let s = sess.read().unwrap();
    assert!(
        s.agent_name.is_empty(),
        "a pinned session would silently disable hook routing"
    );
}
