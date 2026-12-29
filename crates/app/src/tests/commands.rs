//! App command / export surfaces (important-path tests; the resolver's own
//! cases live beside `ruagent_runtime::runtime::commands`).

use std::sync::{Arc, RwLock};

use ruagent_config::types::{Command, Commands};
use ruagent_core::context::Context;
use ruagent_runtime::session::{Message, Session};

use crate::app::{App, Opt};
use crate::mock::MockRuntime;

fn app_with_commands() -> Arc<App> {
    let mut commands = Commands::default();
    commands.insert(
        "fix".into(),
        Command {
            instruction: "Fix the bug".into(),
            ..Default::default()
        },
    );
    commands.insert(
        "review".into(),
        Command {
            agent: "reviewer".into(),
            ..Default::default()
        },
    );
    let mut session = Session::new();
    session.add_message(Message::user("hello"));
    App::new(
        &Context::background(),
        Arc::new(MockRuntime::new().with_commands(commands)),
        Arc::new(RwLock::new(session)),
        Vec::<Opt>::new(),
    )
}

#[test]
fn resolve_input_expands_agent_commands() {
    let app = app_with_commands();
    let ctx = Context::background();
    assert_eq!(app.current_agent_commands(&ctx).len(), 2);
    assert_eq!(
        app.resolve_input(&ctx, "/fix in main.go"),
        "Fix the bug in main.go"
    );
    assert_eq!(app.resolve_input(&ctx, "plain text"), "plain text");
    assert_eq!(app.resolve_input(&ctx, "/unknown"), "/unknown");
    // Agent-only commands forward the trailing prompt to the target agent.
    let (cmd, rest) = app.lookup_command(&ctx, "/review the diff").unwrap();
    assert_eq!(cmd.agent, "reviewer");
    assert_eq!(rest, "the diff");
    assert_eq!(app.resolve_command(&ctx, "/review the diff"), "the diff");
}

#[test]
fn export_html_writes_session_file() {
    let app = app_with_commands();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.html");
    let path = app
        .export_html(&Context::background(), target.to_str().unwrap())
        .unwrap();
    let html = std::fs::read_to_string(&path).unwrap();
    assert!(html.contains("hello"));
    assert!(html.contains("mock agent"));
}

fn skill(name: &str, context: &str) -> ruagent_tools::skills::Skill {
    ruagent_tools::skills::Skill {
        name: name.into(),
        context: context.into(),
        ..Default::default()
    }
}

fn app_with_skills() -> Arc<App> {
    let rt = MockRuntime::new().with_skills(
        vec![skill("lint", ""), skill("research", "fork")],
        vec![("lint".into(), "Run the linter.".into())],
    );
    App::new(
        &Context::background(),
        Arc::new(rt),
        Arc::new(RwLock::new(Session::new())),
        Vec::<Opt>::new(),
    )
}

/// Go `TestApp_ResolveSkillCommand_NoLocalRuntime` +
/// `TestApp_ResolveSkillCommand_NotSlashCommand`.
#[test]
fn resolve_skill_command_without_skills_or_slash() {
    let app = app_with_commands();
    let ctx = Context::background();
    assert_eq!(app.resolve_skill_command(&ctx, "/some-skill").unwrap(), "");
    assert_eq!(
        app.resolve_skill_command(&ctx, "not a slash command")
            .unwrap(),
        ""
    );
    assert!(app.current_agent_skills().is_empty());
}

#[test]
fn skill_commands_wrap_content_and_route_forks() {
    let app = app_with_skills();
    let ctx = Context::background();
    assert_eq!(app.current_agent_skills().len(), 2);
    assert_eq!(
        app.resolve_skill_command(&ctx, "/lint").unwrap(),
        "Use the following skill.\n\n<skill name=\"lint\">\nRun the linter.\n</skill>"
    );
    assert_eq!(
        app.resolve_input(&ctx, "/lint  src/ "),
        "Use the following skill.\n\nUser's request: src/\n\n<skill name=\"lint\">\nRun the linter.\n</skill>"
    );
    // Fork skills are not inlined; the chat layer routes them instead.
    assert_eq!(app.resolve_skill_command(&ctx, "/research x").unwrap(), "");
    assert_eq!(
        app.skill_command_fork("/research find docs"),
        Some(("research".into(), "find docs".into()))
    );
    assert_eq!(app.skill_command_fork("/lint"), None);
}

/// Go `TestApp_InjectUserMessage`: the injected text reaches the TUI as a
/// `SendMsg` carrying the ctx's recall flag.
#[test]
fn inject_user_message_emits_send_msg() {
    let app = app_with_commands();
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_got = Arc::clone(&got);
    app.set_user_message_sink(Some(Arc::new(move |m| sink_got.lock().unwrap().push(m))));
    let ctx = ruagent_runtime::runtime::message_queue::with_recall(&Context::background(), true);
    app.inject_user_message(&ctx, "do the thing");
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 1, "should emit a SendMsg");
    assert_eq!(got[0].content, "do the thing");
    assert!(got[0].recall);
}
