//! Ports of `response_state_test.go`, `tool_search_test.go` and
//! `tool_deferrals_test.go`.

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::httpclient::context_with_session_id;
use crate::provider::oaistream::adapter::tests::events as sse_events;
use crate::provider::openai::client::tests::{last_body, mc, server};
use crate::provider::openai::tool_search::inject_deferred_tool_loads;
use pretty_assertions::assert_eq;
use std::sync::Arc;

fn output() -> Vec<Value> {
    vec![
        json!({"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"opaque"}),
        json!({"type":"message","id":"msg_1","role":"assistant","status":"completed","phase":"commentary","content":[{"type":"output_text","text":"Checking.","annotations":[]}]}),
        json!({"type":"tool_search_call","id":"ts_1","execution":"server","call_id":null,"arguments":{"query":"read"},"status":"completed"}),
        json!({"type":"tool_search_output","id":"tso_1","execution":"server","call_id":null,"status":"completed","tools":[{"type":"function","name":"read","parameters":{"type":"object","properties":{},"additionalProperties":false},"strict":true}]}),
        json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{}","status":"completed"}),
    ]
}

fn state_message() -> Message {
    Message {
        role: MessageRole::Assistant,
        content: "Checking.".into(),
        tool_calls: vec![ToolCall::function("call_1", "read", "{}")],
        openai_response: Some(OpenAIResponse {
            id: "resp_1".into(),
            source: "openai/gpt-5.6".into(),
            session_id: "session_1".into(),
            output: output(),
        }),
        ..Default::default()
    }
}

async fn build(cfg: ModelConfig) -> Client {
    Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "sk")])),
        vec![],
    )
    .await
    .unwrap()
}

fn cfg_with(opts: Value) -> ModelConfig {
    let mut c = ModelConfig::new("openai", "gpt-5.6");
    // Default endpoint written explicitly so OPENAI_BASE_URL cannot leak in.
    c.base_url = "https://api.openai.com/v1".into();
    c.provider_opts = serde_json::from_value(opts).unwrap();
    c
}

async fn state_client() -> Client {
    build(cfg_with(json!({"preserve_reasoning": true}))).await
}

#[tokio::test]
async fn response_state_replay() {
    let c = state_client().await;
    let items = c.convert_messages_to_response_input(&[
        state_message(),
        Message::tool_result("call_1", "ok", false),
    ]);
    assert_eq!(items.len(), 6);
    assert_eq!(items[..5].to_vec(), output());
    assert_eq!(items[5]["call_id"], "call_1");
}

#[tokio::test]
async fn response_state_does_not_bypass_edits() {
    type Edit = fn(&mut Message, &mut ModelConfig);
    let edits: Vec<(&str, Edit)> = vec![
        ("text redaction", |m, _| m.content = "redacted".into()),
        ("tool argument edit", |m, _| {
            m.tool_calls[0].function.arguments = r#"{"safe":true}"#.into()
        }),
        ("tool removal", |m, _| m.tool_calls.clear()),
        ("model switch", |_, c| c.model = "gpt-6-astra".into()),
        ("vendor switch", |_, c| c.provider = "xai".into()),
        ("custom endpoint", |_, c| {
            c.base_url = "https://example.com/v1".into()
        }),
        ("non assistant", |m, _| m.role = MessageRole::User),
        // Go uses invalid raw JSON; a Value is always valid, so use a non-item.
        ("invalid item", |m, _| {
            m.openai_response.as_mut().unwrap().output[0] = json!("{")
        }),
    ];
    for (name, edit) in edits {
        let mut m = state_message();
        let mut cfg = cfg_with(json!({"preserve_reasoning": true}));
        edit(&mut m, &mut cfg);
        let c = build(cfg).await;
        assert!(c.replay_response(&m).is_none(), "{name}");
    }
}

#[tokio::test]
async fn response_state_stream() {
    for completed_output in [false, true] {
        let mut events: Vec<Value> = output()
            .into_iter()
            .enumerate()
            .map(|(i, item)| json!({"type": "response.output_item.done", "output_index": i, "item": item}))
            .collect();
        // A repeated done event must not duplicate opaque state.
        events.push(events[0].clone());
        let out = if completed_output {
            json!(output())
        } else {
            json!([])
        };
        events.push(
            json!({"type": "response.completed", "response": {"id": "resp_1", "output": out}}),
        );
        let sse: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        let c = state_client().await;
        let ctx = context_with_session_id(&Context::background(), "session_1");
        let mut a = c.response_adapter(&ctx, sse_events(&sse, false));
        let mut state = None;
        while let Some(r) = a.recv().await {
            for ch in r.unwrap().choices {
                if ch.delta.openai_response.is_some() {
                    state = ch.delta.openai_response;
                }
            }
        }
        let state = state.expect("state attached to terminal chunk");
        assert_eq!(state.id, "resp_1");
        assert_eq!(state.session_id, "session_1");
        assert_eq!(
            state.output,
            output(),
            "completed_output={completed_output}"
        );
    }
}

#[tokio::test]
async fn cache_diagnostics_scoped_to_history() {
    for (name, sid, model, provider, base, enabled, want) in [
        (
            "same session",
            "session_1",
            None,
            None,
            None,
            true,
            Some("resp_1"),
        ),
        ("other session", "session_2", None, None, None, true, None),
        ("no session", "", None, None, None, true, None),
        ("disabled", "session_1", None, None, None, false, None),
        (
            "older model",
            "session_1",
            Some("gpt-5.4"),
            None,
            None,
            true,
            None,
        ),
        (
            "model switch",
            "session_1",
            Some("gpt-6-astra"),
            None,
            None,
            true,
            None,
        ),
        (
            "custom endpoint",
            "session_1",
            None,
            None,
            Some("https://example.com"),
            true,
            None,
        ),
        (
            "vendor switch",
            "session_1",
            None,
            Some("xai"),
            None,
            true,
            None,
        ),
    ] {
        let mut cfg = cfg_with(json!({"cache_diagnostics": enabled}));
        if let Some(m) = model {
            cfg.model = m.into();
        }
        if let Some(p) = provider {
            cfg.provider = p.into();
        }
        if let Some(b) = base {
            cfg.base_url = b.into();
        }
        let c = build(cfg).await;
        let mut body = Map::new();
        let ctx = context_with_session_id(&Context::background(), sid);
        c.configure_response_state(&ctx, &mut body, &[state_message()]);
        let got = body
            .get("prompt_cache_options")
            .and_then(|p| p["comparison_response_id"].as_str())
            .map(str::to_owned);
        assert_eq!(got.as_deref(), want, "{name}");
    }
}

#[tokio::test]
async fn tool_search_replay_honors_current_catalog() {
    let c = build(cfg_with(json!({"native_tool_search": true}))).await;
    let items = c.replay_response(&state_message()).unwrap();
    assert_eq!(items.len(), 5);
    let filtered = c.filter_tool_search_history(items.clone(), &[]);
    assert!(filtered
        .iter()
        .all(|i| !s(i, "type").starts_with("tool_search")));
    let read = Tool {
        name: "read".into(),
        ..Default::default()
    };
    assert_eq!(
        c.filter_tool_search_history(items, std::slice::from_ref(&read))
            .len(),
        5
    );

    let c = state_client().await;
    let items = c.replay_response(&state_message()).unwrap();
    assert_eq!(c.filter_tool_search_history(items, &[read]).len(), 3);
}

#[tokio::test]
async fn responses_shortlist_wire() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-5.6", &srv.uri());
    cfg.provider_opts =
        serde_json::from_value(json!({"cache_diagnostics": true, "native_tool_search": true}))
            .unwrap();
    let c = build(cfg).await;
    // A wiremock base_url is not the first-party endpoint, so state stays off.
    assert!(!c.preserves_response_state());

    // First-party gating is exercised on the request builder instead.
    let c = build(cfg_with(
        json!({"cache_diagnostics": true, "native_tool_search": true}),
    ))
    .await;
    let messages = vec![state_message(), Message::tool_result("call_1", "ok", false)];
    let tools = vec![Tool {
        name: "read".into(),
        in_catalog: true,
        search_only: true,
        parameters: json!({"type": "object"}),
        ..Default::default()
    }];
    for sid in ["session_1", "session_2"] {
        let ctx = context_with_session_id(&Context::background(), sid);
        let body = c.build_responses_request(&ctx, &messages, &tools).unwrap();
        if sid == "session_1" {
            assert_eq!(
                body["prompt_cache_options"],
                json!({"comparison_response_id": "resp_1"})
            );
        } else {
            assert!(body.get("prompt_cache_options").is_none());
        }
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(body.get("previous_response_id").is_none());
        let decl = body["tools"].as_array().unwrap();
        assert_eq!(decl.len(), 2);
        assert_eq!(decl[0]["name"], "read");
        assert_eq!(decl[0]["defer_loading"], true);
        assert_eq!(
            decl[1],
            json!({"type": "tool_search", "execution": "server"})
        );
        let input = body["input"].to_string();
        assert!(input.contains(r#""encrypted_content":"opaque""#));
        assert!(input.contains(r#""phase":"commentary""#));
    }
    let _ = last_body;
}

#[tokio::test]
async fn response_state_rejects_redacted_reasoning() {
    let mut m = state_message();
    m.openai_response.as_mut().unwrap().output[0] = json!({"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"secret"}],"encrypted_content":"opaque"});
    m.reasoning_content = "secret".into();
    let c = state_client().await;
    assert_eq!(c.replay_response(&m).unwrap().len(), 5);
    m.reasoning_content = "[REDACTED]".into();
    assert!(c.replay_response(&m).is_none());
}

#[tokio::test]
async fn response_state_uses_resolved_model() {
    let mut cfg = cfg_with(json!({"preserve_reasoning": true}));
    cfg.display_model = "friendly-alias".into();
    assert_eq!(
        build(cfg.clone())
            .await
            .replay_response(&state_message())
            .unwrap()
            .len(),
        5
    );
    cfg.model = "gpt-6-astra".into();
    assert!(build(cfg).await.replay_response(&state_message()).is_none());
}

#[tokio::test]
async fn response_state_preserves_multiple_assistant_phases() {
    let mut m = state_message();
    m.tool_calls.clear();
    m.content = "Checking.Done.".into();
    let st = m.openai_response.as_mut().unwrap();
    st.output.truncate(2);
    st.output.push(json!({"type":"message","id":"msg_2","role":"assistant","status":"completed","phase":"final_answer","content":[{"type":"output_text","text":"Done.","annotations":[]}]}));
    let items = state_client().await.replay_response(&m).unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[1]["phase"], "commentary");
    assert_eq!(items[2]["phase"], "final_answer");
}

#[tokio::test]
async fn response_state_orphan_function_call() {
    let items = state_client()
        .await
        .convert_messages_to_response_input(&[state_message()]);
    assert_eq!(items.len(), 6);
    assert_eq!(items[5]["call_id"], "call_1");
    assert!(items[5]["output"]
        .as_str()
        .unwrap()
        .contains("not executed"));
}

#[tokio::test]
async fn response_state_keeps_completed_reasoning_item() {
    let evs = [
        json!({"type": "response.output_item.done", "output_index": 0, "item": output()[0]}),
        json!({"type": "response.completed", "response": {"id": "resp_1", "output": [{"type": "reasoning", "id": "rs_1", "summary": []}]}}),
    ];
    let sse: String = evs.iter().map(|e| format!("data: {e}\n\n")).collect();
    let c = state_client().await;
    let mut a = c.response_adapter(&Context::background(), sse_events(&sse, false));
    a.recv().await.unwrap().unwrap();
    let r = a.recv().await.unwrap().unwrap();
    let state = r.choices[0].delta.openai_response.clone().unwrap();
    assert_eq!(state.output, vec![output()[0].clone()]);
}

#[tokio::test]
async fn self_hosted_endpoint_disables_state_and_merges() {
    let mut cfg = cfg_with(json!({"native_tool_search": true}));
    cfg.base_url = "http://localhost:8080/v1".into();
    let c = build(cfg).await;
    assert!(!c.cfg.native_tool_search_enabled());
    assert!(c.replay_response(&state_message()).is_none());
    assert_eq!(
        c.convert_messages(&[Message::system("a"), Message::system("b")])
            .len(),
        1
    );
}

#[test]
fn replayable_item_rules() {
    assert!(replayable_response_item(
        &json!({"type": "reasoning", "encrypted_content": "x"})
    ));
    assert!(!replayable_response_item(&json!({"type": "reasoning"})));
    assert!(!replayable_response_item(
        &json!({"type": "message", "role": "user", "content": [{"type": "output_text"}]})
    ));
    assert!(!replayable_response_item(
        &json!({"type": "message", "role": "assistant", "content": [{"type": "refusal"}]})
    ));
    assert!(!replayable_response_item(
        &json!({"type": "function_call", "call_id": "c"})
    ));
    assert!(!replayable_response_item(
        &json!({"type": "tool_search_call", "execution": "client"})
    ));
    assert!(!replayable_response_item(
        &json!({"type": "web_search_call"})
    ));
}

#[test]
fn cache_diagnostics_logging_ignores_missing_payload() {
    log_cache_diagnostics(&Context::background(), &json!({"id": "r"}));
    log_cache_diagnostics(
        &context_with_session_id(&Context::background(), "s"),
        &json!({"id": "resp_2", "prompt_cache_diagnostics": {"type": "cache_miss", "reason": "tools_changed", "cache_missed_tokens": 2048}}),
    );
}

// --- tool_deferrals_test.go / tool_search_test.go ---

#[tokio::test]
async fn supports_deferred_tools_compatibility() {
    assert!(build(ModelConfig::new("openai", "gpt-5.4"))
        .await
        .supports_deferred_tools());
    assert!(!build(ModelConfig::new("openai", "gpt-5.4-nano"))
        .await
        .supports_deferred_tools());
    let mut custom = ModelConfig::new("custom", "gpt-5.4");
    custom
        .provider_opts
        .insert("supports_deferred_tools".into(), json!(true));
    assert!(build(custom).await.supports_deferred_tools());
}

#[tokio::test]
async fn responses_api_loads_deferred_tools_through_client_tool_search() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-5.4", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    let c = build(cfg).await;
    let read = Tool {
        name: "read".into(),
        parameters: json!({"type": "object"}),
        ..Default::default()
    };
    let search = Tool {
        name: "search".into(),
        parameters: json!({"type": "object"}),
        deferred: true,
        deferred_at_tool_call_id: "call-1".into(),
        ..Default::default()
    };
    let ctx = Context::background();
    let first = c
        .build_responses_request(&ctx, &[Message::user("hi")], std::slice::from_ref(&read))
        .unwrap();
    assert_eq!(first["tools"].as_array().unwrap().len(), 1);
    assert_eq!(first["tools"][0]["name"], "read");

    let loaded = vec![
        Message::user("hi"),
        Message {
            role: MessageRole::Assistant,
            tool_calls: vec![ToolCall::function("call-1", "add_tool", "{}")],
            ..Default::default()
        },
        Message::tool_result("call-1", "activated", false),
    ];
    let second = c
        .build_responses_request(&ctx, &loaded, &[read, search])
        .unwrap();
    assert_eq!(
        second["tools"].as_array().unwrap().len(),
        1,
        "deferred tools are not declared"
    );
    let input = second["input"].as_array().unwrap();
    let call = input
        .iter()
        .find(|i| i["type"] == "tool_search_call")
        .unwrap();
    let out = input
        .iter()
        .find(|i| i["type"] == "tool_search_output")
        .unwrap();
    assert_eq!(call["execution"], "client");
    assert_eq!(call["call_id"], out["call_id"]);
    assert!(call["call_id"]
        .as_str()
        .unwrap()
        .starts_with("cagent_tool_load_"));
    assert_eq!(call["arguments"], json!({"query": "search", "limit": 1}));
    assert_eq!(out["tools"][0]["name"], "search");
    assert_eq!(out["tools"][0]["defer_loading"], true);
    // The pair follows the output of the activating call.
    let pos = input
        .iter()
        .position(|i| i["type"] == "function_call_output")
        .unwrap();
    assert_eq!(input[pos + 1]["type"], "tool_search_call");
}

#[test]
fn inject_deferred_tool_loads_is_deterministic_and_noop_without_deferrals() {
    let input = vec![json!({"type": "function_call_output", "call_id": "c1", "output": "ok"})];
    assert_eq!(
        inject_deferred_tool_loads(input.clone(), &[]).unwrap(),
        input
    );
    let t = Tool {
        name: "x".into(),
        parameters: json!({"type": "object"}),
        deferred: true,
        deferred_at_tool_call_id: "c1".into(),
        ..Default::default()
    };
    let a = inject_deferred_tool_loads(input.clone(), std::slice::from_ref(&t)).unwrap();
    let b = inject_deferred_tool_loads(input, &[t]).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.len(), 3);
}

#[tokio::test]
async fn hosted_tool_search_off_drops_search_only_tools() {
    let c = build(cfg_with(json!({}))).await;
    let tools = vec![
        Tool {
            name: "keep".into(),
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
        Tool {
            name: "listed".into(),
            in_catalog: true,
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
        Tool {
            name: "hidden".into(),
            in_catalog: true,
            search_only: true,
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
    ];
    let (regular, hosted) = c.hosted_tool_search_tools(&tools).unwrap();
    assert!(hosted.is_empty());
    let names: Vec<_> = regular.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["keep", "listed"]);
}

#[tokio::test]
async fn hosted_tool_search_on_sorts_and_clears_client_marks() {
    let c = build(cfg_with(json!({"native_tool_search": true}))).await;
    let tools = vec![
        Tool {
            name: "regular".into(),
            deferred: true,
            deferred_at_tool_call_id: "c".into(),
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
        Tool {
            name: "zeta".into(),
            in_catalog: true,
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
        Tool {
            name: "alpha".into(),
            in_catalog: true,
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
    ];
    let (regular, hosted) = c.hosted_tool_search_tools(&tools).unwrap();
    assert_eq!(regular.len(), 1);
    assert!(!regular[0].deferred && regular[0].deferred_at_tool_call_id.is_empty());
    let names: Vec<_> = hosted
        .iter()
        .map(|h| h["name"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(names, ["alpha", "zeta", ""]);
    assert_eq!(
        hosted[2],
        json!({"type": "tool_search", "execution": "server"})
    );
    assert!(tools[0].deferred, "input not mutated");
}
