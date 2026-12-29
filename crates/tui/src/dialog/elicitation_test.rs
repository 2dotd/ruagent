use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::ansi;
use crate::core::input::EchoMode;
use crate::core::layout::Model;
use crate::tea::{Key, KeyMod, KeyPressMsg, WindowSizeMsg, KEY_DOWN, KEY_SPACE};

use super::ElicitationDialog;

fn make_dialog(
    message: &str,
    schema: Option<Value>,
    meta: Option<BTreeMap<String, Value>>,
) -> ElicitationDialog {
    ElicitationDialog::new_inner(message, schema.as_ref(), meta.as_ref(), "")
}

#[test]
fn new_elicitation_dialog_cases() {
    let meta_custom = BTreeMap::from([("cagent/title".to_string(), json!("Custom Title"))]);
    let meta_empty = BTreeMap::new();

    struct Case<'a> {
        name: &'a str,
        message: &'a str,
        schema: Option<Value>,
        meta: Option<BTreeMap<String, Value>>,
        expected_title: &'a str,
        has_free_form_input: bool,
    }

    let cases = [
        Case {
            name: "simple dialog without fields has response input",
            message: "Please confirm this action",
            schema: None,
            meta: None,
            expected_title: "Question",
            has_free_form_input: true,
        },
        Case {
            name: "dialog with form fields",
            message: "Please enter your credentials",
            schema: Some(json!({
                "type": "object",
                "properties": {
                    "username": {"type": "string", "description": "Your username"},
                    "password": {"type": "string", "description": "Your password"},
                },
                "required": ["username", "password"],
            })),
            meta: None,
            expected_title: "Question",
            has_free_form_input: false,
        },
        Case {
            name: "dialog with custom title from meta",
            message: "Choose wisely",
            schema: None,
            meta: Some(meta_custom),
            expected_title: "Custom Title",
            has_free_form_input: true,
        },
        Case {
            name: "dialog with empty meta defaults to Question",
            message: "What?",
            schema: None,
            meta: Some(meta_empty),
            expected_title: "Question",
            has_free_form_input: true,
        },
    ];

    for tc in cases {
        let d = make_dialog(tc.message, tc.schema, tc.meta);
        assert_eq!(d.message, tc.message, "{}", tc.name);
        assert_eq!(d.title, tc.expected_title, "{}", tc.name);
        assert_eq!(
            d.has_free_form_input(),
            tc.has_free_form_input,
            "{}",
            tc.name
        );
    }
}

#[test]
fn collect_and_validate_cases() {
    struct Case<'a> {
        name: &'a str,
        schema: Option<Value>,
        setup: fn(&mut ElicitationDialog),
        expected_valid: bool,
        expected_keys: &'a [&'a str],
    }

    fn noop(_: &mut ElicitationDialog) {}

    let cases = [
        Case {
            name: "no fields",
            schema: None,
            setup: noop,
            expected_valid: true,
            expected_keys: &[],
        },
        Case {
            name: "required field empty",
            schema: Some(json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            })),
            setup: noop,
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "required field filled",
            schema: Some(json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            })),
            setup: |d| d.inputs[0].set_value("test_name"),
            expected_valid: true,
            expected_keys: &["name"],
        },
        Case {
            name: "boolean field",
            schema: Some(json!({
                "type": "object",
                "properties": {"enabled": {"type": "boolean"}},
            })),
            setup: |d| {
                d.bool_values.insert(0, true);
            },
            expected_valid: true,
            expected_keys: &["enabled"],
        },
        Case {
            name: "invalid integer",
            schema: Some(json!({
                "type": "object",
                "properties": {"count": {"type": "integer"}},
                "required": ["count"],
            })),
            setup: |d| d.inputs[0].set_value("not_a_number"),
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "valid integer",
            schema: Some(json!({
                "type": "object",
                "properties": {"count": {"type": "integer"}},
                "required": ["count"],
            })),
            setup: |d| d.inputs[0].set_value("42"),
            expected_valid: true,
            expected_keys: &["count"],
        },
        Case {
            name: "valid enum value",
            schema: Some(json!({
                "type": "object",
                "properties": {"color": {"type": "string", "enum": ["red", "green", "blue"]}},
                "required": ["color"],
            })),
            setup: |d| {
                d.enum_indexes.insert(0, 0);
            },
            expected_valid: true,
            expected_keys: &["color"],
        },
        Case {
            name: "minLength validation fails",
            schema: Some(json!({
                "type": "string",
                "title": "Name",
                "minLength": 5.0,
            })),
            setup: |d| d.inputs[0].set_value("abc"),
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "minLength validation passes",
            schema: Some(json!({
                "type": "string",
                "title": "Name",
                "minLength": 3.0,
            })),
            setup: |d| d.inputs[0].set_value("abcde"),
            expected_valid: true,
            expected_keys: &["Name"],
        },
        Case {
            name: "email format validation fails",
            schema: Some(json!({
                "type": "string",
                "title": "Email",
                "format": "email",
            })),
            setup: |d| d.inputs[0].set_value("not-an-email"),
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "email format validation passes",
            schema: Some(json!({
                "type": "string",
                "title": "Email",
                "format": "email",
            })),
            setup: |d| d.inputs[0].set_value("test@example.com"),
            expected_valid: true,
            expected_keys: &["Email"],
        },
        Case {
            name: "uri format validation fails",
            schema: Some(json!({
                "type": "string",
                "title": "Website",
                "format": "uri",
            })),
            setup: |d| d.inputs[0].set_value("not-a-url"),
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "uri format validation passes",
            schema: Some(json!({
                "type": "string",
                "title": "Website",
                "format": "uri",
            })),
            setup: |d| d.inputs[0].set_value("https://example.com"),
            expected_valid: true,
            expected_keys: &["Website"],
        },
        Case {
            name: "date format validation passes",
            schema: Some(json!({
                "type": "string",
                "title": "Birthday",
                "format": "date",
            })),
            setup: |d| d.inputs[0].set_value("2024-01-15"),
            expected_valid: true,
            expected_keys: &["Birthday"],
        },
        Case {
            name: "pattern validation fails",
            schema: Some(json!({
                "type": "string",
                "title": "Code",
                "pattern": "^[A-Z]{3}$",
            })),
            setup: |d| d.inputs[0].set_value("abc"),
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "pattern validation passes",
            schema: Some(json!({
                "type": "string",
                "title": "Code",
                "pattern": "^[A-Z]{3}$",
            })),
            setup: |d| d.inputs[0].set_value("ABC"),
            expected_valid: true,
            expected_keys: &["Code"],
        },
        Case {
            name: "number minimum validation fails",
            schema: Some(json!({
                "type": "number",
                "title": "Age",
                "minimum": 18.0,
            })),
            setup: |d| d.inputs[0].set_value("15"),
            expected_valid: false,
            expected_keys: &[],
        },
        Case {
            name: "number minimum validation passes",
            schema: Some(json!({
                "type": "number",
                "title": "Age",
                "minimum": 18.0,
            })),
            setup: |d| d.inputs[0].set_value("25"),
            expected_valid: true,
            expected_keys: &["Age"],
        },
        Case {
            name: "number maximum validation fails",
            schema: Some(json!({
                "type": "integer",
                "title": "Count",
                "maximum": 100.0,
            })),
            setup: |d| d.inputs[0].set_value("150"),
            expected_valid: false,
            expected_keys: &[],
        },
    ];

    for tc in cases {
        let mut d = make_dialog("test", tc.schema, None);
        (tc.setup)(&mut d);
        let (content, first_err) = d.collect_and_validate();
        let valid = first_err.is_none();
        assert_eq!(valid, tc.expected_valid, "{}", tc.name);
        if valid {
            for key in tc.expected_keys {
                assert!(content.contains_key(*key), "{}: missing key {key}", tc.name);
            }
        }
    }
}

#[test]
fn password_field_masked_and_untrimmed() {
    let schema = json!({
        "type": "object",
        "properties": {
            "password": {"type": "string", "format": "password"},
        },
        "required": ["password"],
    });
    let mut d = make_dialog("sudo", Some(schema), None);
    assert_eq!(d.inputs[0].echo_mode, EchoMode::Password);

    d.inputs[0].set_value("  s p a c e d  ");
    let (content, first_err) = d.collect_and_validate();
    assert!(first_err.is_none());
    assert_eq!(content.get("password"), Some(&json!("  s p a c e d  ")));
}

#[test]
fn long_enum_scrolls() {
    let enum_values: Vec<String> = (0..30)
        .map(|i| {
            format!(
                "option-{}{}",
                "x".repeat(5),
                (b'A' + (i % 26) as u8) as char
            )
        })
        .collect();
    let schema = json!({
        "type": "string",
        "title": "Pick one",
        "enum": enum_values,
    });
    let mut d = make_dialog("Choose an option:", Some(schema), None);
    assert_eq!(d.fields.len(), 1);
    assert_eq!(d.fields[0].enum_values.len(), 30);

    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 20,
    }));
    let _ = d.view();

    assert_eq!(d.field_starts.len(), 1);
    assert!(d.scrollview.needs_scrollbar());

    d.enum_indexes.insert(0, 25);
    d.ensure_focus_visible();
    let _ = d.view();

    let offset = d.scrollview.scroll_offset();
    let vis_end = offset + d.scrollview.visible_height() - 1;
    let selected_line = d.field_starts[0] + 1 + 25;
    assert!(selected_line >= offset);
    assert!(selected_line <= vis_end);
}

#[test]
fn fields_below_fold_are_reachable() {
    let mut props = serde_json::Map::new();
    let mut required = Vec::new();
    for i in 0..15 {
        let name = format!(
            "field{}{}",
            (b'a' + (i % 26) as u8) as char,
            (b'0' + (i / 26) as u8) as char
        );
        props.insert(name.clone(), json!({"type": "string", "title": name}));
        required.push(json!(name));
    }
    let schema = json!({"type": "object", "properties": props, "required": required});

    let mut d = make_dialog("Fill in the form", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 18,
    }));
    let _ = d.view();

    assert_eq!(d.field_starts.len(), 15);
    assert!(d.scrollview.needs_scrollbar());

    for i in 0..15 {
        while d.current_field != i {
            d.move_focus(1);
        }
        let _ = d.view();
        let offset = d.scrollview.scroll_offset();
        let vis_end = offset + d.scrollview.visible_height() - 1;
        let start = d.field_starts[i];
        assert!(start >= offset, "field {i} label below scroll offset");
        assert!(start <= vis_end, "field {i} label not visible");
    }
}

#[test]
fn small_content_no_scrollbar() {
    let schema = json!({
        "type": "object",
        "properties": {"name": {"type": "string", "title": "Name"}},
        "required": ["name"],
    });
    let mut d = make_dialog("Enter your name", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let _ = d.view();
    assert!(!d.scrollview.needs_scrollbar());
}

#[test]
fn typing_reveals_below_fold_field() {
    let long_message = "Long question line. ".repeat(30);
    let schema = json!({
        "type": "object",
        "properties": {"name": {"type": "string", "title": "Name"}},
        "required": ["name"],
    });
    let mut d = make_dialog(&long_message, Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 16,
    }));
    let _ = d.view();

    assert!(d.scrollview.needs_scrollbar());
    assert_eq!(d.scrollview.scroll_offset(), 0);
    assert_eq!(d.field_starts.len(), 1);

    let input_line = d.field_starts[0] + 1;
    assert!(input_line > d.scrollview.visible_height() - 1);

    let _ = d.update(Box::new(KeyPressMsg(Key::rune('a'))));
    let _ = d.view();

    let offset = d.scrollview.scroll_offset();
    let vis_end = offset + d.scrollview.visible_height() - 1;
    assert!(input_line >= offset);
    assert!(input_line <= vis_end);
}

#[test]
fn opens_scrolled_to_top() {
    let long_message = "This is a long question that takes several lines. ".repeat(20);
    let enum_values: Vec<String> = (0..12)
        .map(|i| format!("option-{}", (b'A' + i as u8) as char))
        .collect();
    let schema = json!({"type": "string", "title": "Pick one", "enum": enum_values});

    let mut d = make_dialog(&long_message, Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 18,
    }));
    let _ = d.view();

    assert!(d.scrollview.needs_scrollbar());
    assert_eq!(d.scrollview.scroll_offset(), 0);
}

#[test]
fn user_scroll_up_not_snapped_back() {
    let long_message = "Long question line. ".repeat(30);
    let enum_values: Vec<String> = (0..12)
        .map(|i| format!("option-{}", (b'A' + i as u8) as char))
        .collect();
    let schema = json!({"type": "string", "title": "Pick one", "enum": enum_values});

    let mut d = make_dialog(&long_message, Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 16,
    }));
    let _ = d.view();

    assert!(d.scrollview.needs_scrollbar());

    d.scrollview.scroll_to_bottom();
    let offset_after_scroll = d.scrollview.scroll_offset();
    assert!(offset_after_scroll > 0);

    let _ = d.view();
    assert_eq!(d.scrollview.scroll_offset(), offset_after_scroll);

    d.scrollview.scroll_to_top();
    let _ = d.view();
    assert_eq!(d.scrollview.scroll_offset(), 0);
}

#[test]
fn resize_reanchors_focus() {
    let mut props = serde_json::Map::new();
    for i in 0..6 {
        let name = format!("field{}", (b'a' + i as u8) as char);
        let title = format!(
            "Field {}: {}",
            (b'A' + i as u8) as char,
            "very long title ".repeat(3)
        );
        props.insert(name, json!({"type": "string", "title": title}));
    }
    let schema = json!({"type": "object", "properties": props});

    let mut d = make_dialog("Fill in:", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 120,
        height: 30,
    }));
    let _ = d.view();

    let last_idx = d.fields.len() - 1;
    d.focus_field(last_idx);
    let _ = d.view();
    assert_eq!(d.field_geoms[d.current_field].label_height, 1);
    let stale_offset = d.scrollview.scroll_offset();

    let _ = d.update(Box::new(WindowSizeMsg {
        width: 20,
        height: 30,
    }));
    let _ = d.view();

    assert!(d.field_geoms[d.current_field].label_height > 1);
    let (first, last) = d.focus_range().expect("focus range");
    assert!(first > stale_offset + d.scrollview.visible_height() - 1);

    let offset = d.scrollview.scroll_offset();
    let vis_end = offset + d.scrollview.visible_height() - 1;
    assert!(first >= offset);
    assert!(last <= vis_end);

    d.scrollview.scroll_to_top();
    let _ = d.view();
    assert_eq!(d.scrollview.scroll_offset(), 0);
}

#[test]
fn resize_free_form_input_no_jump() {
    let long_message = "Long question line. ".repeat(40);
    let mut d = make_dialog(&long_message, None, None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 120,
        height: 16,
    }));
    let _ = d.view();

    assert!(d.scrollview.needs_scrollbar());
    assert_eq!(d.scrollview.scroll_offset(), 0);

    let _ = d.update(Box::new(WindowSizeMsg {
        width: 20,
        height: 16,
    }));
    let _ = d.view();
    assert_eq!(d.scrollview.scroll_offset(), 0);
}

fn squash_text(s: &str) -> String {
    ansi::strip(s).split_whitespace().collect::<String>()
}

pub(crate) fn click_body_line(d: &mut ElicitationDialog, line: usize) {
    assert_ne!(
        d.scrollable_row, 0,
        "view() must run before simulating clicks"
    );
    let rel_y = line as i32 - d.scrollview.scroll_offset() as i32;
    assert!(rel_y >= 0 && rel_y < d.scrollview.visible_height() as i32);
    let msg = crate::tea::MouseClickMsg(crate::tea::Mouse {
        x: 3,
        y: d.scrollable_row + rel_y,
        button: crate::tea::MouseButton::Left,
        ..Default::default()
    });
    let _ = d.update(Box::new(msg));
}

fn assert_body_text_fits(body_lines: &[String], inner_width: usize) {
    for (i, line) in body_lines.iter().enumerate() {
        let stripped = ansi::strip(line);
        let text = stripped.trim_end_matches(' ');
        assert!(
            ansi::string_width(text) <= inner_width,
            "body line {i} visible text must fit scrollview width {inner_width}, got {text:?}"
        );
    }
}

#[test]
fn long_field_title_wraps() {
    let long_title = "Please choose the deployment strategy that best matches your current production rollout constraints and compliance requirements";
    let schema = json!({
        "type": "object",
        "properties": {"strategy": {"type": "string", "title": long_title}},
    });
    let mut d = make_dialog("Question:", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 60,
        height: 30,
    }));
    let _ = d.view();

    let l = d.layout();
    let inner_width = (l.content_width as usize)
        .saturating_sub(d.scrollview.reserved_cols())
        .max(1);
    assert!(ansi::string_width(long_title) > inner_width);
    assert_eq!(d.field_geoms.len(), 1);
    assert!(d.field_geoms[0].label_height > 1);
    assert!(squash_text(&l.body_lines.join("\n")).contains(&squash_text(long_title)));
    assert_body_text_fits(&l.body_lines, inner_width);
}

#[test]
fn long_enum_option_wraps_and_clicks() {
    let long_option = format!("retry with exponential backoff {}", "x".repeat(80));
    let schema = json!({
        "type": "string",
        "title": "Pick one",
        "enum": ["deploy-canary", long_option, "rollback"],
    });
    let mut d = make_dialog("Choose:", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 60,
        height: 40,
    }));
    let _ = d.view();

    assert_eq!(d.field_geoms.len(), 1);
    let geom = d.field_geoms[0].clone();
    assert_eq!(geom.option_starts.len(), 3);
    assert!(geom.option_heights[1] > 1);

    let l = d.layout();
    let inner_width = (l.content_width as usize)
        .saturating_sub(d.scrollview.reserved_cols())
        .max(1);
    assert!(squash_text(&l.body_lines.join("\n")).contains(&squash_text(&long_option)));
    assert_body_text_fits(&l.body_lines, inner_width);

    let start = d.field_starts[0];
    for row in 0..geom.option_heights[1] {
        d.enum_indexes.insert(0, 0);
        click_body_line(&mut d, start + geom.option_starts[1] + row);
        assert_eq!(d.enum_indexes.get(&0).copied(), Some(1));
    }

    click_body_line(&mut d, start + geom.option_starts[2]);
    assert_eq!(d.enum_indexes.get(&0).copied(), Some(2));

    click_body_line(&mut d, start);
    assert_eq!(d.enum_indexes.get(&0).copied(), Some(2));
}

#[test]
fn wrapped_option_focus_stays_visible() {
    let long_message = "Long question line. ".repeat(30);
    let enum_values: Vec<String> = (0..8)
        .map(|i| {
            format!(
                "option {} {}",
                (b'A' + i as u8) as char,
                "verbose descriptive choice text ".repeat(3)
            )
        })
        .collect();
    let schema = json!({"type": "string", "title": "Pick one", "enum": enum_values});

    let mut d = make_dialog(&long_message, Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 60,
        height: 16,
    }));
    let _ = d.view();

    assert!(d.scrollview.needs_scrollbar());
    assert!(d.field_geoms[0].option_heights[0] > 1);

    for _ in 0..(enum_values.len() - 1) {
        d.move_selection(1);
        let _ = d.view();

        let idx = d.enum_indexes.get(&0).copied().unwrap_or(0);
        let geom = &d.field_geoms[0];
        let first = d.field_starts[0] + geom.option_starts[idx];
        let last = first + geom.option_heights[idx] - 1;
        let offset = d.scrollview.scroll_offset();
        let vis_end = offset + d.scrollview.visible_height() - 1;
        assert!(first >= offset);
        assert!(last <= vis_end);
    }
}

#[test]
fn explicit_newlines_shift_rows() {
    let schema = json!({
        "type": "object",
        "properties": {
            "confirm": {
                "type": "boolean",
                "title": "Proceed with the change?\n(this cannot be undone)",
            }
        }
    });
    let mut d = make_dialog("Careful:", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 30,
    }));
    let _ = d.view();

    assert_eq!(d.field_geoms.len(), 1);
    let geom = &d.field_geoms[0];
    assert_eq!(geom.label_height, 2);
    assert_eq!(geom.option_starts, vec![2, 3]);

    let start = d.field_starts[0];
    click_body_line(&mut d, start + 2);
    assert_eq!(d.bool_values.get(&0).copied(), Some(true));

    click_body_line(&mut d, start + 3);
    assert_eq!(d.bool_values.get(&0).copied(), Some(false));

    click_body_line(&mut d, start + 1);
    assert_eq!(d.bool_values.get(&0).copied(), Some(false));
}

fn pets_schema(extra: Option<serde_json::Map<String, Value>>) -> Value {
    let mut pets = json!({
        "type": "array",
        "title": "Which pets do you like?",
        "items": {
            "anyOf": [
                {"const": "cat", "title": "Cat", "description": "Purrs on the keyboard"},
                {"const": "dog", "title": "Dog"},
                {"const": "fish", "title": "Fish"},
            ]
        }
    });
    if let Some(map) = extra {
        if let Some(obj) = pets.as_object_mut() {
            for (k, v) in map {
                obj.insert(k, v);
            }
        }
    }
    json!({"type": "object", "properties": {"pets": pets}})
}

#[test]
fn multi_select_keyboard() {
    let mut extra = serde_json::Map::new();
    extra.insert("default".to_string(), json!(["dog"]));
    let mut d = make_dialog("Pick:", Some(pets_schema(Some(extra))), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 40,
    }));

    let view = ansi::strip(&d.view());
    assert!(view.contains("› [ ] Cat"));
    assert!(view.contains("Purrs on the keyboard"));
    assert!(view.contains("  [x] Dog"));
    assert!(view.contains("space toggle"));

    let space = Key {
        code: KEY_SPACE,
        text: " ".to_string(),
        ..Default::default()
    };
    let _ = d.update(Box::new(KeyPressMsg(space.clone())));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(space.clone())));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(space)));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));

    let view = ansi::strip(&d.view());
    assert!(view.contains("› [x] Cat"));
    assert!(view.contains("  [ ] Dog"));
    assert!(view.contains("  [x] Fish"));

    let (content, first_err) = d.collect_and_validate();
    assert!(first_err.is_none());
    assert_eq!(content.get("pets"), Some(&json!(["cat", "fish"])));
}

#[test]
fn multi_select_empty_and_counts() {
    let mut empty = make_dialog("Pick:", Some(pets_schema(None)), None);
    let (content, first_err) = empty.collect_and_validate();
    assert!(first_err.is_none());
    assert_eq!(content.get("pets"), Some(&json!([])));

    let cases = [
        (
            "too few",
            "minItems",
            2.0,
            vec![true, false, false],
            "Select at least 2",
        ),
        (
            "too many",
            "maxItems",
            1.0,
            vec![true, true, false],
            "Select at most 1",
        ),
    ];
    for (name, key, val, checked, want) in cases {
        let mut extra = serde_json::Map::new();
        extra.insert(key.to_string(), json!(val));
        let mut d = make_dialog("Pick:", Some(pets_schema(Some(extra))), None);
        d.multi_checked.insert(0, checked);
        let (_, first_err) = d.collect_and_validate();
        assert_eq!(first_err, Some(0), "{name}");
        assert_eq!(
            d.field_errors.get(&0).map(String::as_str),
            Some(want),
            "{name}"
        );

        d.toggle_option(0, 2);
        assert!(!d.field_errors.contains_key(&0), "{name}");
    }
}

#[test]
fn multi_select_clicks() {
    let mut d = make_dialog("Pick:", Some(pets_schema(None)), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 40,
    }));
    let _ = d.view();

    let geom = d.field_geoms[0].clone();
    assert_eq!(geom.option_starts.len(), 3);
    assert_eq!(geom.option_heights[0], 2);
    let start = d.field_starts[0];

    click_body_line(&mut d, start + geom.option_starts[0] + 1);
    assert_eq!(d.multi_checked.get(&0), Some(&vec![true, false, false]));
    click_body_line(&mut d, start + geom.option_starts[2]);
    assert_eq!(d.multi_checked.get(&0), Some(&vec![true, false, true]));
    assert_eq!(d.multi_cursor.get(&0).copied(), Some(2));
    click_body_line(&mut d, start + geom.option_starts[0]);
    assert_eq!(d.multi_checked.get(&0), Some(&vec![false, false, true]));

    click_body_line(&mut d, start);
    assert_eq!(d.multi_checked.get(&0), Some(&vec![false, false, true]));
}

#[test]
fn titled_single_select() {
    let schema = json!({
        "type": "object",
        "properties": {
            "color": {
                "type": "string",
                "title": "Color",
                "oneOf": [
                    {"const": "r", "title": "Red", "description": "Warm"},
                    {"const": "b", "title": "Blue"},
                ]
            }
        }
    });
    let mut d = make_dialog("Pick:", Some(schema), None);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 40,
    }));

    let view = ansi::strip(&d.view());
    assert!(view.contains("› ● Red"));
    assert!(view.contains("Warm"));
    assert!(!view.contains("space toggle"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let (content, first_err) = d.collect_and_validate();
    assert!(first_err.is_none());
    assert_eq!(content.get("color"), Some(&json!("b")));
}
