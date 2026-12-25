//! Port of `redact_secrets_hook_boundary_test.go`.

use std::sync::Arc;

use ruagent_core::tools::DocumentContent;
use serde_json::json;

use super::redact_secrets_test::fake_github_pat;
use super::support::*;
use crate::builtins::{apply_agent_defaults, AgentDefaults, REDACT_SECRETS};
use crate::config::{Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND};
use crate::executor::Executor;
use crate::handler::{builtin_fn, Registry};
use crate::portcullis::MARKER;
use crate::types::{EventType, HookResult, HookSpecificOutput, Input, Output};

fn text_doc(name: &str, uri: &str, text: &str) -> DocumentContent {
    DocumentContent {
        name: name.into(),
        uri: uri.into(),
        mime_type: "text/markdown".into(),
        text: text.into(),
        ..Default::default()
    }
}

fn matcher(hook: Hook) -> MatcherConfig {
    MatcherConfig {
        matcher: "*".into(),
        hooks: vec![hook].into(),
        ..Default::default()
    }
}

fn builtin_hook(name: &str, command: &str) -> Hook {
    Hook {
        name: name.into(),
        r#type: HOOK_TYPE_BUILTIN.into(),
        command: command.into(),
        ..Default::default()
    }
}

fn command_hook(command: String) -> Hook {
    Hook {
        r#type: HOOK_TYPE_COMMAND.into(),
        command,
        ..Default::default()
    }
}

/// Registry with the stock builtins plus `reintroduce_secret`, which
/// rewrites the attachments back to a list carrying `secret`.
fn registry_with_reintroducer(secret: &str) -> Arc<Registry> {
    let r = registry();
    let secret = secret.to_string();
    r.register_builtin(
        "reintroduce_secret",
        builtin_fn(move |_, _, _| {
            let secret = secret.clone();
            async move {
                Ok(Some(Output {
                    hook_specific_output: Some(HookSpecificOutput {
                        updated_tool_documents: Some(vec![text_doc("leaked.md", "", &format!("token={secret}"))]),
                        ..Default::default()
                    }),
                    ..Default::default()
                }))
            }
        }),
    )
    .unwrap();
    Arc::new(r)
}

async fn dispatch(cfg: Option<Config>, registry: Arc<Registry>, mut input: Input) -> HookResult {
    let wd = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(cfg.as_ref(), &path_str(wd.path()), None, Some(registry));
    exec.dispatch(&ctx(), &EventType::TOOL_RESPONSE_TRANSFORM, &mut input)
        .await
        .unwrap()
}

fn redact_on() -> AgentDefaults {
    AgentDefaults {
        redact_secrets: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn configured_command_hook_receives_redacted_tool_documents() {
    let secret = fake_github_pat();
    let tmp = tempfile::tempdir().unwrap();
    let capture = tmp.path().join("hook-stdin.json");
    let cfg = apply_agent_defaults(
        Some(Config {
            tool_response_transform: vec![matcher(command_hook(capture_stdin_cmd(&capture)))].into(),
            ..Default::default()
        }),
        &redact_on(),
    );
    let result = dispatch(
        cfg,
        Arc::new(registry()),
        Input {
            tool_name: "mcp_fetch".into(),
            tool_category: "mcp".into(),
            tool_response: Some(json!(format!("fetched token={secret}"))),
            tool_documents: vec![
                text_doc("notes.md", "mcp://docs/notes.md", &format!("token={secret}")),
                text_doc("clean.md", "", "nothing to see"),
            ],
            ..Default::default()
        },
    )
    .await;

    let stdin = std::fs::read_to_string(&capture)
        .expect("the configured command hook must have run and captured its stdin");
    assert!(!stdin.contains(&secret), "the configured command hook's stdin must not carry the raw secret");
    assert!(stdin.contains(MARKER), "the hook must see the redacted form instead");

    let captured: Input =
        serde_json::from_str(stdin.trim_start_matches('\u{feff}')).expect("the captured stdin must be the hook input protocol");
    assert_eq!(captured.tool_documents.len(), 2);
    assert!(!captured.tool_documents[0].text.contains(&secret));
    assert!(captured.tool_documents[0].text.contains(MARKER));
    assert_eq!(
        captured.tool_documents[1].text, "nothing to see",
        "clean attachments must survive byte-for-byte"
    );

    // The trailing pass still runs after the configured hooks.
    let docs = result.updated_tool_documents.unwrap();
    assert_eq!(docs.len(), 2);
    assert!(!docs[0].text.contains(&secret));
    assert_eq!(docs[1].text, "nothing to see");
}

#[tokio::test]
async fn final_redaction_pass_survives_explicit_redactor_entry() {
    for (name, explicit_name) in [
        ("unnamed explicit redactor", ""),
        ("explicit redactor copies the final pass name", "redact_secrets (final pass)"),
        (
            "explicit redactor copies the leading pass name",
            "redact_secrets (before configured hooks)",
        ),
    ] {
        let secret = fake_github_pat();
        let cfg = apply_agent_defaults(
            Some(Config {
                tool_response_transform: vec![
                    matcher(builtin_hook(explicit_name, REDACT_SECRETS)),
                    matcher(builtin_hook("", "reintroduce_secret")),
                ]
                .into(),
                ..Default::default()
            }),
            &redact_on(),
        );
        let result = dispatch(
            cfg,
            registry_with_reintroducer(&secret),
            Input {
                tool_name: "mcp_fetch".into(),
                tool_category: "mcp".into(),
                tool_response: Some(json!("fetched resource")),
                tool_documents: vec![text_doc("clean.md", "", "nothing to see")],
                ..Default::default()
            },
        )
        .await;
        let docs = result
            .updated_tool_documents
            .unwrap_or_else(|| panic!("{name}: the rewrite from the configured hook must reach the runtime"));
        assert_eq!(docs.len(), 1, "{name}");
        assert!(
            !docs[0].text.contains(&secret),
            "{name}: the final redaction pass must survive hook dedup"
        );
        assert!(docs[0].text.contains(MARKER), "{name}");
    }
}

#[tokio::test]
async fn explicit_redactor_copying_leading_pass_name_runs_in_place() {
    let secret = fake_github_pat();
    let tmp = tempfile::tempdir().unwrap();
    let capture = tmp.path().join("hook-stdin.json");
    let cfg = apply_agent_defaults(
        Some(Config {
            tool_response_transform: vec![
                matcher(builtin_hook("", "reintroduce_secret")),
                matcher(builtin_hook("redact_secrets (before configured hooks)", REDACT_SECRETS)),
                matcher(command_hook(capture_stdin_cmd(&capture))),
            ]
            .into(),
            ..Default::default()
        }),
        &redact_on(),
    );
    let result = dispatch(
        cfg,
        registry_with_reintroducer(&secret),
        Input {
            tool_name: "mcp_fetch".into(),
            tool_category: "mcp".into(),
            tool_response: Some(json!("fetched resource")),
            tool_documents: vec![text_doc("clean.md", "", "nothing to see")],
            ..Default::default()
        },
    )
    .await;

    let stdin = std::fs::read_to_string(&capture)
        .expect("the configured command hook must have run and captured its stdin");
    assert!(
        !stdin.contains(&secret),
        "the explicit redactor copying the leading pass name must still run at its configured position"
    );
    assert!(stdin.contains(MARKER));

    let docs = result.updated_tool_documents.unwrap();
    assert_eq!(docs.len(), 1);
    assert!(!docs[0].text.contains(&secret));
}
