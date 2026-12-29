//! Port of docker-agent `pkg/server/mcp_apps.go` (103 lines): the MCP-apps
//! opt-in, the `appRuntime` resolver, the `appError` HTTP mapper and the
//! `runtime.MCPApps` capability the handlers call.
//!
//! Scope (docs/port/server.md): the two HTTP handlers Go hangs off `*Server`
//! — `readMCPApp` (GET `/sessions/:id/mcp-apps/:app_id/resource`) and
//! `callMCPAppTool` (POST `…/tools/call`) — plus the shared `streamEvents`
//! SSE writer and the route registration, land with the slice-2 `Server`
//! router (`server.go:127-128`); this crate has no `Server`/router yet, so
//! they are not ported here. What lands now is everything they sit on:
//!
//! - [`with_mcp_apps`] — Go `WithMCPApps` (mcp_apps.go:16).
//! - [`SessionManager::app_runtime`] — Go `appRuntime` (mcp_apps.go:21).
//! - [`app_error`] — Go `appError` (mcp_apps.go:31).
//! - [`McpAppError`] sentinels — Go `tools.ErrMCPAppUnavailable` /
//!   `runtime.ErrMCPAppBusy` (`ErrConfirmationDenied` already lives on
//!   [`ruagent_core::Error`]).
//! - [`ReadResourceResult`] / [`ResourceContents`] — the go-sdk wire shapes
//!   `ReadMCPApp` returns.
//!
//! The `MCPApps` capability itself is carried as default methods on
//! [`ServerRuntime`](crate::seams::ServerRuntime) (`read_mcp_app` /
//! `call_mcp_app_tool`); the default reproduces Go's failed type assertion in
//! `appRuntime` — the runtime does not serve MCP apps.

use std::sync::Arc;

use axum::http::StatusCode;
use ruagent_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::session_manager::{
    is_session_error, ActiveRuntimes, SessionError, SessionManager, SessionManagerOpt,
};

// ---------------------------------------------------------------------------
// Wire types (go-sdk mcp.ReadResourceResult / mcp.ResourceContents).
// ---------------------------------------------------------------------------

/// Go `mcp.ReadResourceResult` (go-sdk v1.8.0 mcp/protocol.go:1592): the
/// payload `ReadMCPApp` returns and `readMCPApp` serialises to the client.
/// go-sdk's `_meta` / `Cacheable` are omitted (unused by the ported surface).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ReadResourceResult {
    pub contents: Vec<ResourceContents>,
}

/// Go `mcp.ResourceContents` (go-sdk v1.8.0 mcp/content.go:302). Field names
/// follow the MCP wire format (`mimeType`, camelCase); `_meta` is omitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceContents {
    pub uri: String,
    #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// go-sdk `Blob []byte` (base64 on the wire); kept as the encoded string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

// ---------------------------------------------------------------------------
// Error sentinels.
// ---------------------------------------------------------------------------

/// Go MCP-app sentinels that [`ruagent_core::Error`] does not already carry,
/// modelled after [`SessionError`]: discriminant-only equality mirrors
/// `errors.Is` (sentinel identity, payload ignored). Go `ErrConfirmationDenied`
/// is already [`Error::ConfirmationDenied`] and is reused, not repeated here.
#[derive(Debug, Clone, Eq, thiserror::Error)]
pub enum McpAppError {
    /// Go `tools.ErrMCPAppUnavailable` (pkg/tools/mcpapp.go:10).
    #[error("MCP app unavailable")]
    Unavailable,
    /// Go `runtime.ErrMCPAppBusy` (pkg/runtime/mcp_apps.go:63).
    #[error("another run is active")]
    Busy,
}

impl PartialEq for McpAppError {
    fn eq(&self, other: &Self) -> bool {
        // Go `errors.Is` semantics: sentinel identity only.
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// Go `tools.ErrMCPAppUnavailable`.
pub fn mcp_app_unavailable() -> Error {
    Error::Other(McpAppError::Unavailable.into())
}

/// Go `runtime.ErrMCPAppBusy`.
pub fn mcp_app_busy() -> Error {
    Error::Other(McpAppError::Busy.into())
}

/// Go `errors.Is(err, <McpAppError sentinel>)`.
pub fn is_mcp_app_error(err: &Error, kind: McpAppError) -> bool {
    match err {
        Error::Other(e) => e.downcast_ref::<McpAppError>() == Some(&kind),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// WithMCPApps (mcp_apps.go:16).
// ---------------------------------------------------------------------------

/// Go `WithMCPApps` (mcp_apps.go:16): permits clients to opt in when starting
/// a session's first run. The manager-level flag is read by `runAgent`
/// (server.go:545, slice 2) together with the `X-MCP-Apps: 1` header to decide
/// whether the run opts in; the per-session `activeRuntimes.mcpApps` that
/// [`SessionManager::app_runtime`] checks is set when the runtime is built.
pub fn with_mcp_apps(enabled: bool) -> SessionManagerOpt {
    Box::new(move |sm: &mut SessionManager| {
        sm.mcp_apps = enabled;
    })
}

// ---------------------------------------------------------------------------
// appRuntime (mcp_apps.go:21).
// ---------------------------------------------------------------------------

impl SessionManager {
    /// Go `SessionManager.appRuntime` (mcp_apps.go:21): resolves the active
    /// runtime for an MCP-app request, reproducing Go's gate
    /// `!ok || !rs.mcpApps || !runtimeActive(id, rs)` → `ErrMCPAppUnavailable`.
    ///
    /// Deviation (docs/port/server.md §5): Go also type-asserts
    /// `runtime.MCPApps` here and returns unavailable when the runtime does
    /// not serve MCP apps. ruagent carries that capability as default methods
    /// on [`ServerRuntime`](crate::seams::ServerRuntime) (default →
    /// [`mcp_app_unavailable`]), so the assertion collapses into the method
    /// call the handler makes; the HTTP outcome (404) is identical.
    #[allow(dead_code)] // consumed by the MCP-app handlers (slice-2 Server)
    pub(crate) fn app_runtime(&self, id: &str) -> Result<Arc<ActiveRuntimes>> {
        let rs = self
            .runtime_sessions
            .load(id)
            .ok_or_else(mcp_app_unavailable)?;
        if !rs.mcp_apps || !self.runtime_active(id, &rs) {
            return Err(mcp_app_unavailable());
        }
        Ok(rs)
    }
}

// ---------------------------------------------------------------------------
// appError (mcp_apps.go:31).
// ---------------------------------------------------------------------------

/// Go `appError` (mcp_apps.go:31): maps an MCP-app error to the HTTP status +
/// message the handler returns. Returns the `(status, message)` pair; the
/// slice-2 handler formats it as echo's `{"message": …}` JSON body (see
/// [`crate::security::echo_http_error`]).
///
/// Go's `switch` order is preserved: unavailable → 404 (carrying the error's
/// own text), denied → 403 (fixed text), busy → 409 (ErrSessionBusy text),
/// anything else → 502.
#[allow(dead_code)] // consumed by the MCP-app handlers (slice-2 Server)
pub(crate) fn app_error(err: &Error) -> (StatusCode, String) {
    if is_mcp_app_error(err, McpAppError::Unavailable) {
        (StatusCode::NOT_FOUND, err.to_string())
    } else if matches!(err, Error::ConfirmationDenied) {
        (
            StatusCode::FORBIDDEN,
            "tool unavailable to this app".to_string(),
        )
    } else if is_session_error(err, SessionError::SessionBusy)
        || is_mcp_app_error(err, McpAppError::Busy)
    {
        (
            StatusCode::CONFLICT,
            "session is already processing a request".to_string(),
        )
    } else {
        (
            StatusCode::BAD_GATEWAY,
            "MCP app request failed".to_string(),
        )
    }
}

// ---------------------------------------------------------------------------
// Tests — port of pkg/server/mcp_apps_test.go (TestMCPAppsAPI).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;
    use axum::http::StatusCode;
    use ruagent_configload::config::{RuntimeConfig, Sources};
    use ruagent_core::tools::Tool;
    use ruagent_core::{Context, Error, Result};
    use ruagent_runtime::runtime::event::AgentContext;
    use ruagent_runtime::runtime::{
        CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
    };
    use ruagent_runtime::session::store::{InMemorySessionStore, Store};
    use ruagent_runtime::session::{Message, SharedSession};
    use serde_json::{json, Value};
    use tokio::sync::mpsc;

    use crate::seams::ServerRuntime;
    use crate::session_manager::{
        new_session_manager, ActiveRuntimes, SessionError, SessionManager, SessionManagerOpt,
    };

    use super::{
        app_error, is_mcp_app_error, mcp_app_busy, mcp_app_unavailable, with_mcp_apps, McpAppError,
        ReadResourceResult, ResourceContents,
    };

    /// Go `appRuntime` fake (mcp_apps_test.go:19): a runtime that serves MCP
    /// apps. `RunStream` emits an `MCPAppEvent` — exercised by `runAgent`
    /// (slice 2), so it is not overridden here; `ReadMCPApp` and
    /// `CallMCPAppTool` mirror the Go fake exactly.
    struct McpAppsRuntime;

    impl McpAppsRuntime {
        fn new() -> Arc<Self> {
            Arc::new(Self)
        }
    }

    #[async_trait]
    impl Runtime for McpAppsRuntime {
        fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
            CurrentAgentInfo::default()
        }
        fn current_agent_name(&self, _ctx: &Context) -> String {
            "root".to_string()
        }
        fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
            Ok(())
        }
        async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }
        async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn emit_startup_info(
            &self,
            _ctx: &Context,
            _sess: &SharedSession,
            _events: &EventSink,
        ) {
        }
        fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
        fn reset_startup_info(&self) {}
        fn run_stream(
            &self,
            _ctx: &Context,
            _sess: SharedSession,
        ) -> mpsc::UnboundedReceiver<Event> {
            let (_tx, rx) = mpsc::unbounded_channel();
            rx
        }
        async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
            Ok(Vec::new())
        }
        fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
        fn resume_elicitation(
            &self,
            _ctx: &Context,
            _action: ElicitationAction,
            _content: serde_json::Map<String, serde_json::Value>,
            _elicitation_id: Option<&str>,
        ) -> Result<()> {
            Ok(())
        }
        fn session_store(&self) -> Arc<dyn Store> {
            Arc::new(InMemorySessionStore::new())
        }
        async fn summarize(
            &self,
            _ctx: &Context,
            _sess: &SharedSession,
            _additional_prompt: &str,
            _events: &EventSink,
        ) {
        }
        async fn update_session_title(
            &self,
            _ctx: &Context,
            _sess: &SharedSession,
            _title: &str,
        ) -> Result<()> {
            Ok(())
        }
        fn close(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl ServerRuntime for McpAppsRuntime {
        /// Go `(*appRuntime).ReadMCPApp` (mcp_apps_test.go:31).
        async fn read_mcp_app(
            &self,
            _ctx: &Context,
            _sess: Option<&SharedSession>,
            app_id: &str,
        ) -> Result<ReadResourceResult> {
            Ok(ReadResourceResult {
                contents: vec![ResourceContents {
                    uri: format!("ui://{app_id}"),
                    mime_type: None,
                    text: Some("<button>Refresh</button>".to_string()),
                    blob: None,
                }],
            })
        }

        /// Go `(*appRuntime).CallMCPAppTool` (mcp_apps_test.go:36): marshals
        /// `{"app": id, "name": name, "args": args}` and emits one
        /// `MCPAppResultEvent`. Go's `json.Marshal` sorts map keys, so the
        /// result serialises as app, args, name; `preserve_order` keeps that
        /// insertion order.
        async fn call_mcp_app_tool(
            &self,
            _ctx: &Context,
            _sess: Option<&SharedSession>,
            app_id: &str,
            name: &str,
            args: serde_json::Map<String, serde_json::Value>,
        ) -> Result<mpsc::Receiver<Event>> {
            let mut result = serde_json::Map::new();
            result.insert("app".to_string(), json!(app_id));
            result.insert("args".to_string(), Value::Object(args));
            result.insert("name".to_string(), json!(name));
            let event = Event::McpAppResult {
                ctx: AgentContext::new(""),
                tool_call_id: "refresh-1".to_string(),
                result: Value::Object(result),
            };
            let (tx, rx) = mpsc::channel(1);
            let _ = tx.send(event).await;
            // tx drops at scope end → the stream closes after one event, as
            // Go's `close(stream)` does.
            Ok(rx)
        }
    }

    /// Go `newTestSessionManager` minus the pre-registered runtime: an empty
    /// manager the gating tests register runtimes into.
    async fn manager(opts: Vec<SessionManagerOpt>) -> Arc<SessionManager> {
        let store = Arc::new(InMemorySessionStore::new());
        new_session_manager(
            &Context::background(),
            Sources::new(),
            store,
            Duration::from_secs(0),
            RuntimeConfig::default(),
            opts,
        )
        .await
    }

    /// Registers `rt` under `sess_id` with the given per-session `mcpApps`
    /// flag + `closing` state (Go `activeRuntimes` fields), returning the
    /// entry so callers can assert on it.
    fn register(
        sm: &SessionManager,
        sess_id: &str,
        rt: Arc<dyn ServerRuntime>,
        mcp_apps: bool,
        closing: bool,
    ) -> Arc<ActiveRuntimes> {
        let mut rs = ActiveRuntimes::new(rt, None, None, None, None);
        Arc::get_mut(&mut rs)
            .expect("fresh runtime is uniquely owned")
            .mcp_apps = mcp_apps;
        rs.closing.store(closing, Ordering::SeqCst);
        sm.runtime_sessions
            .store(sess_id.to_string(), Arc::clone(&rs));
        rs
    }

    /// `app_runtime`'s failure as a bare `Error` — avoids `unwrap_err`, which
    /// would require `ActiveRuntimes: Debug` (it holds `Arc<dyn ServerRuntime>`).
    fn app_runtime_err(sm: &SessionManager, id: &str) -> Error {
        match sm.app_runtime(id) {
            Err(e) => e,
            Ok(_) => panic!("app_runtime({id}) unexpectedly resolved"),
        }
    }

    /// Go `WithMCPApps(true)(sm)` (mcp_apps_test.go:48): the opt sets the
    /// manager-level flag `runAgent` reads.
    #[tokio::test]
    async fn with_mcp_apps_sets_manager_flag() {
        assert!(manager(vec![with_mcp_apps(true)]).await.mcp_apps);
        assert!(!manager(vec![with_mcp_apps(false)]).await.mcp_apps);
        // Default (no opt) is off.
        assert!(!manager(Vec::new()).await.mcp_apps);
    }

    /// Go `appRuntime` (mcp_apps.go:21) gate, case for case: unregistered,
    /// flag-off, and closing entries are `ErrMCPAppUnavailable`; a flag-on,
    /// active entry resolves.
    #[tokio::test]
    async fn app_runtime_gating() {
        let sm = manager(Vec::new()).await;

        // Unregistered session → unavailable.
        assert!(is_mcp_app_error(
            &app_runtime_err(&sm, "missing"),
            McpAppError::Unavailable
        ));

        // Registered, flag off → unavailable (the runtime itself is active).
        let off = register(&sm, "off", McpAppsRuntime::new(), false, false);
        assert!(sm.runtime_active("off", &off));
        assert!(is_mcp_app_error(
            &app_runtime_err(&sm, "off"),
            McpAppError::Unavailable
        ));

        // Flag on + active → resolves.
        register(&sm, "on", McpAppsRuntime::new(), true, false);
        assert!(sm.app_runtime("on").is_ok());

        // Flag on but closing (owning view detached) → unavailable.
        register(&sm, "closing", McpAppsRuntime::new(), true, true);
        assert!(is_mcp_app_error(
            &app_runtime_err(&sm, "closing"),
            McpAppError::Unavailable
        ));
    }

    /// Go `appError` (mcp_apps.go:31), branch for branch.
    #[test]
    fn app_error_maps_statuses() {
        // ErrMCPAppUnavailable → 404 carrying the sentinel's own text.
        assert_eq!(
            app_error(&mcp_app_unavailable()),
            (StatusCode::NOT_FOUND, "MCP app unavailable".to_string())
        );
        // ErrConfirmationDenied (core sentinel) → 403, fixed text.
        assert_eq!(
            app_error(&Error::ConfirmationDenied),
            (
                StatusCode::FORBIDDEN,
                "tool unavailable to this app".to_string()
            )
        );
        // runtime.ErrMCPAppBusy → 409 with the ErrSessionBusy text.
        assert_eq!(
            app_error(&mcp_app_busy()),
            (
                StatusCode::CONFLICT,
                "session is already processing a request".to_string()
            )
        );
        // ErrSessionBusy → 409, same text.
        assert_eq!(
            app_error(&Error::Other(SessionError::SessionBusy.into())),
            (
                StatusCode::CONFLICT,
                "session is already processing a request".to_string()
            )
        );
        // Anything else → 502.
        assert_eq!(
            app_error(&Error::Other(anyhow::anyhow!("boom"))),
            (
                StatusCode::BAD_GATEWAY,
                "MCP app request failed".to_string()
            )
        );
    }

    /// Go `TestMCPAppsAPI` assertion 3 (`assert.Contains(GET resource,
    /// `"uri":"ui://board"`)`) at the capability level: `ReadMCPApp` returns
    /// the resource and serialises with the MCP wire key. The HTTP route +
    /// `Cache-Control`/`X-Content-Type-Options` headers land with the
    /// slice-2 handler.
    #[tokio::test]
    async fn read_mcp_app_returns_resource() {
        let rt = McpAppsRuntime::new();
        let result = rt
            .read_mcp_app(&Context::background(), None, "board")
            .await
            .expect("serving runtime reads the app");
        assert_eq!(result.contents.len(), 1);
        assert_eq!(result.contents[0].uri, "ui://board");
        assert_eq!(
            result.contents[0].text.as_deref(),
            Some("<button>Refresh</button>")
        );
        let json = serde_json::to_string(&result).expect("serialise");
        assert!(json.contains("\"uri\":\"ui://board\""), "{json}");
    }

    /// Go `TestMCPAppsAPI` assertion 4 (`assert.Contains(POST tools/call
    /// stream, `"type":"mcp_app_result"` + the marshalled result)`) at the
    /// capability level: `CallMCPAppTool` streams one result event whose
    /// JSON carries the `{"app","args","name}` payload. The SSE wire +
    /// `streaming.TryLock`/`unlockStream` land with the slice-2 handler.
    #[tokio::test]
    async fn call_mcp_app_tool_returns_result_event() {
        let rt = McpAppsRuntime::new();
        let args = json!({"id": 7}).as_object().expect("object").clone();
        let mut rx = rt
            .call_mcp_app_tool(&Context::background(), None, "board", "refresh", args)
            .await
            .expect("serving runtime calls the tool");

        let event = rx.recv().await.expect("one event");
        let json = serde_json::to_string(&event).expect("serialise");
        assert!(json.contains("\"type\":\"mcp_app_result\""), "{json}");
        assert!(
            json.contains(
                "\"result\":{\"app\":\"board\",\"args\":{\"id\":7},\"name\":\"refresh\"}"
            ),
            "{json}"
        );
        assert!(rx.recv().await.is_none(), "stream closes after one event");
    }

    /// Go `appRuntime`'s type assertion fails for a runtime that does not
    /// serve MCP apps → `ErrMCPAppUnavailable`. In ruagent that outcome is
    /// the [`ServerRuntime`] seam default (no override), so a runtime without
    /// the capability is unavailable.
    #[tokio::test]
    async fn capability_absent_is_unavailable() {
        struct NoMcpApps;
        #[async_trait]
        impl Runtime for NoMcpApps {
            fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
                CurrentAgentInfo::default()
            }
            fn current_agent_name(&self, _ctx: &Context) -> String {
                "root".to_string()
            }
            fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
                Ok(())
            }
            async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
                Ok(Vec::new())
            }
            async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
                Ok(())
            }
            async fn emit_startup_info(
                &self,
                _ctx: &Context,
                _sess: &SharedSession,
                _events: &EventSink,
            ) {
            }
            fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
            fn reset_startup_info(&self) {}
            fn run_stream(
                &self,
                _ctx: &Context,
                _sess: SharedSession,
            ) -> mpsc::UnboundedReceiver<Event> {
                let (_tx, rx) = mpsc::unbounded_channel();
                rx
            }
            async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
                Ok(Vec::new())
            }
            fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
            fn resume_elicitation(
                &self,
                _ctx: &Context,
                _action: ElicitationAction,
                _content: serde_json::Map<String, serde_json::Value>,
                _elicitation_id: Option<&str>,
            ) -> Result<()> {
                Ok(())
            }
            fn session_store(&self) -> Arc<dyn Store> {
                Arc::new(InMemorySessionStore::new())
            }
            async fn summarize(
                &self,
                _ctx: &Context,
                _sess: &SharedSession,
                _additional_prompt: &str,
                _events: &EventSink,
            ) {
            }
            async fn update_session_title(
                &self,
                _ctx: &Context,
                _sess: &SharedSession,
                _title: &str,
            ) -> Result<()> {
                Ok(())
            }
            fn close(&self) -> Result<()> {
                Ok(())
            }
        }
        // No `impl ServerRuntime` override → seam defaults apply.
        impl ServerRuntime for NoMcpApps {}

        let rt = NoMcpApps;
        assert!(is_mcp_app_error(
            &rt.read_mcp_app(&Context::background(), None, "board")
                .await
                .unwrap_err(),
            McpAppError::Unavailable
        ));
        assert!(is_mcp_app_error(
            &rt.call_mcp_app_tool(
                &Context::background(),
                None,
                "board",
                "refresh",
                serde_json::Map::new()
            )
            .await
            .unwrap_err(),
            McpAppError::Unavailable
        ));
    }

    /// Go `TestMCPAppsAPI` HTTP surface: the routes exist only with
    /// `WithMCPApps`, the resource GET carries the no-store/nosniff headers,
    /// and tools/call streams the result event as SSE.
    #[tokio::test]
    async fn mcp_apps_http_routes() {
        use crate::test_support::{json_request, request, send};

        let sm = manager(vec![with_mcp_apps(true)]).await;
        register(&sm, "s1", McpAppsRuntime::new(), true, false);
        let router =
            crate::routes::Server::new_with_manager(Arc::clone(&sm), String::new()).router();

        let res = tower::ServiceExt::oneshot(
            router.clone(),
            request("GET", "/api/sessions/s1/mcp-apps/board/resource"),
        )
        .await
        .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["cache-control"], "no-store");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("\"uri\":\"ui://board\""));

        let (status, body) = send(
            &router,
            json_request(
                "POST",
                "/api/sessions/s1/mcp-apps/board/tools/call",
                json!({"name": "refresh", "arguments": {"id": 7}}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"type\":\"mcp_app_result\""), "{body}");

        // A blank tool name is a 400; an unknown session a 404.
        let (status, _) = send(
            &router,
            json_request(
                "POST",
                "/api/sessions/s1/mcp-apps/board/tools/call",
                json!({"name": " "}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(
            &router,
            request("GET", "/api/sessions/nope/mcp-apps/board/resource"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Without WithMCPApps the routes are not registered.
        let plain = manager(Vec::new()).await;
        register(&plain, "s1", McpAppsRuntime::new(), true, false);
        let router = crate::routes::Server::new_with_manager(plain, String::new()).router();
        let (status, _) = send(
            &router,
            request("GET", "/api/sessions/s1/mcp-apps/board/resource"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
