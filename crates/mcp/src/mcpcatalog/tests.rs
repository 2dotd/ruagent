//! Port of `pkg/tools/builtin/mcpcatalog/mcpcatalog_test.go` and
//! `tools_changed_test.go`.
//!
//! Deviations from Go (documented per the porting rules):
//! - `TestHandleEnable_OAuthDCR_ChallengePRMScopeFallback` is SKIPPED: it
//!   swaps the process-wide OAuth HTTP client
//!   (`oauthflow.SetHTTPClientForTesting`), which has no Rust counterpart
//!   (see `crates/mcp/src/oauthflow.rs`). The underlying scope-fallback
//!   logic is unit-tested in the mcp crate itself.
//! - `stub_start_err` takes an error FACTORY instead of a single value:
//!   `ruagent_core::Error` is not `Clone`, and Go's stub returns the same
//!   error value from every call.
//! - The fake MCP servers are real rmcp streamable-HTTP servers (the
//!   house pattern from `remote.rs` / `session_remote.rs` tests) instead
//!   of Go's hand-rolled JSON-RPC handler; the wire contract the catalog
//!   sees is identical (initialize + tools/list exposing one `echo`
//!   tool, and a bare 401 + `WWW-Authenticate` challenge server).
//! - `RemoteMcpClient` does not wire the OAuth transport yet
//!   (wave-1b-4, see `crates/mcp/src/creator.rs`), so the 401 fixture
//!   surfaces as a transport error rather than an
//!   `AuthorizationRequiredError` sentinel. The two Go tests that relied
//!   on the sentinel from the real start path
//!   (`TestToolsAuthRequiredIsDeferred`,
//!   `TestDisableAndResetAuthGatedOnEnabledServers`) keep their observable
//!   assertions — both only require that `Tools()` swallows the failure
//!   and the entry stays in the enabled set — and the auth-required
//!   deferral branch of `tools()` is exercised directly by
//!   `tools_auth_required_start_deferral_keeps_entry` (fake-driven, since
//!   the sentinel cannot be produced end-to-end yet).
//! - Synthetic loopback catalog entries set `allow_private_ips`: Rust's
//!   remote client refuses private addresses pre-dial (Go's SSRF check
//!   behaved differently for httptest loopback URLs).
//! - `TestCatalogOAuthDiscoveryLive` early-returns when
//!   `MCP_CATALOG_OAUTH_LIVE` is unset (Rust has no `t.Skip`); the Go
//!   per-subtest `assert.True` soft failures become a collected failure
//!   list asserted empty at the end.
//! - Concurrency: Go's `sync.WaitGroup` + goroutines become
//!   `tokio::join!` on two independently-created `Context`s.
//! - The OS keyring is never touched: every OAuth-token path is covered
//!   by seams, and the unwired OAuth transport means no test dials a real
//!   credential store (Go's `handleEnable` likewise uses the
//!   process-wide store — `newRemoteToolset` resolves `nil` eagerly,
//!   mcp.go:342 — but its DCR test, the only one that reaches it, is the
//!   skipped one).

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::capabilities::{
    ChangeSubscriber, Describer, Instructable, OAuthCapable, Startable,
};
use ruagent_tools::errors::is_canceled;
use ruagent_tools::interactive::{
    without_interactive_prompts, AuthorizationRequiredError, OAuthDeclinedError,
};
use ruagent_tools::startable::{StartableOpts, StartableToolSet};
use serde_json::{json, Value};

use super::servers;
use super::{
    new, Auth, CatalogOptions, DisableArgs, EnableArgs, ResetAuthArgs, SearchArgs, Server, Toolset,
    TOOL_NAME_DISABLE, TOOL_NAME_ENABLE, TOOL_NAME_LIST, TOOL_NAME_RESET_AUTH, TOOL_NAME_SEARCH,
};

// ---- Go `stubStartOK` / `stubStartErr` -------------------------------

/// Swaps the Toolset's synchronous-Start seam for a no-op so handleEnable
/// returns the success branch without dialling out. Use it on tests that
/// only need handleEnable to register the bookkeeping (the majority);
/// tests that call Tools() afterwards should use `stub_start_err` with
/// AuthorizationRequiredError instead so the catalog's deferred-auth path
/// is the one that runs against the (unreachable) URL.
fn stub_start_ok(ts: &Toolset) {
    *ts.start_toolset.lock().unwrap() = Arc::new(|_ctx: Context, _ts: Arc<StartableToolSet>| {
        Box::pin(async { Ok::<(), Error>(()) })
    });
}

/// Swaps the seam to return a fixed error (rebuilt per call via the
/// factory — `Error` is not `Clone`). Used to exercise the OAuth-declined
/// / authorization-required / transport-error branches of handleEnable
/// without standing up a real MCP server.
fn stub_start_err(ts: &Toolset, err: impl Fn() -> Error + Send + Sync + 'static) {
    let err = Arc::new(err);
    *ts.start_toolset.lock().unwrap() =
        Arc::new(move |_ctx: Context, _ts: Arc<StartableToolSet>| {
            let err = err.clone();
            Box::pin(async move { Err::<(), Error>(err()) })
        });
}

// ---- Go `flakyStartToolSet` -------------------------------------------

/// Start-failure mode for [`FlakyStart`].
enum FailWith {
    AuthRequired(String),
    Canceled,
}

/// Go `flakyStartToolSet`: a Start that fails N times before returning
/// Ok. It exists so the retry-on-second-enable regression tests can assert
/// that the model's retry instructions actually drive a fresh Start
/// attempt instead of dead-ending at the idempotent guard. Unlike Go, the
/// Rust fake lives behind the `start_toolset` seam only (Go's also
/// implements the ToolSet surface, which the seam never uses).
struct FlakyStart {
    start_calls: AtomicI32,
    failures: AtomicI32,
    fail_with: FailWith,
}

impl FlakyStart {
    fn new(failures: i32, fail_with: FailWith) -> Arc<Self> {
        Arc::new(Self {
            start_calls: AtomicI32::new(0),
            failures: AtomicI32::new(failures),
            fail_with,
        })
    }

    async fn start(&self) -> Result<()> {
        let n = self.start_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if n <= self.failures.load(Ordering::SeqCst) {
            return Err(match &self.fail_with {
                FailWith::AuthRequired(url) => {
                    Error::from(AuthorizationRequiredError { url: url.clone() })
                }
                FailWith::Canceled => Error::Cancelled,
            });
        }
        Ok(())
    }
}

fn seam_flaky(ts: &Toolset, fake: Arc<FlakyStart>) {
    *ts.start_toolset.lock().unwrap() =
        Arc::new(move |_ctx: Context, _ts: Arc<StartableToolSet>| {
            let fake = fake.clone();
            Box::pin(async move { fake.start().await })
        });
}

// ---- Go `declineOnStartToolSet` / `cancelOnStartToolSet` --------------

/// Minimal ToolSet+Startable whose Start returns the OAuthDeclinedError
/// sentinel on every call. Lets the catalog be tested for "user dismissed
/// the auth dialog -> server is removed from the enabled set, no further
/// retries" without driving a real OAuth handshake.
struct DeclineOnStart {
    url: String,
    start_calls: AtomicI32,
    stop_calls: AtomicI32,
}

#[async_trait]
impl Startable for DeclineOnStart {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        Err(Error::from(OAuthDeclinedError {
            url: self.url.clone(),
        }))
    }

    async fn stop(&self, _ctx: &Context) -> Result<()> {
        self.stop_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl ToolSet for DeclineOnStart {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        // Tools() must never be reachable: Start() always errors, so
        // StartableToolSet.IsStarted stays false and Tools() in the
        // catalog short-circuits the entry on every iteration.
        Err(Error::Other(anyhow::anyhow!(
            "DeclineOnStart::tools should never be called"
        )))
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Startable, Self)
    }
}

/// Tools()-path counterpart fake: Start returns context.Canceled on every
/// call ("user stopped the turn while OAuth was parked").
struct CancelOnStart {
    start_calls: AtomicI32,
    stop_calls: AtomicI32,
}

#[async_trait]
impl Startable for CancelOnStart {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        Err(Error::Cancelled)
    }

    async fn stop(&self, _ctx: &Context) -> Result<()> {
        self.stop_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl ToolSet for CancelOnStart {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Err(Error::Other(anyhow::anyhow!(
            "CancelOnStart::tools should never be called"
        )))
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Startable, Self)
    }
}

/// Tools()-path counterpart of handle_enable's defensive fallback: a
/// Start that returns AuthorizationRequiredError on every call. Rust's
/// RemoteMcpClient does not wire the OAuth transport yet (wave-1b-4, see
/// module docs), so the 401 fixtures in the Go-ported tests surface as
/// transport errors instead of this sentinel; the fake drives the
/// classification branch of `tools()` directly.
struct AuthRequiredOnStart {
    url: String,
    start_calls: AtomicI32,
}

#[async_trait]
impl Startable for AuthRequiredOnStart {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        Err(Error::from(AuthorizationRequiredError {
            url: self.url.clone(),
        }))
    }

    async fn stop(&self, _ctx: &Context) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl ToolSet for AuthRequiredOnStart {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Err(Error::Other(anyhow::anyhow!(
            "AuthRequiredOnStart::tools should never be called"
        )))
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Startable, Self)
    }
}

/// Startable fake whose Start always succeeds — used to reach the
/// already-enabled-and-connected branch of handleEnable (Go's stubs never
/// leave a wrapper in the started state, so Go has no coverage there).
struct StartOk {
    start_calls: AtomicI32,
}

#[async_trait]
impl Startable for StartOk {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl ToolSet for StartOk {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Startable, Self)
    }
}

// ---- Go test helpers ---------------------------------------------------

/// Go `firstOAuthServerID`: picks an arbitrary OAuth catalog server for
/// tests that only need *some* server id to feed into handleEnable.
fn first_oauth_server_id(ts: &Toolset) -> String {
    let st = ts.state.lock().unwrap();
    st.catalog
        .servers
        .iter()
        .find(|s| s.auth.r#type == "oauth")
        .expect("test fixture: catalog should contain at least one OAuth server")
        .id
        .clone()
}

/// Go `toolNames`.
fn tool_names(tools: &[Tool]) -> Vec<String> {
    tools.iter().map(|t| t.name.clone()).collect()
}

fn has(names: &[String], name: &str) -> bool {
    names.iter().any(|n| n == name)
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// Go `mustTools`.
async fn must_tools(ts: &Toolset, ctx: &Context) -> Vec<Tool> {
    ts.tools(ctx).await.expect("Tools")
}

/// Go's `ts.catalog.Servers = append(...)` + `ts.byID[id] = server`.
/// Like Go, the catalog `count` is deliberately NOT bumped.
fn inject_server(ts: &Toolset, server: Server) {
    let mut st = ts.state.lock().unwrap();
    st.catalog.servers.push(server.clone());
    st.by_id.insert(server.id.clone(), server);
}

/// Counts tools-changed notifications. The returned unsubscribe box is
/// dropped on purpose: dropping it does not unsubscribe (only calling it
/// does), matching Go's tests that never call the returned function.
fn count_tools_changed(ts: &Toolset) -> Arc<AtomicI32> {
    let counter = Arc::new(AtomicI32::new(0));
    let c = counter.clone();
    let _keep = ts.subscribe_tools_changed(Arc::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    counter
}

fn change_count(counter: &AtomicI32) -> i32 {
    counter.load(Ordering::SeqCst)
}

// ---- Go `newAuthRequiredMCPServer` (rmcp stand-in) ----------------------

/// 401 with WWW-Authenticate on every method so the OAuth transport would
/// notice (when it is wired — wave-1b-4; until then the fixture just
/// fails the handshake fast without touching the network).
async fn spawn_auth_required_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback_service(axum::routing::any(|| async {
        axum::response::Response::builder()
            .status(axum::http::StatusCode::UNAUTHORIZED)
            .header(
                "www-authenticate",
                "Bearer resource=\"https://example.invalid/.well-known/oauth-protected-resource\"",
            )
            .body(axum::body::Body::empty())
            .unwrap()
    }));
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

// ---- Go `mcpHandler` fake (rmcp stand-in) ------------------------------

fn mcp_tool_def(name: &str) -> rmcp::model::Tool {
    serde_json::from_value(json!({
        "name": name, "description": "echoes its input", "inputSchema": {"type": "object"}
    }))
    .unwrap()
}

/// A real rmcp streamable-HTTP server exposing one `echo` tool — the Rust
/// stand-in for Go's hand-rolled `mcpHandler` JSON-RPC fixture.
#[derive(Clone, Default)]
struct EchoServer;

impl rmcp::ServerHandler for EchoServer {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        rmcp::model::ServerConfig::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
    }

    async fn list_tools(
        &self,
        _: Option<rmcp::model::PaginatedRequestParams>,
        _: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> std::result::Result<rmcp::model::ListToolsResult, rmcp::ErrorData> {
        Ok(rmcp::model::ListToolsResult::with_all_items(vec![
            mcp_tool_def("echo"),
        ]))
    }

    async fn call_tool(
        &self,
        _: rmcp::model::CallToolRequestParams,
        _: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> std::result::Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        Ok(
            rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text("echoed")])
                .into(),
        )
    }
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

/// Go `newFakeMCPServer`.
async fn spawn_fake_mcp_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback_service(mcp_service(EchoServer));
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

// ---- Go TestLoadCatalog ------------------------------------------------

#[test]
fn load_catalog() {
    let cat = servers::load().expect("catalog load");
    assert_eq!(cat.source, "Docker MCP Catalog");
    assert!(!cat.source_url.is_empty());
    assert!(cat.count > 0);
    assert_eq!(cat.servers.len(), cat.count);

    // Every server in the catalog must be remote streamable-http and have
    // a URL.
    for s in &cat.servers {
        assert!(!s.id.is_empty(), "server id must not be empty");
        assert_eq!(
            s.transport, "streamable-http",
            "server {} has unexpected transport",
            s.id
        );
        assert!(!s.url.is_empty(), "server {} has no URL", s.id);
        // auth.type must be one of the two documented values.
        assert!(
            matches!(s.auth.r#type.as_str(), "oauth" | "none"),
            "server {} has invalid auth.type {:?}",
            s.id,
            s.auth.r#type
        );
    }
}

// ---- Go TestLoadCatalogIsCachedButReturnsCopies ------------------------

#[test]
fn load_catalog_is_cached_but_returns_copies() {
    let mut c1 = servers::load().expect("catalog load");
    let original_len = c1.servers.len();
    c1.servers.push(Server {
        id: "injected-by-test".to_string(),
        ..Default::default()
    });

    let c2 = servers::load().expect("catalog load");
    assert_eq!(
        c2.servers.len(),
        original_len,
        "appending to one Load()'s Servers must not bleed into another Load()"
    );
}

// ---- Go TestSearchTool ---------------------------------------------------

#[tokio::test]
async fn search_tool() {
    let ts = new(CatalogOptions::default());

    let res = ts
        .handle_search(SearchArgs {
            query: "stripe".to_string(),
        })
        .await
        .unwrap();
    assert!(!res.is_error);
    assert!(res.output.to_lowercase().contains("stripe"));

    // Empty query returns the full catalog so the model can list every
    // matching server.
    let res = ts
        .handle_search(SearchArgs {
            query: String::new(),
        })
        .await
        .unwrap();
    assert!(!res.is_error);
    let (first, body) = res.output.split_once('\n').unwrap();
    assert!(first.contains("found "));
    let parsed: Vec<Value> = serde_json::from_str(body).unwrap();
    let count = ts.state.lock().unwrap().catalog.count;
    assert_eq!(
        parsed.len(),
        count,
        "empty query must return every catalog server"
    );

    // Unknown query returns an error result (not a Rust error).
    let res = ts
        .handle_search(SearchArgs {
            query: "xxxxxx_no_such_server_xxxxxx".to_string(),
        })
        .await
        .unwrap();
    assert!(res.is_error);
}

// ---- Go TestEnableDisableLifecycle ---------------------------------------

#[tokio::test]
async fn enable_disable_lifecycle() {
    let ts = new(CatalogOptions::default());
    // Synchronous-Start is short-circuited so the success branch of
    // handleEnable is exercised without dialling out to the real OAuth
    // server. The dedicated failure-path tests below cover declined /
    // auth-required / transport-error.
    stub_start_ok(&ts);
    let ctx = Context::background();

    // Pick the first OAuth-style server in the catalog as a known good fixture.
    let oauth_id = first_oauth_server_id(&ts);

    // Track tools-changed callbacks.
    let changes = count_tools_changed(&ts);

    // Before enabling: only the always-on meta-tools. Disable and reset are
    // hidden until at least one server is enabled.
    let tool_list = must_tools(&ts, &ctx).await;
    let names = tool_names(&tool_list);
    assert_eq!(
        sorted(names.clone()),
        sorted(vec![
            TOOL_NAME_SEARCH.to_string(),
            TOOL_NAME_LIST.to_string(),
            TOOL_NAME_ENABLE.to_string()
        ])
    );
    assert!(
        !has(&names, TOOL_NAME_DISABLE),
        "disable must not be exposed when no server is enabled"
    );
    assert!(
        !has(&names, TOOL_NAME_RESET_AUTH),
        "reset_auth must not be exposed when no server is enabled"
    );

    // Enable on the success path: handleEnable blocks until the inner
    // toolset is connected, then reports the tools as live so the model
    // proceeds to the user's original request in the SAME turn without
    // asking them to retry.
    let res = ts
        .handle_enable(
            &ctx,
            EnableArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!res.is_error, "enable failed: {}", res.output);
    assert!(
        res.output.contains("enabled"),
        "the success branch must state plainly that the server is enabled — not 'enable requested'"
    );
    assert!(
        res.output.contains(&format!("{oauth_id}_")),
        "tool result must reference the tool-name prefix so the model knows which tools to call"
    );
    assert!(
        res.output.contains("Proceed with the user's original request"),
        "the success branch must instruct the model to continue in the same turn — the whole point of blocking on Start"
    );
    assert!(
        !res.output.contains("next turn"),
        "the success branch must NOT defer to a next turn — tools are live now"
    );
    assert!(
        !res.output.contains("dismissed"),
        "the success branch must NOT mention the user-dismissed-the-dialog fallback — that is the OAuthDeclined branch"
    );
    assert_eq!(
        change_count(&changes),
        1,
        "enable should fire tools-changed handler exactly once"
    );

    assert!(ts.enabled.read().unwrap().contains_key(&oauth_id));

    // Re-enable on a registered-but-still-unstarted entry: the guard at
    // the top of handleEnable falls through to the Start retry path
    // (otherwise the retry instructions emitted by the AuthorizationRequired
    // / Canceled branches would dead-end at the guard). No extra
    // tools_changed notification: the entry was already in the enabled set.
    let res = ts
        .handle_enable(
            &ctx,
            EnableArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!res.is_error, "re-enable: {}", res.output);
    assert!(
        res.output.contains("enabled"),
        "re-enable must report success — the Start retry succeeded under stubStartOK"
    );
    assert_eq!(
        change_count(&changes),
        1,
        "re-enable of an existing entry must not fire tools-changed again"
    );

    // Search now reports it as enabled.
    let res = ts
        .handle_search(SearchArgs {
            query: oauth_id.clone(),
        })
        .await
        .unwrap();
    assert!(!res.is_error);
    let (_, body) = res.output.split_once('\n').unwrap();
    let parsed: Vec<Value> = serde_json::from_str(body).unwrap();
    let found = parsed
        .iter()
        .find(|r| r["id"] == oauth_id.as_str())
        .expect("searched server missing from results");
    assert_eq!(found["enabled"], json!(true));

    // Disable: removes the entry and fires another change notification.
    let res = ts
        .handle_disable(
            &ctx,
            DisableArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(change_count(&changes), 2);

    assert!(!ts.enabled.read().unwrap().contains_key(&oauth_id));

    // Disable again: error result, no extra change.
    let res = ts
        .handle_disable(
            &ctx,
            DisableArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(res.is_error);
    assert_eq!(change_count(&changes), 2);
}

// ---- Go TestToolsUsesStableIterationOrder --------------------------------

#[tokio::test]
async fn tools_use_stable_iteration_order() {
    let ts = new(CatalogOptions::default());
    // We only care about the order of the enabled map after a sequence
    // of handleEnable calls. Stub out the synchronous Start so we don't
    // dial out to real catalog endpoints.
    stub_start_ok(&ts);

    // Pick the first OAuth servers so the missing-env-var guard doesn't
    // trip — we only assert the meta-tool iteration order is stable.
    let servers = ts.state.lock().unwrap().catalog.servers.clone();
    assert!(servers.len() >= 3, "need 3+ servers");
    let mut ids: Vec<String> = Vec::new();
    for s in &servers {
        if s.auth.r#type == "oauth" {
            ids.push(s.id.clone());
        }
        if ids.len() == 3 {
            break;
        }
    }
    assert_eq!(
        ids.len(),
        3,
        "test fixture: catalog should contain at least 3 OAuth servers"
    );

    let ctx = Context::background();
    for id in &ids {
        ts.handle_enable(&ctx, EnableArgs { id: id.clone() })
            .await
            .unwrap();
    }

    // Build the expected sorted-by-id order independently.
    let mut want = ids.clone();
    want.sort();

    let mut got: Vec<String> = ts.enabled.read().unwrap().keys().cloned().collect();
    got.sort();
    assert_eq!(want, got);
}

// ---- Go TestServerFilters ------------------------------------------------

fn first_three_ids() -> Vec<String> {
    let full = new(CatalogOptions::default());
    let st = full.state.lock().unwrap();
    assert!(st.catalog.servers.len() >= 3, "need 3+ servers in fixture");
    st.catalog
        .servers
        .iter()
        .take(3)
        .map(|s| s.id.clone())
        .collect()
}

#[test]
fn server_filters_allow_list_restricts_to_the_named_servers() {
    let ids = first_three_ids();
    let ts = new(CatalogOptions {
        allowed_servers: ids[..2].to_vec(),
        ..Default::default()
    });
    let st = ts.state.lock().unwrap();
    assert_eq!(st.catalog.servers.len(), st.catalog.count);
    assert_eq!(st.catalog.servers.len(), 2);
    assert!(st.by_id.contains_key(&ids[0]));
    assert!(st.by_id.contains_key(&ids[1]));
    assert!(!st.by_id.contains_key(&ids[2]));
}

#[test]
fn server_filters_block_list_removes_the_named_servers() {
    let ids = first_three_ids();
    let full = new(CatalogOptions::default());
    let full_len = full.state.lock().unwrap().catalog.servers.len();
    let ts = new(CatalogOptions {
        blocked_servers: ids[..1].to_vec(),
        ..Default::default()
    });
    let st = ts.state.lock().unwrap();
    assert_eq!(st.catalog.servers.len(), full_len - 1);
    assert!(!st.by_id.contains_key(&ids[0]));
    assert!(st.by_id.contains_key(&ids[1]));
}

#[test]
fn server_filters_block_takes_precedence_over_allow() {
    let ids = first_three_ids();
    let ts = new(CatalogOptions {
        allowed_servers: ids[..2].to_vec(),
        blocked_servers: vec![ids[0].clone()],
    });
    let st = ts.state.lock().unwrap();
    assert_eq!(st.catalog.servers.len(), 1);
    assert!(!st.by_id.contains_key(&ids[0]));
    assert!(st.by_id.contains_key(&ids[1]));
}

#[test]
fn server_filters_unknown_ids_are_ignored() {
    let ids = first_three_ids();
    let ts = new(CatalogOptions {
        allowed_servers: vec![ids[0].clone(), "definitely-not-a-server".to_string()],
        ..Default::default()
    });
    let st = ts.state.lock().unwrap();
    assert_eq!(st.catalog.servers.len(), 1);
    assert!(st.by_id.contains_key(&ids[0]));
}

#[test]
fn server_filters_blank_entries_are_ignored() {
    let ids = first_three_ids();
    let ts = new(CatalogOptions {
        allowed_servers: vec![ids[0].clone(), "  ".to_string(), String::new()],
        ..Default::default()
    });
    let st = ts.state.lock().unwrap();
    assert_eq!(st.catalog.servers.len(), 1);
}

#[test]
fn server_filters_empty_lists_offer_the_full_catalog() {
    let full = new(CatalogOptions::default());
    let full_len = full.state.lock().unwrap().catalog.servers.len();
    let ts = new(CatalogOptions {
        allowed_servers: Vec::new(),
        blocked_servers: Vec::new(),
    });
    assert_eq!(ts.state.lock().unwrap().catalog.servers.len(), full_len);
}

// ---- Go TestSearchRespectsAllowList ---------------------------------------

#[tokio::test]
async fn search_respects_allow_list() {
    let ids = first_three_ids();
    let keep = ids[0].clone();
    let drop = ids[1].clone();

    let ts = new(CatalogOptions {
        allowed_servers: vec![keep],
        ..Default::default()
    });

    let res = ts.handle_search(SearchArgs { query: drop }).await.unwrap();
    assert!(
        res.is_error,
        "a blocked/hidden server must not be searchable"
    );
}

// ---- Go TestEnableUnknownServer -------------------------------------------

#[tokio::test]
async fn enable_unknown_server() {
    let ts = new(CatalogOptions::default());
    let res = ts
        .handle_enable(
            &Context::background(),
            EnableArgs {
                id: "definitely-not-a-server".to_string(),
            },
        )
        .await
        .unwrap();
    assert!(res.is_error);
    assert!(res.output.contains("unknown server id"));
}

// ---- Go TestEnableSyncStartSuccess ----------------------------------------

#[tokio::test]
async fn enable_sync_start_success() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);

    let id = first_oauth_server_id(&ts);
    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(!res.is_error, "enable: {}", res.output);

    assert!(
        res.output.contains("enabled"),
        "the success branch must state the server is enabled in past tense"
    );
    assert!(
        res.output.contains(&format!("{id}_")),
        "the success branch must reference the tool-name prefix"
    );
    assert!(
        res.output
            .contains("Proceed with the user's original request"),
        "the success branch must tell the model to continue in the same turn"
    );
    assert!(
        !res.output.contains("next turn"),
        "the success branch must NOT defer to the next turn"
    );

    assert!(
        ts.enabled.read().unwrap().contains_key(&id),
        "successful enable must leave the entry in the enabled set"
    );
}

// ---- Go TestEnableSyncStartOAuthDeclined ----------------------------------

#[tokio::test]
async fn enable_sync_start_oauth_declined() {
    let ts = new(CatalogOptions::default());

    let changes = count_tools_changed(&ts);

    let id = first_oauth_server_id(&ts);
    let declined_url = ts.state.lock().unwrap().by_id[&id].url.clone();
    stub_start_err(&ts, move || {
        Error::from(OAuthDeclinedError {
            url: declined_url.clone(),
        })
    });

    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(
        res.is_error,
        "a user-declined authorization must be returned as a tool ERROR so the model does not hallucinate a connection"
    );

    assert!(
        res.output.contains("declined"),
        "the error must name the user-declined branch explicitly"
    );
    assert!(
        res.output.contains(TOOL_NAME_ENABLE),
        "the error must point the model at the retry path so it knows how to honour a 'try again' from the user"
    );

    assert!(
        !ts.enabled.read().unwrap().contains_key(&id),
        "the declined server must be removed from the enabled set so the next Tools() call does not re-trigger OAuth"
    );

    // Two notifications: one when the entry was registered, one when
    // disableAfterDecline removed it. Both are visible to the runtime so
    // the TUI's tool count stays correct.
    assert_eq!(
        change_count(&changes),
        2,
        "enable+decline must fire tools-changed exactly twice — register, then rollback"
    );
}

// ---- Go TestEnableSyncStartAuthorizationRequiredDefers --------------------

#[tokio::test]
async fn enable_sync_start_authorization_required_defers() {
    let ts = new(CatalogOptions::default());

    let id = first_oauth_server_id(&ts);
    let deferred_url = ts.state.lock().unwrap().by_id[&id].url.clone();
    stub_start_err(&ts, move || {
        Error::from(AuthorizationRequiredError {
            url: deferred_url.clone(),
        })
    });

    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(
        !res.is_error,
        "a deferred-auth start must not be returned as a tool error — the runtime will retry on the next interactive turn"
    );

    assert!(
        res.output.contains("next turn"),
        "the deferred-auth fallback must explicitly tell the model to wait one turn for the tools to appear"
    );
    assert!(
        res.output.contains(&format!("{id}_")),
        "the fallback must reference the tool-name prefix so the model can verify on the next turn"
    );

    assert!(
        ts.enabled.read().unwrap().contains_key(&id),
        "a deferred-auth start must leave the entry in the enabled set so the next Tools() call can retry"
    );
}

// ---- Go TestEnableSyncStartTransportError ---------------------------------

#[tokio::test]
async fn enable_sync_start_transport_error() {
    let ts = new(CatalogOptions::default());

    let id = first_oauth_server_id(&ts);
    stub_start_err(&ts, || {
        Error::Other(anyhow::anyhow!("dial tcp: connection refused"))
    });

    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(
        res.is_error,
        "a transport failure during synchronous Start must surface as a tool error"
    );

    assert!(
        res.output.contains("connection refused"),
        "the error must include the underlying transport error so the model can report it to the user"
    );
    assert!(
        res.output.contains(TOOL_NAME_RESET_AUTH),
        "the error must mention reset_auth as a recovery hint for the credentials-changed case"
    );

    assert!(
        !ts.enabled.read().unwrap().contains_key(&id),
        "a failed enable must roll back the enabled set so the next Tools() call does not replay the failure"
    );
}

// ---- Go TestEnableRetriesStartOnExistingUnstartedEntry --------------------

#[tokio::test]
async fn enable_retries_start_on_existing_unstarted_entry() {
    let ts = new(CatalogOptions::default());

    let id = first_oauth_server_id(&ts);
    let url = ts.state.lock().unwrap().by_id[&id].url.clone();
    let fake = FlakyStart::new(1, FailWith::AuthRequired(url));
    seam_flaky(&ts, fake.clone());

    let changes = count_tools_changed(&ts);

    // First enable: defensive AuthorizationRequired fallback. Entry stays
    // in the enabled set, message tells the model to call enable again.
    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(
        !res.is_error,
        "deferred-auth must not be returned as an error: {}",
        res.output
    );
    assert!(
        res.output.contains("next turn"),
        "the AuthRequired branch must surface its deferred-auth wording on first failure"
    );

    assert!(
        ts.enabled.read().unwrap().contains_key(&id),
        "AuthRequired must leave the entry in the enabled set for retry"
    );

    // Second enable on the same id: the guard must NOT short-circuit on
    // the existing unstarted entry. It must invoke Start again so the
    // model's "call enable again" instruction actually drives a retry.
    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(!res.is_error, "retry: {}", res.output);
    assert!(
        res.output.contains("enabled"),
        "re-enable must report success once the underlying Start succeeds"
    );
    assert!(
        res.output.contains(&format!("{id}_")),
        "re-enable must reference the tool-name prefix so the model knows the tools are live"
    );

    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        2,
        "re-enable must invoke Start a second time — the AuthRequired fallback's retry instruction depends on it"
    );
    // Only the first enable registers the entry; the retry reuses it, so
    // the tools-changed notification fires exactly once across both calls.
    assert_eq!(
        change_count(&changes),
        1,
        "re-enable of an existing entry must NOT re-fire tools-changed — it would falsely signal a tool-surface change"
    );
}

// ---- Go TestEnableSyncStartCancelledRollsBack ------------------------------

#[tokio::test]
async fn enable_sync_start_cancelled_rolls_back() {
    let ts = new(CatalogOptions::default());

    let id = first_oauth_server_id(&ts);
    let fake = FlakyStart::new(1, FailWith::Canceled);
    seam_flaky(&ts, fake.clone());

    let changes = count_tools_changed(&ts);

    // First enable: Start returns context.Canceled. The handler must
    // surface a tool error AND drop the entry so Tools() on the next
    // RunStream does not silently re-fire the OAuth dialog.
    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(
        res.is_error,
        "cancelled Start must surface a tool error: {}",
        res.output
    );
    assert!(
        res.output.contains("cancelled"),
        "the error must name cancellation so the model can explain to the user"
    );
    assert!(
        res.output.contains(TOOL_NAME_ENABLE),
        "the error must instruct the model how to retry on user request"
    );

    assert!(
        !ts.enabled.read().unwrap().contains_key(&id),
        "context.Canceled must roll back the enabled set — leaving the entry would let the next RunStream's Tools() silently re-Start it and re-pop the OAuth dialog on an unrelated user message"
    );

    // Two notifications: one when the entry was registered, one when
    // the cancellation rollback removed it. Mirrors the OAuthDeclined
    // branch — both are visible to the runtime so the TUI's tool count
    // stays correct.
    assert_eq!(
        change_count(&changes),
        2,
        "enable+cancel must fire tools-changed exactly twice — register, then rollback"
    );

    // Second enable: must land on a fresh wrapper (the previous one
    // was rolled back) and drive Start again. The model's "if the user
    // asks to retry" instruction depends on this path actually firing.
    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(!res.is_error, "retry after cancel: {}", res.output);
    assert!(res.output.contains("enabled"));
    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        2,
        "the retry must invoke Start a second time — the post-cancel recovery depends on it"
    );
}

// ---- Go TestToolsAfterCancelledEnableDoesNotReFireOAuth ---------------------

#[tokio::test]
async fn tools_after_cancelled_enable_does_not_refire_oauth() {
    let ts = new(CatalogOptions::default());

    let id = first_oauth_server_id(&ts);
    // Stop-during-OAuth is modelled as a Start that returns
    // context.Canceled every time; if Tools() ever re-Starts the same
    // wrapper, start_calls will go to 2 and the assertion below fails.
    let fake = FlakyStart::new(999, FailWith::Canceled);
    seam_flaky(&ts, fake.clone());

    let res = ts
        .handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(
        res.is_error,
        "stop-during-OAuth must surface as a tool error: {}",
        res.output
    );

    assert!(
        !ts.enabled.read().unwrap().contains_key(&id),
        "the cancelled entry must be rolled back so the next Tools() does not see it"
    );

    // Mimic the next RunStream's tool enumeration. The runtime calls
    // Tools() at the start of every turn; if the rollback didn't take,
    // this would re-Start the wrapper and the dialog would re-pop.
    let ctx = Context::background();
    for _ in 0..3 {
        let _ = must_tools(&ts, &ctx).await;
    }
    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        1,
        "Tools() on the next RunStream must NOT re-Start the cancelled wrapper — that is what re-pops the OAuth dialog on an unrelated user message"
    );
}

// ---- Go TestListEnabled ----------------------------------------------------

#[tokio::test]
async fn list_enabled() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    let ctx = Context::background();

    let res = ts.handle_list().await.unwrap();
    assert!(res.output.contains("0 enabled"));

    let id = first_oauth_server_id(&ts);
    ts.handle_enable(&ctx, EnableArgs { id: id.clone() })
        .await
        .unwrap();

    let res = ts.handle_list().await.unwrap();
    assert!(res.output.contains("1 enabled"));
    assert!(res.output.contains(&id));
}

// ---- Go TestStopReleasesEverything ------------------------------------------

#[tokio::test]
async fn stop_releases_everything() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    let ctx = Context::background();

    let id = first_oauth_server_id(&ts);
    ts.handle_enable(&ctx, EnableArgs { id: id.clone() })
        .await
        .unwrap();

    ts.stop(&ctx).await.unwrap();

    assert!(ts.enabled.read().unwrap().is_empty());
}

// ---- Go TestSetManagedOAuthPersistence ---------------------------------------

#[tokio::test]
async fn set_managed_oauth_persistence() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    let ctx = Context::background();

    // Setting before any server is enabled must persist so that the next
    // enabled server inherits the flag (regression: an earlier version
    // dropped the value because it had no field on the Toolset).
    ts.set_managed_oauth(true);
    assert!(ts.managed_oauth.load(Ordering::SeqCst));
    assert!(ts.managed_oauth_set.load(Ordering::SeqCst));

    let id = first_oauth_server_id(&ts);
    ts.handle_enable(&ctx, EnableArgs { id: id.clone() })
        .await
        .unwrap();

    assert!(ts.enabled.read().unwrap().contains_key(&id));
}

// ---- Go TestConcurrentEnableDisable -------------------------------------------

#[tokio::test]
async fn concurrent_enable_disable() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);

    let servers = ts.state.lock().unwrap().catalog.servers.clone();
    let mut oauth_ids: Vec<String> = Vec::new();
    for s in &servers {
        if s.auth.r#type == "oauth" {
            oauth_ids.push(s.id.clone());
        }
        if oauth_ids.len() == 2 {
            break;
        }
    }
    assert_eq!(
        oauth_ids.len(),
        2,
        "need at least 2 OAuth servers for concurrency test"
    );
    let (id1, id2) = (oauth_ids[0].clone(), oauth_ids[1].clone());

    let ts1 = ts.clone();
    let ts2 = ts.clone();
    let ctx1 = Context::background();
    let ctx2 = Context::background();
    let (r1, r2) = tokio::join!(
        ts1.handle_enable(&ctx1, EnableArgs { id: id1.clone() }),
        ts2.handle_enable(&ctx2, EnableArgs { id: id2.clone() }),
    );
    r1.unwrap();
    r2.unwrap();

    let both_enabled = {
        let en = ts.enabled.read().unwrap();
        (en.contains_key(&id1), en.contains_key(&id2))
    };
    assert!(both_enabled.0 && both_enabled.1);

    let ts1 = ts.clone();
    let ts2 = ts.clone();
    let ctx1 = Context::background();
    let ctx2 = Context::background();
    let (r1, r2) = tokio::join!(
        ts1.handle_disable(&ctx1, DisableArgs { id: id1.clone() }),
        ts2.handle_disable(&ctx2, DisableArgs { id: id2.clone() }),
    );
    r1.unwrap();
    r2.unwrap();

    let en = ts.enabled.read().unwrap();
    assert!(!en.contains_key(&id1));
    assert!(!en.contains_key(&id2));
}

// ---- Go TestToolsContextCancellation --------------------------------------------

#[tokio::test]
async fn tools_context_cancellation() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);

    let id = first_oauth_server_id(&ts);
    ts.handle_enable(&Context::background(), EnableArgs { id: id.clone() })
        .await
        .unwrap();

    let ctx = Context::background();
    ctx.cancel.cancel();

    let err = ts.tools(&ctx).await.unwrap_err();
    assert!(is_canceled(&err));
}

// ---- Go TestToolsExposesEnabledServerTools ---------------------------------------

#[tokio::test]
async fn tools_exposes_enabled_server_tools() {
    let (url, srv) = spawn_fake_mcp_server().await;

    let ts = new(CatalogOptions::default());

    // Inject a synthetic catalog entry that points at the test server.
    const ID: &str = "test-server";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Test".to_string(),
            url,
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "none".to_string(),
                ..Default::default()
            },
            allow_private_ips: true,
            ..Default::default()
        },
    );

    let ctx = Context::background();
    let res = ts
        .handle_enable(&ctx, EnableArgs { id: ID.to_string() })
        .await
        .unwrap();
    assert!(!res.is_error, "enable: {}", res.output);

    // Tools() must lazily start the inner toolset and include its tools.
    let tool_list = must_tools(&ts, &ctx).await;

    let names = tool_names(&tool_list);
    // All five meta-tools must be visible once a server is enabled
    // (disable / reset_auth are gated on the enabled snapshot).
    for meta in [
        TOOL_NAME_SEARCH,
        TOOL_NAME_LIST,
        TOOL_NAME_ENABLE,
        TOOL_NAME_DISABLE,
        TOOL_NAME_RESET_AUTH,
    ] {
        assert!(has(&names, meta), "missing meta tool {meta}");
    }
    // And so is the tool exposed by the fake MCP server.
    assert!(
        has(&names, "test-server_echo"),
        "enabled MCP server's tool must show up after Tools() lazily starts it"
    );

    // Subsequent calls remain cheap (cached).
    let tool_list2 = must_tools(&ts, &ctx).await;
    assert_eq!(tool_list2.len(), tool_list.len());

    // Cleanup so the test doesn't leak the server task.
    ts.stop(&ctx).await.unwrap();
    srv.abort();
}

// ---- Go TestHandleEnable_OAuthDCR_ChallengePRMScopeFallback -------------------
// SKIPPED: the test swaps the process-wide OAuth HTTP client
// (oauthflow.SetHTTPClientForTesting) so DCR/PRM/token requests can reach
// a loopback fixture. Rust has no process-wide client swap (documented in
// crates/mcp/src/oauthflow.rs); the nil-oauthConfig → PRM
// scopes_supported fallback itself is covered by the mcp crate's own
// oauth tests.

// ---- Go TestResetAuthForwardsToTokenStore ---------------------------------------

fn seam_remove_recording(ts: &Toolset, removed: Arc<Mutex<Vec<String>>>) {
    *ts.remove_oauth_token.lock().unwrap() = Arc::new(move |url: &str| {
        removed.lock().unwrap().push(url.to_string());
        Ok(())
    });
}

fn seam_remove_counting(ts: &Toolset, calls: Arc<AtomicI32>) {
    *ts.remove_oauth_token.lock().unwrap() = Arc::new(move |_url: &str| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
}

fn seam_remove_ok(ts: &Toolset) {
    *ts.remove_oauth_token.lock().unwrap() = Arc::new(|_url: &str| Ok(()));
}

fn seam_remove_err(ts: &Toolset, msg: &'static str) {
    *ts.remove_oauth_token.lock().unwrap() = Arc::new(move |_url: &str| Err(anyhow::anyhow!(msg)));
}

#[tokio::test]
async fn reset_auth_forwards_to_token_store() {
    let ts = new(CatalogOptions::default());

    let removed = Arc::new(Mutex::new(Vec::<String>::new()));
    seam_remove_recording(&ts, removed.clone());

    let oauth_server = {
        let st = ts.state.lock().unwrap();
        st.catalog
            .servers
            .iter()
            .find(|s| s.auth.r#type == "oauth")
            .cloned()
            .expect("need at least one oauth server in catalog")
    };

    let res = ts
        .handle_reset_auth(
            &Context::background(),
            ResetAuthArgs {
                id: oauth_server.id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!res.is_error, "reset auth: {}", res.output);
    assert!(res.output.contains("cleared credentials"));
    assert_eq!(
        *removed.lock().unwrap(),
        vec![oauth_server.url],
        "removeOAuthToken must be called once with the catalog URL"
    );
}

// ---- Go TestResetAuthUnknownServer ------------------------------------------------

#[tokio::test]
async fn reset_auth_unknown_server() {
    let ts = new(CatalogOptions::default());
    let calls = Arc::new(AtomicI32::new(0));
    seam_remove_counting(&ts, calls.clone());

    let res = ts
        .handle_reset_auth(
            &Context::background(),
            ResetAuthArgs {
                id: "definitely-not-a-server".to_string(),
            },
        )
        .await
        .unwrap();
    assert!(res.is_error);
    assert!(res.output.contains("unknown server id"));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "token store must not be touched for unknown ids"
    );
}

// ---- Go TestResetAuthNoOpForNonOAuth ------------------------------------------------

#[tokio::test]
async fn reset_auth_no_op_for_non_oauth() {
    let ts = new(CatalogOptions::default());
    let calls = Arc::new(AtomicI32::new(0));
    seam_remove_counting(&ts, calls.clone());

    // Inject a synthetic auth.type="none" entry to confirm reset is a
    // no-op for non-OAuth auth.
    const NONE_ID: &str = "synthetic-none";
    inject_server(
        &ts,
        Server {
            id: NONE_ID.to_string(),
            title: "Synthetic None".to_string(),
            url: "https://example.invalid/mcp".to_string(),
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "none".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let res = ts
        .handle_reset_auth(
            &Context::background(),
            ResetAuthArgs {
                id: NONE_ID.to_string(),
            },
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    assert!(res.output.contains("no persisted credentials"));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "non-OAuth servers must not touch the OAuth token store"
    );
}

// ---- Go TestResetAuthDisablesEnabledServer -------------------------------------------

#[tokio::test]
async fn reset_auth_disables_enabled_server() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    seam_remove_ok(&ts);

    let changes = count_tools_changed(&ts);

    let oauth_id = first_oauth_server_id(&ts);

    let ctx = Context::background();
    ts.handle_enable(
        &ctx,
        EnableArgs {
            id: oauth_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(change_count(&changes), 1);

    assert!(
        ts.enabled.read().unwrap().contains_key(&oauth_id),
        "server should be enabled before reset"
    );

    let res = ts
        .handle_reset_auth(
            &ctx,
            ResetAuthArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!res.is_error, "reset: {}", res.output);
    assert!(res.output.contains("has been disabled"));

    assert!(
        !ts.enabled.read().unwrap().contains_key(&oauth_id),
        "server must be removed from enabled after reset"
    );

    assert_eq!(
        change_count(&changes),
        2,
        "reset on an enabled server must fire tools-changed exactly once more"
    );
}

// ---- Go TestResetAuthSurfacesStoreErrors ---------------------------------------------

#[tokio::test]
async fn reset_auth_surfaces_store_errors() {
    let ts = new(CatalogOptions::default());
    seam_remove_err(&ts, "keyring on fire");

    let oauth_id = first_oauth_server_id(&ts);

    let res = ts
        .handle_reset_auth(
            &Context::background(),
            ResetAuthArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(res.is_error);
    assert!(res.output.contains("keyring on fire"));
}

// ---- Go TestResetAuthNotifiesEvenWhenKeyringFails --------------------------------------

#[tokio::test]
async fn reset_auth_notifies_even_when_keyring_fails() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    seam_remove_err(&ts, "keyring on fire");

    let changes = count_tools_changed(&ts);

    let oauth_id = first_oauth_server_id(&ts);

    let ctx = Context::background();
    ts.handle_enable(
        &ctx,
        EnableArgs {
            id: oauth_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(change_count(&changes), 1, "enable should fire once");

    let res = ts
        .handle_reset_auth(
            &ctx,
            ResetAuthArgs {
                id: oauth_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(res.is_error, "keyring failure must be surfaced");

    assert!(
        !ts.enabled.read().unwrap().contains_key(&oauth_id),
        "server must be removed even when keyring removal fails"
    );

    assert_eq!(
        change_count(&changes),
        2,
        "reset must notify the runtime that tools changed even if keyring removal fails afterwards"
    );
}

// ---- Go TestDisableAndResetAuthGatedOnEnabledServers -------------------------------------

#[tokio::test]
async fn disable_and_reset_auth_gated_on_enabled_servers() {
    // Use a local auth-required fake server so the test never touches the
    // network and is independent of catalog data. The OAuth path keeps the
    // entry in the enabled set (handleEnable's defensive deferred-auth
    // fallback), which is exactly the state we want to assert against.
    let (url, srv) = spawn_auth_required_server().await;

    let ts = new(CatalogOptions::default());
    // Stub the synchronous Start to surface AuthorizationRequired so
    // handleEnable takes the defensive "keep the server enabled, defer to
    // next interactive Tools()" branch — that is what previously happened
    // implicitly when handleEnable did no Start at all.
    let stub_url = url.clone();
    stub_start_err(&ts, move || {
        Error::from(AuthorizationRequiredError {
            url: stub_url.clone(),
        })
    });

    const ID: &str = "gated-meta-server";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Gated".to_string(),
            url,
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            allow_private_ips: true,
            ..Default::default()
        },
    );

    // Deviation (wave-1b-4): Go probes with an interactive context and the
    // real OAuth transport classifies the 401 as AuthorizationRequired.
    // Rust's RemoteMcpClient does not wire the OAuth transport yet, so the
    // Tools() probes below fail with a transport error instead — the
    // gating assertions only depend on the entry staying in `enabled`,
    // which holds for both classifications (only declined / cancelled
    // remove it).
    let ctx = Context::background();

    let names = tool_names(&must_tools(&ts, &ctx).await);
    assert_eq!(
        sorted(names),
        sorted(vec![
            TOOL_NAME_SEARCH.to_string(),
            TOOL_NAME_LIST.to_string(),
            TOOL_NAME_ENABLE.to_string()
        ]),
        "with no server enabled, disable/reset_auth must be hidden"
    );

    ts.handle_enable(&ctx, EnableArgs { id: ID.to_string() })
        .await
        .unwrap();

    let names = tool_names(&must_tools(&ts, &ctx).await);
    assert!(
        has(&names, TOOL_NAME_DISABLE),
        "disable must appear once a server is enabled"
    );
    assert!(
        has(&names, TOOL_NAME_RESET_AUTH),
        "reset_auth must appear once a server is enabled"
    );

    ts.handle_disable(&ctx, DisableArgs { id: ID.to_string() })
        .await
        .unwrap();

    let names = tool_names(&must_tools(&ts, &ctx).await);
    assert!(
        !has(&names, TOOL_NAME_DISABLE),
        "disable must be hidden again once no server is enabled"
    );
    assert!(
        !has(&names, TOOL_NAME_RESET_AUTH),
        "reset_auth must be hidden again once no server is enabled"
    );

    ts.stop(&ctx).await.unwrap();
    srv.abort();
}

// ---- Go TestToolsOAuthDeclineRemovesServer ---------------------------------------------

#[tokio::test]
async fn tools_oauth_decline_removes_server() {
    let ts = new(CatalogOptions::default());
    const ID: &str = "decline-server";
    let url = "https://example.test/mcp";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Decline".to_string(),
            url: url.to_string(),
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let fake = Arc::new(DeclineOnStart {
        url: url.to_string(),
        start_calls: AtomicI32::new(0),
        stop_calls: AtomicI32::new(0),
    });
    let inner: Arc<dyn ToolSet> = fake.clone();
    let wrapped = StartableToolSet::new(inner, StartableOpts::default());

    let changes = count_tools_changed(&ts);

    // Inject directly — handleEnable would build a real mcp Toolset
    // that we cannot easily steer into a decline without a full OAuth
    // fake server.
    ts.enabled.write().unwrap().insert(ID.to_string(), wrapped);

    let ctx = Context::background();

    // First Tools() call: Start() returns OAuthDeclinedError. The
    // catalog must swallow it cleanly (no error to the runtime) and
    // remove the server. Meta-tool gating (disable / reset_auth) is
    // computed from a snapshot taken BEFORE we iterate, so those tools
    // are still expected on this first call; we assert the gating
    // behaviour on the second call below where the mutation has
    // already taken effect.
    let list = ts
        .tools(&ctx)
        .await
        .expect("Tools() must not propagate a user decline as an error");

    let names = tool_names(&list);
    for meta in [TOOL_NAME_SEARCH, TOOL_NAME_LIST, TOOL_NAME_ENABLE] {
        assert!(
            has(&names, meta),
            "meta tools must still be present after a decline"
        );
    }

    assert!(
        !ts.enabled.read().unwrap().contains_key(ID),
        "declined server must be removed from the enabled set so the next Tools() call does not re-trigger OAuth"
    );

    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        1,
        "Start() must be called exactly once before the decline removes the entry"
    );
    assert_eq!(
        fake.stop_calls.load(Ordering::SeqCst),
        1,
        "the declined toolset must be Stop()'d so any partially-initialised session is cleaned up"
    );
    assert_eq!(
        change_count(&changes),
        1,
        "tools-changed must fire so the runtime / UI sees the server is no longer enabled"
    );

    // Second Tools() call: the entry is gone, so the fake must not be
    // touched again. This is the property that breaks the
    // "dialog re-appears on every loop iteration" loop.
    let list = ts.tools(&ctx).await.unwrap();
    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        1,
        "Start() must NOT be called again after the decline: the server is no longer enabled"
    );
    assert_eq!(
        change_count(&changes),
        1,
        "tools-changed must fire exactly once for a single decline"
    );

    let names = tool_names(&list);
    assert!(
        !has(&names, TOOL_NAME_DISABLE),
        "disable must be hidden once the declined server has been removed from the enabled set"
    );
    assert!(
        !has(&names, TOOL_NAME_RESET_AUTH),
        "reset_auth must be hidden once the declined server has been removed from the enabled set"
    );
}

// ---- Go TestToolsCancelledStartRemovesServer -------------------------------------------

#[tokio::test]
async fn tools_cancelled_start_removes_server() {
    let ts = new(CatalogOptions::default());
    const ID: &str = "cancel-server";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Cancel".to_string(),
            url: "https://example.test/mcp".to_string(),
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let fake = Arc::new(CancelOnStart {
        start_calls: AtomicI32::new(0),
        stop_calls: AtomicI32::new(0),
    });
    let inner: Arc<dyn ToolSet> = fake.clone();
    let wrapped = StartableToolSet::new(inner, StartableOpts::default());

    let changes = count_tools_changed(&ts);

    ts.enabled.write().unwrap().insert(ID.to_string(), wrapped);

    let ctx = Context::background();

    // First Tools() call: Start() returns context.Canceled. The catalog
    // must swallow it cleanly (no error to the runtime) and drop the
    // entry — leaving it would let the next Tools() call silently
    // re-Start the wrapper and re-pop the dialog the user just abandoned.
    let list = ts
        .tools(&ctx)
        .await
        .expect("Tools() must not propagate a user-stop as an error");

    let names = tool_names(&list);
    for meta in [TOOL_NAME_SEARCH, TOOL_NAME_LIST, TOOL_NAME_ENABLE] {
        assert!(
            has(&names, meta),
            "meta tools must still be present after a stop-mid-OAuth"
        );
    }

    assert!(
        !ts.enabled.read().unwrap().contains_key(ID),
        "cancelled server must be removed from the enabled set — leaving it would let Tools() re-fire OAuth on the next user message"
    );

    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        1,
        "Start() must be called exactly once before the cancellation removes the entry"
    );
    assert_eq!(
        fake.stop_calls.load(Ordering::SeqCst),
        1,
        "the cancelled toolset must be Stop()'d so any partially-initialised session is cleaned up"
    );
    assert_eq!(
        change_count(&changes),
        1,
        "tools-changed must fire so the runtime / UI sees the server is no longer enabled"
    );

    // Second Tools() call: the entry is gone, so the fake must not be
    // touched again. This is the property that breaks the
    // "dialog re-appears on every user message" loop reported by the user.
    let _ = ts.tools(&ctx).await.unwrap();
    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        1,
        "Start() must NOT be called again after the cancellation: the server is no longer enabled"
    );
}

// ---- Go TestToolsOAuthDeclineNoNotifyWhenAlreadyDisabled -------------------------------

#[tokio::test]
async fn tools_oauth_decline_no_notify_when_already_disabled() {
    let ts = new(CatalogOptions::default());
    const ID: &str = "decline-server-concurrent";
    let url = "https://example.test/mcp";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Decline".to_string(),
            url: url.to_string(),
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let fake = Arc::new(DeclineOnStart {
        url: url.to_string(),
        start_calls: AtomicI32::new(0),
        stop_calls: AtomicI32::new(0),
    });
    let inner: Arc<dyn ToolSet> = fake.clone();
    let wrapped = StartableToolSet::new(inner, StartableOpts::default());

    let changes = count_tools_changed(&ts);

    // Simulate "fresh enable replaced our entry": Tools() captures the
    // snapshot under the read lock, releases it, then we mutate the
    // enabled map. When Start() fails on the captured wrapper,
    // disableAfterDecline must notice current != wrapped and skip the
    // notify.
    ts.enabled
        .write()
        .unwrap()
        .insert(ID.to_string(), wrapped.clone());

    // Take a snapshot the same way Tools() does, then swap the entry.
    let supersede_fake = Arc::new(DeclineOnStart {
        url: url.to_string(),
        start_calls: AtomicI32::new(0),
        stop_calls: AtomicI32::new(0),
    });
    let inner: Arc<dyn ToolSet> = supersede_fake.clone();
    let supersede = StartableToolSet::new(inner, StartableOpts::default());
    ts.enabled
        .write()
        .unwrap()
        .insert(ID.to_string(), supersede.clone());

    ts.disable_after_decline(&Context::background(), ID, &wrapped)
        .await;

    let current = ts.enabled.read().unwrap().get(ID).cloned();
    let current = current.expect("the superseding entry must remain enabled");
    assert!(
        Arc::ptr_eq(&current, &supersede),
        "the superseding entry must not be evicted by a stale decline cleanup"
    );

    assert_eq!(
        fake.stop_calls.load(Ordering::SeqCst),
        1,
        "the stale wrapper must still be Stop()'d to clean its partially-initialised session"
    );
    assert_eq!(
        change_count(&changes),
        0,
        "no notification must fire when the entry has already been replaced — the replacing call notified"
    );
}

// ---- Go TestToolsAuthRequiredIsDeferred ----------------------------------------------

#[tokio::test]
async fn tools_auth_required_is_deferred() {
    let (url, srv) = spawn_auth_required_server().await;

    let ts = new(CatalogOptions::default());
    // Defensive fallback: when handleEnable's synchronous Start surfaces
    // AuthorizationRequired (e.g. because the elicitation bridge isn't
    // wired up yet), the catalog must keep the server in the enabled set
    // so the next interactive Tools() call can retry against the live
    // server. That's exactly the path this test asserts: a probe with
    // WithoutInteractivePrompts must still defer cleanly.
    let stub_url = url.clone();
    stub_start_err(&ts, move || {
        Error::from(AuthorizationRequiredError {
            url: stub_url.clone(),
        })
    });

    const ID: &str = "auth-required-server";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "AuthRequired".to_string(),
            url,
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            // Deviation: Go's httptest loopback passed its SSRF gate
            // without a flag; Rust's remote client refuses private
            // addresses pre-dial unless allow_private_ips is set.
            allow_private_ips: true,
            ..Default::default()
        },
    );

    let ctx = Context::background();
    ts.handle_enable(&ctx, EnableArgs { id: ID.to_string() })
        .await
        .unwrap();

    // Probe with the same context the runtime uses at startup: no
    // interactive prompts allowed. We expect Tools() to swallow the
    // failure and still return the meta-tools.
    // Deviation (wave-1b-4): the 401 fixture surfaces as a transport
    // error rather than AuthorizationRequiredError (the OAuth transport
    // is not wired into RemoteMcpClient yet); both classifications defer
    // silently and keep the entry, so the assertions are unchanged. The
    // sentinel branch itself is covered by
    // `tools_auth_required_start_deferral_keeps_entry`.
    let probe_ctx = without_interactive_prompts(&ctx);
    let tool_list = ts
        .tools(&probe_ctx)
        .await
        .expect("auth-required servers must not break Tools()");

    let names = tool_names(&tool_list);
    for meta in [
        TOOL_NAME_SEARCH,
        TOOL_NAME_LIST,
        TOOL_NAME_ENABLE,
        TOOL_NAME_DISABLE,
    ] {
        assert!(has(&names, meta), "missing meta tool {meta}");
    }
    // The auth-required server contributes no tools yet.
    assert!(
        !names.iter().any(|n| n.starts_with(&format!("{ID}_"))),
        "the deferred server must contribute no tools"
    );

    ts.stop(&ctx).await.unwrap();
    srv.abort();
}

/// Edge case Go does not cover (the Rust OAuth transport wiring is
/// pending, wave-1b-4): the `is_authorization_required` branch of
/// `tools()` directly. A fake whose Start returns the sentinel must be
/// deferred silently — entry kept, no notification — and the NEXT
/// `tools()` call must retry Start (the deferral is never terminal).
#[tokio::test]
async fn tools_auth_required_start_deferral_keeps_entry() {
    let ts = new(CatalogOptions::default());
    const ID: &str = "defer-server";
    let url = "https://example.test/mcp";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Defer".to_string(),
            url: url.to_string(),
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let fake = Arc::new(AuthRequiredOnStart {
        url: url.to_string(),
        start_calls: AtomicI32::new(0),
    });
    let inner: Arc<dyn ToolSet> = fake.clone();
    let wrapped = StartableToolSet::new(inner, StartableOpts::default());

    let changes = count_tools_changed(&ts);
    ts.enabled.write().unwrap().insert(ID.to_string(), wrapped);

    let ctx = Context::background();
    let list = ts
        .tools(&ctx)
        .await
        .expect("auth-required deferral must not break Tools()");

    let names = tool_names(&list);
    for meta in [
        TOOL_NAME_SEARCH,
        TOOL_NAME_LIST,
        TOOL_NAME_ENABLE,
        TOOL_NAME_DISABLE,
        TOOL_NAME_RESET_AUTH,
    ] {
        assert!(has(&names, meta), "missing meta tool {meta}");
    }
    assert!(
        !names.iter().any(|n| n.starts_with(&format!("{ID}_"))),
        "the deferred server must contribute no tools"
    );
    assert!(
        ts.enabled.read().unwrap().contains_key(ID),
        "the deferral must keep the entry in the enabled set for the next interactive turn"
    );
    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        1,
        "Start() must have been attempted once"
    );

    // Next turn retries: the deferral is never terminal.
    let _ = ts.tools(&ctx).await.unwrap();
    assert_eq!(
        fake.start_calls.load(Ordering::SeqCst),
        2,
        "the deferral must retry Start on the next Tools() call"
    );
    assert_eq!(
        change_count(&changes),
        0,
        "deferral is silent — no surface change to report"
    );
}

// ---- Go TestToolsChanged_FanOutToSubscribers (tools_changed_test.go) -------------------

#[tokio::test]
async fn tools_changed_fan_out_to_subscribers() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    let ctx = Context::background();
    let id = first_oauth_server_id(&ts);

    let first = Arc::new(AtomicI32::new(0));
    let second = Arc::new(AtomicI32::new(0));
    let f = first.clone();
    let unsub_first = ts.subscribe_tools_changed(Arc::new(move || {
        f.fetch_add(1, Ordering::SeqCst);
    }));
    let s = second.clone();
    let _unsub_second = ts.subscribe_tools_changed(Arc::new(move || {
        s.fetch_add(1, Ordering::SeqCst);
    }));

    let res = ts
        .handle_enable(&ctx, EnableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(!res.is_error, "enable failed: {}", res.output);
    assert_eq!(first.load(Ordering::SeqCst), 1);
    assert_eq!(second.load(Ordering::SeqCst), 1);

    unsub_first();
    let res = ts
        .handle_disable(&ctx, DisableArgs { id: id.clone() })
        .await
        .unwrap();
    assert!(!res.is_error, "disable failed: {}", res.output);
    assert_eq!(
        first.load(Ordering::SeqCst),
        1,
        "unsubscribed runtime must not be notified"
    );
    assert_eq!(second.load(Ordering::SeqCst), 2);
}

// ---- Edge cases Go does not cover -----------------------------------------------

/// Whitespace-padded ids are trimmed before lookup, and the search query
/// is trimmed + case-folded.
#[tokio::test]
async fn ids_and_queries_are_trimmed() {
    let ts = new(CatalogOptions::default());
    stub_start_ok(&ts);
    let ctx = Context::background();

    let id = first_oauth_server_id(&ts);
    ts.handle_enable(
        &ctx,
        EnableArgs {
            id: format!("  {id}  "),
        },
    )
    .await
    .unwrap();
    assert!(
        ts.enabled.read().unwrap().contains_key(&id),
        "a whitespace-padded id must enable the trimmed server"
    );

    let res = ts
        .handle_search(SearchArgs {
            query: "  Stripe  ".to_string(),
        })
        .await
        .unwrap();
    assert!(
        !res.is_error,
        "trimmed, case-folded query must match: {}",
        res.output
    );
}

/// The empty-result search message quotes the ORIGINAL (untrimmed) query.
#[tokio::test]
async fn search_empty_message_quotes_untrimmed_query() {
    let ts = new(CatalogOptions::default());
    let res = ts
        .handle_search(SearchArgs {
            query: "  zzz-no-match  ".to_string(),
        })
        .await
        .unwrap();
    assert!(res.is_error);
    assert!(
        res.output.contains("\"  zzz-no-match  \""),
        "the empty-match error must quote the untrimmed query: {}",
        res.output
    );
}

/// An emptied catalog yields the empty-match error, not a panic.
#[tokio::test]
async fn search_empty_catalog_errors() {
    let ts = new(CatalogOptions::default());
    {
        let mut st = ts.state.lock().unwrap();
        st.catalog.servers.clear();
        st.catalog.count = 0;
        st.by_id.clear();
    }
    let res = ts
        .handle_search(SearchArgs {
            query: String::new(),
        })
        .await
        .unwrap();
    assert!(res.is_error);
    assert!(res.output.contains("catalog has 0 entries"));

    let res = ts.handle_list().await.unwrap();
    assert!(res.output.contains("0 enabled"));
}

/// Re-enabling an already-STARTED server short-circuits with the
/// "already enabled and connected" message without touching the Start
/// seam (Go's stubs never reach the started state, so this branch has no
/// Go coverage).
#[tokio::test]
async fn re_enable_live_server_reports_already_enabled() {
    let ts = new(CatalogOptions::default());
    const ID: &str = "live-server";
    inject_server(
        &ts,
        Server {
            id: ID.to_string(),
            title: "Live".to_string(),
            url: "https://example.test/mcp".to_string(),
            transport: "streamable-http".to_string(),
            auth: Auth {
                r#type: "oauth".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let fake = Arc::new(StartOk {
        start_calls: AtomicI32::new(0),
    });
    let inner: Arc<dyn ToolSet> = fake.clone();
    let wrapped = StartableToolSet::new(inner, StartableOpts::default());
    ts.enabled
        .write()
        .unwrap()
        .insert(ID.to_string(), wrapped.clone());

    let ctx = Context::background();
    wrapped.start(&ctx).await.unwrap();
    assert!(wrapped.is_started().await);

    // Any seam invocation would fail the test: the live-server branch
    // must return before the seam.
    let seam_calls = Arc::new(AtomicI32::new(0));
    let sc = seam_calls.clone();
    *ts.start_toolset.lock().unwrap() =
        Arc::new(move |_ctx: Context, _ts: Arc<StartableToolSet>| {
            let sc = sc.clone();
            Box::pin(async move {
                sc.fetch_add(1, Ordering::SeqCst);
                Err(Error::Other(anyhow::anyhow!(
                    "seam must not run for a live server"
                )))
            })
        });

    let changes = count_tools_changed(&ts);
    let res = ts
        .handle_enable(&ctx, EnableArgs { id: ID.to_string() })
        .await
        .unwrap();
    assert!(!res.is_error, "enable: {}", res.output);
    assert!(
        res.output.contains("already enabled and connected"),
        "the live-server branch must say so explicitly: {}",
        res.output
    );
    assert_eq!(seam_calls.load(Ordering::SeqCst), 0);
    assert_eq!(change_count(&changes), 0, "no surface change on re-enable");
    assert_eq!(fake.start_calls.load(Ordering::SeqCst), 1);
}

/// Describer / Instructable surface. Go's Instructions mention four of
/// the five meta-tools (list is discoverable via its schema alone); the
/// port asserts the same set.
#[test]
fn describe_and_instructions() {
    let ts = new(CatalogOptions::default());
    let count = ts.state.lock().unwrap().catalog.count;
    assert_eq!(
        ts.describe(),
        format!("mcp_catalog(remote streamable-http, {count} servers)")
    );

    let instr = ts.instructions();
    assert!(instr.contains("## Remote MCP Catalog"));
    for name in [
        TOOL_NAME_SEARCH,
        TOOL_NAME_ENABLE,
        TOOL_NAME_DISABLE,
        TOOL_NAME_RESET_AUTH,
    ] {
        assert!(instr.contains(name), "instructions must mention {name}");
    }
}

// ---- Go TestCatalogOAuthDiscoveryLive ----------------------------------------------

/// Go `url.URL.Host`: host plus an explicitly-present port.
fn origin_of(parsed: &url::Url) -> String {
    let host = parsed.host_str().unwrap_or("");
    match parsed.port() {
        Some(p) => format!("{}://{}:{}", parsed.scheme(), host, p),
        None => format!("{}://{}", parsed.scheme(), host),
    }
}

/// Go `authServerMetadataCandidates` (mirrors oauth.go's
/// metadataDiscoveryURLs; duplicated on purpose so the probe stays a
/// black-box audit).
fn auth_server_metadata_candidates(auth_server_url: &str) -> Vec<String> {
    if auth_server_url.contains("/.well-known/") {
        return vec![auth_server_url.to_string()];
    }
    let parsed = match url::Url::parse(auth_server_url) {
        Ok(u) => u,
        Err(_) => return vec![auth_server_url.to_string()],
    };
    let origin = origin_of(&parsed);
    let path = parsed.path();
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.is_empty() {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}{path}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
        ]
    }
}

/// Go `TestCatalogOAuthDiscoveryLive`: probes every oauth server in the
/// embedded catalog and asserts the structural prerequisites for the
/// docker-agent OAuth flow. SKIPPED by default (real HTTPS calls to ~17
/// third-party servers); run explicitly with MCP_CATALOG_OAUTH_LIVE=1.
/// Go's per-subtest soft assertions become a collected failure list, so
/// one broken provider does not mask the others.
#[tokio::test]
async fn catalog_oauth_discovery_live() {
    if std::env::var("MCP_CATALOG_OAUTH_LIVE")
        .unwrap_or_default()
        .is_empty()
    {
        eprintln!(
            "skipping live OAuth discovery probe: makes real HTTPS calls to every \
             oauth server in the embedded catalog. Set MCP_CATALOG_OAUTH_LIVE=1 to run."
        );
        return;
    }

    let cat = servers::load().expect("catalog load");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let oauth_servers: Vec<Server> = cat
        .servers
        .iter()
        .filter(|s| s.auth.r#type == "oauth")
        .cloned()
        .collect();
    assert!(
        !oauth_servers.is_empty(),
        "expected at least one oauth server in catalog"
    );

    #[derive(Default)]
    struct ProbeResult {
        id: String,
        mcp_status: u16,
        has_www_auth: bool,
        pr_status: u16,
        auth_server: String,
        has_dcr: bool,
        has_s256: bool,
        notes: Vec<String>,
    }

    let mut results: Vec<ProbeResult> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for s in &oauth_servers {
        let mut r = ProbeResult {
            id: s.id.clone(),
            ..Default::default()
        };

        // 1. Unauthenticated MCP request -> expect a 401 challenge.
        match client
            .post(&s.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .send()
            .await
        {
            Err(e) => {
                r.notes.push(format!("MCP request error: {e}"));
                failures.push(format!("{}: MCP request failed: {e}", s.id));
                results.push(r);
                continue;
            }
            Ok(resp) => {
                r.mcp_status = resp.status().as_u16();
                r.has_www_auth = resp
                    .headers()
                    .get("www-authenticate")
                    .is_some_and(|v| !v.as_bytes().is_empty());
            }
        }

        // 2. Protected-resource metadata at the origin.
        let parsed = url::Url::parse(&s.url).unwrap();
        let base = origin_of(&parsed);
        let mut auth_server = String::new();
        match client
            .get(format!("{base}/.well-known/oauth-protected-resource"))
            .send()
            .await
        {
            Err(e) => r
                .notes
                .push(format!("protected-resource request error: {e}")),
            Ok(resp) => {
                r.pr_status = resp.status().as_u16();
                if r.pr_status == 200 {
                    match resp.json::<Value>().await {
                        Ok(pr) => {
                            if let Some(first) = pr["authorization_servers"]
                                .as_array()
                                .and_then(|a| a.first())
                                .and_then(Value::as_str)
                            {
                                auth_server = first.to_string();
                            }
                        }
                        Err(e) => failures
                            .push(format!("{}: protected-resource decode failed: {e}", s.id)),
                    }
                }
            }
        }
        if auth_server.is_empty() {
            // Fallback: many providers omit /oauth-protected-resource and
            // expect the auth-server metadata to live at the origin.
            auth_server = base;
        }
        r.auth_server = auth_server.clone();

        // 3. Authorization-server metadata + DCR + PKCE S256.
        let mut as_body: Option<Value> = None;
        let mut last_status = 0u16;
        let mut last_url = String::new();
        for u in auth_server_metadata_candidates(&auth_server) {
            match client.get(&u).send().await {
                Err(e) => {
                    r.notes
                        .push(format!("auth-server metadata error at {u}: {e}"));
                    continue;
                }
                Ok(resp) => {
                    last_status = resp.status().as_u16();
                    last_url = u.clone();
                    if last_status == 200 {
                        match resp.json::<Value>().await {
                            Ok(v) => {
                                as_body = Some(v);
                                break;
                            }
                            Err(e) => failures.push(format!(
                                "{}: auth-server metadata decode failed at {u}: {e}",
                                s.id
                            )),
                        }
                    }
                }
            }
        }
        let Some(asm) = as_body else {
            r.notes.push(format!(
                "no candidate returned 200 (last {last_status} at {last_url})"
            ));
            failures.push(format!("{}: auth-server metadata unreachable", s.id));
            results.push(r);
            continue;
        };
        r.has_dcr = asm["registration_endpoint"]
            .as_str()
            .is_some_and(|e| e.starts_with("https://"));
        r.has_s256 = asm["code_challenge_methods_supported"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("S256")));

        eprintln!(
            "mcp={} www-auth={} pr={} auth-server={} dcr={} s256={}",
            r.mcp_status, r.has_www_auth, r.pr_status, r.auth_server, r.has_dcr, r.has_s256
        );
        // Soft assertions (Go `assert.True`): collect, keep probing.
        if !r.has_dcr {
            failures.push(format!(
                "{}: authorization server must support Dynamic Client Registration \
                 (registration_endpoint missing or non-HTTPS) — docker-agent cannot OAuth without it",
                s.id
            ));
        }
        if !r.has_s256 {
            failures.push(format!(
                "{}: authorization server must advertise PKCE S256 in \
                 code_challenge_methods_supported",
                s.id
            ));
        }
        results.push(r);
    }

    // Pretty summary so a single CI run gives a readable report.
    eprintln!("== MCP catalog OAuth discovery summary ==");
    for r in &results {
        eprintln!(
            "{:<30} mcp={} www-auth={} pr={} dcr={} s256={} {}",
            r.id,
            r.mcp_status,
            r.has_www_auth,
            r.pr_status,
            r.has_dcr,
            r.has_s256,
            r.notes.join("; ")
        );
    }
    assert!(
        failures.is_empty(),
        "live OAuth discovery failures:\n{}",
        failures.join("\n")
    );
}
