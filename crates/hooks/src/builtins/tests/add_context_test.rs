//! Port of `add_context_test.go` and `add_context_off_test.go`.

#![cfg_attr(not(feature = "hook-templates"), allow(unused_imports, dead_code))]

use std::sync::Arc;

use serde_json::json;

use super::support::*;
use crate::builtins::ADD_CONTEXT;
use crate::config::{Config, Hook, HOOK_TYPE_BUILTIN};
use crate::executor::Executor;
use crate::types::{EventType, Input};

fn template_input() -> Input {
    Input {
        session_id: "session-123".into(),
        agent_name: "root".into(),
        cwd: "/workspace".into(),
        hook_event_name: EventType::SESSION_START,
        prompt: "<text> & $(echo unsafe) {{ .SessionID }}".into(),
        tool_input: obj(json!({"cmd": "go test ./..."})),
        ..Default::default()
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn add_context() {
    let f = lookup(ADD_CONTEXT);
    let input = template_input();
    let prompt = input.prompt.clone();
    let cases: Vec<(&str, Vec<&str>, &str)> = vec![
        (
            "session ID",
            vec!["Current session ID: {{ .SessionID }}"],
            "Current session ID: session-123",
        ),
        (
            "multiple arguments",
            vec!["Session: {{ .SessionID }}", "Agent: {{ .AgentName }}", "Working directory: {{ .Cwd }}"],
            "Session: session-123\nAgent: root\nWorking directory: /workspace",
        ),
        (
            "literal text and whitespace",
            vec!["  First line\nSecond line  "],
            "  First line\nSecond line  ",
        ),
        (
            "skip empty results",
            vec!["", " \n\t", "{{ .Source }}", "Session: {{ .SessionID }}"],
            "Session: session-123",
        ),
        ("values remain plain text", vec!["{{ .Prompt }}"], &prompt),
        (
            "event-specific fields and conditionals",
            vec!["{{ if .ToolInput }}Command: {{ .ToolInput.cmd }}{{ end }}"],
            "Command: go test ./...",
        ),
        (
            "standard template functions",
            vec![r#"{{ printf "Session: %s" .SessionID }}"#],
            "Session: session-123",
        ),
    ];
    for (name, args, want) in cases {
        let out = call(&f, input.clone(), &args)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .unwrap_or_else(|| panic!("{name}: want output"));
        let hso = out.hook_specific_output.expect(name);
        assert_eq!(hso.hook_event_name, input.hook_event_name, "{name}");
        assert_eq!(hso.additional_context, want, "{name}");
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn add_context_noop() {
    let f = lookup(ADD_CONTEXT);
    // Go row "nil input" is not representable: Rust takes an owned Input.
    let cases: Vec<(&str, Vec<&str>)> = vec![
        ("no arguments", vec![]),
        ("empty output", vec!["", " \n\t", "{{ .SessionID }}"]),
        ("guarded nil map", vec!["{{ if .ToolInput }}{{ .ToolInput.cmd }}{{ end }}"]),
    ];
    for (name, args) in cases {
        let out = call(&f, Input::default(), &args).await.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(out.is_none(), "{name}: {out:?}");
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn add_context_template_errors() {
    let f = lookup(ADD_CONTEXT);
    let cases = [
        ("invalid syntax", "{{", Input::default(), "parse arg 2"),
        ("unknown function", "{{ unknown }}", Input::default(), "parse arg 2"),
        ("unknown field", "{{ .SessionId }}", Input::default(), "render arg 2"),
        ("JSON field name", "{{ .session_id }}", Input::default(), "render arg 2"),
        (
            "missing map key",
            "{{ .ToolInput.missing }}",
            // Go passes an empty non-nil map; serde has no nil/empty distinction.
            Input::default(),
            "render arg 2",
        ),
        ("nil map", "{{ .ToolInput.cmd }}", Input::default(), "render arg 2"),
    ];
    for (name, arg, input, want) in cases {
        let res = call(&f, input, &["No partial output", arg]).await;
        let err = res.expect_err(name).to_string();
        assert!(err.contains(&format!("add_context: {want}")), "{name}: {err}");
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn add_context_dispatch() {
    let r = Arc::new(registry());
    for event in [EventType::SESSION_START, EventType::TURN_START] {
        let hook = Hook {
            r#type: HOOK_TYPE_BUILTIN.into(),
            command: ADD_CONTEXT.into(),
            args: vec![
                "{{ .SessionID }} / {{ .HookEventName }} / {{ .Cwd }}".into(),
                r#"{"decision":"block"}"#.into(),
            ],
            ..Default::default()
        };
        let cfg = Config {
            session_start: vec![hook.clone()].into(),
            turn_start: vec![hook].into(),
            ..Default::default()
        };
        let exec = Executor::with_registry(Some(&cfg), "/workspace", None, Some(r.clone()));
        for id in ["session-1", "session-2"] {
            let mut input = Input {
                session_id: id.into(),
                ..Default::default()
            };
            let result = exec.dispatch(&ctx(), &event, &mut input).await.unwrap();
            assert!(result.allowed, "{event}: rendered text must not be interpreted as a hook decision");
            assert_eq!(
                result.additional_context,
                format!("{id} / {event} / /workspace\n{{\"decision\":\"block\"}}"),
                "{event}"
            );
        }
    }
}

/// Go `TestAddContextHookTemplatesDisabled` (build tag
/// `docker_agent_no_hook_templates` = feature `hook-templates` off).
#[cfg(not(feature = "hook-templates"))]
#[tokio::test]
async fn add_context_hook_templates_disabled() {
    let err = call(&lookup(ADD_CONTEXT), Input::default(), &["static text"])
        .await
        .unwrap_err();
    assert!(err.to_string().contains(crate::config::ERR_HOOK_TEMPLATES_DISABLED), "{err}");
}
