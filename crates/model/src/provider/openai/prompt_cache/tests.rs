//! Port of `prompt_cache_test.go`.

use super::*;
use crate::config::ModelConfigExt;
use crate::provider::openai::client::tests::{client, drain, last_body, mc, server};
use crate::provider::options::{self, Opt};
use pretty_assertions::assert_eq;
use ruagent_core::chat::{
    ImageUrlDetail, Message, MessageImageUrl, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::Context;

fn bp() -> Value {
    json!({"mode": "explicit"})
}

fn marked(role: MessageRole, content: &str) -> Message {
    Message {
        role,
        content: content.into(),
        cache_control: true,
        ..Default::default()
    }
}

fn messages() -> Vec<Message> {
    vec![
        marked(MessageRole::System, "You are helpful."),
        Message::user("hi"),
    ]
}

fn image_part() -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: "https://example.com/x.png".into(),
            detail: Some(ImageUrlDetail::High),
        }),
        file: None,
        document: None,
    }
}

fn text_part(t: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

async fn chat_request(
    provider: &str,
    model: &str,
    api_type: Option<&str>,
    msgs: &[Message],
    opts: Vec<Opt>,
) -> Value {
    let srv = server().await;
    let mut cfg = mc(provider, model, &srv.uri());
    if let Some(t) = api_type {
        cfg.provider_opts.insert("api_type".into(), json!(t));
    }
    let c = client(cfg, opts).await;
    drain(&c, msgs, &[]).await;
    last_body(&srv).await
}

async fn responses_request(provider: &str, model: &str, msgs: &[Message], opts: Vec<Opt>) -> Value {
    chat_request(provider, model, Some("openai_responses"), msgs, opts).await
}

fn assert_no_prompt_cache_fields(req: &Value) {
    assert!(
        !req.to_string().contains("prompt_cache_breakpoint"),
        "{req}"
    );
    assert!(req.get("prompt_cache_options").is_none());
}

#[tokio::test]
async fn chat_completions_prompt_cache_breakpoint_gpt56() {
    let req = chat_request("azure", "gpt-5.6", None, &messages(), vec![]).await;
    let msgs = req["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(
        msgs[0],
        json!({"role": "system", "content": [{"type": "text", "text": "You are helpful.", "prompt_cache_breakpoint": bp()}]})
    );
    assert_eq!(msgs[1], json!({"role": "user", "content": "hi"}));
    assert!(req.get("prompt_cache_options").is_none());
}

#[tokio::test]
async fn chat_completions_prompt_cache_breakpoint_multipart_message() {
    let m = Message {
        role: MessageRole::User,
        multi_content: vec![text_part("look at this"), image_part()],
        cache_control: true,
        ..Default::default()
    };
    let req = chat_request("azure", "gpt-5.6", None, &[m], vec![]).await;
    assert_eq!(
        req["messages"][0],
        json!({"role": "user", "content": [
            {"type": "text", "text": "look at this"},
            {"type": "image_url", "image_url": {"url": "https://example.com/x.png", "detail": "high"}, "prompt_cache_breakpoint": bp()},
        ]})
    );
}

#[tokio::test]
async fn chat_completions_no_prompt_cache_breakpoint_older_model_and_alias() {
    for (provider, model) in [("azure", "gpt-5.5"), ("xai", "gpt-5.6")] {
        let req = chat_request(provider, model, None, &messages(), vec![]).await;
        assert_no_prompt_cache_fields(&req);
        assert_eq!(
            req["messages"][0],
            json!({"role": "system", "content": "You are helpful."}),
            "{provider}/{model}"
        );
    }
}

#[tokio::test]
async fn chat_completions_no_prompt_cache_breakpoint_self_hosted_merge_path() {
    let req = chat_request(
        "openai",
        "gpt-5.6",
        Some("openai_chatcompletions"),
        &messages(),
        vec![],
    )
    .await;
    assert_no_prompt_cache_fields(&req);
}

#[tokio::test]
async fn chat_completions_prompt_cache_breakpoint_named_custom_provider() {
    let req = chat_request(
        "my_openai",
        "gpt-5.6",
        Some("openai_chatcompletions"),
        &messages(),
        vec![options::with_openai_vendor(true)],
    )
    .await;
    let msgs = req["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2, "breakpoints win over the merge");
    assert_eq!(msgs[0]["content"][0]["prompt_cache_breakpoint"], bp());
    assert_eq!(msgs[1], json!({"role": "user", "content": "hi"}));
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_gpt56() {
    let msgs = vec![
        marked(MessageRole::System, "You are helpful."),
        marked(MessageRole::User, "remember this"),
        Message::user("hi"),
    ];
    let req = responses_request(
        "my_openai",
        "gpt-5.6",
        &msgs,
        vec![options::with_openai_vendor(true)],
    )
    .await;
    let input = req["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(
        input[0],
        json!({"role": "system", "content": [{"type": "input_text", "text": "You are helpful.", "prompt_cache_breakpoint": bp()}]})
    );
    assert_eq!(
        input[1],
        json!({"role": "user", "content": [{"type": "input_text", "text": "remember this", "prompt_cache_breakpoint": bp()}]})
    );
    assert_eq!(input[2], json!({"role": "user", "content": "hi"}));
    assert!(req.get("prompt_cache_options").is_none());
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_multipart_message() {
    let m = Message {
        role: MessageRole::User,
        multi_content: vec![text_part("look at this"), image_part()],
        cache_control: true,
        ..Default::default()
    };
    let req = responses_request(
        "my_openai",
        "gpt-5.6",
        &[m],
        vec![options::with_openai_vendor(true)],
    )
    .await;
    assert_eq!(
        req["input"][0],
        json!({"role": "user", "content": [
            {"type": "input_text", "text": "look at this"},
            {"type": "input_image", "detail": "high", "image_url": "https://example.com/x.png", "prompt_cache_breakpoint": bp()},
        ]})
    );
}

#[tokio::test]
async fn responses_no_prompt_cache_breakpoint_rows() {
    let req = responses_request(
        "my_openai",
        "gpt-5.5",
        &messages(),
        vec![options::with_openai_vendor(true)],
    )
    .await;
    assert_no_prompt_cache_fields(&req);
    assert_eq!(
        req["input"][0],
        json!({"role": "system", "content": [{"type": "input_text", "text": "You are helpful."}]})
    );
    assert_no_prompt_cache_fields(&responses_request("xai", "gpt-5.6", &messages(), vec![]).await);
    assert_no_prompt_cache_fields(
        &responses_request(
            "openai",
            "gpt-5.6",
            &messages(),
            vec![options::with_openai_vendor(true)],
        )
        .await,
    );
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_provider_qualified_and_named_custom() {
    let req = responses_request("vercel", "openai/gpt-5.6-sol", &messages(), vec![]).await;
    assert!(req.to_string().contains("prompt_cache_breakpoint"));
    let req = responses_request(
        "my_openai",
        "gpt-5.6",
        &messages(),
        vec![options::with_openai_vendor(true)],
    )
    .await;
    assert!(req.to_string().contains("prompt_cache_breakpoint"));
}

#[test]
fn sends_explicit_cache_breakpoints_gating() {
    let cfg = |p: &str, m: &str, base: &str| {
        let mut c = ModelConfig::new(p, m);
        c.base_url = base.into();
        c
    };
    for (name, c, vendor, want) in [
        (
            "direct openai, no base_url",
            cfg("openai", "gpt-5.6", ""),
            false,
            true,
        ),
        (
            "azure custom endpoint",
            cfg("azure", "gpt-5.6", "https://res.openai.azure.com"),
            false,
            true,
        ),
        (
            "provider-qualified model behind gateway",
            cfg("vercel", "openai/gpt-5.6-sol", "https://gw.example.com/v1"),
            false,
            true,
        ),
        (
            "trusted named custom provider",
            cfg("my_openai", "gpt-5.6", "https://proxy.example.com/v1"),
            true,
            true,
        ),
        (
            "self-hosted openai base_url (vLLM)",
            cfg("openai", "gpt-5.6", "http://box:8000/v1"),
            false,
            false,
        ),
        (
            "self-hosted openai base_url ignores vendor bit",
            cfg("openai", "gpt-5.6", "http://box:8000/v1"),
            true,
            false,
        ),
        ("older model", cfg("openai", "gpt-5.5", ""), false, false),
        ("unrelated alias", cfg("xai", "gpt-5.6", ""), false, false),
    ] {
        assert_eq!(sends_explicit_cache_breakpoints(&c, vendor), want, "{name}");
    }
}

#[tokio::test]
async fn convert_messages_cache_control_tool_image_attachment() {
    // Go's row uses a text document; image parts exercise the same
    // expansion until document conversion lands.
    let srv = server().await;
    let c = client(mc("azure", "gpt-5.6", &srv.uri()), vec![]).await;
    let tool = Message {
        role: MessageRole::Tool,
        tool_call_id: "call_9".into(),
        multi_content: vec![text_part("saved"), image_part()],
        cache_control: true,
        ..Default::default()
    };
    let converted = serde_json::to_value(c.convert_messages(&[tool])).unwrap();
    let msgs = converted.as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert!(!msgs[0].to_string().contains("prompt_cache_breakpoint"));
    assert!(msgs[1]["content"][0]
        .get("prompt_cache_breakpoint")
        .is_none());
    assert_eq!(msgs[1]["content"][1]["prompt_cache_breakpoint"], bp());
}

#[tokio::test]
async fn convert_messages_cache_control_empty_messages() {
    let srv = server().await;
    let c = client(mc("azure", "gpt-5.6", &srv.uri()), vec![]).await;
    let tool_only = Message {
        role: MessageRole::Assistant,
        tool_calls: vec![ruagent_core::tools::ToolCall::function("c", "f", "{}")],
        cache_control: true,
        ..Default::default()
    };
    let converted = serde_json::to_value(
        c.convert_messages(&[tool_only, marked(MessageRole::Assistant, "  ")]),
    )
    .unwrap();
    assert!(!converted.to_string().contains("prompt_cache_breakpoint"));
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_tool_result_and_tool_items() {
    let srv = server().await;
    let mut cfg = mc("my_openai", "gpt-5.6", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    let c = client(cfg, vec![options::with_openai_vendor(true)]).await;
    let assistant = Message {
        role: MessageRole::Assistant,
        content: "calling".into(),
        tool_calls: vec![ruagent_core::tools::ToolCall::function("call_1", "f", "{}")],
        cache_control: true,
        ..Default::default()
    };
    let result = Message {
        cache_control: true,
        ..Message::tool_result("call_1", "done", false)
    };
    let input = c.convert_messages_to_response_input(&[assistant, result]);
    // Assistant text and function_call items cannot carry breakpoints.
    for item in &input[..2] {
        assert!(
            !item.to_string().contains("prompt_cache_breakpoint"),
            "{item}"
        );
    }
    assert_eq!(
        input[2]["output"],
        json!([{"type": "input_text", "text": "done", "prompt_cache_breakpoint": bp()}])
    );
    let _ = Context::background();
}

#[test]
fn mark_chat_cache_breakpoint_scans_backwards() {
    use crate::provider::oaistream::types::AssistantMessage;
    let mut msgs = vec![
        ChatMessage::Tool {
            content: "r".into(),
            tool_call_id: "t".into(),
        },
        ChatMessage::Assistant(AssistantMessage::default()),
    ];
    assert!(mark_chat_cache_breakpoint(&mut msgs));
    assert_eq!(
        serde_json::to_value(&msgs[0]).unwrap(),
        json!({"role": "tool", "tool_call_id": "t", "content": [{"type": "text", "text": "r", "prompt_cache_breakpoint": bp()}]})
    );
    assert!(!mark_chat_cache_breakpoint(&mut []));
}
