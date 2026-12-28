//! Tests for the non-TUI runner: printer (Go `printer.go` formatting) and
//! message preparation (Go `runner.go` `PrepareUserMessage*` + the
//! `pkg/runtime/commands.go` lookup/resolve core).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_config::types::{Command, Commands};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result as CoreResult};
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message as SessionMessage, SharedSession};
use tokio::sync::mpsc;

use super::prepare::{
    create_user_message_with_attachment, lookup_session_command, parse_attach_command,
    prepare_user_message, resolve_session_command, tokenize, SessionCommandLookup,
};
use super::printer::*;
use super::*;

#[test]
fn arguments_empty_and_empty_object() {
    assert_eq!(format_tool_call_arguments("", false), "()");
    assert_eq!(format_tool_call_arguments("{}", false), "()");
}

#[test]
fn arguments_single_string_is_inline() {
    assert_eq!(format_tool_call_arguments(r#"{"path":"a.txt"}"#, false), r#"(path: "a.txt")"#);
}

#[test]
fn arguments_multiple_keys_keep_order_on_separate_lines() {
    assert_eq!(
        format_tool_call_arguments(r#"{"b":1,"a":[1]}"#, false),
        "(\n  b: 1\n  a: [1]\n)"
    );
}

#[test]
fn arguments_invalid_json_shown_raw() {
    assert_eq!(format_tool_call_arguments("not json", false), "(not json)");
}

#[test]
fn response_variants() {
    assert_eq!(format_tool_call_response("", false), " → ()");
    assert_eq!(format_tool_call_response("ok", false), r#" → "ok""#);
    assert_eq!(format_tool_call_response("a\nb", false), r#" → "a\nb""#);
    assert_eq!(format_tool_call_response("a\nb\n\n\nc\nd", false), " → (\na\nb\n\nc\nd\n)");
    assert_eq!(format_tool_call_response(r#"{"x":"y"}"#, false), r#" → (x: "y")"#);
}

#[test]
fn go_quote_escapes_like_strconv_quote() {
    assert_eq!(go_quote("a\"b\\c\n\t"), r#""a\"b\\c\n\t""#);
    assert_eq!(go_quote("\u{1}"), r#""\x01""#);
    assert_eq!(go_quote("xin chào"), "\"xin chào\"");
}

#[test]
fn agent_name_only_on_tty_and_bold_only_on_tty() {
    let mut buf = Vec::new();
    Printer::new(&mut buf, false).print_agent_name("root");
    assert!(buf.is_empty());
    let mut buf = Vec::new();
    Printer::new(&mut buf, true).print_agent_name("root");
    assert_eq!(String::from_utf8(buf).unwrap(), "\n--- Agent: \x1b[1mroot\x1b[0m ---\n");
}

#[test]
fn confirmation_rejects_when_not_a_terminal() {
    let mut buf = Vec::new();
    let call = ruagent_core::tools::ToolCall::default();
    let mut input: &[u8] = b"y\n";
    let res = Printer::new(&mut buf, false).print_tool_call_with_confirmation(&call, &mut input);
    assert_eq!(res, Confirmation::Reject);
}

#[test]
fn confirmation_reads_answers_on_a_terminal() {
    for (line, want) in [
        ("y\n", Confirmation::Approve),
        ("b\n", Confirmation::ApproveBalanced),
        ("a\n", Confirmation::ApproveSession),
        ("n\n", Confirmation::Reject),
        ("maybe\n", Confirmation::Reject),
    ] {
        let mut buf = Vec::new();
        let call = ruagent_core::tools::ToolCall::default();
        let mut input = line.as_bytes();
        let got = Printer::new(&mut buf, true).print_tool_call_with_confirmation(&call, &mut input);
        assert_eq!(got, want, "{line:?}");
    }
}

#[test]
fn max_iterations_auto_approve_extends_five_times_then_stops() {
    let mut n = 0;
    for _ in 0..MAX_AUTO_EXTENSIONS {
        assert!(matches!(handle_max_iterations_auto_approve(true, &mut n), MaxIter::Continue));
    }
    assert!(matches!(handle_max_iterations_auto_approve(true, &mut n), MaxIter::Stop));
    let mut m = 0;
    assert!(matches!(handle_max_iterations_auto_approve(false, &mut m), MaxIter::Prompt));
}
// ---------------------------------------------------------------------------
// Message preparation: Go `pkg/cli/runner.go` PrepareUserMessage* and the
// `pkg/runtime/commands.go` resolve/lookup/tokenize core.
// ---------------------------------------------------------------------------

/// Go `mockRuntime` (commands_test.go:15) plus the `setCurrentAgentFn` /
/// `currentAgentInfoFn` overrides of `mockRuntimeWithOverrides`
/// (runner_test.go:364). The command table arrives through
/// [`SessionCommandLookup`] — Go's `CurrentAgentInfo.Commands` until
/// `crates/runtime` ports `commands.go` — and `SetCurrentAgent` records the
/// agent name and returns the scripted error.
struct PrepareMockRuntime {
    commands: Commands,
    set_agent_calls: Mutex<Vec<String>>,
    set_agent_err: Option<String>,
}

impl PrepareMockRuntime {
    fn with_commands(commands: Commands) -> Self {
        Self {
            commands,
            set_agent_calls: Mutex::new(Vec::new()),
            set_agent_err: None,
        }
    }
}

fn commands_from(pairs: &[(&str, Command)]) -> Commands {
    Commands(
        pairs
            .iter()
            .map(|(name, command)| ((*name).to_string(), command.clone()))
            .collect(),
    )
}

#[async_trait]
impl Runtime for PrepareMockRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo {
            name: "test".into(),
            description: "test description".into(),
            commands: Default::default(),
        }
    }

    fn current_agent_name(&self, _ctx: &Context) -> String {
        "test".into()
    }

    fn set_current_agent(&self, _ctx: &Context, agent_name: &str) -> CoreResult<()> {
        self.set_agent_calls
            .lock()
            .unwrap()
            .push(agent_name.to_string());
        match &self.set_agent_err {
            Some(message) => Err(Error::Other(anyhow::anyhow!(message.clone()))),
            None => Ok(()),
        }
    }

    async fn current_agent_tools(&self, _ctx: &Context) -> CoreResult<Vec<Tool>> {
        Ok(Vec::new())
    }

    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> CoreResult<()> {
        Ok(())
    }

    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {
    }

    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}

    fn reset_startup_info(&self) {}

    fn run_stream(
        &self,
        _ctx: &Context,
        _sess: SharedSession,
    ) -> mpsc::UnboundedReceiver<Event> {
        // Never run by the prepare tests: a stream closed on arrival.
        mpsc::unbounded_channel().1
    }

    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> CoreResult<Vec<SessionMessage>> {
        Ok(Vec::new())
    }

    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}

    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> CoreResult<()> {
        Ok(())
    }

    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }

    async fn summarize(&self, _ctx: &Context, _sess: &SharedSession, _additional_prompt: &str, _events: &EventSink) {
    }

    async fn update_session_title(&self, _ctx: &Context, _sess: &SharedSession, _title: &str) -> CoreResult<()> {
        Ok(())
    }
}

impl SessionCommandLookup for PrepareMockRuntime {
    fn session_agent_commands(&self, _ctx: &Context, _sess: Option<&SharedSession>) -> Commands {
        self.commands.clone()
    }
}

/// Go `TestPrepareUserMessage_AgentSwitching` (runner_test.go:364):
/// agent-switching commands and the empty-message / error outcomes around
/// them.
#[test]
fn prepare_user_message_agent_switching() {
    struct Case {
        name: &'static str,
        user_input: &'static str,
        command_agent: &'static str,
        set_agent_err: Option<&'static str>,
        expected_content: &'static str,
        expect_agent_switch: bool,
        expect_nil_message: bool,
        expect_error: bool,
    }

    let cases = [
        Case {
            name: "agent switch succeeds with trailing args",
            user_input: "/plan design a login flow",
            command_agent: "planner",
            set_agent_err: None,
            expected_content: "design a login flow",
            expect_agent_switch: true,
            expect_nil_message: false,
            expect_error: false,
        },
        Case {
            name: "agent switch succeeds without trailing args",
            user_input: "/plan",
            command_agent: "planner",
            set_agent_err: None,
            expected_content: "",
            expect_agent_switch: true,
            expect_nil_message: true,
            expect_error: false,
        },
        Case {
            name: "agent switch fails - returns error",
            user_input: "/plan design a login flow",
            command_agent: "planner",
            set_agent_err: Some("agent not found"),
            expected_content: "",
            expect_agent_switch: true,
            expect_nil_message: false,
            expect_error: true,
        },
        Case {
            name: "non-agent command - no switch",
            user_input: "/test regular command",
            command_agent: "",
            set_agent_err: None,
            expected_content: "This is the test instruction regular command",
            expect_agent_switch: false,
            expect_nil_message: false,
            expect_error: false,
        },
    ];

    for tt in cases {
        // Go: the mock's CurrentAgentInfo returns a "plan" command targeting
        // tt.commandAgent, or a "test" instruction command when it is empty.
        let commands = if tt.command_agent.is_empty() {
            commands_from(&[(
                "test",
                Command {
                    instruction: "This is the test instruction".into(),
                    ..Default::default()
                },
            )])
        } else {
            commands_from(&[(
                "plan",
                Command {
                    description: "Hand off to the planner".into(),
                    agent: tt.command_agent.into(),
                    ..Default::default()
                },
            )])
        };
        let mut rt = PrepareMockRuntime::with_commands(commands);
        rt.set_agent_err = tt.set_agent_err.map(str::to_string);

        let ctx = Context::background();
        let res = prepare_user_message(&ctx, &rt, tt.user_input, "");
        if tt.expect_error {
            assert!(res.is_err(), "expected error for {}", tt.name);
            continue;
        }
        let (msg, attach_path) = res.expect("prepare failed");

        let calls = rt.set_agent_calls.lock().unwrap();
        assert_eq!(
            tt.expect_agent_switch,
            !calls.is_empty(),
            "SetCurrentAgent call mismatch ({})",
            tt.name
        );
        if tt.expect_agent_switch {
            assert_eq!(
                calls.last().map(String::as_str),
                Some(tt.command_agent),
                "wrong agent name passed to SetCurrentAgent ({})",
                tt.name
            );
        }

        if tt.expect_nil_message {
            assert!(msg.is_none(), "expected nil message ({})", tt.name);
        } else {
            let msg = msg.expect("expected a message");
            assert_eq!(
                msg.message.content, tt.expected_content,
                "message content mismatch ({})",
                tt.name
            );
        }
        assert_eq!(attach_path, "", "attachment path mismatch ({})", tt.name);
    }
}

/// Go `TestPrepareUserMessage_EmptyMessageForAgentOnlyCommand`
/// (runner_test.go:472).
#[test]
fn prepare_user_message_empty_message_for_agent_only_command() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "plan",
        Command {
            agent: "planner".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    let (msg, attach_path) =
        prepare_user_message(&ctx, &rt, "/plan", "").expect("prepare failed");
    assert!(
        msg.is_none(),
        "expected nil message for agent-only command with no args"
    );
    assert_eq!(attach_path, "", "expected no attachment");
}

/// Go `TestPrepareUserMessage_CommandResolution` (runner_test.go:497).
/// Deviation: Go expands `${args[0]}` through its JS evaluator; the Rust
/// port expands the positional form locally (prepare module header), which
/// matches this expectation.
#[test]
fn prepare_user_message_command_resolution() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "fix",
        Command {
            instruction: "Fix the file ${args[0]}".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    let (msg, _) = prepare_user_message(&ctx, &rt, "/fix main.go", "").expect("prepare failed");
    let msg = msg.expect("expected a message");
    assert_eq!(
        msg.message.content, "Fix the file main.go",
        "command should be resolved with args"
    );
}

/// Go `TestResolveCommand_SimpleCommand` (commands_test.go:31).
#[test]
fn resolve_command_simple_command() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "test",
        Command {
            instruction: "This is the test instruction".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/test"),
        "This is the test instruction"
    );
}

/// Go `TestResolveCommand_CommandNotFound` (commands_test.go:64).
#[test]
fn resolve_command_command_not_found() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/unknown"),
        "/unknown"
    );
 }

/// Go `TestResolveCommand_NotACommand` (commands_test.go:75).
#[test]
fn resolve_command_not_a_command() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "test",
        Command {
            instruction: "instruction".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "regular message"),
        "regular message"
    );
}

/// Go `TestResolveCommand_PositionalArgs` (commands_test.go:88).
#[test]
fn resolve_command_positional_args() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "fix",
        Command {
            instruction: "Fix the file ${args[0]} with options ${args[1]}".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/fix main.go --verbose"),
        "Fix the file main.go with options --verbose"
    );
}

/// Go `TestResolveCommand_PositionalArgsWithQuotes` (commands_test.go:101).
#[test]
fn resolve_command_positional_args_with_quotes() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "search",
        Command {
            instruction: "Search for ${args[0]} in ${args[1]}".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/search \"hello world\" ./src"),
        "Search for hello world in ./src"
    );
}

/// Go `TestResolveCommand_ExtraArgsAppended` (commands_test.go:271).
#[test]
fn resolve_command_extra_args_appended() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "simple",
        Command {
            instruction: "Do the thing".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    // Commands without positional args get extra text appended.
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/simple with extra text"),
        "Do the thing with extra text"
    );
}

/// Go `TestResolveCommand_ArgsPlaceholder` (commands_test.go:114): with the
/// JS evaluator registered, `${args.join(" ")}` expands to the joined args.
/// Deviation: the Rust port has no evaluator (prepare module header), so the
/// non-positional form stays verbatim; the placeholder still suppresses the
/// trailing-args append.
#[test]
fn resolve_command_join_placeholder_stays_verbatim() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "run",
        Command {
            instruction: "Run command with args: ${args.join(\" \")}".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/run arg1 arg2 arg3"),
        "Run command with args: ${args.join(\" \")}"
    );
}

/// Go `TestResolveCommand_AgentOnlyForwardsArgs` (commands_test.go:633).
#[test]
fn resolve_command_agent_only_forwards_args() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "plan",
        Command {
            agent: "planner".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    // With trailing args: forward verbatim to the target agent.
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/plan design a login flow"),
        "design a login flow"
    );
    // Without trailing args: empty so no message is sent after the switch.
    assert_eq!(resolve_session_command(&ctx, &rt, None, "/plan"), "");
}

/// Go `TestResolveCommand_AgentWithInstruction` (commands_test.go:648):
/// when both instruction and agent are set, the instruction wins. Adapted:
/// Go's instruction joins all args via `${args.join(" ")}` (JS evaluator);
/// the ported subset spells the join out with positional placeholders.
#[test]
fn resolve_command_agent_with_instruction() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "plan",
        Command {
            instruction: "Plan the work for: ${args[0]} ${args[1]}".into(),
            agent: "planner".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    assert_eq!(
        resolve_session_command(&ctx, &rt, None, "/plan add login"),
        "Plan the work for: add login"
    );
}

/// Go `TestLookupCommand_AgentTarget` (commands_test.go:587).
#[test]
fn lookup_command_agent_target() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "plan",
        Command {
            description: "Hand off to the planner".into(),
            agent: "planner".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    let (command, rest) = lookup_session_command(&ctx, &rt, None, "/plan add a logout button")
        .expect("lookup failed");
    assert_eq!(command.agent, "planner");
    assert!(command.instruction.is_empty());
    assert_eq!(rest, "add a logout button");
}

/// Go `TestLookupCommand_URLTarget` (commands_test.go:606).
#[test]
fn lookup_command_url_target() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[(
        "feedback",
        Command {
            description: "Open the feedback site".into(),
            url: "https://example.com/feedback".into(),
            ..Default::default()
        },
    )]));
    let ctx = Context::background();
    let (command, _) =
        lookup_session_command(&ctx, &rt, None, "/feedback").expect("lookup failed");
    assert_eq!(command.url, "https://example.com/feedback");
    assert!(command.instruction.is_empty());
}

/// Go `TestLookupCommand_NotACommand` (commands_test.go:624).
#[test]
fn lookup_command_not_a_command() {
    let rt = PrepareMockRuntime::with_commands(commands_from(&[]));
    let ctx = Context::background();
    assert!(lookup_session_command(&ctx, &rt, None, "hello there").is_none());
}

/// Go `TestTokenize` (commands_test.go:285).
#[test]
fn tokenize_table() {
    let cases = [
        ("empty", "", Vec::new()),
        ("single", "arg1", vec!["arg1".to_string()]),
        (
            "multiple",
            "arg1 arg2 arg3",
            vec!["arg1".to_string(), "arg2".into(), "arg3".into()],
        ),
        (
            "quoted",
            "\"hello world\" arg2",
            vec!["hello world".to_string(), "arg2".into()],
        ),
        (
            "single quoted",
            "'hello world' arg2",
            vec!["hello world".to_string(), "arg2".into()],
        ),
        (
            "mixed",
            "arg1 \"quoted arg\" arg3",
            vec!["arg1".to_string(), "quoted arg".into(), "arg3".into()],
        ),
        (
            "extra spaces",
            "arg1  arg2   arg3",
            vec!["arg1".to_string(), "arg2".into(), "arg3".into()],
        ),
    ];
    for (name, input, expected) in cases {
        assert_eq!(tokenize(input), expected, "{name}");
    }
}

// --- /attach handling. Go has no direct ParseAttachCommand /
// CreateUserMessageWithAttachment tests; these cover the ported edge cases.

#[test]
fn parse_attach_command_extracts_path_and_keeps_surrounding_text() {
    let (text, path) = parse_attach_command("look at /attach /tmp/x.py and tell me");
    assert_eq!(text, "look at and tell me");
    assert_eq!(path, "/tmp/x.py");
}

#[test]
fn parse_attach_command_later_line_overwrites_path() {
    let (text, path) = parse_attach_command("first /attach a.txt\nsecond /attach b.txt");
    assert_eq!(text, "first\nsecond");
    assert_eq!(path, "b.txt");
}

#[test]
fn parse_attach_command_bare_directive_contributes_no_text() {
    let (text, path) = parse_attach_command("/attach notes.txt");
    assert_eq!(text, "");
    assert_eq!(path, "notes.txt");
}

#[test]
fn parse_attach_command_trailing_directive_without_path_is_dropped() {
    // Go: afterAttachStart == len(line) → the line is skipped entirely.
    let (text, path) = parse_attach_command("keep me\n/attach ");
    assert_eq!(text, "keep me");
    assert_eq!(path, "");
}

#[test]
fn create_user_message_with_attachment_empty_path_is_plain() {
    let ctx = Context::background();
    let (msg, attached) = create_user_message_with_attachment(&ctx, "hi", "");
    assert_eq!(attached, "");
    assert_eq!(msg.message.content, "hi");
    assert!(msg.message.multi_content.is_empty());
}

#[test]
fn create_user_message_with_attachment_inlines_text_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "file body\n").unwrap();
    let path = file.to_str().unwrap().to_string();

    let ctx = Context::background();
    let (msg, attached) = create_user_message_with_attachment(&ctx, "read this", &path);
    assert_eq!(attached, path);
    assert_eq!(msg.message.content, "read this");
    assert_eq!(msg.message.multi_content.len(), 2);
    assert_eq!(msg.message.multi_content[0].text, "read this");
    // Go chat.ReadFileForInline wraps the bytes in an <attached_file> tag.
    assert_eq!(
        msg.message.multi_content[1].text,
        format!("<attached_file path={path:?}>\nfile body\n\n</attached_file>")
    );
}

#[test]
fn create_user_message_with_attachment_defaults_empty_content() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "body").unwrap();

    let ctx = Context::background();
    let (msg, attached) =
        create_user_message_with_attachment(&ctx, "   ", file.to_str().unwrap());
    assert!(!attached.is_empty());
    // Go cmp.Or(TrimSpace(content), "Please analyze this attached file.")
    assert_eq!(msg.message.content, "Please analyze this attached file.");
}

#[test]
fn create_user_message_with_attachment_missing_file_is_plain() {
    let ctx = Context::background();
    let (msg, attached) =
        create_user_message_with_attachment(&ctx, "hi", "/nonexistent/ruagent/missing.txt");
    assert_eq!(attached, "");
    assert_eq!(msg.message.content, "hi");
    assert!(msg.message.multi_content.is_empty());
}

#[test]
fn create_user_message_with_attachment_unsupported_type_is_plain() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("blob.bin");
    // Null bytes keep the content sniff from calling it a text file.
    std::fs::write(&file, [0u8, 1, 2, 3]).unwrap();

    let ctx = Context::background();
    let (msg, attached) =
        create_user_message_with_attachment(&ctx, "look", file.to_str().unwrap());
    assert_eq!(attached, "");
    assert_eq!(msg.message.content, "look");
    assert!(msg.message.multi_content.is_empty());
}
