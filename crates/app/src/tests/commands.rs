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
