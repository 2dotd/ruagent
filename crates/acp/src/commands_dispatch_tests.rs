//! Important-path ports of docker-agent `pkg/acp/commands_test.go`:
//! literal command expansion, unsupported-command rejection, agent
//! switching, `/usage` and `/compact`. A child of `prompt_tests` to share
//! its fixtures.

use std::collections::HashMap;

use base64::Engine;
use ruagent_config::types::{Command, Commands};

use super::*;

type Summary = Arc<dyn Fn(&SharedSession, &str, &EventSink) + Send + Sync>;

/// Go `commandRuntime` (commands_test.go:38): per-agent command maps,
/// run/tool-list counters and an optional `Summarize` body.
#[derive(Default)]
struct CmdRuntime {
    current: Mutex<String>,
    commands: HashMap<String, Commands>,
    runs: AtomicI64,
    tool_lists: AtomicI64,
    summary: Option<Summary>,
}

fn cmd(instruction: &str, agent: &str, url: &str) -> Command {
    Command {
        instruction: instruction.into(),
        agent: agent.into(),
        url: url.into(),
        ..Default::default()
    }
}

fn commands(entries: &[(&str, Command)]) -> Commands {
    Commands(
        entries
            .iter()
            .map(|(name, cmd)| (name.to_string(), cmd.clone()))
            .collect(),
    )
}

impl CmdRuntime {
    fn new(agents: Vec<(&str, Commands)>) -> Self {
        Self {
            current: Mutex::new("root".into()),
            commands: agents
                .into_iter()
                .map(|(name, cmds)| (name.to_string(), cmds))
                .collect(),
            ..Default::default()
        }
    }

    fn current(&self) -> String {
        self.current.lock().unwrap().clone()
    }
}

#[async_trait]
impl Runtime for CmdRuntime {
    fn current_agent_info(&self, _: &Context) -> CurrentAgentInfo {
        let current = self.current();
        CurrentAgentInfo {
            commands: self.commands.get(&current).cloned().unwrap_or_default(),
            name: current,
            ..Default::default()
        }
    }
    fn current_agent_name(&self, _: &Context) -> String {
        self.current()
    }
    fn set_current_agent(&self, _: &Context, name: &str) -> ruagent_core::Result<()> {
        if !self.commands.contains_key(name) {
            return Err(ruagent_core::Error::Other(anyhow::anyhow!("unknown agent")));
        }
        *self.current.lock().unwrap() = name.to_string();
        Ok(())
    }
    async fn current_agent_tools(&self, _: &Context) -> ruagent_core::Result<Vec<Tool>> {
        self.tool_lists.fetch_add(1, Ordering::SeqCst);
        Err(ruagent_core::Error::Other(anyhow::anyhow!(
            "command discovery must not start tools"
        )))
    }
    async fn restart_toolset(&self, _: &Context, _: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _: &Context, _: &SharedSession, _: &EventSink) {}
    fn emit_agent_info(&self, _: &Context, _: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _: &Context, _: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        mpsc::unbounded_channel().1
    }
    async fn run(&self, _: &Context, _: SharedSession) -> ruagent_core::Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _: &Context, _: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _: &Context,
        _: ElicitationAction,
        _: serde_json::Map<String, Value>,
        _: Option<&str>,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _: &Context,
        sess: &SharedSession,
        instruction: &str,
        sink: &EventSink,
    ) {
        if let Some(summary) = &self.summary {
            summary(sess, instruction, sink);
        }
    }
    async fn update_session_title(
        &self,
        _: &Context,
        _: &SharedSession,
        _: &str,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
}

/// Every outbound line until the stream goes quiet, joined.
async fn drain_output(fx: &mut RunAgentFixture) -> String {
    let mut out = Vec::new();
    while let Ok(Some(line)) = tokio::time::timeout(QUIET_TIMEOUT, fx.lines.recv()).await {
        out.push(line);
    }
    out.join("\n")
}

fn blocks_request(prompt: Vec<ContentBlock>) -> PromptRequest {
    PromptRequest {
        prompt: Some(prompt),
        ..prompt_request("")
    }
}

/// Go `TestPromptDispatchesLiteralCommandPreservingContent`
/// (commands_test.go:94): leading text blocks form the command; the
/// expansion keeps the trailing blocks as attachments.
#[tokio::test]
async fn prompt_dispatches_literal_command_preserving_content() {
    let rt = Arc::new(CmdRuntime::new(vec![(
        "root",
        commands(&[("explain", cmd("Explain carefully", "", ""))]),
    )]));
    let (agent, s, _fx) = new_prompt_test_agent(rt.clone());
    let png = crate::sdk::helpers::image_block(
        base64::engine::general_purpose::STANDARD.encode(tiny_png()),
        "image/png",
    );
    let response = agent
        .prompt(
            Context::background(),
            blocks_request(vec![
                text_block("/ex"),
                text_block("plain argument ${literal}"),
                png,
                text_block("after image"),
            ]),
        )
        .await
        .expect("prompt");
    assert_eq!(response.stop_reason, StopReason::end_turn());
    assert_eq!(rt.runs.load(Ordering::SeqCst), 1);
    let messages = s.shared_session.read().unwrap().own_messages().to_vec();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].message.content,
        "Explain carefully argument ${literal}after image"
    );
    assert_eq!(messages[0].message.multi_content.len(), 3);
    assert_eq!(rt.tool_lists.load(Ordering::SeqCst), 0);
}

fn tiny_png() -> Vec<u8> {
    let img = image::RgbaImage::new(1, 1);
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageOutputFormat::Png)
        .unwrap();
    out.into_inner()
}

/// Go `TestCommandsRejectUnsupportedWithoutSideEffects`
/// (commands_test.go:125): -32602, no run, no agent switch, history kept.
#[tokio::test]
async fn commands_reject_unsupported_without_side_effects() {
    for input in [
        "/new",
        "/usage argument",
        "/script",
        "/bang",
        "/backtick",
        "/url",
        "/missing-agent",
    ] {
        let rt = Arc::new(CmdRuntime::new(vec![(
            "root",
            commands(&[
                ("script", cmd("${shell({cmd: 'bad'})}", "", "")),
                ("bang", cmd("!shell(cmd=bad)", "", "")),
                ("backtick", cmd("!`bad`", "", "")),
                ("url", cmd("", "", "https://example.com")),
                ("missing-agent", cmd("", "missing", "")),
            ]),
        )]));
        let (agent, s, _fx) = new_prompt_test_agent(rt.clone());
        s.shared_session
            .write()
            .unwrap()
            .add_message(Message::user("existing history"));
        let err = agent
            .prompt(Context::background(), prompt_request(input))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602, "{input}: {err}");
        assert_eq!(rt.runs.load(Ordering::SeqCst), 0, "{input}");
        assert_eq!(rt.current(), "root", "{input}");
        assert_eq!(user_messages(&s), ["existing history"], "{input}");
    }
}

/// Go `TestAgentSwitchCommandUsesOriginalDefinition`
/// (commands_test.go:169): the switch runs no turn; a switching command
/// expands the definition of the agent it was invoked from; unknown
/// commands are plain prompts.
#[tokio::test]
async fn agent_switch_command_uses_original_definition() {
    let rt = Arc::new(CmdRuntime::new(vec![
        (
            "root",
            commands(&[
                ("switch", cmd("", "worker", "")),
                ("review", cmd("Review from root", "worker", "")),
            ]),
        ),
        (
            "worker",
            commands(&[("review", cmd("Wrong definition", "", ""))]),
        ),
    ]));
    let (agent, s, mut fx) = new_prompt_test_agent(rt.clone());
    agent
        .prompt(Context::background(), prompt_request("/switch"))
        .await
        .expect("switch");
    assert_eq!(rt.current(), "worker");
    assert_eq!(rt.runs.load(Ordering::SeqCst), 0);
    assert!(user_messages(&s).is_empty());
    assert!(drain_output(&mut fx).await.contains("Wrong definition"));
    *rt.current.lock().unwrap() = "root".into();
    agent
        .prompt(Context::background(), prompt_request("/review changes"))
        .await
        .expect("review");
    assert_eq!(rt.current(), "worker");
    assert_eq!(user_messages(&s), ["Review from root changes"]);
    agent
        .prompt(Context::background(), prompt_request("/unknown text"))
        .await
        .expect("unknown");
    assert_eq!(
        user_messages(&s),
        ["Review from root changes", "/unknown text"]
    );
}

/// Go `TestCompactCommandOutcomes` (commands_test.go:213): child-scoped
/// errors are ignored; applied/skipped/veto end the turn with a message,
/// failed/error fail it; no model turn either way.
#[tokio::test]
async fn compact_command_outcomes() {
    for outcome in ["applied", "skipped", "failed", "veto", "error"] {
        let summary: Summary = Arc::new(move |sess, instruction, sink| {
            assert_eq!(instruction, "focus on changes");
            let sid = sess.read().unwrap().id.clone();
            sink.emit(Event::error_for_session("child", "", "not root failure"));
            match outcome {
                "veto" => {}
                "error" => sink.emit(Event::error_for_session(&sid, "", "compaction failed")),
                _ => sink.emit(Event::session_compaction(
                    &sid,
                    "completed",
                    outcome,
                    "root",
                )),
            }
        });
        let rt = Arc::new(CmdRuntime {
            summary: Some(summary),
            ..CmdRuntime::new(vec![("root", Commands::default())])
        });
        let (agent, s, mut fx) = new_prompt_test_agent(rt.clone());
        s.shared_session
            .write()
            .unwrap()
            .add_message(Message::user("history"));
        let result = agent
            .prompt(
                Context::background(),
                prompt_request("/compact focus on changes"),
            )
            .await;
        if outcome == "failed" || outcome == "error" {
            assert!(result.is_err(), "{outcome}");
        } else {
            let response = result.unwrap_or_else(|e| panic!("{outcome}: {e}"));
            assert_eq!(response.stop_reason, StopReason::end_turn());
            let want = if outcome == "applied" {
                "Session history compacted."
            } else {
                "Compaction skipped."
            };
            assert!(drain_output(&mut fx).await.contains(want), "{outcome}");
        }
        assert_eq!(rt.runs.load(Ordering::SeqCst), 0, "{outcome}");
        assert_eq!(user_messages(&s), ["history"], "{outcome}");
    }
}

/// Edge: `/usage` reports without a model turn or history change.
#[tokio::test]
async fn usage_command_does_not_change_history() {
    let rt = Arc::new(CmdRuntime::new(vec![("root", Commands::default())]));
    let (agent, s, mut fx) = new_prompt_test_agent(rt.clone());
    agent
        .prompt(Context::background(), prompt_request("/usage"))
        .await
        .expect("usage");
    assert_eq!(rt.runs.load(Ordering::SeqCst), 0);
    assert!(user_messages(&s).is_empty());
    let out = drain_output(&mut fx).await;
    assert!(out.contains("context limit unknown"), "{out}");
}
