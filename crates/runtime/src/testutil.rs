//! Test fakes ported from docker-agent `pkg/runtime/runtime_test.go`
//! (`mockStream`, `streamBuilder`, `mockProvider`, `queueProvider`,
//! `stubToolSet`). Public so downstream crates can reuse them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::{
    FinishReason, Message, MessageDelta, MessageStreamChoice, MessageStreamResponse, Usage,
};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::{
    FunctionCall, Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet,
};
use ruagent_core::{Context, Error, Result};

/// One scripted chunk: a response, an error, or a stall (for idle tests).
///
/// `Resp` is boxed: `MessageStreamResponse` is ~272 bytes and `Chunk` flows
/// through every scripted-stream test (clippy::large_enum_variant).
#[derive(Debug, Clone)]
pub enum Chunk {
    Resp(Box<MessageStreamResponse>),
    Err(String),
    Stall(Duration),
}

#[derive(Debug, Clone, Default)]
pub struct StreamBuilder {
    chunks: Vec<Chunk>,
}

fn choice(delta: MessageDelta, finish: Option<FinishReason>) -> MessageStreamResponse {
    MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            index: 0,
            delta,
            finish_reason: finish,
        }],
        ..Default::default()
    }
}

fn resp(r: MessageStreamResponse) -> Chunk {
    Chunk::Resp(Box::new(r))
}

impl StreamBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn add_content(mut self, c: &str) -> Self {
        self.chunks.push(resp(choice(
            MessageDelta {
                content: c.into(),
                ..Default::default()
            },
            None,
        )));
        self
    }
    pub fn add_reasoning(mut self, c: &str) -> Self {
        self.chunks.push(resp(choice(
            MessageDelta {
                reasoning_content: c.into(),
                ..Default::default()
            },
            None,
        )));
        self
    }
    pub fn add_tool_call_name(mut self, id: &str, name: &str) -> Self {
        let tc = ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: String::new(),
            },
            ..Default::default()
        };
        self.chunks.push(resp(choice(
            MessageDelta {
                tool_calls: vec![tc],
                ..Default::default()
            },
            None,
        )));
        self
    }
    pub fn add_tool_call_arguments(mut self, id: &str, args: &str) -> Self {
        let tc = ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: String::new(),
                arguments: args.into(),
            },
            ..Default::default()
        };
        self.chunks.push(resp(choice(
            MessageDelta {
                tool_calls: vec![tc],
                ..Default::default()
            },
            None,
        )));
        self
    }
    pub fn add_tool_call_with_stop(mut self, id: &str, name: &str, args: &str) -> Self {
        let mut r = choice(
            MessageDelta {
                tool_calls: vec![ToolCall::function(id, name, args)],
                ..Default::default()
            },
            Some(FinishReason::Stop),
        );
        r.usage = Some(Usage {
            input_tokens: 1,
            output_tokens: 1,
            ..Default::default()
        });
        self.chunks.push(resp(r));
        self
    }
    pub fn add_finish(mut self, reason: FinishReason, input: i64, output: i64) -> Self {
        let mut r = choice(MessageDelta::default(), Some(reason));
        r.usage = Some(Usage {
            input_tokens: input,
            output_tokens: output,
            ..Default::default()
        });
        self.chunks.push(resp(r));
        self
    }
    pub fn add_stop_with_usage(self, input: i64, output: i64) -> Self {
        self.add_finish(FinishReason::Stop, input, output)
    }
    pub fn add_length_with_usage(self, input: i64, output: i64) -> Self {
        self.add_finish(FinishReason::Length, input, output)
    }
    pub fn add_tool_call_stop_with_usage(self, input: i64, output: i64) -> Self {
        self.add_finish(FinishReason::ToolCalls, input, output)
    }
    pub fn add_refusal(mut self) -> Self {
        let mut r = choice(MessageDelta::default(), Some(FinishReason::Refusal));
        r.usage = Some(Usage {
            input_tokens: 1,
            ..Default::default()
        });
        self.chunks.push(resp(r));
        self
    }
    pub fn add_content_with_finish(mut self, c: &str, reason: FinishReason) -> Self {
        self.chunks.push(resp(choice(
            MessageDelta {
                content: c.into(),
                ..Default::default()
            },
            Some(reason),
        )));
        self
    }
    pub fn add_raw(mut self, r: MessageStreamResponse) -> Self {
        self.chunks.push(resp(r));
        self
    }
    pub fn add_error(mut self, msg: &str) -> Self {
        self.chunks.push(Chunk::Err(msg.into()));
        self
    }
    pub fn add_stall(mut self, d: Duration) -> Self {
        self.chunks.push(Chunk::Stall(d));
        self
    }
    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }
    pub fn build(self) -> MessageStream {
        futures::stream::iter(self.chunks)
            .then(|c| async move {
                match c {
                    Chunk::Resp(r) => Some(Ok(*r)),
                    Chunk::Err(e) => Some(Err(Error::Provider(e))),
                    Chunk::Stall(d) => {
                        tokio::time::sleep(d).await;
                        None
                    }
                }
            })
            .filter_map(|x| async move { x })
            .boxed()
    }
}

/// Scripted outcome for one `create_chat_completion_stream` call.
#[derive(Clone)]
pub enum Script {
    Stream(StreamBuilder),
    Fail(Arc<dyn Fn() -> Error + Send + Sync>),
}

impl Script {
    pub fn fail_with(f: impl Fn() -> Error + Send + Sync + 'static) -> Self {
        Script::Fail(Arc::new(f))
    }
}

/// `mockProvider` + `queueProvider`: pops one script per call; when exhausted
/// it repeats the last script (or yields an empty stream).
pub struct FakeProvider {
    id: ModelId,
    scripts: Mutex<VecDeque<Script>>,
    last: Mutex<Option<Script>>,
    pub calls: Mutex<Vec<Vec<Message>>>,
    pub tools_seen: Mutex<Vec<Vec<Tool>>>,
}

impl FakeProvider {
    pub fn new(id: &str) -> Arc<Self> {
        Self::with_scripts(id, Vec::new())
    }
    pub fn with_stream(id: &str, s: StreamBuilder) -> Arc<Self> {
        Self::with_scripts(id, vec![Script::Stream(s)])
    }
    pub fn with_scripts(id: &str, scripts: Vec<Script>) -> Arc<Self> {
        Arc::new(Self {
            id: ModelId::parse(id).unwrap_or_default(),
            scripts: Mutex::new(scripts.into()),
            last: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
            tools_seen: Mutex::new(Vec::new()),
        })
    }
    pub fn failing(id: &str, msg: &'static str) -> Arc<Self> {
        Self::with_scripts(
            id,
            vec![Script::fail_with(move || Error::Provider(msg.into()))],
        )
    }
    pub fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl Provider for FakeProvider {
    fn id(&self) -> ModelId {
        self.id.clone()
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        self.calls.lock().unwrap().push(messages.to_vec());
        self.tools_seen.lock().unwrap().push(tools.to_vec());
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let next = self.scripts.lock().unwrap().pop_front();
        let script = match next {
            Some(s) => {
                *self.last.lock().unwrap() = Some(s.clone());
                Some(s)
            }
            None => self.last.lock().unwrap().clone(),
        };
        match script {
            Some(Script::Stream(b)) => Ok(b.build()),
            Some(Script::Fail(f)) => Err(f()),
            None => Ok(StreamBuilder::new().build()),
        }
    }
}

/// `stubToolSet`: fixed tools or a listing error.
pub struct StaticToolSet {
    tools: Vec<Tool>,
    err: Option<String>,
}

impl StaticToolSet {
    pub fn new(tools: Vec<Tool>) -> Arc<Self> {
        Arc::new(Self { tools, err: None })
    }
    pub fn failing(msg: &str) -> Arc<Self> {
        Arc::new(Self {
            tools: Vec::new(),
            err: Some(msg.into()),
        })
    }
}

#[async_trait]
impl ToolSet for StaticToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        match &self.err {
            Some(e) => Err(Error::Provider(e.clone())),
            None => Ok(self.tools.clone()),
        }
    }
}

type HandlerFn = dyn Fn(&ToolCall) -> Result<ToolCallResult> + Send + Sync;

/// Handler backed by a closure, with an optional delay that honours cancellation.
pub struct FnHandler {
    f: Box<HandlerFn>,
    delay: Duration,
    pub calls: Mutex<Vec<ToolCall>>,
}

impl FnHandler {
    pub fn new(
        f: impl Fn(&ToolCall) -> Result<ToolCallResult> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            f: Box::new(f),
            delay: Duration::ZERO,
            calls: Mutex::new(Vec::new()),
        })
    }
    pub fn slow(
        delay: Duration,
        f: impl Fn(&ToolCall) -> Result<ToolCallResult> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            f: Box::new(f),
            delay,
            calls: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl ToolHandler for FnHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        self.calls.lock().unwrap().push(call.clone());
        if !self.delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(self.delay) => {}
                _ = ctx.cancelled() => return Err(Error::Cancelled),
            }
        }
        (self.f)(call)
    }
}

/// A tool with a handler; `read_only` marks it auto-approvable.
pub fn tool_with_handler(name: &str, read_only: bool, h: Arc<dyn ToolHandler>) -> Tool {
    let mut t = Tool {
        name: name.into(),
        handler: Some(h),
        ..Default::default()
    };
    if read_only {
        t.annotations.read_only_hint = Some(true);
    }
    t
}
