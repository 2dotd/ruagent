//! Port of `redact_secrets_test.go`.

use std::sync::Arc;

use ruagent_core::chat::{Document, DocumentSource, Message, MessagePart, MessagePartType, MessageRole};
use ruagent_core::tools::{DocumentContent, FunctionCall, ToolCall};
use serde_json::{json, Value};

use super::support::*;
use crate::builtins::redact_secrets::redact_secrets;
use crate::builtins::{apply_agent_defaults, AgentDefaults, REDACT_SECRETS};
use crate::config::HOOK_TYPE_BUILTIN;
use crate::executor::Executor;
use crate::portcullis::{self, MARKER};
use crate::types::{EventType, Input, Output};

pub(super) fn fake_github_pat() -> String {
    portcullis::fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4")
}

fn redact(input: &Input) -> Option<Output> {
    redact_secrets(&ctx(), input, &[]).unwrap()
}

#[test]
fn redact_secrets_scrubs_top_level_string_value() {
    for event in [EventType::TOOL_INPUT_TRANSFORM, EventType::PRE_TOOL_USE] {
        let secret = fake_github_pat();
        let input = Input {
            hook_event_name: event.clone(),
            tool_name: "shell".into(),
            tool_input: obj(json!({
                "command": format!("curl -H 'Authorization: token {secret}' https://api.github.com"),
                "timeout": 30,
            })),
            ..Default::default()
        };
        let out = redact(&input).expect("must return Output when redaction happened");
        let hso = out.hook_specific_output.unwrap();
        let updated = hso.updated_input.unwrap();
        let cmd = updated["command"].as_str().expect("changed key must appear in updated_input");
        assert!(!cmd.contains(&secret), "{event}: raw secret must be gone");
        assert!(cmd.contains(MARKER), "{event}");
        assert!(!updated.contains_key("timeout"), "{event}: unchanged keys need no patch");
        assert_eq!(hso.hook_event_name, event);
    }
}

#[test]
fn redact_secrets_returns_nil_when_nothing_changed() {
    let out = redact(&Input {
        hook_event_name: EventType::PRE_TOOL_USE,
        tool_name: "shell".into(),
        tool_input: obj(json!({"command": "ls -la", "timeout": 30})),
        ..Default::default()
    });
    assert!(out.is_none(), "no secrets, no Output");
}

#[test]
fn redact_secrets_handles_nil_and_empty_inputs() {
    // Go's nil-input row is not representable; a nil and an empty
    // ToolInput map are the same empty Map here.
    let out = redact(&Input {
        hook_event_name: EventType::PRE_TOOL_USE,
        ..Default::default()
    });
    assert!(out.is_none());
}

#[test]
fn redact_secrets_walks_nested_structures() {
    let secret = format!("dckr_pat_{}", "A".repeat(27));
    let input = Input {
        hook_event_name: EventType::PRE_TOOL_USE,
        tool_name: "http_request".into(),
        tool_input: obj(json!({
            "headers": {"Authorization": format!("Bearer {secret}"), "Accept": "application/json"},
            "tags": ["prod", secret, 42],
        })),
        ..Default::default()
    };
    let updated = redact(&input).unwrap().hook_specific_output.unwrap().updated_input.unwrap();

    let auth = updated["headers"]["Authorization"].as_str().unwrap();
    assert!(!auth.contains(&secret));
    assert!(auth.contains(MARKER));
    assert_eq!(updated["headers"]["Accept"], "application/json", "non-secret header preserved");

    let tags = updated["tags"].as_array().unwrap();
    assert_eq!(tags.len(), 3);
    assert_eq!(tags[0], "prod");
    let tag1 = tags[1].as_str().unwrap();
    assert!(!tag1.contains(&secret));
    assert!(tag1.contains(MARKER));
    assert_eq!(tags[2], json!(42));
}

#[tokio::test]
async fn redact_secrets_is_registered() {
    let handler = registry()
        .lookup_builtin(REDACT_SECRETS)
        .unwrap_or_else(|| panic!("builtin {REDACT_SECRETS:?} must be registered"));
    let secret = fake_github_pat();
    let input = Input {
        hook_event_name: EventType::PRE_TOOL_USE,
        tool_name: "shell".into(),
        tool_input: obj(json!({"cmd": secret})),
        ..Default::default()
    };
    let out = call(&handler, input, &[]).await.unwrap().unwrap();
    let cmd = out.hook_specific_output.unwrap().updated_input.unwrap()["cmd"].clone();
    assert!(!cmd.as_str().unwrap().contains(&secret));
}

#[test]
fn apply_agent_defaults_injects_redact_secrets() {
    let cfg = apply_agent_defaults(
        None,
        &AgentDefaults {
            redact_secrets: true,
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(cfg.tool_input_transform.len(), 1);
    assert_eq!(cfg.tool_input_transform[0].matcher, "*");
    assert_eq!(cfg.tool_input_transform[0].hooks.len(), 1);
    assert_eq!(cfg.tool_input_transform[0].hooks[0].r#type, HOOK_TYPE_BUILTIN);
    assert_eq!(cfg.tool_input_transform[0].hooks[0].command, REDACT_SECRETS);
    assert!(cfg.pre_tool_use.is_empty(), "argument scrubbing moved off pre_tool_use");

    assert_eq!(cfg.before_llm_call.len(), 1);
    assert_eq!(cfg.before_llm_call[0].r#type, HOOK_TYPE_BUILTIN);
    assert_eq!(cfg.before_llm_call[0].command, REDACT_SECRETS);

    let redact_transform = cfg
        .tool_response_transform
        .iter()
        .rfind(|m| m.hooks.len() == 1 && m.hooks[0].command == REDACT_SECRETS)
        .expect("tool_response_transform redactor");
    assert_eq!(redact_transform.matcher, "*");
    assert_eq!(redact_transform.hooks[0].r#type, HOOK_TYPE_BUILTIN);
}

#[test]
fn redact_secrets_scrubs_outgoing_messages() {
    let secret = fake_github_pat();
    let input = Input {
        hook_event_name: EventType::BEFORE_LLM_CALL,
        messages: vec![
            Message::user(format!("the token is {secret}")),
            Message::assistant("never mention secrets"),
        ],
        ..Default::default()
    };
    let hso = redact(&input).expect("a hit must produce a rewrite").hook_specific_output.unwrap();
    assert_eq!(hso.hook_event_name, EventType::BEFORE_LLM_CALL);
    let rewritten = hso.updated_messages.unwrap();
    assert_eq!(rewritten.len(), 2, "rewrite must cover the full slice, not just the dirty entries");
    assert!(!rewritten[0].content.contains(&secret));
    assert!(rewritten[0].content.contains(MARKER));
    assert_eq!(rewritten[1].content, "never mention secrets", "clean messages must pass through verbatim");
}

#[test]
fn redact_secrets_before_llm_call_no_op_on_clean_messages() {
    let input = Input {
        hook_event_name: EventType::BEFORE_LLM_CALL,
        messages: vec![Message::user("hello"), Message::assistant("how can I help")],
        ..Default::default()
    };
    assert!(redact(&input).is_none(), "clean conversation, nil Output");
}

#[test]
fn redact_secrets_before_llm_call_scrubs_tool_call_arguments() {
    let secret = fake_github_pat();
    let input = Input {
        hook_event_name: EventType::BEFORE_LLM_CALL,
        messages: vec![Message {
            role: MessageRole::Assistant,
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                function: FunctionCall {
                    name: "shell".into(),
                    arguments: format!(r#"{{"cmd":"curl -H 'Authorization: {secret}'"}}"#),
                },
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let rewritten = redact(&input).unwrap().hook_specific_output.unwrap().updated_messages.unwrap();
    assert_eq!(rewritten.len(), 1);
    assert_eq!(rewritten[0].tool_calls.len(), 1);
    let args = &rewritten[0].tool_calls[0].function.arguments;
    assert!(!args.contains(&secret));
    assert!(args.contains(MARKER));
}

#[test]
fn redact_secrets_scrubs_tool_output() {
    let secret = fake_github_pat();
    let input = Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_name: "shell".into(),
        tool_response: Some(json!(format!("output: {secret} please use it"))),
        ..Default::default()
    };
    let hso = redact(&input).unwrap().hook_specific_output.unwrap();
    assert_eq!(hso.hook_event_name, EventType::TOOL_RESPONSE_TRANSFORM);
    let r = hso
        .updated_tool_response
        .expect("a hit must yield Some (None signals 'no rewrite')");
    assert!(!r.contains(&secret));
    assert!(r.contains(MARKER));
}

#[test]
fn redact_secrets_tool_output_no_op_on_clean_response() {
    let input = Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_name: "shell".into(),
        tool_response: Some(json!("clean output, nothing to scrub")),
        ..Default::default()
    };
    assert!(redact(&input).is_none());
}

#[test]
fn redact_secrets_tool_output_ignores_non_string_response() {
    let input = Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_name: "mcp_thing".into(),
        tool_response: Some(json!({"structured": "payload"})),
        ..Default::default()
    };
    assert!(redact(&input).is_none());
}

fn doc(name: &str, uri: &str, mime: &str, text: &str, data: &str) -> DocumentContent {
    DocumentContent {
        name: name.into(),
        uri: uri.into(),
        mime_type: mime.into(),
        data: data.into(),
        text: text.into(),
    }
}

#[test]
fn redact_secrets_scrubs_tool_documents() {
    let secret = fake_github_pat();
    let input = Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_name: "mcp_fetch".into(),
        tool_documents: vec![
            doc("notes.md", "mcp://docs/notes.md", "text/markdown", &format!("token={secret}"), ""),
            doc("clean.md", "", "text/markdown", "nothing to see", ""),
            doc("report.pdf", "", "application/pdf", "", "cGRm"),
        ],
        ..Default::default()
    };
    let docs = redact(&input).unwrap().hook_specific_output.unwrap().updated_tool_documents.unwrap();
    assert_eq!(docs.len(), 3);
    assert!(!docs[0].text.contains(&secret));
    assert!(docs[0].text.contains(MARKER));
    assert_eq!(docs[1].text, "nothing to see", "clean attachment must survive unchanged");
    assert_eq!(docs[2].data, "cGRm", "binary attachment must survive unchanged");
    assert!(input.tool_documents[0].text.contains(&secret), "the caller's slice must not be mutated");
}

#[test]
fn redact_secrets_scrubs_tool_document_string_fields() {
    let secret = fake_github_pat();
    for field in ["name", "uri", "mime"] {
        let mut d = doc("notes.md", "mcp://docs/notes.md", "text/markdown", "clean", "");
        match field {
            "name" => d.name = format!("{secret}.md"),
            "uri" => d.uri = format!("mcp://docs/?token={secret}"),
            _ => d.mime_type = format!("text/plain; token={secret}"),
        }
        let input = Input {
            hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
            tool_documents: vec![d],
            ..Default::default()
        };
        let docs = redact(&input)
            .unwrap_or_else(|| panic!("{field}: a hit in any string field must produce a rewrite"))
            .hook_specific_output
            .unwrap()
            .updated_tool_documents
            .unwrap();
        assert_eq!(docs.len(), 1, "{field}");
        let u = &docs[0];
        for v in [&u.name, &u.uri, &u.mime_type, &u.text] {
            assert!(!v.contains(&secret), "{field}: {v}");
        }
        assert!(format!("{}{}{}", u.name, u.uri, u.mime_type).contains(MARKER), "{field}");
    }
}

#[test]
fn redact_secrets_tool_documents_no_op_on_clean_attachments() {
    let input = Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_documents: vec![
            doc("clean.md", "", "text/markdown", "nothing to see", ""),
            doc("report.pdf", "", "application/pdf", "", "cGRm"),
        ],
        ..Default::default()
    };
    assert!(redact(&input).is_none());
}

#[test]
fn redact_secrets_lenient_on_unsupported_event() {
    let input = Input {
        hook_event_name: EventType::SESSION_START,
        ..Default::default()
    };
    assert!(redact(&input).is_none());
}

#[tokio::test]
async fn redact_secrets_tool_input_transform_end_to_end() {
    let cfg = apply_agent_defaults(
        None,
        &AgentDefaults {
            redact_secrets: true,
            ..Default::default()
        },
    );
    let wd = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(cfg.as_ref(), &path_str(wd.path()), None, Some(Arc::new(registry())));
    assert!(!exec.has(&EventType::PRE_TOOL_USE));
    assert!(exec.has(&EventType::TOOL_INPUT_TRANSFORM));

    let secret = fake_github_pat();
    let mut input = Input {
        tool_name: "shell".into(),
        tool_input: obj(json!({"cmd": format!("echo {secret}"), "cwd": "/tmp"})),
        ..Default::default()
    };
    let result = exec
        .dispatch(&ctx(), &EventType::TOOL_INPUT_TRANSFORM, &mut input)
        .await
        .unwrap();
    assert!(result.allowed);
    let modified = result.modified_input.unwrap();
    let cmd = modified["cmd"].as_str().unwrap();
    assert!(!cmd.contains(&secret));
    assert!(cmd.contains(MARKER));
    assert_eq!(modified["cwd"], Value::from("/tmp"), "untouched keys are preserved");
}

// Not ported: TestRedactSecretsBeforeLLMCallScrubsProviderRequestContext,
// TestRedactSecretsBeforeLLMCallScrubsCompactionRequestContext and
// TestRedactSecretsBeforeLLMCallKeepsCleanRequestContextBytes need
// chat.Message.ProviderState / Compaction, which the Rust chat::Message
// does not have yet.

fn document_message(parts: Vec<MessagePart>) -> Message {
    Message {
        role: MessageRole::User,
        multi_content: parts,
        ..Default::default()
    }
}

fn document_part(document: Option<Document>) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document,
    }
}

#[test]
fn redact_secrets_before_llm_call_scrubs_documents_without_mutating_history() {
    let secret = fake_github_pat();
    for field in ["text", "name", "mime"] {
        let mut d = Document {
            name: "notes.json".into(),
            mime_type: "application/json".into(),
            size: 5,
            source: DocumentSource {
                inline_text: "clean".into(),
                ..Default::default()
            },
        };
        match field {
            "text" => {
                d.source.inline_text = format!(r#"{{"token":"{secret}"}}"#);
                d.size = d.source.inline_text.len() as i64;
            }
            "name" => d.name = secret.clone(),
            _ => d.mime_type = format!("text/plain; token={secret}"),
        }
        let original = d.clone();
        let input = Input {
            hook_event_name: EventType::BEFORE_LLM_CALL,
            messages: vec![document_message(vec![document_part(Some(d))])],
            ..Default::default()
        };
        let out = redact(&input)
            .unwrap_or_else(|| panic!("{field}: document-only changes must trigger updated_messages"));
        let msgs = out.hook_specific_output.unwrap().updated_messages.unwrap();
        let u = msgs[0].multi_content[0].document.as_ref().unwrap();
        assert!(!u.source.inline_text.contains(&secret), "{field}");
        assert!(!u.name.contains(&secret), "{field}");
        assert!(!u.mime_type.contains(&secret), "{field}");
        assert_eq!(u.source.inline_text.len() as i64, u.size, "{field}");
        assert_eq!(input.messages[0].multi_content[0].document.as_ref(), Some(&original), "{field}");
    }
}

#[test]
fn redact_secrets_clean_and_binary_documents() {
    let input = Input {
        hook_event_name: EventType::BEFORE_LLM_CALL,
        messages: vec![Message {
            multi_content: vec![
                document_part(Some(Document {
                    name: "notes".into(),
                    mime_type: "text/plain".into(),
                    size: 5,
                    source: DocumentSource {
                        inline_text: "clean".into(),
                        ..Default::default()
                    },
                })),
                document_part(Some(Document {
                    name: "image".into(),
                    mime_type: "image/png".into(),
                    source: DocumentSource {
                        inline_data: b"opaque bytes".to_vec(),
                        ..Default::default()
                    },
                    ..Default::default()
                })),
                document_part(None),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(redact(&input).is_none());
}

fn request_context_with(transient: &str) -> Value {
    serde_json::from_str(&format!(
        r#"{{"v":1,"baseline":{{"system":[{{"type":"text","text":"You are helpful"}}],"tools":[{{"name":"shell","input_schema":{{"type":"object","maximum":9007199254740993}}}}]}},"update":{{"add_tools":["shell"],"transient":["{transient}"]}}}}"#
    ))
    .unwrap()
}

fn before_llm(messages: Vec<Message>) -> Input {
    Input {
        hook_event_name: EventType::BEFORE_LLM_CALL,
        messages,
        ..Default::default()
    }
}

#[test]
fn redact_secrets_before_llm_call_scrubs_provider_request_context() {
    use ruagent_core::chat::ProviderState;
    let secret = fake_github_pat();
    let raw_content = json!([{"type": "text", "text": "ok", "signature": secret}]);
    let original = Message {
        role: MessageRole::Assistant,
        content: "ok".into(),
        provider_state: Some(ProviderState {
            provider: "anthropic".into(),
            content: raw_content.clone(),
            content_hash: "h".into(),
            request_context: Some(request_context_with(&format!("the token is {secret}"))),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = before_llm(vec![original]);
    let out = redact_secrets(&ctx(), &input, &[]).unwrap().expect("request-context hit must rewrite");
    let rewritten = out.hook_specific_output.unwrap().updated_messages.unwrap();
    assert_eq!(rewritten.len(), 1);
    let state = rewritten[0].provider_state.as_ref().unwrap();
    let rc = state.request_context.as_ref().unwrap();
    let rc_s = rc.to_string();
    assert!(!rc_s.contains(&secret));
    assert!(rc_s.contains(MARKER));
    assert_eq!(state.provider, "anthropic");
    assert_eq!(state.content_hash, "h");
    assert_eq!(state.content, raw_content, "signed raw content must be left untouched");
    assert_eq!(rc["v"], 1);
    assert_eq!(rc["baseline"]["system"][0]["text"], "You are helpful");
    assert_eq!(rc["update"]["add_tools"], json!(["shell"]));
    assert_eq!(rc["update"]["transient"], json!([format!("the token is {MARKER}")]));
    assert!(rc_s.contains("9007199254740993"), "numbers must survive the rewrite exactly");
    let stored = input.messages[0].provider_state.as_ref().unwrap();
    assert!(stored.request_context.as_ref().unwrap().to_string().contains(&secret), "history must not be mutated");
}

#[test]
fn redact_secrets_before_llm_call_scrubs_compaction_request_context() {
    use ruagent_core::chat::{CompactionResult, SUMMARY_MESSAGE_PREFIX};
    let secret = fake_github_pat();
    let block = json!({"type": "compaction", "content": "opaque"});
    let original = Message {
        role: MessageRole::User,
        content: format!("{SUMMARY_MESSAGE_PREFIX}summary"),
        compaction: Some(CompactionResult {
            summary: "summary".into(),
            block: Some(block.clone()),
            provider: "anthropic".into(),
            request_context: Some(request_context_with(&secret)),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = before_llm(vec![original.clone()]);
    let out = redact_secrets(&ctx(), &input, &[]).unwrap().unwrap();
    let rewritten = out.hook_specific_output.unwrap().updated_messages.unwrap();
    let c = rewritten[0].compaction.as_ref().unwrap();
    let rc = c.request_context.as_ref().unwrap().to_string();
    assert!(!rc.contains(&secret));
    assert!(rc.contains(MARKER));
    assert_eq!(c.block, Some(block));
    assert_eq!(c.summary, "summary");
    assert_eq!(rewritten[0].content, original.content);
    let stored = input.messages[0].compaction.as_ref().unwrap();
    assert!(stored.request_context.as_ref().unwrap().to_string().contains(&secret));
}

#[test]
fn redact_secrets_before_llm_call_keeps_clean_request_context_bytes() {
    use ruagent_core::chat::ProviderState;
    // Go's "malformed" row needs invalid JSON bytes; a serde_json::Value is
    // always valid JSON, so only "clean" and "empty" apply.
    for (name, rc) in [("clean", Some(request_context_with("remember to be brief"))), ("empty", None)] {
        let input = before_llm(vec![Message {
            role: MessageRole::Assistant,
            content: "ok".into(),
            provider_state: Some(ProviderState {
                provider: "anthropic".into(),
                request_context: rc,
                ..Default::default()
            }),
            ..Default::default()
        }]);
        assert!(redact_secrets(&ctx(), &input, &[]).unwrap().is_none(), "{name}");
    }
}