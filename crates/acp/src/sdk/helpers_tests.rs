//! Tests for the hand-ported constructor helpers (`helpers.rs`).
//!
//! The SDK has no `helpers_test.go`; the golden-parity tests
//! (`types_tests.rs`, port of `json_parity_test.go`) cover the helpers the
//! golden cases exercise. This module covers the remaining public helpers
//! 1:1 plus the edge branches of `with_start_locations`' rawInput mirroring
//! (per the port ledger's "full test cases" addendum).

use std::collections::HashMap;

use serde_json::{json, Value};

use super::helpers::*;
use super::types_gen::*;

fn pos(line: i64, character: i64) -> UnstablePosition {
    UnstablePosition { line, character }
}

fn select_options() -> SessionConfigSelectOptions {
    SessionConfigSelectOptions::Ungrouped(vec![SessionConfigSelectOption {
        meta: None,
        description: None,
        name: "High".into(),
        value: "high".into(),
    }])
}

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

/// Round-trip a helper-built value through JSON and assert the wire form is
/// unchanged. Compares JSON (not the Rust struct): union serialization
/// force-inserts discriminators exactly as the Go generated code does, so a
/// helper-built value with an empty `session_update` legitimately comes back
/// with the discriminator set — same as Go's golden round-trip, which
/// compares `reflect.DeepEqual` on generic values.
fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(v: T) {
    let got = serde_json::to_value(&v).expect("marshal");
    let back: T = serde_json::from_value(got.clone()).expect("unmarshal");
    let round = serde_json::to_value(&back).expect("re-marshal");
    assert_eq!(
        canonical(&round),
        canonical(&got),
        "round-trip changed wire form:\n got: {got}\nback: {round}"
    );
}

// --- content-block helpers not exercised by golden cases ---

#[test]
fn update_user_message_wraps_content() {
    let u = update_user_message(text_block("hi"));
    match u.clone() {
        SessionUpdate::UserMessageChunk(c) => {
            assert_eq!(c.content, text_block("hi"));
            assert_eq!(c.message_id, None);
            assert_eq!(c.session_update, "");
        }
        other => panic!("expected user_message_chunk, got {other:?}"),
    }
    round_trip(u);
}

#[test]
fn update_agent_message_wraps_content() {
    let u = update_agent_message(image_block("Zm9v", "image/png"));
    match u.clone() {
        SessionUpdate::AgentMessageChunk(c) => {
            assert_eq!(c.content, image_block("Zm9v", "image/png"));
        }
        other => panic!("expected agent_message_chunk, got {other:?}"),
    }
    round_trip(u);
}

#[test]
fn update_agent_thought_wraps_content() {
    let u = update_agent_thought(text_block("hmm"));
    match u.clone() {
        SessionUpdate::AgentThoughtChunk(c) => {
            assert_eq!(c.content, text_block("hmm"));
        }
        other => panic!("expected agent_thought_chunk, got {other:?}"),
    }
    round_trip(u);
}

// --- tool_call start option edge branches ---

#[test]
fn with_start_content_and_raw_output() {
    let u = start_tool_call(
        "c1",
        "t",
        vec![
            with_start_content(vec![tool_terminal_ref("t1")]),
            with_start_raw_output(json!({ "ok": true })),
        ],
    );
    match u.clone() {
        SessionUpdate::ToolCall(tc) => {
            assert_eq!(tc.content, vec![tool_terminal_ref("t1")]);
            assert_eq!(tc.raw_output, Some(json!({ "ok": true })));
            assert_eq!(tc.raw_input, None);
        }
        other => panic!("expected tool_call, got {other:?}"),
    }
    round_trip(u);
}

#[test]
fn with_start_locations_mirrors_empty_raw_input() {
    // Go helpers.go: rawInput == nil -> fresh map {path}.
    let u = start_tool_call(
        "c1",
        "t",
        vec![with_start_locations(vec![ToolCallLocation {
            meta: None,
            line: None,
            path: "/a".into(),
        }])],
    );
    match u.clone() {
        SessionUpdate::ToolCall(tc) => {
            assert_eq!(tc.raw_input, Some(json!({ "path": "/a" })));
            assert_eq!(tc.locations.len(), 1);
        }
        other => panic!("expected tool_call, got {other:?}"),
    }
}

#[test]
fn with_start_locations_keeps_existing_raw_input_path() {
    // Go: rawInput is a map that already has "path" -> untouched.
    let u = start_tool_call(
        "c1",
        "t",
        vec![
            with_start_raw_input(json!({ "path": "/orig" })),
            with_start_locations(vec![ToolCallLocation {
                meta: None,
                line: None,
                path: "/new".into(),
            }]),
        ],
    );
    match u.clone() {
        SessionUpdate::ToolCall(tc) => {
            assert_eq!(tc.raw_input, Some(json!({ "path": "/orig" })));
        }
        other => panic!("expected tool_call, got {other:?}"),
    }
}

#[test]
fn with_start_locations_adds_path_to_object_without_it() {
    // Go: rawInput is a map without "path" -> path added, other keys kept.
    let u = start_tool_call(
        "c1",
        "t",
        vec![
            with_start_raw_input(json!({ "other": 1 })),
            with_start_locations(vec![ToolCallLocation {
                meta: None,
                line: None,
                path: "/a".into(),
            }]),
        ],
    );
    match u.clone() {
        SessionUpdate::ToolCall(tc) => {
            assert_eq!(tc.raw_input, Some(json!({ "other": 1, "path": "/a" })));
        }
        other => panic!("expected tool_call, got {other:?}"),
    }
}

#[test]
fn with_start_locations_leaves_non_object_raw_input() {
    // Go: type assertion `tc.RawInput.(map[string]any)` fails -> untouched.
    let u = start_tool_call(
        "c1",
        "t",
        vec![
            with_start_raw_input(Value::String("not-a-map".into())),
            with_start_locations(vec![ToolCallLocation {
                meta: None,
                line: None,
                path: "/a".into(),
            }]),
        ],
    );
    match u.clone() {
        SessionUpdate::ToolCall(tc) => {
            assert_eq!(tc.raw_input, Some(Value::String("not-a-map".into())));
        }
        other => panic!("expected tool_call, got {other:?}"),
    }
}

#[test]
fn with_start_locations_multiple_or_empty_does_not_mirror() {
    // Go: mirror only when len(l) == 1 && l[0].Path != "".
    let multi = start_tool_call(
        "c1",
        "t",
        vec![with_start_locations(vec![
            ToolCallLocation {
                meta: None,
                line: None,
                path: "/a".into(),
            },
            ToolCallLocation {
                meta: None,
                line: None,
                path: "/b".into(),
            },
        ])],
    );
    match multi.clone() {
        SessionUpdate::ToolCall(tc) => assert_eq!(tc.raw_input, None),
        other => panic!("expected tool_call, got {other:?}"),
    }
    let empty_path = start_tool_call(
        "c1",
        "t",
        vec![with_start_locations(vec![ToolCallLocation {
            meta: None,
            line: None,
            path: String::new(),
        }])],
    );
    match empty_path.clone() {
        SessionUpdate::ToolCall(tc) => assert_eq!(tc.raw_input, None),
        other => panic!("expected tool_call, got {other:?}"),
    }
}

// --- helpers_gen.go variant constructors ---

#[test]
fn new_plan_update_content_items_variant() {
    let entries = vec![PlanEntry {
        meta: None,
        content: "step".into(),
        priority: PlanEntryPriority::medium(),
        status: PlanEntryStatus::pending(),
    }];
    let p = new_plan_update_content_items("plan_1", entries.clone());
    match p.clone() {
        PlanUpdateContent::Items(items) => {
            assert_eq!(items.id, "plan_1");
            assert_eq!(items.entries, entries);
            assert_eq!(items.r#type, "items");
        }
        other => panic!("expected items, got {other:?}"),
    }
    round_trip(p);
}

#[test]
fn new_plan_update_content_file_variant() {
    let p = new_plan_update_content_file("plan_1", "file:///a.md");
    match p.clone() {
        PlanUpdateContent::File(f) => {
            assert_eq!(f.id, "plan_1");
            assert_eq!(f.uri, "file:///a.md");
            assert_eq!(f.r#type, "file");
        }
        other => panic!("expected file, got {other:?}"),
    }
    round_trip(p);
}

#[test]
fn new_plan_update_content_markdown_variant() {
    let p = new_plan_update_content_markdown("plan_1", "# hi");
    match p.clone() {
        PlanUpdateContent::Markdown(m) => {
            assert_eq!(m.id, "plan_1");
            assert_eq!(m.content, "# hi");
            assert_eq!(m.r#type, "markdown");
        }
        other => panic!("expected markdown, got {other:?}"),
    }
    round_trip(p);
}

#[test]
fn new_session_config_option_select_variant() {
    let opt = new_session_config_option_select("high", select_options());
    match opt.clone() {
        SessionConfigOption::Select(s) => {
            assert_eq!(s.current_value, "high");
            assert_eq!(s.id, ""); // Go zero value
            assert_eq!(s.name, "");
            assert_eq!(s.r#type, "select");
        }
        other => panic!("expected select, got {other:?}"),
    }
    round_trip(opt);
}

#[test]
fn new_session_config_option_boolean_variant() {
    let opt = new_session_config_option_boolean(true);
    match opt.clone() {
        SessionConfigOption::Boolean(b) => {
            assert!(b.current_value);
            assert_eq!(b.id, "");
            assert_eq!(b.r#type, "boolean");
        }
        other => panic!("expected boolean, got {other:?}"),
    }
    round_trip(opt);
}

#[test]
fn new_unstable_create_elicitation_request_form_variant() {
    let schema = UnstableElicitationSchema {
        description: None,
        properties: HashMap::new(),
        required: vec![],
        title: None,
        r#type: UnstableElicitationSchemaType::object(),
    };
    let req = new_unstable_create_elicitation_request_form(schema);
    match req.clone() {
        UnstableCreateElicitationRequest::Form(f) => {
            assert_eq!(f.mode, "form");
            assert_eq!(f.message, ""); // Go zero value
            assert_eq!(
                f.requested_schema.r#type,
                UnstableElicitationSchemaType::object()
            );
        }
        other => panic!("expected form, got {other:?}"),
    }
    round_trip(req);
}

#[test]
fn new_unstable_create_elicitation_request_url_variant() {
    let req = new_unstable_create_elicitation_request_url("elicit_1", "https://example.com/auth");
    match req.clone() {
        UnstableCreateElicitationRequest::Url(u) => {
            assert_eq!(u.elicitation_id, "elicit_1");
            assert_eq!(u.url, "https://example.com/auth");
            assert_eq!(u.mode, "url");
            assert_eq!(u.message, "");
        }
        other => panic!("expected url, got {other:?}"),
    }
    round_trip(req);
}

#[test]
fn new_unstable_nes_suggestion_edit_variant() {
    let text_edit = UnstableNesTextEdit {
        new_text: "b".into(),
        range: UnstableRange {
            start: pos(0, 0),
            end: pos(0, 1),
        },
    };
    let s = new_unstable_nes_suggestion_edit("s1", "file:///a.go", vec![text_edit.clone()]);
    match s.clone() {
        UnstableNesSuggestion::Edit(e) => {
            assert_eq!(e.id, "s1");
            assert_eq!(e.uri, "file:///a.go");
            assert_eq!(e.kind, "edit");
            assert_eq!(e.edits, vec![text_edit]);
            assert_eq!(e.cursor_position, None);
        }
        other => panic!("expected edit, got {other:?}"),
    }
    round_trip(s);
}

#[test]
fn new_unstable_nes_suggestion_jump_variant() {
    let s = new_unstable_nes_suggestion_jump("s1", "file:///a.go", pos(3, 7));
    match s.clone() {
        UnstableNesSuggestion::Jump(j) => {
            assert_eq!(j.kind, "jump");
            assert_eq!(j.position, pos(3, 7));
        }
        other => panic!("expected jump, got {other:?}"),
    }
    round_trip(s);
}

#[test]
fn new_unstable_nes_suggestion_rename_variant() {
    let s = new_unstable_nes_suggestion_rename("s1", "file:///a.go", pos(1, 2), "new_name");
    match s.clone() {
        UnstableNesSuggestion::Rename(r) => {
            assert_eq!(r.kind, "rename");
            assert_eq!(r.new_name, "new_name");
            assert_eq!(r.position, pos(1, 2));
        }
        other => panic!("expected rename, got {other:?}"),
    }
    round_trip(s);
}

#[test]
fn new_unstable_nes_suggestion_search_and_replace_variant() {
    let s = new_unstable_nes_suggestion_search_and_replace("s1", "file:///a.go", "foo", "bar");
    match s.clone() {
        UnstableNesSuggestion::SearchAndReplace(sr) => {
            assert_eq!(sr.kind, "searchAndReplace");
            assert_eq!(sr.search, "foo");
            assert_eq!(sr.replace, "bar");
            assert_eq!(sr.is_regex, None);
        }
        other => panic!("expected searchAndReplace, got {other:?}"),
    }
    round_trip(s);
}

#[test]
fn new_unstable_session_config_option_select_and_boolean() {
    let sel = new_unstable_session_config_option_select("low", select_options());
    match sel.clone() {
        UnstableSessionConfigOption::Select(s) => {
            assert_eq!(s.current_value, "low");
            assert_eq!(s.r#type, "select");
            assert_eq!(s.id, "");
        }
        other => panic!("expected select, got {other:?}"),
    }
    round_trip(sel);
    let boolean = new_unstable_session_config_option_boolean(false);
    match boolean.clone() {
        UnstableSessionConfigOption::Boolean(b) => {
            assert!(!b.current_value);
            assert_eq!(b.r#type, "boolean");
        }
        other => panic!("expected boolean, got {other:?}"),
    }
    round_trip(boolean);
}

// --- newtype constructors emitted by the generator ---

#[test]
fn newtype_constants_and_conversions() {
    assert_eq!(ToolKind::read().0, "read");
    assert_eq!(ToolKind::r#move().0, "move");
    assert_eq!(ToolCallStatus::in_progress().0, "in_progress");
    assert_eq!(PlanEntryPriority::high().0, "high");
    assert_eq!(PlanEntryStatus::completed().0, "completed");
    assert_eq!(PermissionOptionKind::allow_always().0, "allow_always");
    // From<&str> / Into<String> / AsRef<str> round-trip.
    let k: ToolKind = "fetch".into();
    assert_eq!(k.as_ref(), "fetch");
    let s: String = k.into();
    assert_eq!(s, "fetch");
    // ToolKind::default() is the Go zero value (empty string).
    assert_eq!(ToolKind::default().0, "");
}
