//! Golden-file wire-compatibility tests.
//!
//! Port of acp-go-sdk v0.13.5 `json_parity_test.go` (5 test groups, 33 golden
//! files in `crates/acp/testdata/json_golden/`, copied verbatim from the
//! SDK's `testdata/json_golden/`).
//!
//! The Go test compares `reflect.DeepEqual` on generic `any` values (key
//! order irrelevant); here we canonicalize by recursively sorting object
//! keys before comparing. Each case asserts:
//!   1. every builder serializes to the golden JSON (forward),
//!   2. golden JSON → type → JSON round-trips structurally.

use std::fs;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use super::helpers::*;
use super::types_gen::*;

/// Recursively sort object keys so comparison is key-order independent
/// (mirrors Go's `reflect.DeepEqual` on `map[string]any`).
fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut pairs: Vec<(String, Value)> = m
                .iter()
                .map(|(k, val)| (k.clone(), canonical(val)))
                .collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(pairs.into_iter().collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

fn must_read_golden(name: &str) -> Value {
    let path = format!(
        "{}/testdata/json_golden/{}.json",
        env!("CARGO_MANIFEST_DIR"),
        name
    );
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read golden {}: {e}", path));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse golden {}: {e}", path))
}

/// Go `runGolden[T]` (json_parity_test.go): forward-marshal each builder and
/// round-trip the golden file through the type.
fn run_golden<T: Serialize + DeserializeOwned>(name: &str, builds: Vec<T>) {
    let want = must_read_golden(name);
    let want_c = canonical(&want);
    for (i, build) in builds.into_iter().enumerate() {
        let got = serde_json::to_value(&build)
            .unwrap_or_else(|e| panic!("{name} builder {i} marshal: {e}"));
        let got_c = canonical(&got);
        assert_eq!(
            got_c, want_c,
            "{name} marshal mismatch (builder {i})\n got: {got}\nwant: {want}"
        );
    }
    // Unmarshal golden into type, then marshal again and compare (round-trip).
    let v: T =
        serde_json::from_value(want.clone()).unwrap_or_else(|e| panic!("{name} unmarshal: {e}"));
    let round = serde_json::to_value(&v).unwrap_or_else(|e| panic!("{name} re-marshal: {e}"));
    let round_c = canonical(&round);
    assert_eq!(
        round_c, want_c,
        "{name} round-trip mismatch\n got: {round}\nwant: {want}"
    );
}

fn text_resource(uri: &str, mime: &str, text: &str) -> EmbeddedResourceResource {
    EmbeddedResourceResource::TextResourceContents(TextResourceContents {
        meta: None,
        mime_type: Some(mime.to_string()),
        text: text.to_string(),
        uri: uri.to_string(),
    })
}

fn blob_resource(uri: &str, mime: &str, blob: &str) -> EmbeddedResourceResource {
    EmbeddedResourceResource::BlobResourceContents(BlobResourceContents {
        meta: None,
        blob: blob.to_string(),
        mime_type: Some(mime.to_string()),
        uri: uri.to_string(),
    })
}

fn plan_entry(content: &str, priority: PlanEntryPriority, status: PlanEntryStatus) -> PlanEntry {
    PlanEntry {
        meta: None,
        content: content.to_string(),
        priority,
        status,
    }
}

fn location(path: &str) -> ToolCallLocation {
    ToolCallLocation {
        meta: None,
        line: None,
        path: path.to_string(),
    }
}

/// Go `TestJSONGolden_ContentBlocks` (json_parity_test.go).
#[test]
fn json_golden_content_blocks() {
    run_golden(
        "content_text",
        vec![text_block("What's the weather like today?")],
    );
    run_golden(
        "content_image",
        vec![image_block(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB...",
            "image/png",
        )],
    );
    run_golden(
        "content_audio",
        vec![audio_block(
            "UklGRiQAAABXQVZFZm10IBAAAAABAAEAQB8AAAB...",
            "audio/wav",
        )],
    );
    run_golden(
        "content_resource_text",
        vec![resource_block(text_resource(
            "file:///home/user/script.py",
            "text/x-python",
            "def hello():\n    print('Hello, world!')",
        ))],
    );
    run_golden(
        "content_resource_blob",
        vec![resource_block(blob_resource(
            "file:///home/user/document.pdf",
            "application/pdf",
            "<b64>",
        ))],
    );
    // Two builders: raw struct literal, then helper + field mutation.
    let literal = match resource_link_block("document.pdf", "file:///home/user/document.pdf") {
        ContentBlock::ResourceLink(mut rl) => {
            rl.mime_type = Some("application/pdf".into());
            rl.size = Some(1024000);
            ContentBlock::ResourceLink(rl)
        }
        other => panic!("expected resource_link, got {other:?}"),
    };
    let helper = {
        let mut cb = resource_link_block("document.pdf", "file:///home/user/document.pdf");
        if let ContentBlock::ResourceLink(rl) = &mut cb {
            rl.mime_type = Some("application/pdf".into());
            rl.size = Some(1024000);
        }
        cb
    };
    // Sanity: both builders produce the same block.
    assert_eq!(literal, helper);
    run_golden("content_resource_link", vec![literal, helper]);
}

/// Go `TestJSONGolden_ToolCallContent` (json_parity_test.go).
#[test]
fn json_golden_tool_call_content() {
    run_golden(
        "tool_content_content_text",
        vec![tool_content(text_block(
            "Analysis complete. Found 3 issues.",
        ))],
    );
    run_golden(
        "tool_content_diff",
        vec![tool_diff_content(
            "/home/user/project/src/config.json",
            "{\n  \"debug\": true\n}",
            Some("{\n  \"debug\": false\n}".to_string()),
        )],
    );
    run_golden(
        "tool_content_diff_no_old",
        vec![tool_diff_content(
            "/home/user/project/src/config.json",
            "{\n  \"debug\": true\n}",
            None,
        )],
    );
    run_golden("tool_content_terminal", vec![tool_terminal_ref("term_001")]);
}

/// Go `TestJSONGolden_RequestPermissionOutcome` (json_parity_test.go).
#[test]
fn json_golden_request_permission_outcome() {
    run_golden(
        "permission_outcome_selected",
        vec![
            RequestPermissionOutcome::Selected(RequestPermissionOutcomeSelected {
                meta: None,
                option_id: "allow-once".into(),
                outcome: "selected".into(),
            }),
            new_request_permission_outcome_selected("allow-once"),
        ],
    );
    run_golden(
        "permission_outcome_cancelled",
        vec![
            RequestPermissionOutcome::Cancelled(RequestPermissionOutcomeCancelled {
                outcome: "cancelled".into(),
            }),
            new_request_permission_outcome_cancelled(),
        ],
    );
}

/// Go `TestJSONGolden_SessionUpdates` (json_parity_test.go).
#[test]
fn json_golden_session_updates() {
    run_golden(
        "session_update_user_message_chunk",
        vec![
            SessionUpdate::UserMessageChunk(SessionUpdateUserMessageChunk {
                meta: None,
                content: text_block("What's the capital of France?"),
                message_id: None,
                session_update: String::new(),
            }),
            update_user_message_text("What's the capital of France?"),
        ],
    );
    run_golden(
        "session_update_agent_message_chunk",
        vec![
            SessionUpdate::AgentMessageChunk(SessionUpdateAgentMessageChunk {
                meta: None,
                content: text_block("The capital of France is Paris."),
                message_id: None,
                session_update: String::new(),
            }),
            update_agent_message_text("The capital of France is Paris."),
        ],
    );
    run_golden(
        "session_update_agent_thought_chunk",
        vec![
            SessionUpdate::AgentThoughtChunk(SessionUpdateAgentThoughtChunk {
                meta: None,
                content: text_block("Thinking about best approach..."),
                message_id: None,
                session_update: String::new(),
            }),
            update_agent_thought_text("Thinking about best approach..."),
        ],
    );
    let plan_entries = vec![
        plan_entry(
            "Check for syntax errors",
            PlanEntryPriority::high(),
            PlanEntryStatus::pending(),
        ),
        plan_entry(
            "Identify potential type issues",
            PlanEntryPriority::medium(),
            PlanEntryStatus::pending(),
        ),
    ];
    run_golden(
        "session_update_plan",
        vec![
            SessionUpdate::Plan(SessionUpdatePlan {
                meta: None,
                entries: plan_entries.clone(),
                session_update: String::new(),
            }),
            update_plan(plan_entries),
        ],
    );
    run_golden(
        "session_update_tool_call",
        vec![
            SessionUpdate::ToolCall(SessionUpdateToolCall {
                meta: None,
                content: vec![],
                kind: ToolKind::read(),
                locations: vec![],
                raw_input: None,
                raw_output: None,
                session_update: String::new(),
                status: ToolCallStatus::pending(),
                title: "Reading configuration file".into(),
                tool_call_id: "call_001".into(),
            }),
            start_tool_call(
                "call_001",
                "Reading configuration file",
                vec![
                    with_start_kind(ToolKind::read()),
                    with_start_status(ToolCallStatus::pending()),
                ],
            ),
        ],
    );
    run_golden(
        "session_update_tool_call_read",
        vec![start_read_tool_call(
            "call_001",
            "Reading configuration file",
            "/home/user/project/src/config.json",
            vec![],
        )],
    );
    run_golden(
        "session_update_tool_call_edit",
        vec![start_edit_tool_call(
            "call_003",
            "Apply edit",
            "/home/user/project/src/config.json",
            Value::String("print('hello')".into()),
            vec![],
        )],
    );
    run_golden(
        "session_update_tool_call_locations_rawinput",
        vec![start_tool_call(
            "call_lr",
            "Tracking file",
            vec![with_start_locations(vec![location(
                "/home/user/project/src/config.json",
            )])],
        )],
    );
    run_golden(
        "session_update_tool_call_update_content",
        vec![
            SessionUpdate::ToolCallUpdate(SessionToolCallUpdate {
                meta: None,
                content: vec![tool_content(text_block("Found 3 configuration files..."))],
                kind: None,
                locations: vec![],
                raw_input: None,
                raw_output: None,
                session_update: String::new(),
                status: Some(ToolCallStatus::in_progress()),
                title: None,
                tool_call_id: "call_001".into(),
            }),
            update_tool_call(
                "call_001",
                vec![
                    with_update_status(ToolCallStatus::in_progress()),
                    with_update_content(vec![tool_content(text_block(
                        "Found 3 configuration files...",
                    ))]),
                ],
            ),
        ],
    );
    run_golden(
        "session_update_tool_call_update_more_fields",
        vec![update_tool_call(
            "call_010",
            vec![
                with_update_title("Processing changes"),
                with_update_kind(ToolKind::edit()),
                with_update_status(ToolCallStatus::completed()),
                with_update_locations(vec![location("/home/user/project/src/config.json")]),
                with_update_raw_input(serde_json::json!({
                    "path": "/home/user/project/src/config.json"
                })),
                with_update_raw_output(serde_json::json!({ "result": "ok" })),
                with_update_content(vec![tool_content(text_block("Edit completed."))]),
            ],
        )],
    );
}

/// Go `TestJSONGolden_MethodPayloads` (json_parity_test.go).
#[test]
fn json_golden_method_payloads() {
    run_golden(
        "initialize_request",
        vec![InitializeRequest {
            meta: None,
            client_capabilities: ClientCapabilities {
                meta: None,
                auth: AuthCapabilities {
                    meta: None,
                    terminal: false,
                },
                elicitation: None,
                fs: FileSystemCapabilities {
                    meta: None,
                    read_text_file: true,
                    write_text_file: true,
                },
                nes: None,
                plan_capabilities: None,
                position_encodings: vec![],
                terminal: false,
            },
            client_info: None,
            protocol_version: PROTOCOL_VERSION_NUMBER,
        }],
    );
    run_golden(
        "initialize_response",
        vec![InitializeResponse {
            meta: None,
            agent_capabilities: AgentCapabilities {
                meta: None,
                auth: AgentAuthCapabilities {
                    meta: None,
                    logout: None,
                },
                load_session: true,
                mcp_capabilities: McpCapabilities {
                    meta: None,
                    acp: false,
                    http: false,
                    sse: false,
                },
                nes: None,
                position_encoding: None,
                prompt_capabilities: PromptCapabilities {
                    meta: None,
                    audio: true,
                    embedded_context: true,
                    image: true,
                },
                providers: None,
                session_capabilities: SessionCapabilities {
                    meta: None,
                    additional_directories: None,
                    close: None,
                    delete: None,
                    fork: None,
                    list: None,
                    resume: None,
                },
            },
            agent_info: None,
            auth_methods: vec![],
            protocol_version: PROTOCOL_VERSION_NUMBER,
        }],
    );
    run_golden(
        "new_session_request",
        vec![NewSessionRequest {
            meta: None,
            additional_directories: vec![],
            cwd: "/home/user/project".into(),
            mcp_servers: Some(vec![McpServer::Stdio(McpServerStdio {
                meta: None,
                args: vec!["--stdio".into()],
                command: "/path/to/mcp-server".into(),
                env: vec![],
                name: "filesystem".into(),
            })]),
        }],
    );
    run_golden(
        "new_session_response",
        vec![NewSessionResponse {
            meta: None,
            config_options: vec![],
            modes: None,
            session_id: "sess_abc123def456".into(),
        }],
    );
    run_golden(
        "prompt_request",
        vec![PromptRequest {
            meta: None,
            message_id: None,
            prompt: Some(vec![
                text_block("Can you analyze this code for potential issues?"),
                resource_block(text_resource(
                    "file:///home/user/project/main.py",
                    "text/x-python",
                    "def process_data(items):\n    for item in items:\n        print(item)",
                )),
            ]),
            session_id: "sess_abc123def456".into(),
        }],
    );
    run_golden(
        "fs_read_text_file_request",
        vec![ReadTextFileRequest {
            meta: None,
            limit: Some(50),
            line: Some(10),
            path: "/home/user/project/src/main.py".into(),
            session_id: "sess_abc123def456".into(),
        }],
    );
    run_golden(
        "fs_read_text_file_response",
        vec![ReadTextFileResponse {
            meta: None,
            content: "def hello_world():\n    print('Hello, world!')\n".into(),
        }],
    );
    run_golden(
        "fs_write_text_file_request",
        vec![WriteTextFileRequest {
            meta: None,
            content: "{\n  \"debug\": true,\n  \"version\": \"1.0.0\"\n}".into(),
            path: "/home/user/project/config.json".into(),
            session_id: "sess_abc123def456".into(),
        }],
    );
    run_golden(
        "request_permission_request",
        vec![RequestPermissionRequest {
            meta: None,
            options: vec![
                PermissionOption {
                    meta: None,
                    kind: PermissionOptionKind::allow_once(),
                    name: "Allow once".into(),
                    option_id: "allow-once".into(),
                },
                PermissionOption {
                    meta: None,
                    kind: PermissionOptionKind::reject_once(),
                    name: "Reject".into(),
                    option_id: "reject-once".into(),
                },
            ],
            session_id: "sess_abc123def456".into(),
            tool_call: ToolCallUpdate {
                meta: None,
                content: vec![],
                kind: None,
                locations: vec![],
                raw_input: None,
                raw_output: None,
                status: None,
                title: None,
                tool_call_id: "call_001".into(),
            },
        }],
    );
    run_golden(
        "request_permission_response_selected",
        vec![RequestPermissionResponse {
            meta: None,
            outcome: RequestPermissionOutcome::Selected(RequestPermissionOutcomeSelected {
                meta: None,
                option_id: "allow-once".into(),
                outcome: "selected".into(),
            }),
        }],
    );
    run_golden(
        "cancel_notification",
        vec![CancelNotification {
            meta: None,
            session_id: "sess_abc123def456".into(),
        }],
    );
}
