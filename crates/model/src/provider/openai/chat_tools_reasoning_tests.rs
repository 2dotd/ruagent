//! Ports of the Chat Completions reasoning-effort × tools gate tests
//! (`chat_tools_reasoning_test.go`, docker/docker-agent#4162): gpt-5.4+
//! rejects an explicit `reasoning_effort` alongside function tools on Chat
//! Completions, so forcing such a model onto Chat Completions (api_type
//! override) with tools and a thinking_budget must drop the field and warn
//! once — while generations below gpt-5.4 (and none-effort-capable gpt-6
//! models) keep the existing behaviour.

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfigExt, ThinkingBudget};
use crate::provider::options;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::Message;
use ruagent_core::tools::Tool;
use ruagent_core::provider::Provider;
use serde_json::json;
use std::cell::RefCell;
use std::sync::Arc;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Go `toolsForReasoningTest`: a minimal single-tool request, enough to
/// exercise the tools-present branch without schema-conversion edge cases.
fn tools_for_reasoning_test() -> Vec<Tool> {
    vec![Tool {
        name: "get_time".into(),
        description: "get the time".into(),
        parameters: json!({"type": "object", "properties": {}}),
        ..Default::default()
    }]
}

thread_local! {
    static LOG_LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct LineCollector<'a>(&'a mut String);

impl Visit for LineCollector<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;
        let _ = write!(self.0, "{}={:?} ", field.name(), value);
    }
}

/// Records WARN+ events from the openai provider module as `field=value`
/// strings, into a per-thread buffer (the default subscriber is thread-local,
/// so each [`LogGuard`] installs this on its own test thread — mirroring Go's
/// per-test logger swap without the process-global races).
#[derive(Clone, Default)]
struct LogCapture;

impl Subscriber for LogCapture {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::always()
    }
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // Go's slog handler runs at LevelWarn: only WARN and ERROR. tracing's
        // Level ordering is by verbosity (ERROR < WARN < INFO < DEBUG <
        // TRACE), so "severity WARN and above" is `level <= WARN`. The cached
        // callsite Interest is `always`, so this is advisory; `event` filters
        // by level for real.
        metadata.level() <= &tracing::Level::WARN
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        // Go's slog buffer only ever sees what the application logs at WARN+
        // severity (tracing orders Level by verbosity: ERROR < WARN < INFO <
        // DEBUG < TRACE). The Rust HTTP stack warns through tracing too
        // (hyper pool "add idle connection" etc.), so restrict the capture to
        // the openai provider module to keep the assertions meaningful.
        if event.metadata().level() > &tracing::Level::WARN
            || !event.metadata().target().starts_with("ruagent_model::provider::openai")
        {
            return;
        }
        LOG_LINES.with(|lines| {
            let mut line = String::new();
            event.record(&mut LineCollector(&mut line));
            lines.borrow_mut().push(line);
        });
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// Installs the capture as this thread's default tracing subscriber for the
/// test's duration (Go's `slog.SetDefault` + `t.Cleanup` restore). Rust's
/// default subscriber is thread-local with a restoring guard, so each test
/// thread installs its own — no global-swap races. Creating the dispatch also
/// rebuilds the process-wide callsite interest cache, so a gate `warn!` whose
/// callsite was previously cached against the empty default becomes enabled.
struct LogGuard {
    _subscriber: tracing::subscriber::DefaultGuard,
}

impl LogGuard {
    fn start() -> Self {
        LOG_LINES.with(|lines| lines.borrow_mut().clear());
        Self {
            _subscriber: tracing::subscriber::set_default(LogCapture),
        }
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        LOG_LINES.with(|lines| lines.borrow_mut().clear());
    }
}

fn captured_logs() -> String {
    LOG_LINES.with(|lines| lines.borrow().join("\n"))
}

/// Go `captureRequestBody`: a mock server capturing the POSTed body, answered
/// with a minimal valid SSE stream so the request stream can be drained.
fn sse_ok() -> ResponseTemplate {
    let chunk = json!({"id": "1", "object": "chat.completion.chunk", "model": "m", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]});
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(format!("data: {chunk}\n\ndata: [DONE]\n\n"))
}

fn cfg_for(srv: &MockServer, provider: &str, model: &str) -> ModelConfig {
    let mut cfg = ModelConfig::new(provider, model);
    cfg.base_url = srv.uri();
    cfg.token_key = "MY_TOKEN".into();
    // Force Chat Completions even for a model that would otherwise
    // auto-select the Responses API.
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    cfg
}

fn env_provider() -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new([("MY_TOKEN", "secret")]))
}

/// Go `chatCompletionsReasoningEffortField` / `chatCompletionsRequest`: drives
/// a Chat Completions request for model with tools against the mock server and
/// returns the captured request body as JSON.
async fn chat_completions_request(
    srv: &MockServer,
    cfg: ModelConfig,
    tool_list: &[Tool],
    opts: Vec<Opt>,
) -> serde_json::Value {
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(sse_ok())
        .expect(1)
        .mount(srv)
        .await;
    let client = Client::new(&Context::background(), cfg, env_provider(), opts)
        .await
        .unwrap();
    let stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], tool_list)
        .await
        .unwrap();
    for chunk in stream.collect::<Vec<_>>().await {
        chunk.unwrap();
    }
    let requests = srv.received_requests().await.unwrap();
    let body = requests.last().unwrap().body.clone();
    serde_json::from_slice(&body).unwrap()
}

/// Go `TestChatCompletions_DropsReasoningEffortWithTools`: the regression test
/// for docker/docker-agent#4162 — a tools request forced onto Chat
/// Completions for a rejecting model (gpt-6-astra) with a thinking_budget must
/// drop `reasoning_effort` and WARN once so the drop is diagnosable.
///
/// Go marks this test non-parallel (it swaps the process-global logger); the
/// Rust capture is a thread-local guard, so parallel tests cannot interfere.
#[tokio::test]
async fn test_chat_completions_drops_reasoning_effort_with_tools() {
    let _guard = LogGuard::start();
    let srv = MockServer::start().await;
    let mut cfg = cfg_for(&srv, "openai", "gpt-6-astra");
    cfg.thinking_budget = Some(ThinkingBudget::effort("high"));

    let req = chat_completions_request(&srv, cfg, &tools_for_reasoning_test(), vec![]).await;

    assert!(
        req.get("reasoning_effort").is_none(),
        "reasoning_effort must be dropped when tools force a model rejecting it onto Chat Completions"
    );
    let logs = captured_logs();
    assert!(
        logs.contains("dropping reasoning_effort"),
        "warn must report the drop, got: {logs}"
    );
    assert!(
        logs.contains("gpt-6-astra"),
        "warn must name the model, got: {logs}"
    );
}

/// Go `TestChatCompletions_DropsReasoningEffortWithTools_GPT54Boundary`: the
/// exact minor-version boundary (gpt-5.4) where OpenAI started rejecting an
/// explicit reasoning_effort with tools.
///
/// Carries the LogGuard (asserting nothing) so this test can never be the
/// first to reach the gate's `warn!` callsite while no capturing subscriber
/// is active — see the LogGuard docs. Every test that can reach the gate
/// starts the guard for the same reason.
#[tokio::test]
async fn test_chat_completions_drops_reasoning_effort_with_tools_gpt54_boundary() {
    let _guard = LogGuard::start();
    let srv = MockServer::start().await;
    let mut cfg = cfg_for(&srv, "openai", "gpt-5.4");
    cfg.thinking_budget = Some(ThinkingBudget::effort("high"));

    let req = chat_completions_request(&srv, cfg, &tools_for_reasoning_test(), vec![]).await;

    assert!(req.get("reasoning_effort").is_none());
    assert!(req.get("tools").is_some());
}

/// Go `TestChatCompletions_KeepsReasoningEffortWithoutTools`: the control case
/// — with no tools, the existing thinking_budget behaviour is unaffected.
#[tokio::test]
async fn test_chat_completions_keeps_reasoning_effort_without_tools() {
    let srv = MockServer::start().await;
    let mut cfg = cfg_for(&srv, "openai", "gpt-6-astra");
    cfg.thinking_budget = Some(ThinkingBudget::effort("high"));

    let req = chat_completions_request(&srv, cfg, &[], vec![]).await;

    assert_eq!(req["reasoning_effort"], json!("high"));
}

/// Go `TestChatCompletions_KeepsReasoningEffortWithTools_BelowGPT54`: the
/// OpenAI generations below the gpt-5.4 boundary (bare gpt-5, and the
/// o-series, which is not a "gpt-" id at all) still accept an explicit
/// reasoning_effort together with tools, so the gate must not fire.
#[tokio::test]
async fn test_chat_completions_keeps_reasoning_effort_with_tools_below_gpt54() {
    for model in ["gpt-5", "gpt-5.2", "o3-mini"] {
        let srv = MockServer::start().await;
        let mut cfg = cfg_for(&srv, "openai", model);
        cfg.thinking_budget = Some(ThinkingBudget::effort("high"));

        let req = chat_completions_request(&srv, cfg, &tools_for_reasoning_test(), vec![]).await;

        assert_eq!(
            req["reasoning_effort"],
            json!("high"),
            "gate must not fire below the gpt-5.4 boundary ({model})"
        );
    }
}

/// Go `TestChatCompletions_NoWarnWhenNothingWasGoingToBeSent`: when tools
/// force a rejecting model onto Chat Completions but no thinking_budget is
/// configured and NoThinking() is not set, nothing was about to be sent, so
/// the WARN must not fire.
#[tokio::test]
async fn test_chat_completions_no_warn_when_nothing_was_going_to_be_sent() {
    let _guard = LogGuard::start();
    let srv = MockServer::start().await;
    let cfg = cfg_for(&srv, "openai", "gpt-6-astra");

    let req = chat_completions_request(&srv, cfg, &tools_for_reasoning_test(), vec![]).await;

    assert!(req.get("reasoning_effort").is_none());
    let logs = captured_logs();
    assert!(
        logs.is_empty(),
        "nothing was going to be sent, so there is nothing to warn about, got: {logs}"
    );
}

/// Go `TestChatCompletions_DropsReasoningEffortWithTools_OverridesNoThinking`:
/// the tools+reject case must take priority over NoThinking() too, not just
/// over an explicit ThinkingBudget.
#[tokio::test]
async fn test_chat_completions_drops_reasoning_effort_with_tools_overrides_no_thinking() {
    let _guard = LogGuard::start();
    let srv = MockServer::start().await;
    let cfg = cfg_for(&srv, "openai", "gpt-6-astra");

    let req = chat_completions_request(&srv, cfg, &tools_for_reasoning_test(), vec![options::with_no_thinking()]).await;

    assert!(
        req.get("reasoning_effort").is_none(),
        "the tools+reject gate must win over NoThinking(), not just over an explicit ThinkingBudget"
    );
    let logs = captured_logs();
    assert!(
        logs.contains("dropping reasoning_effort"),
        "NoThinking() was about to send an effort, so the drop must be reported, got: {logs}"
    );
}

/// Go `TestChatCompletions_ToolsWithNoneEffort`: the full provider × model ×
/// setting matrix — "none" effort (or NoThinking) only survives on genuine
/// OpenAI generations that support chat tools with none effort; everything
/// else drops the field.
///
/// Carries the LogGuard for the callsite-caching reason documented on
/// `test_chat_completions_drops_reasoning_effort_with_tools_gpt54_boundary`
/// (the drop rows here reach the gate's `warn!`), though it asserts no logs.
#[tokio::test]
async fn test_chat_completions_tools_with_none_effort() {
    let _guard = LogGuard::start();
    for (provider, model, allowed) in [
        ("openai", "gpt-6-sol", true),
        ("openai", "gpt-6-luna", true),
        ("vercel", "openai/gpt-6-sol-2026-09-22", true),
        ("vercel", "openai/gpt-6-luna-2026-09-22", true),
        ("openai", "gpt-6-astra", false),
        ("openai", "gpt-5.6", false),
        ("openai", "gpt-6-sol-pro", false),
        ("openai", "gpt-6-luna-2026-02-30", false),
        ("xai", "gpt-6-sol", false),
        ("mistral", "gpt-6-luna", false),
    ] {
        for (effort, no_thinking) in [
            (Some("none"), false),
            (Some("NONE"), false),
            (None, true),
            (Some("high"), true),
            (Some("high"), false),
            (None, false),
        ] {
            let label = format!("{provider}/{model}/{}/no_thinking={no_thinking}", effort.unwrap_or(""));
            let srv = MockServer::start().await;
            let mut cfg = cfg_for(&srv, provider, model);
            if let Some(effort) = effort {
                cfg.thinking_budget = Some(ThinkingBudget::effort(effort));
            }
            let opts = if no_thinking {
                vec![options::with_no_thinking()]
            } else {
                vec![]
            };

            let req = chat_completions_request(&srv, cfg, &tools_for_reasoning_test(), opts).await;

            assert!(req.get("tools").is_some(), "{label}: tools must be sent");
            if allowed && (no_thinking || effort == Some("none") || effort == Some("NONE")) {
                assert_eq!(req["reasoning_effort"], json!("none"), "{label}");
            } else {
                assert!(
                    req.get("reasoning_effort").is_none(),
                    "{label}: reasoning_effort must be dropped"
                );
            }
        }
    }
}
