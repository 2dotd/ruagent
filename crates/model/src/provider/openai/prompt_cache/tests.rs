//! Port of `prompt_cache_test.go`.

use super::*;
use crate::config::{CapabilitiesConfig, ModelConfigExt};
use crate::provider::openai::client::tests::{client, drain, last_body, mc, server};
use crate::provider::options::{self, Opt};
use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{
    Document, DocumentSource, ImageUrlDetail, Message, MessageImageUrl, MessagePart,
    MessagePartType, MessageRole,
};
use ruagent_core::provider::Provider;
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

fn image_url_part(url: &str, detail: Option<ImageUrlDetail>) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: url.into(),
            detail,
        }),
        file: None,
        document: None,
    }
}

fn document_part(document: Document) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(document),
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
async fn chat_completions_no_prompt_cache_breakpoint_older_model() {
    let req = chat_request("azure", "gpt-5.5", None, &messages(), vec![]).await;
    assert_no_prompt_cache_fields(&req);
    assert_eq!(
        req["messages"][0],
        json!({"role": "system", "content": "You are helpful."})
    );
}

#[tokio::test]
async fn chat_completions_no_prompt_cache_breakpoint_unrelated_alias() {
    let req = chat_request("xai", "gpt-5.6", None, &messages(), vec![]).await;
    assert_no_prompt_cache_fields(&req);
    assert_eq!(
        req["messages"][0],
        json!({"role": "system", "content": "You are helpful."})
    );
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
async fn responses_no_prompt_cache_breakpoint_older_model() {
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
}

#[tokio::test]
async fn responses_no_prompt_cache_breakpoint_unrelated_alias() {
    let req = responses_request("xai", "gpt-5.6", &messages(), vec![]).await;
    assert_no_prompt_cache_fields(&req);
}

#[tokio::test]
async fn responses_no_prompt_cache_breakpoint_self_hosted_base_url() {
    let req = responses_request(
        "openai",
        "gpt-5.6",
        &messages(),
        vec![options::with_openai_vendor(true)],
    )
    .await;
    assert_no_prompt_cache_fields(&req);
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_provider_qualified_model() {
    let req = responses_request("vercel", "openai/gpt-5.6-sol", &messages(), vec![]).await;
    assert!(req.to_string().contains("prompt_cache_breakpoint"));
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_named_custom_provider() {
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
async fn convert_messages_cache_control_tool_attachment() {
    let srv = server().await;
    let c = client(mc("azure", "gpt-5.6", &srv.uri()), vec![]).await;
    let tool = Message {
        role: MessageRole::Tool,
        tool_call_id: "call_9".into(),
        multi_content: vec![
            text_part("saved"),
            document_part(Document {
                name: "report.txt".into(),
                mime_type: "text/plain".into(),
                source: DocumentSource {
                    inline_text: "report".into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        ],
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
async fn convert_messages_to_response_input_cache_control_tool_items() {
    let c = crate::provider::openai::client::tests::unchecked_client(ModelConfig::new(
        "openai", "gpt-5.6",
    ))
    .await;
    let input = c.convert_messages_to_response_input(&[
        Message::user("q"),
        Message {
            role: MessageRole::Assistant,
            content: "Let me check.".into(),
            tool_calls: vec![ruagent_core::tools::ToolCall::function(
                "call_1", "search", "{}",
            )],
            cache_control: true,
            ..Default::default()
        },
        Message {
            cache_control: true,
            ..Message::tool_result("call_1", "result", false)
        },
    ]);
    assert_eq!(input.len(), 4);
    for item in &input[..3] {
        assert!(!item.to_string().contains("prompt_cache_breakpoint"));
    }
    assert_eq!(input[2]["type"], "function_call");
    assert_eq!(
        input[3],
        json!({
            "type": "function_call_output",
            "call_id": "call_1",
            "output": [{"type": "input_text", "text": "result", "prompt_cache_breakpoint": bp()}],
        })
    );
}

#[tokio::test]
async fn responses_prompt_cache_breakpoint_tool_result() {
    let assistant = Message {
        role: MessageRole::Assistant,
        content: "Let me check.".into(),
        tool_calls: vec![ruagent_core::tools::ToolCall::function(
            "call_1", "search", "{}",
        )],
        ..Default::default()
    };
    let result = Message {
        cache_control: true,
        ..Message::tool_result("call_1", "result", false)
    };
    let req = responses_request(
        "my_openai",
        "gpt-5.6",
        &[Message::user("q"), assistant, result],
        vec![options::with_openai_vendor(true)],
    )
    .await;
    let input = req["input"].as_array().unwrap();
    assert_eq!(input.len(), 4);
    assert_eq!(input[2]["type"], "function_call");
    assert!(!input[2].to_string().contains("prompt_cache_breakpoint"));
    assert_eq!(
        input[3],
        json!({
            "type": "function_call_output",
            "call_id": "call_1",
            "output": [{"type": "input_text", "text": "result", "prompt_cache_breakpoint": bp()}],
        })
    );
}

#[tokio::test]
async fn chat_completions_tool_images_keep_batch_and_cache_origins() {
    for cached in [false, true] {
        let srv = server().await;
        let model = if cached { "gpt-5.6" } else { "gpt-4o" };
        let mut cfg = mc("azure", model, &srv.uri());
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        let client = client(cfg, vec![]).await;
        let result = |id: &str, url: &str, marked: bool| Message {
            role: MessageRole::Tool,
            tool_call_id: id.into(),
            cache_control: marked,
            multi_content: vec![
                text_part(&format!("result {id}")),
                image_url_part(url, None),
            ],
            ..Default::default()
        };
        let messages = vec![
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![
                    ruagent_core::tools::ToolCall::function("A", "read_file", "{}"),
                    ruagent_core::tools::ToolCall::function("B", "read_file", "{}"),
                ],
                ..Default::default()
            },
            result("B", "data:image/png;base64,Ag==", true),
            Message {
                role: MessageRole::Assistant,
                ..Default::default()
            },
            result("A", "data:image/png;base64,AQ==", false),
            Message::user("continue"),
        ];
        drain(&client, &messages, &[]).await;
        let req = last_body(&srv).await;
        let messages = req["messages"].as_array().unwrap();
        if !cached {
            assert_eq!(messages.len(), 4);
            assert_eq!(messages[1]["role"], "tool");
            assert_eq!(messages[2]["role"], "tool");
            let parts = messages[3]["content"].as_array().unwrap();
            assert_eq!(parts.len(), 5);
            assert!(parts[0]["text"]
                .as_str()
                .unwrap()
                .contains("tool_call_id=B"));
            assert!(parts[2]["text"]
                .as_str()
                .unwrap()
                .contains("tool_call_id=A"));
            assert_eq!(parts[4]["text"], "continue");
            assert_no_prompt_cache_fields(&req);
            continue;
        }
        assert_eq!(messages.len(), 6);
        let roles: Vec<_> = messages.iter().map(|m| m["role"].clone()).collect();
        assert_eq!(
            roles,
            vec![
                json!("assistant"),
                json!("tool"),
                json!("tool"),
                json!("user"),
                json!("user"),
                json!("user"),
            ]
        );
        assert_eq!(messages[1]["tool_call_id"], "B");
        assert_eq!(messages[2]["tool_call_id"], "A");
        for (offset, id) in ["B", "A"].into_iter().enumerate() {
            let parts = messages[3 + offset]["content"].as_array().unwrap();
            assert!(parts[0]["text"]
                .as_str()
                .unwrap()
                .contains(&format!("tool_call_id={id}")));
            assert_eq!(parts[1]["type"], "image_url");
            assert_eq!(parts[1].get("prompt_cache_breakpoint").is_some(), id == "B");
        }
    }
}

#[tokio::test]
async fn responses_tool_images_keep_call_and_cache_origins() {
    for cached in [false, true] {
        let srv = server().await;
        let model = if cached { "gpt-5.6" } else { "gpt-4o" };
        let mut cfg = mc("azure", model, &srv.uri());
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_responses"));
        cfg.capabilities = Some(CapabilitiesConfig {
            image: true,
            pdf: true,
            ..Default::default()
        });
        let client = client(cfg, vec![]).await;
        let messages = vec![
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![
                    ruagent_core::tools::ToolCall::function("A", "read_file", "{}"),
                    ruagent_core::tools::ToolCall::function("B", "read_file", "{}"),
                ],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "B".into(),
                content: "B".into(),
                cache_control: true,
                multi_content: vec![
                    text_part("B"),
                    image_url_part("data:image/png;base64,Ag==", Some(ImageUrlDetail::High)),
                ],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "A".into(),
                content: "A".into(),
                multi_content: vec![
                    text_part("A"),
                    document_part(Document {
                        name: "a.png".into(),
                        mime_type: "image/png".into(),
                        source: DocumentSource {
                            inline_data: vec![1],
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    document_part(Document {
                        name: "report.pdf".into(),
                        mime_type: "application/pdf".into(),
                        source: DocumentSource {
                            inline_data: b"%PDF".to_vec(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    document_part(Document {
                        name: "report.txt".into(),
                        mime_type: "text/plain".into(),
                        source: DocumentSource {
                            inline_text: "report body".into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                ],
                ..Default::default()
            },
        ];
        drain(&client, &messages, &[]).await;
        let req = last_body(&srv).await;
        let input = req["input"].as_array().unwrap();
        assert_eq!(input.len(), 4);
        for (offset, id) in ["B", "A"].into_iter().enumerate() {
            let result = &input[2 + offset];
            assert_eq!(result["type"], "function_call_output");
            assert_eq!(result["call_id"], id);
            let output = result["output"].as_array().unwrap();
            assert_eq!(output[0]["text"], id);
            assert_eq!(output[1]["type"], "input_image");
            assert_eq!(
                output[1].get("prompt_cache_breakpoint").is_some(),
                cached && id == "B"
            );
            if id == "B" {
                assert_eq!(output.len(), 2);
                assert_eq!(output[1]["image_url"], "data:image/png;base64,Ag==");
                assert_eq!(output[1]["detail"], "high");
            } else {
                assert_eq!(output.len(), 4);
                assert_eq!(output[1]["image_url"], "data:image/png;base64,AQ==");
                assert_eq!(output[2]["type"], "input_file");
                assert_eq!(output[2]["filename"], "report.pdf");
                assert_eq!(
                    output[2]["file_data"],
                    "data:application/pdf;base64,JVBERg=="
                );
                assert!(output[3]["text"].as_str().unwrap().contains("report body"));
            }
        }
        if !cached {
            assert_no_prompt_cache_fields(&req);
        }
    }
}

#[tokio::test]
async fn responses_usage_maps_cache_write_tokens() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let srv = MockServer::start().await;
    let body = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":7,\"total_tokens\":107,\"input_tokens_details\":{\"cached_tokens\":20,\"cache_write_tokens\":30},\"output_tokens_details\":{\"reasoning_tokens\":3}}}}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&srv)
        .await;
    let mut cfg = mc("openai", "gpt-5.6", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    let client = client(cfg, vec![]).await;
    let mut stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .unwrap();
    let mut usage = None;
    while let Some(item) = stream.next().await {
        if let Some(found) = item.unwrap().usage {
            usage = Some(found);
        }
    }
    let usage = usage.expect("usage event");
    assert_eq!(usage.input_tokens, 50);
    assert_eq!(usage.output_tokens, 7);
    assert_eq!(usage.cached_input_tokens, 20);
    assert_eq!(usage.cache_write_tokens, 30);
    assert_eq!(usage.reasoning_tokens, 3);
    assert_eq!(
        usage.input_tokens + usage.cached_input_tokens + usage.cache_write_tokens,
        100
    );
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
