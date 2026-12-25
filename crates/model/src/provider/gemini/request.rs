//! Port of `gemini/request.go`: chat messages + tools → the Interactions
//! wire body, plus the pre-dispatch image-output guard.
//!
//! The Go methods read client state (`ImageOutputEnabled`, `generationConfig`,
//! `applyThinking`, model options); here they become free functions over
//! [`Config`] so the request layer is testable (and usable) before the client
//! exists. `client.rs` calls these.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use ruagent_core::chat::Message;
use ruagent_core::tools::Tool;
use serde_json::{json, Map, Value};

use crate::modelinfo;
use crate::provider::contracts::Config;
use crate::provider::providerutil;

use super::image_output_guard::{check_image_output_request_compatibility, wants_image_output};
use super::image_output_instruction::append_image_output_media_file_instruction;
use super::input::{convert_messages, Conversation};
use super::schema::convert_parameters_to_schema;
use super::service_tier::service_tier;
use super::thinking::{apply_thinking, WarnFlags};

/// Go `chatRequest`: a chat completion request in Interactions form, plus
/// what the pre-dispatch checks and diagnostics need to know about it.
pub struct ChatRequest {
    pub body: Value,
    pub function_tool_count: usize,
    pub image_output_enabled: bool,
}

/// Go `(c *Client).buildChatRequest`.
pub fn build_chat_request(
    cfg: &Config,
    flags: &WarnFlags,
    messages: &[Message],
    request_tools: &[Tool],
) -> Result<ChatRequest, ruagent_core::Error> {
    let store = cfg.model_options.models_dev_store();
    let image_output_enabled = modelinfo::resolve_output_image(
        store,
        &cfg.id(),
        cfg.model_config
            .output_capabilities
            .as_ref()
            .and_then(|c| c.image),
    );
    check_image_output_request_compatibility(
        image_output_enabled,
        cfg.model_options.generating_title(),
        cfg.model_options.compacting(),
        cfg.model_options.text_only(),
        !request_tools.is_empty(),
        cfg.model_options.structured_output().is_some(),
        // Go resolves tool-call support for the guard's message; the leaf
        // only reads it in the single-tools-incompatibility case.
        modelinfo::resolve_tool_call_support(store, &cfg.id()),
    )
    .map_err(|e| ruagent_core::Error::Other(anyhow::Error::new(e)))?;

    let mut config = generation_config(cfg, flags);
    apply_thinking(
        &cfg.model_config.model,
        store,
        &cfg.id(),
        cfg.model_options.no_thinking(),
        cfg.model_config.thinking_budget.as_ref(),
        flags,
        &mut config,
    );

    let conv = convert_messages(messages, cfg.resolve_caps());
    let mut body = new_interaction(cfg, &conv, Some(&config));
    body["stream"] = json!(true);

    let built_in_tools = built_in_tools(&cfg.model_config.provider_opts);
    let mut tools = built_in_tools.clone();
    if !request_tools.is_empty() {
        tools.extend(convert_tools(request_tools)?);
        // Interactions API rejects stream_function_call_arguments unless all
        // tools are functions. Go sets this on the shared GenerationConfig
        // pointer after newInteraction; patch the body to mirror that.
        if built_in_tools.is_empty() {
            body["generation_config"]["stream_function_call_arguments"] = json!(true);
        }
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }

    let mut formats: Vec<Value> = Vec::new();
    if let Some(structured) = cfg.model_options.structured_output() {
        formats.push(json_response_format(&structured.schema));
    }
    if wants_image_output(
        image_output_enabled,
        cfg.model_options.generating_title(),
        cfg.model_options.compacting(),
        cfg.model_options.text_only(),
    ) {
        formats.push(json!({"type": "text"}));
        formats.push(json!({"type": "image"}));
        let existing = body.get("system_instruction").and_then(Value::as_str);
        body["system_instruction"] =
            json!(append_image_output_media_file_instruction(existing));
    }
    if !formats.is_empty() {
        body["response_format"] = Value::Array(formats);
    }

    Ok(ChatRequest {
        body,
        function_tool_count: request_tools.len(),
        image_output_enabled,
    })
}

/// Go `(c *Client).newInteraction`: builds the stateless request shared by
/// every call. `config: None` omits generation_config (rerank and the
/// wire-shape tests).
pub fn new_interaction(
    cfg: &Config,
    conv: &Conversation,
    config: Option<&Map<String, Value>>,
) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(cfg.model_config.model));
    if let Some(config) = config {
        body.insert("generation_config".into(), Value::Object(config.clone()));
    }
    // Conversations are replayed in full on every request; nothing is kept
    // server-side.
    body.insert("store".into(), json!(false));
    if !conv.steps.is_empty() {
        body.insert("input".into(), Value::Array(conv.steps.clone()));
    }
    if !conv.system_instruction.is_empty() {
        body.insert("system_instruction".into(), json!(conv.system_instruction));
    }
    let tier = service_tier(&cfg.model_config.provider_opts);
    if !tier.is_empty() {
        body.insert("service_tier".into(), json!(tier));
    }
    Value::Object(body)
}

/// Go `(c *Client).generationConfig`: maps the model's sampling settings.
/// Thinking is applied separately because rerank and chat requests configure
/// it differently.
pub fn generation_config(cfg: &Config, flags: &WarnFlags) -> Map<String, Value> {
    let mut config = Map::new();
    if let Some(max) = cfg.model_config.max_tokens {
        config.insert("max_output_tokens".into(), json!(max));
    }
    // Deprecated by the Interactions API but still accepted; honor explicit
    // settings.
    if let Some(temperature) = cfg.model_config.temperature {
        config.insert("temperature".into(), json!(temperature));
    }
    if let Some(top_p) = cfg.model_config.top_p {
        config.insert("top_p".into(), json!(top_p));
    }

    let mut unsupported: Vec<&str> = Vec::new();
    if cfg.model_config.frequency_penalty.is_some() {
        unsupported.push("frequency_penalty");
    }
    if cfg.model_config.presence_penalty.is_some() {
        unsupported.push("presence_penalty");
    }
    if providerutil::get_provider_opt_float64(&cfg.model_config.provider_opts, "top_k").is_some() {
        unsupported.push("provider_opts.top_k");
    }
    if !unsupported.is_empty() && !flags.unsupported_params.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            model = %cfg.model_config.model,
            parameters = ?unsupported,
            "Gemini does not support these sampling parameters; ignoring them",
        );
    }
    config
}

/// Go `jsonResponseFormat`.
fn json_response_format(schema: &BTreeMap<String, Value>) -> Value {
    json!({
        "type": "text",
        "mime_type": "application/json",
        "schema": schema,
    })
}

/// Go `builtInToolOptions` + `(c *Client).builtInTools`: maps provider_opts
/// keys to Gemini server-side tools.
pub fn built_in_tools(opts: &BTreeMap<String, Value>) -> Vec<Value> {
    const OPTIONS: [(&str, &str); 4] = [
        ("google_search", "google_search"),
        ("google_maps", "google_maps"),
        ("code_execution", "code_execution"),
        ("url_context", "url_context"),
    ];
    let mut built_in = Vec::new();
    for (key, tool_type) in OPTIONS {
        if providerutil::get_provider_opt_bool(opts, key) == Some(true) {
            built_in.push(json!({"type": tool_type}));
        }
    }
    built_in
}

/// Go `convertTools`.
fn convert_tools(request_tools: &[Tool]) -> Result<Vec<Value>, serde_json::Error> {
    let mut converted = Vec::with_capacity(request_tools.len());
    for tool in request_tools {
        let parameters = convert_parameters_to_schema(&tool.parameters)?;
        let mut wrapper = Map::new();
        wrapper.insert("type".into(), json!("function"));
        wrapper.insert("name".into(), json!(tool.name));
        // Go `optional`: empty descriptions are omitted.
        if !tool.description.is_empty() {
            wrapper.insert("description".into(), json!(tool.description));
        }
        // Function fields marshal inline into the tool object.
        wrapper.insert("parameters".into(), Value::Object(parameters));
        converted.push(Value::Object(wrapper));
    }
    Ok(converted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose, Engine as _};
    use ruagent_core::chat::{ImageUrlDetail, MessageImageUrl, MessagePart, MessagePartType, MessageRole};
    use ruagent_core::tools::{FunctionCall, ToolCall};
    use ruagent_platform::modelinfo::caps_with;
    use crate::config::environment::MapEnvProvider;
    use crate::config::{ModelConfig, ModelConfigExt, StructuredOutput, ThinkingBudget};
    use crate::modelsdev::{self, Model, Store};
    use crate::provider::options::{self, Opt};
    use std::sync::Arc;

    /// Go `newTestClient`: the request layer needs a Config; provider
    /// "google" drives catalogue lookups via `Config::id`.
    fn test_config(model_config: ModelConfig, opts: &[Opt]) -> Config {
        let mut mc = model_config;
        mc.provider = "google".to_owned();
        Config::new(
            mc,
            options::apply(opts),
            Arc::new(MapEnvProvider::default()),
            "",
        )
    }

    /// Go `wireSteps`: conversation steps through newInteraction, read back
    /// from the request body.
    fn wire_steps(conv: &Conversation) -> Vec<Value> {
        let cfg = test_config(ModelConfig::new("google", "gemini-test"), &[]);
        let body = new_interaction(&cfg, conv, None);
        body.get("input")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// Go `signatureOf`.
    fn signature_of(sig: &[u8]) -> String {
        general_purpose::STANDARD.encode(sig)
    }

    /// Go `assert.JSONEq` emulation: deep equality that ignores object key
    /// order (serde_json's `preserve_order` makes `Value` eq order-sensitive).
    fn json_eq(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len()
                    && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
            }
            _ => a == b,
        }
    }

    fn text_part(text: &str) -> MessagePart {
        MessagePart {
            kind: Some(MessagePartType::Text),
            text: text.to_owned(),
            image_url: None,
            file: None,
            document: None,
        }
    }

    /// Go `chat.BuildToolResultMultiContent` image part: a base64 data URL.
    fn image_part(url: &str) -> MessagePart {
        MessagePart {
            kind: Some(MessagePartType::ImageUrl),
            text: String::new(),
            image_url: Some(MessageImageUrl {
                url: url.to_owned(),
                detail: Some(ImageUrlDetail::Auto),
            }),
            file: None,
            document: None,
        }
    }

    fn tool_call(id: &str, provider_id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            kind: "function".to_owned(),
            function: FunctionCall {
                name: name.to_owned(),
                arguments: args.to_owned(),
            },
            provider_id: provider_id.to_owned(),
        }
    }

    fn lookup_tool() -> Tool {
        Tool {
            name: "lookup".to_owned(),
            description: "Look things up".to_owned(),
            parameters: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            ..Default::default()
        }
    }

    // ---- client_test.go: TestConvertMessages_ToolCallsReplayWithNativeIDsInCallOrder ----

    #[test]
    fn convert_messages_tool_calls_replay_with_native_ids_in_call_order() {
        let messages = vec![
            Message {
                role: MessageRole::User,
                content: "read both".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                content: "Reading.".to_owned(),
                thinking_signature: signature_of(b"signature"),
                tool_calls: vec![
                    tool_call("A", "native-A", "read_a", r#"{"path":"a"}"#),
                    tool_call("B", "native-B", "read_b", "{}"),
                ],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "B".to_owned(),
                content: "B".to_owned(),
                multi_content: vec![
                    text_part("B"),
                    image_part("data:image/png;base64,Ag=="),
                ],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "A".to_owned(),
                content: "A".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::User,
                content: "continue".to_owned(),
                ..Default::default()
            },
        ];

        // Go re-marshals the history before/after and asserts it is
        // unchanged; convert_messages takes &[Message], so the compiler
        // already guarantees that.
        let conv = convert_messages(&messages, caps_with(true, true, false, false));
        let steps = wire_steps(&conv);

        let want = json!([
            {"type": "user_input", "content": [{"type": "text", "text": "read both"}]},
            {"type": "thought", "signature": signature_of(b"signature")},
            {"type": "model_output", "content": [{"type": "text", "text": "Reading."}]},
            {"type": "function_call", "id": "native-A", "name": "read_a", "arguments": {"path": "a"}},
            {"type": "function_call", "id": "native-B", "name": "read_b", "arguments": {}},
            {"type": "function_result", "call_id": "native-A", "name": "read_a", "result": "A"},
            {"type": "function_result", "call_id": "native-B", "name": "read_b", "result": [
                {"type": "text", "text": "B"},
                {"type": "image", "mime_type": "image/png", "data": "Ag=="},
            ]},
            {"type": "user_input", "content": [{"type": "text", "text": "continue"}]},
        ]);
        assert!(json_eq(&Value::Array(steps), &want));
    }

    // ---- client_test.go: TestConvertMessages_ThoughtSignature (5 rows) ----

    #[test]
    fn convert_messages_thought_signature() {
        let real_sig = signature_of(b"real-thought-signature-from-gemini");
        let call = || tool_call("call-1", "", "my_tool", r#"{"key":"value"}"#);

        let rows: Vec<(
            &str,
            Message,
            Vec<&'static str>,
            Option<String>,
        )> = vec![
            (
                "tool calls keep their signature",
                Message {
                    role: MessageRole::Assistant,
                    thinking_signature: real_sig.clone(),
                    tool_calls: vec![call()],
                    ..Default::default()
                },
                vec!["thought", "function_call"],
                Some(real_sig.clone()),
            ),
            (
                "tool calls without signature use the skip sentinel (cross-model)",
                Message {
                    role: MessageRole::Assistant,
                    tool_calls: vec![call()],
                    ..Default::default()
                },
                vec!["thought", "function_call"],
                Some(super::super::input::DEFAULT_THOUGHT_SIGNATURE.to_owned()),
            ),
            (
                "empty signature uses the skip sentinel",
                Message {
                    role: MessageRole::Assistant,
                    content: "calling".to_owned(),
                    tool_calls: vec![call(), call()],
                    ..Default::default()
                },
                vec!["thought", "model_output", "function_call", "function_call"],
                Some(super::super::input::DEFAULT_THOUGHT_SIGNATURE.to_owned()),
            ),
            (
                "text keeps its signature",
                Message {
                    role: MessageRole::Assistant,
                    content: "done".to_owned(),
                    thinking_signature: real_sig.clone(),
                    ..Default::default()
                },
                vec!["thought", "model_output"],
                Some(real_sig.clone()),
            ),
            (
                "text without signature has no thought",
                Message {
                    role: MessageRole::Assistant,
                    content: "done".to_owned(),
                    ..Default::default()
                },
                vec!["model_output"],
                None,
            ),
        ];

        for (name, message, want_types, want_sig) in rows {
            let conv = convert_messages(&[message], ruagent_platform::modelinfo::ModelCapabilities::default());
            let steps = wire_steps(&conv);
            let types: Vec<&str> = steps
                .iter()
                .filter_map(|s| s.get("type").and_then(Value::as_str))
                .collect();
            assert_eq!(types, want_types, "{name}");
            if let Some(sig) = want_sig {
                assert_eq!(steps[0].get("signature"), Some(&json!(sig)), "{name}");
            }
        }
    }

    // ---- client_test.go: TestConvertMessages_ToolResultMatching ----

    #[test]
    fn convert_messages_tool_result_matching() {
        let result = || Message {
            role: MessageRole::Tool,
            tool_call_id: "call-1".to_owned(),
            content: "result".to_owned(),
            ..Default::default()
        };
        let messages = vec![
            Message {
                role: MessageRole::User,
                content: "go".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![tool_call("call-1", "native-1", "first_tool", "")],
                ..Default::default()
            },
            result(),
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![tool_call("call-1", "", "second_tool", "")],
                ..Default::default()
            },
            result(),
            Message {
                role: MessageRole::User,
                content: "next turn".to_owned(),
                ..Default::default()
            },
            result(),
        ];

        let conv = convert_messages(
            &messages,
            ruagent_platform::modelinfo::ModelCapabilities::default(),
        );
        let results: Vec<Value> = wire_steps(&conv)
            .into_iter()
            .filter(|s| s.get("type").and_then(Value::as_str) == Some("function_result"))
            .collect();

        let want = json!([
            {"type": "function_result", "call_id": "native-1", "name": "first_tool", "result": "result"},
            // Calls from another provider have no native ID; ours stands in on both sides.
            {"type": "function_result", "call_id": "call-1", "name": "second_tool", "result": "result"},
            // An unmatched result must not use a previous turn's metadata.
            {"type": "function_result", "call_id": "call-1", "result": "result"},
        ]);
        assert!(json_eq(&Value::Array(results), &want));
    }

    // ---- client_test.go: TestConvertMessages_ToolErrorAndUnparsableArguments ----

    #[test]
    fn convert_messages_tool_error_and_unparsable_arguments() {
        let messages = vec![
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![tool_call("call-1", "", "broken", r#"{"truncated":"#)],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "call-1".to_owned(),
                content: "boom".to_owned(),
                is_error: true,
                ..Default::default()
            },
        ];

        let conv = convert_messages(
            &messages,
            ruagent_platform::modelinfo::ModelCapabilities::default(),
        );
        let steps = wire_steps(&conv);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1].get("arguments"), Some(&json!({})));
        assert_eq!(steps[2].get("is_error"), Some(&json!(true)));
    }

    // ---- client_test.go: TestConvertMessages_SystemMessages ----

    #[test]
    fn convert_messages_system_messages() {
        let messages = vec![
            Message {
                role: MessageRole::System,
                content: "You are helpful.".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::System,
                multi_content: vec![text_part("Be brief.")],
                ..Default::default()
            },
            Message {
                role: MessageRole::User,
                content: "hi".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::System,
                content: "The user is back.".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::System,
                ..Default::default()
            },
        ];

        let conv = convert_messages(
            &messages,
            ruagent_platform::modelinfo::ModelCapabilities::default(),
        );
        assert_eq!(conv.system_instruction, "You are helpful.\n\nBe brief.");
        let want = json!([
            {"type": "user_input", "content": [{"type": "text", "text": "hi"}]},
            {"type": "system_input", "content": [{"type": "text", "text": "The user is back."}]},
        ]);
        assert!(json_eq(&Value::Array(wire_steps(&conv)), &want));
    }

    // ---- client_test.go: TestApplyThinking_NoThinking (6 rows) ----

    fn reasoning_store() -> Store {
        Store::new()
            .with_model(
                modelsdev::new_id("google", "gemini-3-flash"),
                Model {
                    reasoning: true,
                    ..Default::default()
                },
            )
            .with_model(
                modelsdev::new_id("google", "gemini-3.1-flash-image"),
                Model {
                    reasoning: true,
                    ..Default::default()
                },
            )
            .with_model(
                modelsdev::new_id("google", "gemini-3-pro-image"),
                Model {
                    reasoning: false,
                    ..Default::default()
                },
            )
    }

    #[test]
    fn apply_thinking_no_thinking() {
        let rows = [
            (
                "title on a thinking model uses low and floors max tokens",
                "gemini-3-flash",
                Some(128i64),
                true,
                true,
                Some(512i64),
            ),
            (
                "title on gemini 4 uses low",
                "gemini-4-neon",
                Some(128),
                false,
                true,
                Some(512),
            ),
            (
                "non-thinking image model gets no thinking config",
                "gemini-3-pro-image",
                Some(128),
                false,
                false,
                Some(128),
            ),
            (
                "reasoning image model uses low",
                "gemini-3.1-flash-image",
                None,
                false,
                true,
                None,
            ),
            ("unset max tokens stay unset", "gemini-3-flash", None, false, true, None),
            (
                "large max tokens are kept",
                "gemini-4-neon",
                Some(4096),
                false,
                true,
                Some(4096),
            ),
        ];

        for (name, model, max_tokens, generating_title, want_low, want_max) in rows {
            let mut opts = vec![
                options::with_no_thinking(),
                options::with_models_dev_store(Arc::new(reasoning_store())),
            ];
            if generating_title {
                opts.push(options::with_generating_title());
            }
            let cfg = test_config(
                ModelConfig {
                    model: model.to_owned(),
                    max_tokens,
                    thinking_budget: Some(ThinkingBudget::effort("high")),
                    ..Default::default()
                },
                &opts,
            );
            let flags = WarnFlags::default();
            let mut config = super::generation_config(&cfg, &flags);
            apply_thinking(
                &cfg.model_config.model,
                cfg.model_options.models_dev_store(),
                &cfg.id(),
                cfg.model_options.no_thinking(),
                cfg.model_config.thinking_budget.as_ref(),
                &flags,
                &mut config,
            );

            assert_eq!(
                config.get("max_output_tokens"),
                want_max.map(|m| json!(m)).as_ref(),
                "{name}"
            );
            if !want_low {
                assert!(!config.contains_key("thinking_level"), "{name}");
                assert!(!config.contains_key("thinking_summaries"), "{name}");
            } else {
                assert_eq!(config.get("thinking_level"), Some(&json!("low")), "{name}");
                assert_eq!(config.get("thinking_summaries"), Some(&json!("none")), "{name}");
            }
        }
    }

    // ---- client_test.go: TestApplyThinking_Levels (16 rows) ----

    #[test]
    fn apply_thinking_levels() {
        let rows = [
            ("gemini-3-pro", "high", "high"),
            ("gemini-3-pro", "low", "low"),
            ("gemini-3-flash", "medium", "medium"),
            ("gemini-3-flash", "minimal", "minimal"),
            ("gemini-3.1-pro-preview", "high", "high"),
            ("gemini-4-hydrogen", "xhigh", "xhigh"),
            ("gemini-4-neon", "xhigh", "xhigh"),
            ("gemini-4-argon", "medium", "medium"),
            ("GEMINI-3-PRO", "high", "high"),
            // Unsupported efforts clamp to the nearest supported level.
            ("gemini-3-pro", "xhigh", "high"),
            ("gemini-4-carbon", "xhigh", "high"),
            ("gemini-4-carbon", "minimal", "low"),
            ("gemini-4-hydrogen", "max", "xhigh"),
            ("gemini-4-neon", "adaptive/low", "low"),
            ("gemini-4-neon", "adaptive/max", "xhigh"),
            ("gemini-4-carbon", "adaptive/xhigh", "high"),
        ];

        for (model, effort, want) in rows {
            let cfg = test_config(
                ModelConfig {
                    model: model.to_owned(),
                    thinking_budget: Some(ThinkingBudget::effort(effort)),
                    ..Default::default()
                },
                &[],
            );
            let flags = WarnFlags::default();
            let mut config = Map::new();
            apply_thinking(
                model,
                None,
                &cfg.id(),
                false,
                cfg.model_config.thinking_budget.as_ref(),
                &flags,
                &mut config,
            );
            assert_eq!(config.get("thinking_level"), Some(&json!(want)), "{model}/{effort}");
            assert_eq!(
                config.get("thinking_summaries"),
                Some(&json!("auto")),
                "{model}/{effort}"
            );
        }
    }

    // ---- client_test.go: TestApplyThinking_ModelDefaultLevel ----

    #[test]
    fn apply_thinking_model_default_level() {
        let cases = [
            ("plain adaptive", ThinkingBudget::effort("adaptive")),
            ("dynamic token budget", ThinkingBudget {
                effort: String::new(),
                tokens: -1,
            }),
        ];
        for (name, budget) in cases {
            let cfg = test_config(
                ModelConfig {
                    model: "gemini-4-neon".to_owned(),
                    thinking_budget: Some(budget),
                    ..Default::default()
                },
                &[],
            );
            let flags = WarnFlags::default();
            let mut config = Map::new();
            apply_thinking(
                "gemini-4-neon",
                None,
                &cfg.id(),
                false,
                cfg.model_config.thinking_budget.as_ref(),
                &flags,
                &mut config,
            );
            assert!(!config.contains_key("thinking_level"), "{name}");
            assert_eq!(config.get("thinking_summaries"), Some(&json!("auto")), "{name}");
        }

        // No thinking_budget sends no thinking configuration.
        let cfg = test_config(
            ModelConfig {
                model: "gemini-4-neon".to_owned(),
                ..Default::default()
            },
            &[],
        );
        let flags = WarnFlags::default();
        let mut config = Map::new();
        apply_thinking("gemini-4-neon", None, &cfg.id(), false, None, &flags, &mut config);
        assert!(config.is_empty());
    }

    // ---- client_test.go: TestApplyThinking_WarnsOnce (ADAPTED) ----
    //
    // Go swaps the process-global logger and counts warning occurrences. This
    // crate has no tracing-subscriber harness, so the assertion targets the
    // warn-once state instead: `AtomicBool::swap` returns the prior value, so
    // each warning fires at most once per client by construction.

    #[test]
    fn apply_thinking_warns_once() {
        let token_budget = ThinkingBudget::tokens(8192);
        let flags = WarnFlags::default();
        for _ in 0..2 {
            let mut config = Map::new();
            apply_thinking(
                "gemini-4-carbon",
                None,
                &modelsdev::new_id("google", "gemini-4-carbon"),
                false,
                Some(&token_budget),
                &flags,
                &mut config,
            );
        }
        assert!(
            flags.token_budget.load(Ordering::Relaxed),
            "token budget warning must fire"
        );

        let clamp = ThinkingBudget::effort("xhigh");
        let flags = WarnFlags::default();
        for _ in 0..2 {
            let mut config = Map::new();
            apply_thinking(
                "gemini-4-carbon",
                None,
                &modelsdev::new_id("google", "gemini-4-carbon"),
                false,
                Some(&clamp),
                &flags,
                &mut config,
            );
        }
        assert!(flags.clamp.load(Ordering::Relaxed), "clamp warning must fire");
    }

    // ---- client_test.go: TestGenerationConfig (log count ADAPTED) ----

    #[test]
    fn generation_config() {
        let mut provider_opts = BTreeMap::new();
        provider_opts.insert("top_k".into(), json!(40));
        let cfg = test_config(
            ModelConfig {
                model: "gemini-4-neon".to_owned(),
                max_tokens: Some(1000),
                temperature: Some(0.5),
                top_p: Some(0.9),
                frequency_penalty: Some(0.1),
                provider_opts,
                ..Default::default()
            },
            &[],
        );
        let flags = WarnFlags::default();
        let want = json!({"max_output_tokens": 1000, "temperature": 0.5, "top_p": 0.9});
        for _ in 0..2 {
            let config = super::generation_config(&cfg, &flags);
            assert!(json_eq(&Value::Object(config), &want));
        }
        // Go counts the "does not support these sampling parameters" warning
        // in captured logs; assert the warn-once flag instead.
        assert!(flags.unsupported_params.load(Ordering::Relaxed));
    }

    // ---- client_test.go: TestBuildChatRequest ----

    #[test]
    fn build_chat_request() {
        let schema = json!({"type": "object", "properties": {"answer": {"type": "string"}}});
        let schema_map: BTreeMap<String, Value> = serde_json::from_value(schema.clone()).unwrap();
        let mut provider_opts = BTreeMap::new();
        provider_opts.insert("google_search".into(), json!(true));
        let cfg = test_config(
            ModelConfig {
                model: "gemini-4-neon".to_owned(),
                provider_opts,
                ..Default::default()
            },
            &[options::with_structured_output(Some(StructuredOutput {
                schema: schema_map,
                ..Default::default()
            }))],
        );
        let request_tools = vec![lookup_tool()];

        let req = super::build_chat_request(
            &cfg,
            &WarnFlags::default(),
            &[
                Message {
                    role: MessageRole::System,
                    content: "Be helpful.".to_owned(),
                    ..Default::default()
                },
                Message {
                    role: MessageRole::User,
                    content: "hi".to_owned(),
                    ..Default::default()
                },
            ],
            &request_tools,
        )
        .expect("request builds");
        let body = &req.body;

        assert_eq!(body.get("model"), Some(&json!("gemini-4-neon")));
        assert_eq!(body.get("store"), Some(&json!(false)), "requests must be stateless");
        assert_eq!(body.get("stream"), Some(&json!(true)));
        assert_eq!(body.get("system_instruction"), Some(&json!("Be helpful.")));

        let tools = body.get("tools").and_then(Value::as_array).expect("tools");
        let types: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(types, vec!["google_search", "function"]);
        assert!(json_eq(
            &tools[1],
            &json!({
                "type": "function",
                "name": "lookup",
                "description": "Look things up",
                "parameters": {"type": "object", "properties": {"q": {"type": "string"}}},
            })
        ));
        assert!(
            body["generation_config"]
                .get("stream_function_call_arguments")
                .is_none()
        );
        assert!(json_eq(
            body.get("response_format").expect("response_format"),
            &json!([{"type": "text", "mime_type": "application/json", "schema": schema}])
        ));
        assert_eq!(req.function_tool_count, 1);
    }

    // ---- client_test.go: TestBuildChatRequest_StreamFunctionCallArguments (10 rows) ----

    #[test]
    fn build_chat_request_stream_function_call_arguments() {
        let rows: Vec<(&str, Value, bool, Vec<&'static str>, bool)> = vec![
            ("no tools", Value::Null, false, vec![], false),
            (
                "function tools only",
                Value::Null,
                true,
                vec!["function"],
                true,
            ),
            (
                "function tools with disabled built-ins",
                json!({"google_search": false, "url_context": "true"}),
                true,
                vec!["function"],
                true,
            ),
            (
                "built-in tool only (google_search)",
                json!({"google_search": true}),
                false,
                vec!["google_search"],
                false,
            ),
            (
                "built-in tools only (all)",
                json!({"google_search": true, "google_maps": true, "code_execution": true, "url_context": true}),
                false,
                vec!["google_search", "google_maps", "code_execution", "url_context"],
                false,
            ),
            (
                "google_search + function tools",
                json!({"google_search": true}),
                true,
                vec!["google_search", "function"],
                false,
            ),
            (
                "google_maps + function tools",
                json!({"google_maps": true}),
                true,
                vec!["google_maps", "function"],
                false,
            ),
            (
                "code_execution + function tools",
                json!({"code_execution": true}),
                true,
                vec!["code_execution", "function"],
                false,
            ),
            (
                "url_context + function tools",
                json!({"url_context": true}),
                true,
                vec!["url_context", "function"],
                false,
            ),
            (
                "multiple built-ins + function tools",
                json!({"google_search": true, "url_context": true}),
                true,
                vec!["google_search", "url_context", "function"],
                false,
            ),
        ];

        let request_tools = vec![lookup_tool()];
        for (name, opts, with_tools, want_tool_types, want_stream_args) in rows {
            let provider_opts: BTreeMap<String, Value> = if opts.is_null() {
                BTreeMap::new()
            } else {
                serde_json::from_value(opts).unwrap()
            };
            let cfg = test_config(
                ModelConfig {
                    model: "gemini-4-neon".to_owned(),
                    provider_opts,
                    ..Default::default()
                },
                &[],
            );
            let tools = if with_tools {
                request_tools.as_slice()
            } else {
                &[]
            };
            let req = super::build_chat_request(
                &cfg,
                &WarnFlags::default(),
                &[Message {
                    role: MessageRole::User,
                    content: "hi".to_owned(),
                    ..Default::default()
                }],
                tools,
            )
            .expect("request builds");
            let body = &req.body;

            let got: Vec<&str> = body
                .get("tools")
                .and_then(Value::as_array)
                .map(|tools| {
                    tools
                        .iter()
                        .filter_map(|t| t.get("type").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(got, want_tool_types, "{name}");
            assert!(
                body.get("response_format").is_none(),
                "{name}: response_format must be empty"
            );
            let stream_args = body
                .get("generation_config")
                .and_then(|c| c.get("stream_function_call_arguments"));
            if want_stream_args {
                assert_eq!(stream_args, Some(&json!(true)), "{name}");
            } else {
                assert!(stream_args.is_none(), "{name}");
            }
        }
    }

    // ---- client_test.go: TestBuiltInTools (5 rows) ----

    #[test]
    fn built_in_tools() {
        let rows: Vec<(&str, Value, Vec<&'static str>)> = vec![
            ("none by default", json!({}), vec![]),
            (
                "explicitly disabled",
                json!({"google_search": false, "google_maps": false}),
                vec![],
            ),
            (
                "non-boolean values are ignored",
                json!({"url_context": "true", "google_search": null}),
                vec![],
            ),
            ("google_search", json!({"google_search": true}), vec!["google_search"]),
            (
                "all of them",
                json!({"google_search": true, "google_maps": true, "code_execution": true, "url_context": true}),
                vec!["google_search", "google_maps", "code_execution", "url_context"],
            ),
        ];

        for (name, opts, want) in rows {
            let provider_opts: BTreeMap<String, Value> = serde_json::from_value(opts).unwrap();
            let tools = super::built_in_tools(&provider_opts);
            let got: Vec<&str> = tools
                .iter()
                .filter_map(|t| t.get("type").and_then(Value::as_str))
                .collect();
            assert_eq!(got, want, "{name}");
        }
    }

    // ---- service_tier_test.go: TestNewInteraction_ServiceTier (8 rows) ----

    #[test]
    fn new_interaction_service_tier() {
        let rows: Vec<(&str, Value, Option<&'static str>)> = vec![
            ("omitted", Value::Null, None),
            ("empty", json!({"service_tier": ""}), None),
            ("flex", json!({"service_tier": "flex"}), Some("flex")),
            ("standard", json!({"service_tier": "standard"}), Some("standard")),
            ("priority", json!({"service_tier": "priority"}), Some("priority")),
            ("future tier passes through", json!({"service_tier": "turbo"}), Some("turbo")),
            ("int ignored", json!({"service_tier": 1}), None),
            ("bool ignored", json!({"service_tier": true}), None),
        ];

        for (name, opts, want) in rows {
            let provider_opts: BTreeMap<String, Value> = if opts.is_null() {
                BTreeMap::new()
            } else {
                serde_json::from_value(opts).unwrap()
            };
            let cfg = test_config(
                ModelConfig {
                    model: "gemini-4-neon".to_owned(),
                    provider_opts,
                    ..Default::default()
                },
                &[],
            );
            let conv = Conversation {
                system_instruction: String::new(),
                steps: Vec::new(),
            };
            let body = new_interaction(&cfg, &conv, None);
            match want {
                Some(w) => assert_eq!(body.get("service_tier"), Some(&json!(w)), "{name}"),
                None => assert!(body.get("service_tier").is_none(), "{name}"),
            }
        }
    }

    // ---- service_tier_test.go: TestBuildChatRequest_ServiceTierOnTitle ----

    #[test]
    fn build_chat_request_service_tier_on_title() {
        let mut provider_opts = BTreeMap::new();
        provider_opts.insert("service_tier".into(), json!("flex"));
        let cfg = test_config(
            ModelConfig {
                model: "gemini-4-neon".to_owned(),
                max_tokens: Some(128),
                provider_opts,
                ..Default::default()
            },
            &[options::with_generating_title(), options::with_no_thinking()],
        );

        let req = super::build_chat_request(
            &cfg,
            &WarnFlags::default(),
            &[Message {
                role: MessageRole::User,
                content: "hi".to_owned(),
                ..Default::default()
            }],
            &[],
        )
        .expect("request builds");
        let body = &req.body;
        assert_eq!(body.get("service_tier"), Some(&json!("flex")));
        let config = body.get("generation_config").expect("generation_config");
        assert_eq!(config.get("thinking_level"), Some(&json!("low")));
        assert_eq!(config.get("max_output_tokens"), Some(&json!(512)));
    }
}