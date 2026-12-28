//! Ports of `describe_test.go`, `mcp_test.go`, `reconnect_test.go`,
//! `tools_changed_test.go`, `connection_lifetime_test.go` and `mcp_race_test.go`.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use futures::future::BoxFuture;
use pretty_assertions::assert_eq;
use rmcp::model::{CallToolResult, InitializeResult, Prompt, ServerCapabilities};
use ruagent_core::tools::NoopRuntime;
use ruagent_tools::capabilities::Named;
use ruagent_tools::lifecycle::{Backoff, State};
use ruagent_tools::startable::{StartableOpts, StartableToolSet};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::client::NotificationHandler;

type CallFn = Arc<
    dyn Fn(Context, CallToolRequestParams) -> BoxFuture<'static, lifecycle::Result<CallToolResult>>
        + Send
        + Sync,
>;
type ListFn = Arc<
    dyn Fn(Context) -> BoxFuture<'static, lifecycle::Result<Vec<rmcp::model::Tool>>> + Send + Sync,
>;
type InitFn = Arc<dyn Fn(Context) -> BoxFuture<'static, lifecycle::Result<()>> + Send + Sync>;

/// Go `mockMCPClient` + `reconnectableMockClient` + `failingInitClient`.
#[derive(Default)]
struct Mock {
    call: Option<CallFn>,
    list: Option<ListFn>,
    init: Option<InitFn>,
    init_calls: AtomicUsize,
    wait: Mutex<Option<CancellationToken>>,
    /// Without it Wait returns immediately (Go `mockMCPClient`).
    blocking_wait: bool,
    tool_handler: Mutex<Option<NotificationHandler>>,
    prompt_handler: Mutex<Option<NotificationHandler>>,
    closes: AtomicUsize,
}

fn ok_text(t: &str) -> CallToolResult {
    serde_json::from_value(serde_json::json!({"content": [{"type": "text", "text": t}]})).unwrap()
}

fn mcp_tool(name: &str) -> rmcp::model::Tool {
    serde_json::from_value(serde_json::json!({"name": name, "inputSchema": {"type": "object"}}))
        .unwrap()
}

#[async_trait]
impl McpClient for Mock {
    async fn initialize(&self, ctx: &Context) -> lifecycle::Result<InitializeResult> {
        self.init_calls.fetch_add(1, SeqCst);
        if let Some(f) = &self.init {
            f(ctx.clone()).await?;
        }
        if self.blocking_wait {
            *self.wait.lock().unwrap() = Some(CancellationToken::new());
        }
        Ok(InitializeResult::new(ServerCapabilities::default()).with_instructions("be nice"))
    }
    async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<rmcp::model::Tool>> {
        match &self.list {
            Some(f) => f(ctx.clone()).await,
            None => Ok(vec![]),
        }
    }
    async fn call_tool(
        &self,
        ctx: &Context,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        (self.call.as_ref().expect("call fn"))(ctx.clone(), params).await
    }
    async fn list_prompts(&self, _: &Context) -> lifecycle::Result<Vec<Prompt>> {
        Ok(vec![])
    }
    async fn get_prompt(
        &self,
        _: &Context,
        _: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult> {
        Ok(serde_json::from_value(serde_json::json!({"messages": []})).unwrap())
    }
    fn set_elicitation_handler(&self, _: Option<ElicitationHandler>) {}
    fn set_oauth_success_handler(&self, _: Option<OAuthSuccessHandler>) {}
    fn set_tool_list_changed_handler(&self, h: Option<NotificationHandler>) {
        *self.tool_handler.lock().unwrap() = h;
    }
    fn set_prompt_list_changed_handler(&self, h: Option<NotificationHandler>) {
        *self.prompt_handler.lock().unwrap() = h;
    }
    fn server_address(&self) -> String {
        "mock://test".into()
    }
    async fn wait(&self) -> Option<lifecycle::Error> {
        if !self.blocking_wait {
            return None;
        }
        let tok = self.wait.lock().unwrap().clone();
        match tok {
            Some(t) => t.cancelled().await,
            None => std::future::pending().await,
        }
        None
    }
    async fn close(&self, _: &Context) -> lifecycle::Result<()> {
        self.closes.fetch_add(1, SeqCst);
        if let Some(t) = self.wait.lock().unwrap().as_ref() {
            t.cancel();
        }
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn test_toolset(name: &str, mock: Mock) -> (Arc<Toolset>, Arc<Mock>) {
    test_toolset_with(name, mock, Policy::default())
}

fn test_toolset_with(name: &str, mock: Mock, policy: Policy) -> (Arc<Toolset>, Arc<Mock>) {
    let mock = Arc::new(mock);
    (
        Toolset::with_client(name, "test", "", mock.clone(), policy),
        mock,
    )
}

fn call(name: &str, args: &str) -> ToolCall {
    ToolCall::function("1", name, args)
}

fn ctx() -> Context {
    Context::background()
}

fn capture_call(captured: Arc<Mutex<Option<CallToolRequestParams>>>) -> CallFn {
    Arc::new(move |_, p| {
        *captured.lock().unwrap() = Some(p);
        Box::pin(async { Ok(ok_text("ok")) })
    })
}

// ---- describe_test.go ----

#[test]
fn describe_stdio() {
    let ts = Toolset::new_command(
        "",
        "python",
        vec!["-m".into(), "mcp_server".into()],
        vec![],
        "",
        None,
    );
    assert_eq!(ts.describe(), "mcp(stdio cmd=python args_len=2)");
}

#[test]
fn describe_stdio_no_args() {
    let ts = Toolset::new_command("", "my-server", vec![], vec![], "", None);
    assert_eq!(ts.describe(), "mcp(stdio cmd=my-server)");
}

#[test]
fn describe_remote_rows() {
    assert_eq!(
        build_remote_description("http://example.com:8443/mcp/v1?key=secret", "sse"),
        "mcp(remote host=example.com:8443 transport=sse)"
    );
    assert_eq!(
        build_remote_description("https://api.example.com/mcp", "streamable"),
        "mcp(remote host=api.example.com transport=streamable)"
    );
    assert_eq!(
        build_remote_description("://bad-url", "sse"),
        "mcp(remote transport=sse)"
    );
}

#[test]
fn name_prefers_configured_name_and_falls_back_to_description() {
    let ts = Toolset::new_command(
        "github",
        "docker",
        vec!["mcp".into(), "gateway".into()],
        vec![],
        "",
        None,
    );
    assert_eq!(Named::name(&*ts), "github");
    let ts = Toolset::new_command("", "python", vec![], vec![], "", None);
    assert_eq!(Named::name(&*ts), "mcp(stdio cmd=python)");
}

#[test]
fn kind_and_working_dir() {
    let stdio = Toolset::new_command("", "python", vec![], vec![], "/srv", None);
    assert_eq!(stdio.kind(), "MCP");
    assert_eq!(stdio.working_dir(), "/srv");
    let remote = Toolset::new_remote(
        "",
        "https://example.com/mcp",
        "streamable",
        BTreeMap::new(),
        false,
        None,
        None,
        None,
    );
    assert_eq!(remote.kind(), "Remote MCP");
    assert_eq!(remote.working_dir(), "");
    assert_eq!(remote.log_id(), "example.com");
}

// ---- mcp_test.go ----

#[tokio::test]
async fn remote_toolset_log_id_never_exposes_credentials() {
    let secret = "audit-secret-value";
    let ts = Toolset::new_remote(
        "test",
        &format!("https://user:{secret}@example.com/mcp?api_key={secret}"),
        "streamable",
        BTreeMap::from([("Authorization".to_string(), format!("Bearer {secret}"))]),
        false,
        None,
        None,
        None,
    );
    assert_eq!(ts.log_id(), "example.com");
    assert!(!ts.describe().contains(secret));
}

#[tokio::test]
async fn tools_and_call_tool_round_trip() {
    let rows = [
        ("github-official", "get_issue", "github-official_get_issue"),
        ("my-mcp", "do_thing", "my-mcp_do_thing"),
        ("", "do_thing", "do_thing"),
        ("github", "github_status", "github_github_status"),
    ];
    for (ts_name, server_name, want) in rows {
        let captured = Arc::new(Mutex::new(None));
        let server_name_owned = server_name.to_string();
        let (ts, _) = test_toolset(
            ts_name,
            Mock {
                call: Some(capture_call(captured.clone())),
                list: Some(Arc::new(move |_| {
                    let n = server_name_owned.clone();
                    Box::pin(async move { Ok(vec![mcp_tool(&n)]) })
                })),
                ..Default::default()
            },
        );
        ts.mark_started_for_testing();
        let exposed = ts.list_tools(&ctx()).await.unwrap();
        assert_eq!(exposed.len(), 1);
        assert_eq!(exposed[0].name, want);
        assert_eq!(exposed[0].category, "mcp");
        let h = exposed[0].handler.clone().unwrap();
        h.call(&ctx(), &call(&exposed[0].name, "{}"), &NoopRuntime)
            .await
            .unwrap();
        assert_eq!(
            captured.lock().unwrap().as_ref().unwrap().name,
            server_name,
            "{ts_name}"
        );
    }
}

#[tokio::test]
async fn call_tool_strips_toolset_name_prefix() {
    let rows = [
        ("github", "github_get_issue", "get_issue"),
        ("github-official", "github-official_get_issue", "get_issue"),
        ("github", "github_github_get_issue", "github_get_issue"),
        ("github", "get_issue", "get_issue"),
        ("", "get_issue", "get_issue"),
    ];
    for (ts_name, called, want) in rows {
        let captured = Arc::new(Mutex::new(None));
        let (ts, _) = test_toolset(
            ts_name,
            Mock {
                call: Some(capture_call(captured.clone())),
                ..Default::default()
            },
        );
        ts.mark_started_for_testing();
        ts.call_tool(&ctx(), &call(called, "{}")).await.unwrap();
        assert_eq!(captured.lock().unwrap().as_ref().unwrap().name, want);
    }
}

#[tokio::test]
async fn call_tool_strips_null_arguments() {
    let rows = [
        (r#"{"dir": null, "pattern": null}"#, serde_json::json!({})),
        (
            r#"{"dir": ".", "pattern": null, "extra": "value"}"#,
            serde_json::json!({"dir": ".", "extra": "value"}),
        ),
        ("{}", serde_json::json!({})),
        ("", serde_json::json!({})),
    ];
    for (args, want) in rows {
        let captured = Arc::new(Mutex::new(None));
        let (ts, _) = test_toolset(
            "test",
            Mock {
                call: Some(capture_call(captured.clone())),
                ..Default::default()
            },
        );
        ts.mark_started_for_testing();
        let r = ts
            .call_tool(&ctx(), &call("test_tool", args))
            .await
            .unwrap();
        assert_eq!(r.output, "ok");
        let got = captured
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .arguments
            .clone()
            .unwrap();
        assert_eq!(serde_json::Value::Object(got), want, "{args}");
    }
}

#[tokio::test]
async fn call_tool_rejects_bad_arguments() {
    let (ts, _) = test_toolset(
        "t",
        Mock {
            call: Some(capture_call(Arc::default())),
            ..Default::default()
        },
    );
    ts.mark_started_for_testing();
    for (args, msg) in [
        ("{not json", "failed to parse tool arguments:"),
        (
            r#"{"a":1} {"b":2}"#,
            "unexpected trailing data after JSON object",
        ),
        ("[1,2]", "expected a JSON object"),
    ] {
        let e = ts.call_tool(&ctx(), &call("t_x", args)).await.unwrap_err();
        assert!(e.to_string().contains(msg), "{args}: {e}");
    }
}

// Adapted TestCallToolPreservesLargeIntegers: u64/i64 precision survives.
#[tokio::test]
async fn call_tool_preserves_large_integers() {
    let captured = Arc::new(Mutex::new(None));
    let (ts, _) = test_toolset(
        "db",
        Mock {
            call: Some(capture_call(captured.clone())),
            ..Default::default()
        },
    );
    ts.mark_started_for_testing();
    ts.call_tool(
        &ctx(),
        &call(
            "db_lookup",
            r#"{"id": 9007199254740993, "nested": {"snowflake": 1234567890123456789, "ids": [9007199254740995]}, "optional": null}"#,
        ),
    )
    .await
    .unwrap();
    let args =
        serde_json::to_string(&captured.lock().unwrap().as_ref().unwrap().arguments).unwrap();
    assert!(args.contains("9007199254740993"), "{args}");
    assert!(args.contains("1234567890123456789"));
    assert!(args.contains("9007199254740995"));
    assert!(!args.contains("optional"));
}

fn session_missing() -> lifecycle::Error {
    lifecycle::Error::wrap(
        Sentinel::SessionMissing,
        lifecycle::Error::msg("tools/call"),
    )
}

#[tokio::test(start_paused = true)]
async fn call_tool_recovers_from_session_missing() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (ts, _) = test_toolset(
        "test-server",
        Mock {
            blocking_wait: true,
            call: Some(Arc::new(move |_, _| {
                let n = c.fetch_add(1, SeqCst) + 1;
                Box::pin(async move {
                    if n == 1 {
                        Err(session_missing())
                    } else {
                        Ok(ok_text("recovered"))
                    }
                })
            })),
            ..Default::default()
        },
    );
    ts.start(&ctx()).await.unwrap();
    let r = ts
        .call_tool(&ctx(), &call("test_tool", r#"{"key": "value"}"#))
        .await
        .unwrap();
    assert_eq!(r.output, "recovered");
    assert_eq!(calls.load(SeqCst), 2, "1 failed + 1 retry");
    ts.stop(&ctx()).await.unwrap();
}

fn hang_until_cancelled() -> CallFn {
    Arc::new(|c, _| {
        Box::pin(async move {
            c.cancelled().await;
            Err(lifecycle::Error::canceled())
        })
    })
}

#[tokio::test(start_paused = true)]
async fn call_tool_timeout_fires() {
    let policy = Policy {
        call_timeout: Duration::from_millis(50),
        ..Default::default()
    };
    let (ts, _) = test_toolset_with(
        "test-server",
        Mock {
            call: Some(hang_until_cancelled()),
            ..Default::default()
        },
        policy,
    );
    ts.mark_started_for_testing();
    let start = tokio::time::Instant::now();
    let e = ts
        .call_tool(&ctx(), &call("test_tool", "{}"))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::CallTimeout(ref d) if d == "50ms"), "{e}");
    assert!(e.to_string().contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(
        ts.state().state,
        State::READY,
        "call_timeout must not disturb lifecycle state"
    );
}

#[tokio::test]
async fn call_tool_no_timeout_when_unset() {
    let (ts, _) = test_toolset(
        "t",
        Mock {
            call: Some(capture_call(Arc::default())),
            ..Default::default()
        },
    );
    assert_eq!(ts.call_timeout(), Duration::ZERO);
    ts.mark_started_for_testing();
    assert_eq!(
        ts.call_tool(&ctx(), &call("t_x", "{}"))
            .await
            .unwrap()
            .output,
        "ok"
    );
}

#[tokio::test(start_paused = true)]
async fn call_tool_parent_cancel_wins_over_timeout() {
    let policy = Policy {
        call_timeout: Duration::from_secs(3600),
        ..Default::default()
    };
    let started = CancellationToken::new();
    let s = started.clone();
    let call_fn: CallFn = Arc::new(move |c, _| {
        let s = s.clone();
        Box::pin(async move {
            s.cancel();
            c.cancelled().await;
            Err(lifecycle::Error::canceled())
        })
    });
    let (ts, _) = test_toolset_with(
        "t",
        Mock {
            call: Some(call_fn),
            ..Default::default()
        },
        policy,
    );
    ts.mark_started_for_testing();
    let parent = ctx().child();
    let p = parent.clone();
    tokio::spawn(async move {
        started.cancelled().await;
        p.cancel.cancel();
    });
    let e = ts.call_tool(&parent, &call("t_x", "{}")).await.unwrap_err();
    assert!(
        matches!(e, Error::Cancelled),
        "a parent cancel must not be a call_timeout: {e}"
    );
}

#[tokio::test(start_paused = true)]
async fn call_tool_timeout_covers_reconnect_retry() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let inits = Arc::new(AtomicUsize::new(0));
    let i = inits.clone();
    let policy = Policy {
        call_timeout: Duration::from_millis(50),
        ..Default::default()
    };
    let (ts, _) = test_toolset_with(
        "t",
        Mock {
            blocking_wait: true,
            call: Some(Arc::new(move |_, _| {
                c.fetch_add(1, SeqCst);
                Box::pin(async { Err(session_missing()) })
            })),
            init: Some(Arc::new(move |_| {
                let n = i.fetch_add(1, SeqCst);
                Box::pin(async move {
                    if n > 0 {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                    Ok(())
                })
            })),
            ..Default::default()
        },
        policy,
    );
    ts.start(&ctx()).await.unwrap();
    let start = tokio::time::Instant::now();
    let e = ts.call_tool(&ctx(), &call("t_x", "{}")).await.unwrap_err();
    assert!(matches!(e, Error::CallTimeout(_)), "{e}");
    assert!(start.elapsed() < SESSION_MISSING_RETRY_TIMEOUT);
    assert!(calls.load(SeqCst) >= 1);
    ts.stop(&ctx()).await.unwrap();
}

#[test]
fn constructors_set_call_timeout_from_policy() {
    let p = |s| {
        Some(Policy {
            call_timeout: Duration::from_secs(s),
            ..Default::default()
        })
    };
    assert_eq!(
        Toolset::new_command("t", "gopls", vec![], vec![], "", p(42)).call_timeout(),
        Duration::from_secs(42)
    );
    assert_eq!(
        Toolset::new_remote(
            "t",
            "https://example.com",
            "streamable",
            BTreeMap::new(),
            false,
            None,
            None,
            p(7)
        )
        .call_timeout(),
        Duration::from_secs(7)
    );
    assert_eq!(
        Toolset::new_command("t", "gopls", vec![], vec![], "", None).call_timeout(),
        Duration::ZERO
    );
}

#[test]
fn remote_policy_rows() {
    let p = |r| Policy {
        restart: r,
        ..Default::default()
    };
    assert_eq!(
        remote_policy(p(Restart::OnFailure)).restart,
        Restart::Always
    );
    assert_eq!(remote_policy(p(Restart::Never)).restart, Restart::Never);
    assert_eq!(remote_policy(p(Restart::Always)).restart, Restart::Always);
}

#[tokio::test]
async fn remote_toolset_reconnects_after_clean_close() {
    let policy = Policy {
        restart: Restart::Always,
        backoff: Backoff {
            initial: Duration::from_millis(1),
            max: Duration::from_millis(2),
            multiplier: 2.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let (ts, mock) = test_toolset_with(
        "test-remote",
        Mock {
            blocking_wait: true,
            list: Some(Arc::new(|_| Box::pin(async { Ok(vec![mcp_tool("ping")]) }))),
            ..Default::default()
        },
        policy,
    );
    ts.start(&ctx()).await.unwrap();
    assert!(ts.is_started());
    mock.close(&ctx()).await.unwrap();
    let mut ok = false;
    for _ in 0..200 {
        if mock.init_calls.load(SeqCst) >= 2 && ts.is_started() {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ok, "remote toolset did not reconnect after clean close");
    let tools = ts.list_tools(&ctx()).await.unwrap();
    assert_eq!(tools[0].name, "test-remote_ping");
    ts.stop(&ctx()).await.unwrap();
}

#[test]
fn merge_child_env_toolset_env_wins() {
    std::env::set_var("RUAGENT_ENV_PRECEDENCE_PROBE", "host");
    let env = merge_child_env(vec!["RUAGENT_ENV_PRECEDENCE_PROBE=toolset".into()]);
    let got: Vec<_> = env
        .iter()
        .filter(|e| e.starts_with("RUAGENT_ENV_PRECEDENCE_PROBE="))
        .collect();
    assert_eq!(got.len(), 2);
    assert_eq!(got[1], "RUAGENT_ENV_PRECEDENCE_PROBE=toolset");
}

#[test]
fn go_duration_format() {
    assert_eq!(go_duration(Duration::from_millis(50)), "50ms");
    assert_eq!(go_duration(Duration::from_secs(42)), "42s");
    assert_eq!(go_duration(Duration::from_secs(90)), "1m30s");
    assert_eq!(go_duration(Duration::from_secs(3600)), "1h0m0s");
    assert_eq!(go_duration(Duration::from_millis(1500)), "1.5s");
}

#[tokio::test]
async fn not_started_toolset_refuses_listing() {
    let (ts, _) = test_toolset("t", Mock::default());
    let e = ts.list_tools(&ctx()).await.unwrap_err();
    assert!(e.to_string().contains("toolset not started"), "{e}");
    assert!(ts.list_prompts(&ctx()).await.is_err());
    assert!(ts.get_prompt(&ctx(), "p", BTreeMap::new()).await.is_err());
}

// ---- reconnect_test.go ----

fn failing_init(err: fn() -> lifecycle::Error, fails: usize) -> Mock {
    let left = Arc::new(AtomicUsize::new(fails));
    Mock {
        blocking_wait: true,
        list: Some(Arc::new(|_| Box::pin(async { Ok(vec![mcp_tool("ping")]) }))),
        init: Some(Arc::new(move |_| {
            let left = left.clone();
            Box::pin(async move {
                if left.load(SeqCst) > 0 {
                    left.fetch_sub(1, SeqCst);
                    return Err(err());
                }
                Ok(())
            })
        })),
        ..Default::default()
    }
}

fn eof() -> lifecycle::Error {
    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "EOF").into()
}

fn not_found() -> lifecycle::Error {
    lifecycle::Error::context(
        "start command",
        std::io::Error::new(std::io::ErrorKind::NotFound, "executable file not found").into(),
    )
}

fn is_unavailable(e: &Error) -> bool {
    ruagent_tools::errors::find::<lifecycle::Error>(e)
        .is_some_and(|l| l.is(Sentinel::ServerUnavailable))
}

#[tokio::test]
async fn start_returns_error_when_server_unavailable() {
    for err in [eof as fn() -> lifecycle::Error, not_found] {
        let (ts, _) = test_toolset("test-stdio", failing_init(err, 1));
        let e = ts.start(&ctx()).await.unwrap_err();
        assert!(is_unavailable(&e), "{e}");
        assert!(!ts.is_started());
    }
}

// Go TestRemoteStartRetriesWhenUnavailable: the remote toolset runs the same
// mock path as stdio — unavailable server ⇒ unavailable error, un-started.
#[tokio::test]
async fn remote_start_returns_error_when_unavailable() {
    let (ts, _) = test_toolset("test-remote", failing_init(eof, 1));
    let e = ts.start(&ctx()).await.unwrap_err();
    assert!(is_unavailable(&e), "{e}");
    assert!(
        !ts.is_started(),
        "remote toolset must not be marked as started when server is unavailable"
    );
}

#[tokio::test]
async fn lazy_retry_succeeds_when_binary_appears() {
    let (ts, _) = test_toolset("test-stdio", failing_init(eof, 1));
    assert!(is_unavailable(&ts.start(&ctx()).await.unwrap_err()));
    ts.start(&ctx()).await.unwrap();
    assert!(ts.is_started());
    let tools = ts.list_tools(&ctx()).await.unwrap();
    assert_eq!(tools[0].name, "test-stdio_ping");
    ts.stop(&ctx()).await.unwrap();
}

#[tokio::test]
async fn startable_tool_set_retry_across_turns() {
    let (ts, _) = test_toolset("retry-test", failing_init(not_found, 3));
    let s = StartableToolSet::new(ts.clone(), StartableOpts::default());
    for turn in 1..=3 {
        assert!(s.start(&ctx()).await.is_err(), "turn {turn}");
        assert!(!s.is_started().await);
    }
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(
        ts.list_tools(&ctx()).await.unwrap()[0].name,
        "retry-test_ping"
    );
    s.stop(&ctx()).await.unwrap();
}

#[tokio::test]
async fn auth_failures_are_permanent_and_others_wrapped() {
    fn auth() -> lifecycle::Error {
        lifecycle::Error::msg("401: invalid_token")
    }
    let (ts, _) = test_toolset("t", failing_init(auth, 1));
    let e = ts.start(&ctx()).await.unwrap_err();
    let l = ruagent_tools::errors::find::<lifecycle::Error>(&e).unwrap();
    assert!(l.is(Sentinel::AuthRequired), "{e}");
    fn other() -> lifecycle::Error {
        lifecycle::Error::msg("boom")
    }
    let (ts, _) = test_toolset("t", failing_init(other, 1));
    assert_eq!(
        ts.start(&ctx()).await.unwrap_err().to_string(),
        "failed to initialize MCP client: boom"
    );
}

#[tokio::test]
async fn instructions_come_from_initialize() {
    let (ts, _) = test_toolset(
        "t",
        Mock {
            blocking_wait: true,
            ..Default::default()
        },
    );
    ts.start(&ctx()).await.unwrap();
    assert_eq!(ts.instructions(), "be nice");
    ts.stop(&ctx()).await.unwrap();
}

// ---- tools_changed_test.go ----

#[tokio::test]
async fn refresh_tool_cache_notifies_subscribers() {
    let (ts, _) = test_toolset("test", Mock::default());
    ts.mark_started_for_testing();
    let first = Arc::new(AtomicUsize::new(0));
    let second = Arc::new(AtomicUsize::new(0));
    let (f, s) = (first.clone(), second.clone());
    let unsub = ts.subscribe_tools_changed(Arc::new(move || {
        f.fetch_add(1, SeqCst);
    }));
    let _keep = ts.subscribe_tools_changed(Arc::new(move || {
        s.fetch_add(1, SeqCst);
    }));
    ts.refresh_tool_cache(&ctx()).await;
    unsub();
    ts.refresh_tool_cache(&ctx()).await;
    assert_eq!(first.load(SeqCst), 1);
    assert_eq!(second.load(SeqCst), 2);
}

#[tokio::test]
async fn tools_are_cached_until_notification() {
    let lists = Arc::new(AtomicUsize::new(0));
    let l = lists.clone();
    let (ts, mock) = test_toolset(
        "t",
        Mock {
            blocking_wait: true,
            list: Some(Arc::new(move |_| {
                l.fetch_add(1, SeqCst);
                Box::pin(async { Ok(vec![mcp_tool("a")]) })
            })),
            ..Default::default()
        },
    );
    ts.start(&ctx()).await.unwrap();
    ts.list_tools(&ctx()).await.unwrap();
    ts.list_tools(&ctx()).await.unwrap();
    assert_eq!(lists.load(SeqCst), 1);
    let changed = Arc::new(tokio::sync::Notify::new());
    let n = changed.clone();
    let _u = ts.subscribe_tools_changed(Arc::new(move || n.notify_one()));
    let h = mock.tool_handler.lock().unwrap().clone().unwrap();
    h();
    changed.notified().await;
    assert_eq!(lists.load(SeqCst), 2, "notification refreshes eagerly");
    ts.list_tools(&ctx()).await.unwrap();
    assert_eq!(lists.load(SeqCst), 2, "refreshed list is cached");
    ts.stop(&ctx()).await.unwrap();
}

// ---- connection_lifetime_test.go ----

#[tokio::test]
async fn connection_close_cancels_refreshes_and_not_newer_connection() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Context>();
    let (ts, mock) = test_toolset(
        "test",
        Mock {
            list: Some(Arc::new(move |c: Context| {
                let tx = tx.clone();
                Box::pin(async move {
                    tx.send(c.clone()).unwrap();
                    c.cancelled().await;
                    Err(lifecycle::Error::canceled())
                })
            })),
            ..Default::default()
        },
    );
    ts.mark_started_for_testing();
    let connector = ClientConnector {
        ts: Arc::downgrade(&ts),
    };
    let first = connector.connect(ctx()).await.unwrap();
    let old_tools = mock.tool_handler.lock().unwrap().clone().unwrap();
    old_tools();
    let tool_ctx = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let second = connector.connect(ctx()).await.unwrap();
    let newer = ts.st.lock().unwrap().refresh_ctx.clone().unwrap();
    first.close(&ctx()).await.unwrap();
    assert!(tool_ctx.is_cancelled());
    assert!(!newer.is_cancelled());
    let generation = ts.st.lock().unwrap().cache_gen;
    old_tools();
    assert_eq!(
        ts.st.lock().unwrap().cache_gen,
        generation,
        "stale handler must be a no-op"
    );
    second.close(&ctx()).await.unwrap();
    assert!(newer.is_cancelled());
}

// ---- mcp_race_test.go ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instructions_concurrent() {
    let (ts, _) = test_toolset("t", Mock::default());
    ts.st.lock().unwrap().instructions = "initial".into();
    let mut hs = Vec::new();
    for _ in 0..100 {
        let a = ts.clone();
        hs.push(tokio::spawn(async move {
            a.st.lock().unwrap().instructions = "updated".into();
        }));
        let b = ts.clone();
        hs.push(tokio::spawn(async move {
            let _ = b.instructions();
        }));
    }
    for h in hs {
        h.await.unwrap();
    }
    assert_eq!(ts.instructions(), "updated");
}

#[test]
fn connection_error_classification() {
    assert!(is_connection_error(&session_missing()));
    assert!(is_connection_error(&eof()));
    assert!(is_connection_error(&lifecycle::Error::msg(
        "write: broken pipe"
    )));
    assert!(!is_connection_error(&lifecycle::Error::msg(
        "tool exploded"
    )));
}
