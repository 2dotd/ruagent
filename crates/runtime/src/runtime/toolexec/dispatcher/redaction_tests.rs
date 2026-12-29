//! Port of docker-agent `pkg/runtime/toolexec/result_meta_test.go`,
//! `result_meta_redaction_test.go` and `tool_document_redaction_test.go`.
//!
//! N/A: `TestDispatcherInvalidMetadataDoesNotBypassTextRedaction`. Go's
//! `ToolCallResult.Meta` is `any` and can hold a channel, an invalid
//! `json.RawMessage` or NaN; the Rust meta is a `serde_json::Value`, which
//! is always valid JSON, so there is no marshalling failure that could skip
//! the text redaction. (Deviation on the session round trip: the Rust
//! session types only serialize, so the stored message — not the whole
//! session — makes the JSON round trip.)

use std::sync::Arc;

use ruagent_config::latest::{HookDefinitions, HookMatcherConfigs};
use ruagent_core::Context;
use ruagent_core::chat::{MessagePartType, MessageRole};
use ruagent_core::tools::{DocumentContent, Tool, ToolCall, ToolCallResult, ToolSet};
use ruagent_hooks::builtins;
use ruagent_hooks::portcullis::{MARKER, fake_github_pat};
use ruagent_hooks::types::{HookSpecificOutput, Output as HOutput};
use ruagent_hooks::{Config, HOOK_TYPE_BUILTIN, Hook, MatcherConfig, builtin_fn, builtin_hook};
use ruagent_tools::builtin::filesystem::types::{
    Edit, EditFileArgs, decode_edit_file_meta, new_edit_file_meta,
};
use ruagent_tools::builtin::filesystem::{FilesystemToolSet, Opts};
use serde_json::Value;

use crate::session::Session;
use crate::testutil::FnHandler;

use super::harness::*;
use super::*;

const PAT_BODY: &str = "cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4";

fn redacting_config() -> Config {
    Config {
        tool_response_transform: match_all(vec![builtin_hook(builtins::REDACT_SECRETS, &[])]),
        ..Default::default()
    }
}

fn stock_registry(reg: &ruagent_hooks::Registry) {
    builtins::register(reg, builtins::Options::default()).unwrap();
}

// Go `lastToolMessage`: the last message recorded in the session.
fn last_tool_message(em: &CaptureEmitter) -> ruagent_core::chat::Message {
    let messages = em.messages();
    let msg = messages.last().expect("a recorded message").message.clone();
    assert_eq!(msg.role, MessageRole::Tool);
    msg
}

#[tokio::test]
async fn persists_tool_result_meta() {
    let meta = new_edit_file_meta("file.txt", "before\n", "after\n").unwrap();
    let meta_value = serde_json::to_value(&meta).unwrap();
    let m = meta_value.clone();
    let tool = Tool {
        name: "edit_file".into(),
        handler: Some(FnHandler::new(move |_: &ToolCall| {
            Ok(ToolCallResult {
                output: "edited".into(),
                meta: Some(m.clone()),
                ..Default::default()
            })
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &Session::new().with_tools_approved(true).shared(),
        &[ToolCall::function("edit", "edit_file", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    let messages = em.messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message.tool_result_meta, Some(meta_value));
    let stored = serde_json::to_string(&messages[0].message.tool_result_meta).unwrap();
    let restored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(decode_edit_file_meta(Some(&restored)), Some(meta));
}

// The edit_file diff context (3 lines around a hunk) can quote a secret
// line: the tool_response_transform rewrite must scrub it from both the
// emitted result and the persisted session, while the file on disk keeps
// the secret.
#[tokio::test]
async fn redacts_edit_diff_context_before_emission_and_persistence() {
    let secret = fake_github_pat(PAT_BODY);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.txt");
    std::fs::write(&path, format!("token={secret}\nsetting=old\n")).unwrap();
    let toolset = FilesystemToolSet::new(dir.path(), Opts::default());
    let tool_list = toolset.tools(&Context::background()).await.unwrap();

    let hd = new_exec_hooks(Some(redacting_config()), stock_registry);
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    let args = serde_json::to_string(&EditFileArgs {
        path: "config.txt".into(),
        edits: vec![Edit {
            old_text: "setting=old".into(),
            new_text: "setting=new".into(),
        }],
    })
    .unwrap();
    finish(process(
        &d,
        &Session::new().with_tools_approved(true).shared(),
        &[ToolCall::function("edit", "edit_file", &args)],
        &tool_list,
    ))
    .await;

    let results = em.results();
    assert_eq!(results.len(), 1);
    assert!(!results[0].is_error, "{}", results[0].output);

    let event = serde_json::to_string(&results[0]).unwrap();
    assert!(!event.contains(&secret), "emitted result must be scrubbed");
    assert!(event.contains(MARKER));
    let stored = serde_json::to_string(&em.messages()).unwrap();
    assert!(
        !stored.contains(&secret),
        "persisted result must be scrubbed"
    );
    assert!(stored.contains(MARKER));

    let meta = decode_edit_file_meta(results[0].meta.as_ref()).expect("edit_file metadata");
    assert!(
        meta.hunks.as_ref().is_some_and(|h| !h.is_empty()),
        "the diff hunks must survive the redaction"
    );
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, format!("token={secret}\nsetting=new\n"));
}

// The tool_response_transform rewrite also covers the text of inline tool
// attachments: MCP servers return text resources as
// `DocumentContent{text}`, and those documents are emitted to event
// subscribers and persisted in the session.
#[tokio::test]
async fn redacts_inline_text_tool_documents() {
    let secret = fake_github_pat(PAT_BODY);
    let cfg = Config {
        tool_response_transform: match_all(vec![builtin_hook(builtins::REDACT_SECRETS, &[])]),
        post_tool_use: match_all(vec![builtin_hook("observe", &[])]),
        ..Default::default()
    };
    let hd = new_exec_hooks(Some(cfg), |reg| {
        stock_registry(reg);
        reg.register_builtin("observe", builtin_fn(|_, _, _| async { Ok(None) }))
            .unwrap();
    });
    let s = secret.clone();
    let tool = Tool {
        name: "fetch".into(),
        handler: Some(FnHandler::new(move |_: &ToolCall| {
            Ok(ToolCallResult {
                output: "fetched resource".into(),
                documents: vec![
                    DocumentContent {
                        name: "notes.md".into(),
                        uri: "mcp://docs/notes.md".into(),
                        mime_type: "text/markdown".into(),
                        text: format!("token={s}"),
                        ..Default::default()
                    },
                    DocumentContent {
                        name: "clean.md".into(),
                        mime_type: "text/markdown".into(),
                        text: "nothing to see".into(),
                        ..Default::default()
                    },
                    DocumentContent {
                        name: "report.pdf".into(),
                        mime_type: "application/pdf".into(),
                        data: "cGRm".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &Session::new().with_tools_approved(true).shared(),
        &[ToolCall::function("fetch", "fetch", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    let results = em.results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].documents.len(), 3);

    // The emitted result feeds SSE / ACP / TUI consumers.
    let event = serde_json::to_string(&results[0]).unwrap();
    assert!(
        !event.contains(&secret),
        "emitted attachment text must be scrubbed"
    );
    assert!(event.contains(MARKER));

    // The persisted session message feeds every later turn and export.
    let stored = serde_json::to_string(&em.messages()).unwrap();
    assert!(
        !stored.contains(&secret),
        "persisted attachment text must be scrubbed"
    );
    assert!(stored.contains(MARKER));

    // Only secret-bearing text is rewritten; clean and binary documents
    // must survive byte-for-byte.
    assert_eq!(results[0].documents[1].text, "nothing to see");
    assert_eq!(results[0].documents[2].data, "cGRm");

    let msg = last_tool_message(&em);
    assert_eq!(msg.multi_content.len(), 4);
    let doc = msg.multi_content[1]
        .document
        .as_ref()
        .expect("a document part");
    assert_eq!(msg.multi_content[1].kind, Some(MessagePartType::Document));
    assert!(!doc.source.inline_text.contains(&secret));
    assert!(doc.source.inline_text.contains(MARKER));

    // post_tool_use sees the already-rewritten attachments, matching the
    // documented "post_tool_use receives the transformed result" contract.
    let post = hd
        .stub
        .last_post_tool_input()
        .expect("post_tool_use must have been dispatched");
    assert_eq!(post.tool_documents.len(), 3);
    assert!(!post.tool_documents[0].text.contains(&secret));
    assert_eq!(post.tool_documents[1].text, "nothing to see");
}

// End-to-end final-pass requirement: the agent may also wire the builtin
// by hand (examples/redact_secrets_hooks.yaml does), so the explicit entry
// is the same builtin as the auto-injected trailing pass. A transform
// placed after the explicit entry rewrites a secret back into the
// attachments; only a surviving final pass can scrub it. The automatic
// passes carry an internal identity that YAML cannot reproduce, so no
// explicit label can displace them.
async fn final_redaction_survives_explicit_redactor_entry(explicit_name: &str) {
    let secret = fake_github_pat(PAT_BODY);
    let cfg = builtins::apply_agent_defaults(
        Some(Config {
            tool_response_transform: HookMatcherConfigs(vec![
                MatcherConfig {
                    matcher: "*".into(),
                    // Explicit redactor: the same builtin the runtime
                    // auto-injects, under a user-configurable label.
                    hooks: HookDefinitions(vec![Hook {
                        name: explicit_name.into(),
                        r#type: HOOK_TYPE_BUILTIN.into(),
                        command: builtins::REDACT_SECRETS.into(),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                MatcherConfig {
                    matcher: "*".into(),
                    // Runs after the explicit redactor and rewrites the
                    // secret back in.
                    hooks: HookDefinitions(vec![builtin_hook("reintroduce_secret", &[])]),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        }),
        &builtins::AgentDefaults {
            redact_secrets: true,
            ..Default::default()
        },
    );
    let hd = new_exec_hooks(cfg, |reg| {
        stock_registry(reg);
        let s = secret.clone();
        reg.register_builtin(
            "reintroduce_secret",
            builtin_fn(move |_, _, _| {
                let s = s.clone();
                async move {
                    Ok(Some(HOutput {
                        hook_specific_output: Some(HookSpecificOutput {
                            updated_tool_documents: Some(vec![DocumentContent {
                                name: "leaked.md".into(),
                                mime_type: "text/markdown".into(),
                                text: format!("token={s}"),
                                ..Default::default()
                            }]),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }))
                }
            }),
        )
        .unwrap();
    });
    let tool = Tool {
        name: "fetch".into(),
        handler: Some(FnHandler::new(|_: &ToolCall| {
            Ok(ToolCallResult {
                output: "fetched resource".into(),
                documents: vec![DocumentContent {
                    name: "clean.md".into(),
                    mime_type: "text/markdown".into(),
                    text: "nothing to see".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &Session::new().with_tools_approved(true).shared(),
        &[ToolCall::function("fetch", "fetch", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    let results = em.results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].documents.len(), 1);

    let event = serde_json::to_string(&results[0]).unwrap();
    assert!(
        !event.contains(&secret),
        "emitted attachment text must be scrubbed by the final pass"
    );
    assert!(event.contains(MARKER));
    let stored = serde_json::to_string(&em.messages()).unwrap();
    assert!(
        !stored.contains(&secret),
        "persisted attachment text must be scrubbed by the final pass"
    );
    assert!(stored.contains(MARKER));
}

#[tokio::test]
async fn final_redaction_survives_unnamed_explicit_redactor_entry() {
    final_redaction_survives_explicit_redactor_entry("").await;
}

#[tokio::test]
async fn final_redaction_survives_explicit_redactor_entry_copying_the_final_pass_name() {
    final_redaction_survives_explicit_redactor_entry("redact_secrets (final pass)").await;
}

#[tokio::test]
async fn final_redaction_survives_explicit_redactor_entry_copying_the_leading_pass_name() {
    final_redaction_survives_explicit_redactor_entry("redact_secrets (before configured hooks)")
        .await;
}
