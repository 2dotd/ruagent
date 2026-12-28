//! Port of `pkg/tools/builtin/modelpicker/model_picker_test.go` (11 test
//! functions).
//!
//! Deviations from Go:
//! - `assert.NotNil(t, tool)` on a pointer → the port's `new` always
//!   returns an `Arc`; the construction row pins the allowed models.
//! - `assert.Nil(t, ...Handler)` → `handler.is_none()`.
//! - `assert.JSONEq` → parse both sides and compare `serde_json::Value`s.
//! - `any(tool).(tools.Startable)` / `.Instructable` →
//!   `graph::as_::<dyn ...>` through the `provide` caps.

use super::*;
use pretty_assertions::assert_eq;
use ruagent_core::schema::schema_to_map;

/// Go `TestNew`.
#[test]
fn new() {
    let tool = ModelPickerToolSet::new(vec![
        "openai/gpt-4o".into(),
        "anthropic/claude-sonnet-4-0".into(),
    ]);
    assert_eq!(
        tool.allowed_models(),
        &[
            "openai/gpt-4o".to_string(),
            "anthropic/claude-sonnet-4-0".to_string()
        ]
    );
}

/// Go `TestModelPickerTool_AllowedModels`.
#[test]
fn allowed_models() {
    let models = vec![
        "openai/gpt-4o".to_string(),
        "anthropic/claude-sonnet-4-0".to_string(),
        "my_fast_model".to_string(),
    ];
    let tool = ModelPickerToolSet::new(models.clone());
    assert_eq!(tool.allowed_models(), models.as_slice());
}

/// Go `TestModelPickerTool_Tools`.
#[tokio::test]
async fn tools() {
    let models = vec![
        "openai/gpt-4o".to_string(),
        "anthropic/claude-sonnet-4-0".to_string(),
    ];
    let tool = ModelPickerToolSet::new(models);

    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert_eq!(all_tools.len(), 2);

    // Verify change_model tool.
    let change_tool = &all_tools[0];
    assert_eq!(change_tool.name, TOOL_NAME_CHANGE_MODEL);
    assert_eq!(change_tool.category, "model");
    assert!(change_tool.description.contains("openai/gpt-4o"));
    assert!(change_tool
        .description
        .contains("anthropic/claude-sonnet-4-0"));
    assert_eq!(change_tool.annotations.read_only_hint, Some(true));
    assert_eq!(change_tool.annotations.title, "Change Model");
    assert!(change_tool.handler.is_none());
    // Go `RuntimeHandler: ToolNameChangeModel`.
    assert_eq!(change_tool.runtime_handler, TOOL_NAME_CHANGE_MODEL);

    // Verify change_model schema.
    let schema: Value = serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "model": {
                    "description": "The model to switch to. Must be one of the available models.",
                    "type": "string"
                }
            },
            "additionalProperties": false,
            "required": ["model"]
        }"#,
    )
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&serde_json::to_string(&change_tool.parameters).unwrap())
            .unwrap(),
        schema
    );

    // Verify revert_model tool.
    let revert_tool = &all_tools[1];
    assert_eq!(revert_tool.name, TOOL_NAME_REVERT_MODEL);
    assert_eq!(revert_tool.category, "model");
    assert!(revert_tool.description.contains("Revert"));
    assert_eq!(revert_tool.annotations.read_only_hint, Some(true));
    assert_eq!(revert_tool.annotations.title, "Revert Model");
    assert!(revert_tool.handler.is_none());
    assert_eq!(revert_tool.runtime_handler, TOOL_NAME_REVERT_MODEL);
}

/// Go `TestModelPickerTool_ToolsDescriptionListsModels`.
#[tokio::test]
async fn tools_description_lists_models() {
    let models = vec![
        "fast_model".to_string(),
        "smart_model".to_string(),
        "openai/gpt-4o".to_string(),
    ];
    let tool = ModelPickerToolSet::new(models.clone());

    let all_tools = tool.tools(&Context::background()).await.unwrap();

    let change_tool = &all_tools[0];
    for model in &models {
        assert!(
            change_tool.description.contains(model),
            "change_model description should list all available models"
        );
    }
}

/// Go `TestModelPickerTool_DisplayNames`.
#[tokio::test]
async fn display_names() {
    let tool = ModelPickerToolSet::new(vec!["openai/gpt-4o".into()]);

    let all_tools = tool.tools(&Context::background()).await.unwrap();

    for t in &all_tools {
        assert!(!t.annotations.title.is_empty());
        assert_ne!(t.name, t.annotations.title);
        assert_eq!(t.category, "model");
    }
}

/// Go `TestModelPickerTool_ParametersAreObjects`.
#[tokio::test]
async fn parameters_are_objects() {
    let tool = ModelPickerToolSet::new(vec!["openai/gpt-4o".into()]);

    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert!(!all_tools.is_empty());

    // change_model has parameters.
    let m = schema_to_map(&all_tools[0].parameters).unwrap();
    assert_eq!(m.get("type"), Some(&json!("object")));

    // revert_model has no parameters (Go nil).
    assert!(all_tools[1].parameters.is_null());
}

/// Go `TestModelPickerTool_ReadOnlyHint`.
#[tokio::test]
async fn read_only_hint() {
    let tool = ModelPickerToolSet::new(vec!["openai/gpt-4o".into()]);

    let all_tools = tool.tools(&Context::background()).await.unwrap();

    for t in &all_tools {
        assert_eq!(
            t.annotations.read_only_hint,
            Some(true),
            "tool {} should have ReadOnlyHint set to true",
            t.name
        );
    }
}

/// Go `TestModelPickerTool_NotStartable`.
#[tokio::test]
async fn not_startable() {
    let tool = ModelPickerToolSet::new(vec!["openai/gpt-4o".into()]);
    let ts: Arc<dyn ToolSet> = tool;
    assert!(
        crate::graph::as_::<dyn crate::capabilities::Startable>(&ts).is_none(),
        "Tool should not implement Startable"
    );
}

/// Go `TestModelPickerTool_Instructions`.
#[test]
fn instructions() {
    let models = vec![
        "openai/gpt-4o".to_string(),
        "anthropic/claude-sonnet-4-0".to_string(),
    ];
    let tool = ModelPickerToolSet::new(models.clone());

    let ts: Arc<dyn ToolSet> = tool.clone();
    let instructable = crate::graph::as_::<dyn Instructable>(&ts);
    assert!(instructable.is_some(), "Tool should implement Instructable");

    let instructions = tool.instructions();
    assert!(!instructions.is_empty());
    assert!(instructions.contains("change_model"));
    assert!(instructions.contains("revert_model"));
    for model in &models {
        assert!(instructions.contains(model));
    }
}

/// Go `TestModelPickerTool_SingleModel`.
#[tokio::test]
async fn single_model() {
    let tool = ModelPickerToolSet::new(vec!["openai/gpt-4o".into()]);

    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert_eq!(all_tools.len(), 2);
    assert!(all_tools[0].description.contains("openai/gpt-4o"));
}

/// Go `TestModelPickerTool_ManyModels`.
#[tokio::test]
async fn many_models() {
    let models = vec![
        "openai/gpt-4o".to_string(),
        "anthropic/claude-sonnet-4-0".to_string(),
        "google/gemini-2.0-flash".to_string(),
        "my_custom_model".to_string(),
    ];
    let tool = ModelPickerToolSet::new(models.clone());

    assert_eq!(tool.allowed_models(), models.as_slice());

    let all_tools = tool.tools(&Context::background()).await.unwrap();
    for model in &models {
        assert!(all_tools[0].description.contains(model));
    }
}

/// Port addition (no Go counterpart): `CreateToolSet` rejects a declaration
/// without models and accepts one with them.
#[test]
fn create_tool_set_requires_models() {
    let empty = ruagent_config::latest::Toolset {
        r#type: "model_picker".into(),
        ..Default::default()
    };
    let err = ModelPickerToolSet::create_tool_set(&empty).unwrap_err();
    assert!(err.contains("requires at least one model"), "{err}");

    let with_models = ruagent_config::latest::Toolset {
        r#type: "model_picker".into(),
        models: vec!["openai/gpt-4o".into()],
        ..Default::default()
    };
    let tool = ModelPickerToolSet::create_tool_set(&with_models).unwrap();
    assert_eq!(tool.allowed_models(), &["openai/gpt-4o".to_string()]);
}
