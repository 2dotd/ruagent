//! Port of the docker-agent `pkg/tui/commands/defaults` tests:
//! `commands_test.go`, `commands_agent_command_test.go`,
//! `commands_mcp_prompt_test.go`, `commands_plans_test.go`.
//!
//! Go subtests become one Rust test fn each; Go's `t.Parallel()` is the Rust
//! default. Command execution mirrors the crate idiom
//! (`cmd.run().await` then `downcast_ref`, see `core::tests`).

use std::sync::Mutex;

use ruagent_runtime::runtime::mcp::PromptArgument;
use ruagent_tools::lifecycle::State;

use super::*;
use crate::commands::Parser;

fn new_test_parser() -> Parser {
    Parser::new(vec![
        Category {
            name: "Session".to_string(),
            commands: built_in_session_commands(),
        },
        Category {
            name: "Settings".to_string(),
            commands: built_in_settings_commands(),
        },
    ])
}

#[tokio::test]
async fn parse_slash_command_title_with_argument_sets_title() {
    let parser = new_test_parser();

    let cmd = parser.parse("/title My Custom Title");
    assert!(
        !cmd.is_none(),
        "should return a command for /title with argument"
    );

    // Execute the command and check the message type
    let msg = cmd.run().await.unwrap();
    let set_title_msg = msg
        .downcast_ref::<SetSessionTitleMsg>()
        .expect("should return SetSessionTitleMsg");
    assert_eq!(set_title_msg.title, "My Custom Title");
}

#[tokio::test]
async fn parse_slash_command_title_without_argument_regenerates() {
    let parser = new_test_parser();

    let cmd = parser.parse("/title");
    assert!(
        !cmd.is_none(),
        "should return a command for /title without argument"
    );

    // Execute the command and check the message type
    let msg = cmd.run().await.unwrap();
    assert!(
        msg.downcast_ref::<RegenerateTitleMsg>().is_some(),
        "should return RegenerateTitleMsg"
    );
}

#[tokio::test]
async fn parse_slash_command_title_with_only_whitespace_regenerates() {
    let parser = new_test_parser();

    let cmd = parser.parse("/title   ");
    assert!(
        !cmd.is_none(),
        "should return a command for /title with whitespace"
    );

    // Execute the command and check the message type
    let msg = cmd.run().await.unwrap();
    assert!(
        msg.downcast_ref::<RegenerateTitleMsg>().is_some(),
        "should return RegenerateTitleMsg for whitespace-only arg"
    );
}

#[tokio::test]
async fn parse_slash_command_exit_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/exit");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ExitSessionMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_new_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/new");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<NewSessionMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_clear_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/clear");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ClearSessionMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_star_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/star");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ToggleSessionStarMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_settings_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/settings");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<OpenSettingsDialogMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_undo_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/undo");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<UndoSnapshotMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_snapshots_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/snapshots");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ShowSnapshotsDialogMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_skills_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/skills");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ShowSkillsDialogMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_context_command() {
    let parser = new_test_parser();
    let cmd = parser.parse("/context");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ShowContextDialogMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_drop_command_with_path() {
    let parser = new_test_parser();
    let cmd = parser.parse("/drop notes.md");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let drop_msg = msg
        .downcast_ref::<DropAttachedFileMsg>()
        .expect("DropAttachedFileMsg");
    assert_eq!(drop_msg.path, "notes.md");
}

#[tokio::test]
async fn parse_slash_command_drop_command_without_path_opens_the_context_dialog() {
    let parser = new_test_parser();
    let cmd = parser.parse("/drop");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    assert!(msg.downcast_ref::<ShowContextDialogMsg>().is_some());
}

#[tokio::test]
async fn parse_slash_command_effort_command_with_level() {
    let parser = new_test_parser();
    let cmd = parser.parse("/effort high");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let set_msg = msg
        .downcast_ref::<SetThinkingLevelMsg>()
        .expect("SetThinkingLevelMsg");
    assert_eq!(set_msg.level, "high");
}

#[tokio::test]
async fn parse_slash_command_effort_command_without_level() {
    let parser = new_test_parser();
    let cmd = parser.parse("/effort");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let set_msg = msg
        .downcast_ref::<SetThinkingLevelMsg>()
        .expect("SetThinkingLevelMsg");
    assert!(set_msg.level.is_empty());
}

#[tokio::test]
async fn parse_slash_command_unknown_command_returns_none() {
    let parser = new_test_parser();
    let cmd = parser.parse("/unknown");
    assert!(cmd.is_none());
}

#[tokio::test]
async fn parse_slash_command_non_slash_input_returns_none() {
    let parser = new_test_parser();
    let cmd = parser.parse("hello world");
    assert!(cmd.is_none());
}

#[tokio::test]
async fn parse_slash_command_empty_input_returns_none() {
    let parser = new_test_parser();
    let cmd = parser.parse("");
    assert!(cmd.is_none());
}

// Regression test for #4046: /new must forward its optional directory
// argument instead of dropping it (Go TestParseSlashCommand_New).
async fn parse_new(parser: &Parser, input: &str) -> NewSessionMsg {
    let cmd = parser.parse(input);
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    msg.downcast_ref::<NewSessionMsg>()
        .expect("should return NewSessionMsg")
        .clone()
}

#[tokio::test]
async fn parse_slash_command_new_without_argument_keeps_the_generic_behavior() {
    let parser = new_test_parser();
    assert!(parse_new(&parser, "/new").await.working_dir.is_empty());
}

#[tokio::test]
async fn parse_slash_command_new_with_directory_argument() {
    let parser = new_test_parser();
    assert_eq!(
        parse_new(&parser, "/new /tmp/project").await.working_dir,
        "/tmp/project"
    );
}

#[tokio::test]
async fn parse_slash_command_new_trims_whitespace_around_the_argument() {
    let parser = new_test_parser();
    assert_eq!(
        parse_new(&parser, "/new   /tmp/project  ")
            .await
            .working_dir,
        "/tmp/project"
    );
}

#[tokio::test]
async fn parse_slash_command_new_with_whitespace_only_argument_behaves_like_no_argument() {
    let parser = new_test_parser();
    assert!(parse_new(&parser, "/new   ").await.working_dir.is_empty());
}

#[tokio::test]
async fn parse_slash_command_compact_without_argument() {
    let parser = new_test_parser();
    let cmd = parser.parse("/compact");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let compact_msg = msg
        .downcast_ref::<CompactSessionMsg>()
        .expect("CompactSessionMsg");
    assert!(compact_msg.additional_prompt.is_empty());
}

#[tokio::test]
async fn parse_slash_command_compact_with_argument() {
    let parser = new_test_parser();
    let cmd = parser.parse("/compact focus on the API design");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let compact_msg = msg
        .downcast_ref::<CompactSessionMsg>()
        .expect("CompactSessionMsg");
    assert_eq!(compact_msg.additional_prompt, "focus on the API design");
}

#[test]
fn remove_by_ids_drops_snapshot_commands() {
    let items = built_in_session_commands();
    assert!(!items.is_empty());

    let has_id = |items: &[Item], id: &str| items.iter().any(|it| it.id == id);

    assert!(has_id(&items, "session.undo"));
    assert!(has_id(&items, "session.snapshots"));

    let filtered = remove_by_ids(items, &SNAPSHOT_COMMAND_IDS);
    assert!(!has_id(&filtered, "session.undo"));
    assert!(!has_id(&filtered, "session.snapshots"));
    // Other commands are untouched.
    assert!(has_id(&filtered, "session.exit"));
    assert!(has_id(&filtered, "session.new"));

    // Build a parser that mirrors the disabled-snapshots state and verify
    // that the snapshot slash commands no longer resolve.
    let parser = Parser::new(vec![Category {
        name: "Session".to_string(),
        commands: filtered,
    }]);
    assert!(parser.parse("/undo").is_none());
    assert!(parser.parse("/snapshots").is_none());
    assert!(!parser.parse("/exit").is_none());
}

// Guards against the palette/completion UI labeling /settings as
// "Preferences" again; the settings dialog is titled "Settings".
#[test]
fn settings_command_label() {
    let settings = built_in_settings_commands()
        .into_iter()
        .find(|item| item.slash_command == "/settings")
        .expect("expected a /settings built-in command");
    assert_eq!(settings.id, "settings.open");
    assert_eq!(settings.label, "Settings");
}

/// `stubToolsetStatusSource`: minimal [`ToolsetStatusSource`] for exercising
/// [`toolset_restart_candidates`] without a real application. The mutex lets
/// the fresh-query regression tests mutate the statuses after attach.
struct StubToolsetStatusSource {
    statuses: Mutex<Vec<ToolsetStatus>>,
}

impl ToolsetStatusSource for StubToolsetStatusSource {
    fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        self.statuses.lock().unwrap().clone()
    }
}

#[test]
fn toolset_restart_candidates_all_shown_with_disabled_flag() {
    let source = StubToolsetStatusSource {
        statuses: Mutex::new(vec![
            ToolsetStatus {
                name: "github".to_string(),
                kind: "MCP".to_string(),
                state: State::READY,
                restartable: true,
                ..Default::default()
            },
            ToolsetStatus {
                name: "filesystem".to_string(),
                state: State::READY,
                restartable: false,
                ..Default::default()
            },
        ]),
    };

    let candidates = toolset_restart_candidates(&source);
    assert_eq!(candidates.len(), 2);

    assert_eq!(candidates[0].label, "github");
    assert!(!candidates[0].disabled);
    assert!(candidates[0].description.contains("MCP"));

    assert_eq!(candidates[1].label, "filesystem");
    assert!(
        candidates[1].disabled,
        "non-restartable toolsets must be shown, not hidden"
    );
    assert!(candidates[1].description.contains("Built-in"));
}

#[test]
fn toolset_restart_candidates_dedupe_prefers_restartable() {
    let source = StubToolsetStatusSource {
        statuses: Mutex::new(vec![
            ToolsetStatus {
                name: "dup".to_string(),
                state: State::STOPPED,
                restartable: false,
                ..Default::default()
            },
            ToolsetStatus {
                name: "dup".to_string(),
                state: State::READY,
                restartable: true,
                ..Default::default()
            },
        ]),
    };

    let candidates = toolset_restart_candidates(&source);
    assert_eq!(candidates.len(), 1, "duplicate names must be deduplicated");
    assert!(
        !candidates[0].disabled,
        "the restartable entry must win over the non-restartable duplicate"
    );
}

#[test]
fn toolset_restart_candidates_empty_name_skipped() {
    let source = StubToolsetStatusSource {
        statuses: Mutex::new(vec![ToolsetStatus {
            restartable: true,
            ..Default::default()
        }]),
    };
    assert!(toolset_restart_candidates(&source).is_empty());
}

#[test]
fn attach_toolset_restart_completion_wires_restart_item() {
    let mut items = built_in_session_commands();
    let source = Arc::new(StubToolsetStatusSource {
        statuses: Mutex::new(vec![ToolsetStatus {
            name: "github".to_string(),
            restartable: true,
            ..Default::default()
        }]),
    });
    attach_toolset_restart_completion(&mut items, source.clone());

    let restart = items
        .iter()
        .find(|item| item.id == "session.toolset.restart")
        .expect("restart item");
    let other = items
        .iter()
        .find(|item| item.id == "session.exit")
        .expect("exit item");
    let complete = restart
        .complete_argument
        .as_ref()
        .expect("the restart item must get a completer");
    let candidates = complete();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].label, "github");

    assert!(
        other.complete_argument.is_none(),
        "commands without a provider keep a nil CompleteArgument"
    );
}

// Regression test for bug 2 (PR #3728): the attached CompleteArgument
// closure must query the toolset status source live on every call, not
// capture a snapshot at attach time. Otherwise the first Tab after
// "/toolset-restart " shows whatever toolsets existed when the command list
// was built, not the current ones.
#[test]
fn attach_toolset_restart_completion_queries_fresh_on_each_call() {
    let mut items = built_in_session_commands();
    let source = Arc::new(StubToolsetStatusSource {
        statuses: Mutex::new(vec![ToolsetStatus {
            name: "github".to_string(),
            state: State::READY,
            restartable: true,
            ..Default::default()
        }]),
    });
    attach_toolset_restart_completion(&mut items, source.clone());
    let restart = items
        .iter()
        .find(|item| item.id == "session.toolset.restart")
        .expect("restart item");
    let complete = restart.complete_argument.as_ref().expect("completer");

    let first = complete();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].label, "github");

    // The toolset status source changes after the completer was attached
    // (e.g. the agent restarted with a different toolset set). A second call
    // must reflect that change rather than replaying the first snapshot.
    *source.statuses.lock().unwrap() = vec![
        ToolsetStatus {
            name: "filesystem".to_string(),
            state: State::READY,
            restartable: true,
            ..Default::default()
        },
        ToolsetStatus {
            name: "github".to_string(),
            state: State::READY,
            restartable: true,
            ..Default::default()
        },
    ];

    let second = complete();
    assert_eq!(
        second.len(),
        2,
        "must reflect the current toolset set, not the one captured at attach time"
    );
    assert_eq!(second[0].label, "filesystem");
    assert_eq!(second[1].label, "github");
}

/// `stubEffortLevelsSource`: minimal [`EffortLevelsSource`] for exercising
/// [`effort_candidates`] without a real application.
struct StubEffortLevelsSource {
    levels: Mutex<Vec<Level>>,
}

impl EffortLevelsSource for StubEffortLevelsSource {
    fn current_agent_thinking_levels(&self, _ctx: &Context) -> Vec<Level> {
        self.levels.lock().unwrap().clone()
    }
}

#[test]
fn effort_candidates_returns_supported_levels_in_order() {
    let source = StubEffortLevelsSource {
        levels: Mutex::new(vec![Level::None, Level::Low, Level::Medium, Level::High]),
    };

    let candidates = effort_candidates(&Context::background(), &source);
    assert_eq!(candidates.len(), 4);
    assert_eq!(candidates[0].label, "none");
    assert_eq!(candidates[1].label, "low");
    assert_eq!(candidates[2].label, "medium");
    assert_eq!(candidates[3].label, "high");

    for c in &candidates {
        assert!(
            !c.disabled,
            "unsupported levels are never listed, so no candidate is ever Disabled"
        );
    }
}

#[test]
fn effort_candidates_no_supported_levels_is_empty() {
    // Mirrors a remote runtime or a non-reasoning model, where
    // CurrentAgentThinkingLevels resolves to nil.
    let source = StubEffortLevelsSource {
        levels: Mutex::new(vec![]),
    };
    assert!(effort_candidates(&Context::background(), &source).is_empty());
}

#[test]
fn attach_effort_completion_wires_effort_item() {
    let mut items = built_in_session_commands();
    let source = Arc::new(StubEffortLevelsSource {
        levels: Mutex::new(vec![Level::Low, Level::High]),
    });
    attach_effort_completion(&mut items, Context::background(), source.clone());

    let effort_item = items
        .iter()
        .find(|item| item.id == "session.effort")
        .expect("effort item");
    let other = items
        .iter()
        .find(|item| item.id == "session.exit")
        .expect("exit item");
    let complete = effort_item
        .complete_argument
        .as_ref()
        .expect("the effort item must get a completer");
    let candidates = complete();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].label, "low");
    assert_eq!(candidates[1].label, "high");

    assert!(
        other.complete_argument.is_none(),
        "commands without a provider keep a nil CompleteArgument"
    );
}

// Regression test for bug 2 (PR #3728, mirrored for /effort): the attached
// CompleteArgument closure must query the effort-levels source live on every
// call, not capture a snapshot at attach time. The model (and so its
// supported levels) can change between attach time and Tab via /model.
#[test]
fn attach_effort_completion_queries_fresh_on_each_call() {
    let mut items = built_in_session_commands();
    let source = Arc::new(StubEffortLevelsSource {
        levels: Mutex::new(vec![Level::Low, Level::High]),
    });
    attach_effort_completion(&mut items, Context::background(), source.clone());

    let effort_item = items
        .iter()
        .find(|item| item.id == "session.effort")
        .expect("effort item");
    let complete = effort_item.complete_argument.as_ref().expect("completer");

    let first = complete();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].label, "low");

    // The model switches to one with a different supported range after the
    // completer was attached (e.g. via /model). A second call must reflect
    // that change rather than replaying the first snapshot.
    *source.levels.lock().unwrap() = vec![
        Level::None,
        Level::Minimal,
        Level::Low,
        Level::Medium,
        Level::High,
        Level::XHigh,
    ];

    let second = complete();
    assert_eq!(
        second.len(),
        6,
        "must reflect the current model's supported levels, not the one captured at attach time"
    );
    assert_eq!(second[0].label, "none");
    assert_eq!(second[5].label, "xhigh");
}

/// `stubAttachedFilesSource`: minimal [`AttachedFilesSource`] for exercising
/// [`drop_candidates`] without a real application.
struct StubAttachedFilesSource {
    paths: Mutex<Vec<String>>,
}

impl AttachedFilesSource for StubAttachedFilesSource {
    fn attached_files(&self) -> Vec<String> {
        self.paths.lock().unwrap().clone()
    }
}

#[test]
fn drop_candidates_returns_attached_files_in_order() {
    let source = StubAttachedFilesSource {
        paths: Mutex::new(vec![
            "/repo/notes.md".to_string(),
            "/repo/path with spaces.txt".to_string(),
        ]),
    };

    let candidates = drop_candidates(&source);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].label, "/repo/notes.md");
    assert!(!candidates[0].disabled, "every attached file is droppable");
    assert_eq!(candidates[1].label, "/repo/path with spaces.txt");
    assert!(!candidates[1].disabled);
}

#[test]
fn drop_candidates_no_attachments_is_empty() {
    let source = StubAttachedFilesSource {
        paths: Mutex::new(vec![]),
    };
    assert!(drop_candidates(&source).is_empty());
}

#[test]
fn attach_drop_completion_wires_drop_item() {
    let mut items = built_in_session_commands();
    let source = Arc::new(StubAttachedFilesSource {
        paths: Mutex::new(vec!["/repo/notes.md".to_string()]),
    });
    attach_drop_completion(&mut items, source.clone());

    let drop = items
        .iter()
        .find(|item| item.id == "session.drop")
        .expect("drop item");
    let other = items
        .iter()
        .find(|item| item.id == "session.exit")
        .expect("exit item");
    let complete = drop
        .complete_argument
        .as_ref()
        .expect("the drop item must get a completer");
    let candidates = complete();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].label, "/repo/notes.md");

    assert!(
        other.complete_argument.is_none(),
        "commands without a provider keep a nil CompleteArgument"
    );
}

// Regression test for bug 2 (PR #3728, mirrored for /drop): the attached
// CompleteArgument closure must query the attached-files source live on
// every call, not capture a snapshot at attach time. Attachments change
// between /attach and /drop calls in the same session.
#[test]
fn attach_drop_completion_queries_fresh_on_each_call() {
    let mut items = built_in_session_commands();
    let source = Arc::new(StubAttachedFilesSource {
        paths: Mutex::new(vec!["/repo/notes.md".to_string()]),
    });
    attach_drop_completion(&mut items, source.clone());

    let drop = items
        .iter()
        .find(|item| item.id == "session.drop")
        .expect("drop item");
    let complete = drop.complete_argument.as_ref().expect("completer");

    let first = complete();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].label, "/repo/notes.md");

    // A file gets attached after the completer was attached (e.g. via
    // /attach or @). A second call must reflect that change rather than
    // replaying the first snapshot.
    *source.paths.lock().unwrap() = vec!["/repo/notes.md".to_string(), "/repo/plan.md".to_string()];

    let second = complete();
    assert_eq!(
        second.len(),
        2,
        "must reflect the current attachment list, not the one captured at attach time"
    );
    assert_eq!(second[0].label, "/repo/notes.md");
    assert_eq!(second[1].label, "/repo/plan.md");
}

#[tokio::test]
async fn parse_slash_command_login_without_argument() {
    let parser = new_test_parser();
    let cmd = parser.parse("/login");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let login_msg = msg
        .downcast_ref::<OpenLoginDialogMsg>()
        .expect("OpenLoginDialogMsg");
    assert!(login_msg.provider.is_empty());
}

#[tokio::test]
async fn parse_slash_command_login_with_provider_argument() {
    let parser = new_test_parser();
    let cmd = parser.parse("/login   chatgpt  ");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let login_msg = msg
        .downcast_ref::<OpenLoginDialogMsg>()
        .expect("OpenLoginDialogMsg");
    assert_eq!(login_msg.provider, "chatgpt");
}

#[tokio::test]
async fn parse_slash_command_logout_without_argument() {
    let parser = new_test_parser();
    let cmd = parser.parse("/logout");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let logout_msg = msg
        .downcast_ref::<OpenLogoutDialogMsg>()
        .expect("OpenLogoutDialogMsg");
    assert!(logout_msg.provider.is_empty());
}

#[tokio::test]
async fn parse_slash_command_logout_with_provider_argument() {
    let parser = new_test_parser();
    let cmd = parser.parse("/logout   chatgpt  ");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let logout_msg = msg
        .downcast_ref::<OpenLogoutDialogMsg>()
        .expect("OpenLogoutDialogMsg");
    assert_eq!(logout_msg.provider, "chatgpt");
}

#[test]
fn login_provider_candidates_on_login_item() {
    let items = built_in_session_commands();
    let login_item = items
        .iter()
        .find(|item| item.id == "session.login")
        .expect("session.login item");
    let complete = login_item
        .complete_argument
        .as_ref()
        .expect("login item completer");

    let candidates = complete();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].label, "chatgpt");
    assert!(candidates[0].description.contains("legacy Codex OAuth"));
    assert!(!candidates[0].disabled);
}

// `parserForAgentCommand` wires a single agent-command item into a parser
// exactly as `build_command_categories` does, so parse exercises the real
// item produced by `new_agent_command_item`.
fn parser_for_agent_command(name: &str, cmd: &Command) -> Parser {
    Parser::new(vec![Category {
        name: "Agent Commands".to_string(),
        commands: vec![new_agent_command_item(name, cmd)],
    }])
}

// Regression guard: agent-command items must carry SlashCommand + Immediate,
// or Parser::parse never matches them and the command falls through as plain
// chat text instead of being invoked.
#[test]
fn agent_command_item_wired_for_slash_dispatch() {
    let item = new_agent_command_item(
        "review",
        &Command {
            description: "Review the current diff".to_string(),
            ..Default::default()
        },
    );
    assert_eq!(item.slash_command, "/review");
    assert!(item.immediate);
}

// A non-empty argument is appended to the forwarded slash command.
#[tokio::test]
async fn agent_command_item_parse_forwards_command_with_arg() {
    let parser = parser_for_agent_command(
        "review",
        &Command {
            description: "Review the current diff".to_string(),
            ..Default::default()
        },
    );

    let cmd = parser.parse("/review the diff");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let agent_msg = msg
        .downcast_ref::<AgentCommandMsg>()
        .expect("AgentCommandMsg");
    assert_eq!(agent_msg.command, "/review the diff");
}

// With no argument, the bare slash command is forwarded.
#[tokio::test]
async fn agent_command_item_parse_forwards_command_no_arg() {
    let parser = parser_for_agent_command(
        "review",
        &Command {
            description: "Review the current diff".to_string(),
            ..Default::default()
        },
    );

    let cmd = parser.parse("/review");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let agent_msg = msg
        .downcast_ref::<AgentCommandMsg>()
        .expect("AgentCommandMsg");
    assert_eq!(agent_msg.command, "/review");
}

// `parserForPrompt` wires a single MCP-prompt item into a parser exactly as
// `build_command_categories` does, so parse exercises the real item produced
// by `new_mcp_prompt_item`.
fn parser_for_prompt(info: PromptInfo) -> Parser {
    let name = info.name.clone();
    Parser::new(vec![Category {
        name: "MCP Prompts".to_string(),
        commands: vec![new_mcp_prompt_item(&name, info)],
    }])
}

// Regression guard: MCP-prompt items must carry SlashCommand + Immediate, or
// Parser::parse never matches them and the prompt falls through as plain chat
// text instead of being invoked.
#[test]
fn mcp_prompt_item_wired_for_slash_dispatch() {
    let item = new_mcp_prompt_item(
        "summarize",
        PromptInfo {
            name: "summarize".to_string(),
            ..Default::default()
        },
    );
    assert_eq!(item.slash_command, "/summarize");
    assert!(item.immediate);
}

// A non-empty argument string is mapped to the prompt's first declared
// argument.
#[tokio::test]
async fn mcp_prompt_item_parse_maps_arg_to_first_argument() {
    let parser = parser_for_prompt(PromptInfo {
        name: "summarize".to_string(),
        arguments: vec![
            PromptArgument {
                name: "topic".to_string(),
                ..Default::default()
            },
            PromptArgument {
                name: "tone".to_string(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    let cmd = parser.parse("/summarize the quarterly report");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let mcp_msg = msg.downcast_ref::<MCPPromptMsg>().expect("MCPPromptMsg");
    assert_eq!(mcp_msg.prompt_name, "summarize");
    assert_eq!(
        mcp_msg.arguments,
        HashMap::from([("topic".to_string(), "the quarterly report".to_string())])
    );
}

// No argument and no required arguments: the prompt runs immediately with an
// empty argument map (the palette-click path).
#[tokio::test]
async fn mcp_prompt_item_parse_no_arg_no_required_runs_empty() {
    let parser = parser_for_prompt(PromptInfo {
        name: "summarize".to_string(),
        arguments: vec![PromptArgument {
            name: "topic".to_string(),
            ..Default::default()
        }], // optional
        ..Default::default()
    });

    let cmd = parser.parse("/summarize");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let mcp_msg = msg.downcast_ref::<MCPPromptMsg>().expect("MCPPromptMsg");
    assert_eq!(mcp_msg.prompt_name, "summarize");
    assert!(mcp_msg.arguments.is_empty());
}

// No argument but a required argument is declared: fall back to the input
// dialog rather than invoking the prompt with a missing value.
#[tokio::test]
async fn mcp_prompt_item_parse_no_arg_with_required_opens_dialog() {
    let parser = parser_for_prompt(PromptInfo {
        name: "summarize".to_string(),
        arguments: vec![PromptArgument {
            name: "topic".to_string(),
            required: true,
            ..Default::default()
        }],
        ..Default::default()
    });

    let cmd = parser.parse("/summarize");
    assert!(!cmd.is_none());
    let msg = cmd.run().await.unwrap();
    let dialog_msg = msg
        .downcast_ref::<ShowMCPPromptInputMsg>()
        .expect("ShowMCPPromptInputMsg");
    assert_eq!(dialog_msg.prompt_name, "summarize");
}

#[tokio::test]
async fn parse_slash_command_plans() {
    let parser = new_test_parser();

    let cmd = parser.parse("/plans");
    assert!(!cmd.is_none(), "should return a command for /plans");

    let msg = cmd.run().await.unwrap();
    assert!(
        msg.downcast_ref::<ShowPlanBrowserMsg>().is_some(),
        "should return ShowPlanBrowserMsg"
    );
}

#[test]
fn plans_command_registration() {
    let item = built_in_session_commands()
        .into_iter()
        .find(|cmd| cmd.id == "session.plans")
        .expect("session.plans must be registered");
    assert_eq!(item.label, "Plans");
    assert_eq!(item.slash_command, "/plans");
    assert!(
        item.immediate,
        "/plans must run immediately, not queue as chat input"
    );
    assert!(
        !item.hidden,
        "/plans must be discoverable in the command palette"
    );
    assert!(!item.description.is_empty());
}
