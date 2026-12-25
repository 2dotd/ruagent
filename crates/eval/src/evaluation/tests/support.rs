//! Shared fakes standing in for the Go tests' mock CLI (`testdata/cli`),
//! `replayProvider`, `replayEvaluator` and environment providers.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::FutureExt;
use ruagent_config::latest::{EvaluatorConfig, ModelConfig};
use ruagent_core::chat::{Message, MessageDelta, MessageStreamChoice, MessageStreamResponse};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_model::config::environment as model_env;
use ruagent_model::provider::options::{self, Opt};
use ruagent_model::provider::{Config as ModelBaseConfig, Factory, ModelProvider, Registry};
use ruagent_platform::environment::{MapEnvProvider, Provider as EnvProvider};
use serde_json::Value;

use crate::evaluation::*;

/// Converts a `json!` object literal into an [`Event`].
pub fn ev(v: Value) -> Event {
    match v {
        Value::Object(m) => m,
        other => panic!("event must be an object, got {other}"),
    }
}

pub fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// A writer whose contents tests can read back.
#[derive(Clone, Default)]
pub struct Buf(pub Arc<Mutex<String>>);

impl Buf {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
    pub fn shared(&self) -> SharedWriter {
        Arc::new(self.clone())
    }
}

impl Writer for Buf {
    fn write_str(&self, s: &str) {
        self.0.lock().unwrap().push_str(s);
    }
}

type Responder = dyn Fn(&Command) -> Result<CommandOutput, CommandError> + Send + Sync;
type Hook = dyn Fn(&Context, &Command) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync;

/// Recording [`CommandRunner`]: stores every command and answers from a
/// closure (the Go tests' fake CLI scripts).
#[derive(Clone)]
pub struct FakeRunner {
    pub calls: Arc<Mutex<Vec<Command>>>,
    respond: Arc<Responder>,
    hook: Option<Arc<Hook>>,
}

impl FakeRunner {
    pub fn new(
        respond: impl Fn(&Command) -> Result<CommandOutput, CommandError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Arc::default(),
            respond: Arc::new(respond),
            hook: None,
        }
    }

    /// Answers every command with `stdout` and exit code 0.
    pub fn stdout(stdout: &str) -> Self {
        let out = stdout.to_string();
        Self::new(move |_| Ok(ok(&out)))
    }

    /// Runs `hook` before answering (e.g. to block until cancellation).
    pub fn with_hook<F, Fut>(mut self, hook: F) -> Self
    where
        F: Fn(Context, Command) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.hook = Some(Arc::new(move |ctx, cmd| hook(ctx.clone(), cmd.clone()).boxed()));
        self
    }

    pub fn calls(&self) -> Vec<Command> {
        self.calls.lock().unwrap().clone()
    }

    pub fn arc(&self) -> Arc<dyn CommandRunner> {
        Arc::new(self.clone())
    }
}

pub fn ok(stdout: &str) -> CommandOutput {
    CommandOutput {
        stdout: stdout.as_bytes().to_vec(),
        code: Some(0),
        ..Default::default()
    }
}

pub fn exit(code: i32, stderr: &str) -> CommandOutput {
    CommandOutput {
        stderr: stderr.as_bytes().to_vec(),
        code: Some(code),
        ..Default::default()
    }
}

#[async_trait]
impl CommandRunner for FakeRunner {
    async fn run(&self, ctx: &Context, cmd: Command) -> Result<CommandOutput, CommandError> {
        self.calls.lock().unwrap().push(cmd.clone());
        if let Some(h) = &self.hook {
            h(ctx, &cmd).await;
        }
        (self.respond)(&cmd)
    }
}

/// Go `writeFakeContainerRuntime` + `agent_choice` output.
pub fn agent_choice_runner(content: &str) -> FakeRunner {
    FakeRunner::stdout(&format!(
        "{}\n",
        serde_json::json!({"type": "agent_choice", "content": content})
    ))
}

pub fn run_config(runner: &FakeRunner) -> RuntimeConfig {
    RuntimeConfig {
        command_runner: Some(runner.arc()),
        env_provider: Some(Arc::new(MapEnvProvider::new(Vec::<(String, String)>::new()))),
        ..Default::default()
    }
}

pub fn map_env(pairs: &[(&str, &str)]) -> Arc<dyn EnvProvider> {
    Arc::new(MapEnvProvider::new(
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())),
    ))
}

/// Go `replayProvider`: each call streams the next scripted response list.
pub struct ReplayProvider {
    streams: Mutex<Vec<Vec<MessageStreamResponse>>>,
}

impl ReplayProvider {
    pub fn new(streams: Vec<Vec<MessageStreamResponse>>) -> Arc<Self> {
        Arc::new(Self {
            streams: Mutex::new(streams),
        })
    }

    pub fn content(text: &str) -> Arc<Self> {
        Self::new(vec![vec![MessageStreamResponse {
            choices: vec![MessageStreamChoice {
                delta: MessageDelta {
                    content: text.into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        }]])
    }
}

#[async_trait]
impl Provider for ReplayProvider {
    fn id(&self) -> ModelId {
        ModelId::new("test", "model")
    }

    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[Message],
        _: &[Tool],
    ) -> ruagent_core::Result<MessageStream> {
        let mut streams = self.streams.lock().unwrap();
        let next = if streams.is_empty() {
            Vec::new()
        } else {
            streams.remove(0)
        };
        Ok(Box::pin(futures::stream::iter(next.into_iter().map(Ok))))
    }
}

/// Go `replayEvaluator`.
pub struct FnEvaluator<F>(pub F);

#[async_trait]
impl<F> Evaluator for FnEvaluator<F>
where
    F: Fn(&Context, Value) -> crate::evaluation::Result<Option<EvaluatorResult>> + Send + Sync,
{
    async fn evaluate(
        &self,
        ctx: &Context,
        state: Value,
    ) -> crate::evaluation::Result<Option<EvaluatorResult>> {
        (self.0)(ctx, state)
    }
}

pub fn boolean(p: f64) -> Option<EvaluatorResult> {
    Some(EvaluatorResult {
        kind: "boolean".into(),
        probability: Some(p),
    })
}

/// Records the evaluator configs/options it was asked to build and answers
/// with a fixed probability (stands in for `evaluator/provider` + httptest).
pub struct FakeEvaluatorFactory {
    pub probability: f64,
    pub seen: Mutex<Vec<(EvaluatorConfig, EvaluatorOptions)>>,
    pub calls: Arc<Mutex<Vec<Value>>>,
}

impl FakeEvaluatorFactory {
    pub fn new(probability: f64) -> Arc<Self> {
        Arc::new(Self {
            probability,
            seen: Mutex::new(Vec::new()),
            calls: Arc::default(),
        })
    }
}

#[async_trait]
impl EvaluatorFactory for FakeEvaluatorFactory {
    async fn new_evaluator(
        &self,
        _: &Context,
        cfg: &EvaluatorConfig,
        _: Arc<dyn EnvProvider>,
        opts: &EvaluatorOptions,
    ) -> crate::evaluation::Result<Arc<dyn Evaluator>> {
        self.seen.lock().unwrap().push((cfg.clone(), opts.clone()));
        let p = self.probability;
        let calls = self.calls.clone();
        Ok(Arc::new(FnEvaluator(move |_: &Context, state: Value| {
            calls.lock().unwrap().push(state);
            Ok(boolean(p))
        })))
    }
}

/// A [`ModelProvider`] built by [`fake_registry`].
pub struct FakeModel {
    cfg: ModelBaseConfig,
}

#[async_trait]
impl Provider for FakeModel {
    fn id(&self) -> ModelId {
        ModelId::new(&self.cfg.model_config.provider, &self.cfg.model_config.model)
    }
    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[Message],
        _: &[Tool],
    ) -> ruagent_core::Result<MessageStream> {
        Ok(Box::pin(futures::stream::empty()))
    }
}

impl ModelProvider for FakeModel {
    fn base_config(&self) -> &ModelBaseConfig {
        &self.cfg
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// What a [`fake_registry`] factory observed.
#[derive(Debug, Clone, Default)]
pub struct SeenModel {
    pub provider: String,
    pub model: String,
    pub structured_output: Option<String>,
    pub gateway: String,
}

/// A registry whose factories require `<PROVIDER>_API_KEY` like the real
/// providers, recording each construction.
pub fn fake_registry(providers: &[&str], seen: Arc<Mutex<Vec<SeenModel>>>) -> Arc<Registry> {
    let mut factories: HashMap<String, Factory> = HashMap::new();
    for p in providers {
        let seen = seen.clone();
        let key = format!("{}_API_KEY", p.to_uppercase());
        let factory: Factory = Arc::new(
            move |_ctx: Context, cfg: ModelConfig, env: Arc<dyn model_env::Provider>, opts: Vec<Opt>| {
                let seen = seen.clone();
                let key = key.clone();
                async move {
                    if env.get(&key).await.is_none() {
                        return Err(ruagent_core::Error::Provider(format!(
                            "{key} environment variable is required"
                        )));
                    }
                    let applied = options::apply(&opts);
                    seen.lock().unwrap().push(SeenModel {
                        provider: cfg.provider.clone(),
                        model: cfg.model.clone(),
                        structured_output: applied.structured_output().map(|s| s.name.clone()),
                        gateway: applied.gateway().to_string(),
                    });
                    let base = ModelBaseConfig::new(cfg, options::apply(&opts), env, "");
                    Ok(Box::new(FakeModel { cfg: base }) as Box<dyn ModelProvider>)
                }
                .boxed()
            },
        );
        factories.insert(p.to_string(), factory);
    }
    Registry::new(factories)
}

/// Writes `files` (name → content) into a fresh temp dir.
pub fn temp_dir_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in files {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }
    dir
}

pub fn path_str(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

/// `latest::Config` with only evaluators/providers set (it has private fields,
/// so struct-update syntax is unavailable).
pub fn agent_config(
    evaluators: &[(&str, ruagent_config::latest::EvaluatorConfig)],
    providers: &[(&str, ruagent_config::latest::ProviderConfig)],
) -> ruagent_config::latest::Config {
    let mut c = ruagent_config::latest::Config::default();
    c.evaluators = evaluators.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    c.providers = providers.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    c
}

/// Go `budgetStopText`.
pub const BUDGET_STOP_TEXT: &str =
    "Execution stopped after reaching the configured budget.max_cost limit (used $0.03 of $0.03).";

/// Go `stopMessagePayload`.
pub fn stop_message_payload(agent: &str, content: &str) -> Value {
    serde_json::json!({
        "agent_name": agent,
        "message": {"role": "assistant", "content": content, "created_at": "2024-01-15T10:30:01Z"},
    })
}

/// Go `budgetExceededTestEventWithoutStop`.
pub fn budget_exceeded_without_stop() -> Event {
    ev(serde_json::json!({
        "type": "budget_exceeded",
        "session_id": "sess-1",
        "agent_name": "root",
        "timestamp": "2024-01-15T10:30:00Z",
        "budget": "run",
        "limit": "max_cost",
        "used": "$0.03",
        "max": "$0.03",
        "config_path": "budget.max_cost",
        "message": BUDGET_STOP_TEXT,
    }))
}

/// Go `budgetExceededTestEvent`.
pub fn budget_exceeded() -> Event {
    let mut e = budget_exceeded_without_stop();
    e.insert("stop_message".into(), stop_message_payload("root", BUDGET_STOP_TEXT));
    e
}

/// Go `messageAddedTestEvent`: a foreign full-payload message_added event.
pub fn message_added(session_id: &str, agent: &str, content: &str) -> Event {
    ev(serde_json::json!({
        "type": "message_added",
        "session_id": session_id,
        "agent_name": agent,
        "timestamp": "2024-01-15T10:30:01Z",
        "message": stop_message_payload(agent, content),
    }))
}
