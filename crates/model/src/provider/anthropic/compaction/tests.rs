//! Port of `compaction_test.go`, over the scripted server.

use pretty_assertions::assert_eq;
use ruagent_core::chat::{MessageRole, ProviderState};
use ruagent_core::provider::Provider;
use ruagent_core::tools::ToolCall;

use super::*;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::provider::anthropic::adapter::tests::assemble;
use crate::provider::anthropic::anthropictest::{Request, Server};
use crate::provider::anthropic::conversation_updates::tests::{
    cu_tool, roles, system_texts, tool_names,
};
use crate::provider::anthropic::conversation_updates::CACHE_PRESERVING_UPDATES_OPT;
use crate::provider::anthropic::thinking::BETA_THINKING_BINDING_CONTROLS;
use crate::provider::provider_state::attach_provider_state;

/// Go `sseBody` over `(event, data)` pairs; `data` gains `"type": event`.
fn sse_body(events: &[(&str, Value)]) -> String {
    events
        .iter()
        .map(|(name, data)| {
            let mut data = data.as_object().cloned().unwrap_or_default();
            data.insert("type".into(), json!(name));
            format!("event: {name}\ndata: {}\n\n", Value::Object(data))
        })
        .collect()
}

fn message_start(id: &str, extra: Value) -> (&'static str, Value) {
    let mut msg = json!({
        "id": id, "type": "message", "role": "assistant", "model": "claude-test", "content": [],
        "usage": {"input_tokens": 10, "output_tokens": 0},
    });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        msg[k] = v;
    }
    ("message_start", json!({"message": msg}))
}

fn block_start(index: usize, block: Value) -> (&'static str, Value) {
    (
        "content_block_start",
        json!({"index": index, "content_block": block}),
    )
}

fn block_delta(index: usize, delta: Value) -> (&'static str, Value) {
    (
        "content_block_delta",
        json!({"index": index, "delta": delta}),
    )
}

fn block_stop(index: usize) -> (&'static str, Value) {
    ("content_block_stop", json!({"index": index}))
}

fn message_delta(stop_reason: &str, usage: Value) -> (&'static str, Value) {
    let usage = if usage.is_null() {
        json!({"output_tokens": 7})
    } else {
        usage
    };
    (
        "message_delta",
        json!({"delta": {"stop_reason": stop_reason}, "usage": usage}),
    )
}

fn message_stop() -> (&'static str, Value) {
    ("message_stop", Value::Null)
}

/// Go `textReply`.
fn text_reply(id: &str, text: &str) -> String {
    sse_body(&[
        message_start(id, Value::Null),
        block_start(0, json!({"type": "text", "text": ""})),
        block_delta(0, json!({"type": "text_delta", "text": text})),
        block_stop(0),
        message_delta("end_turn", Value::Null),
        message_stop(),
    ])
}

/// Go `compactionReply` (features_integration_test.go).
fn compaction_reply(id: &str, summary: &str, signature: &str) -> String {
    sse_body(&[
        message_start(
            id,
            json!({"model": "claude-fable-5-1-20260901", "usage": {"input_tokens": 0, "output_tokens": 0}}),
        ),
        block_start(
            0,
            json!({"type": "compaction", "content": null, "encrypted_content": "", "signature": null}),
        ),
        block_delta(
            0,
            json!({"type": "compaction_delta", "content": summary, "encrypted_content": format!("enc-{id}")}),
        ),
        block_delta(
            0,
            json!({"type": "signature_delta", "signature": signature}),
        ),
        block_stop(0),
        message_delta(
            "compaction",
            json!({"input_tokens": 0, "output_tokens": 0, "iterations": [{
                "type": "compaction", "input_tokens": 5000, "output_tokens": 300,
                "cache_creation_input_tokens": 100, "cache_read_input_tokens": 4000,
            }]}),
        ),
        message_stop(),
    ])
}

fn model_cfg(provider: &str, model: &str, opts: Value) -> ModelConfig {
    let mut c = ModelConfig::new(provider, model);
    c.provider_opts = opts
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    c
}

/// Go `compactionClient`.
fn compaction_client(srv: &Server, opts: Value) -> Client {
    Client::scripted(
        model_cfg("anthropic", "claude-fable-5-1", opts),
        vec![],
        srv.url(),
    )
}

fn system(text: &str) -> Message {
    Message::system(text)
}

fn user(text: &str) -> Message {
    Message::user(text)
}

/// Go `compactableHistory`: a tool-using exchange whose assistant turn
/// replays from its raw response.
fn compactable_history() -> Vec<Message> {
    let mut asst = Message {
        role: MessageRole::Assistant,
        content: "reading".into(),
        reasoning_content: "look".into(),
        tool_calls: vec![ToolCall::function("c1", "read", r#"{"path":"a"}"#)],
        ..Default::default()
    };
    attach_provider_state(
        &mut asst,
        Some(ProviderState {
            provider: PROVIDER_STATE_NAME.into(),
            message_id: "msg_0".into(),
            content: json!([
                {"type":"thinking","thinking":"look","signature":"sig0"},
                {"type":"text","text":"reading"},
                {"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}}
            ]),
            ..Default::default()
        }),
    );
    vec![
        system("You are terse."),
        user("u1"),
        asst,
        Message::tool_result("c1", "file body", false),
        Message::assistant("done"),
        user("u2"),
    ]
}

fn request(srv: &Server, i: usize) -> Request {
    srv.requests()
        .get(i)
        .cloned()
        .unwrap_or_else(|| panic!("request {i} was never sent"))
}

fn body(r: &Request) -> Value {
    Value::Object(r.body.clone())
}

fn has(betas: &[String], beta: &str) -> bool {
    betas.iter().any(|b| b == beta)
}

/// Go `withoutCacheControl`.
fn without_cache_control(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| k.as_str() != "cache_control")
                .map(|(k, v)| (k.clone(), without_cache_control(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(without_cache_control).collect()),
        other => other.clone(),
    }
}

async fn compact(
    client: &Client,
    hist: &[Message],
    tools: &[Tool],
    instructions: &str,
) -> Result<Option<CompactionResult>> {
    client
        .compact_conversation(&Context::background(), hist, tools, instructions)
        .await
}

/// Go `chatTurn`.
async fn chat_turn(client: &Client, hist: &[Message], tools: &[Tool]) -> Message {
    assemble(
        client
            .create_chat_completion_stream(&Context::background(), hist, tools)
            .await
            .unwrap(),
    )
    .await
}

#[tokio::test]
async fn test_compact_conversation_emits_signed_block() {
    let srv = Server::new([compaction_reply(
        "msg_c",
        "  Summary of the work.  ",
        "sig-c",
    )])
    .await;
    let client = compaction_client(&srv, Value::Null);
    let hist = compactable_history();
    let before = serde_json::to_string(&hist).unwrap();

    let result = compact(&client, &hist, &[cu_tool("read")], "Keep file paths.")
        .await
        .unwrap()
        .expect("a result");
    assert_eq!(
        serde_json::to_string(&hist).unwrap(),
        before,
        "the history is not rewritten"
    );

    let req = request(&srv, 0);
    let b = body(&req);
    assert_eq!(req.path, "/v1/messages");
    assert!(has(&req.betas, BETA_NATIVE_COMPACTION));
    assert!(has(&req.betas, BETA_THINKING_BINDING_CONTROLS));
    assert_eq!(
        b["compaction"],
        json!({"type": "summarize", "instructions": "Keep file paths."})
    );
    assert_eq!(b["max_tokens"], 16000);
    assert_eq!(b["model"], "claude-fable-5-1");
    assert_eq!(system_texts(&b), ["You are terse."]);
    assert_eq!(tool_names(&b), ["read"]);
    assert_eq!(
        roles(&b),
        ["user", "assistant", "user", "assistant", "user"]
    );
    assert_eq!(
        without_cache_control(&b["messages"][1]["content"]),
        json!([
            {"type":"thinking","thinking":"look","signature":"sig0"},
            {"type":"text","text":"reading"},
            {"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}}
        ]),
        "the compacted prompt is the conversation prompt"
    );
    assert_eq!(b["thinking"]["type"], "adaptive");
    assert!(b.get("stream_options").is_none());

    assert_eq!(
        result.summary, "  Summary of the work.  ",
        "trimming is the runtime's job"
    );
    assert_eq!(result.provider, PROVIDER_STATE_NAME);
    assert_eq!(result.model, "claude-fable-5-1-20260901");
    assert!(
        result.request_context.is_none(),
        "no cache-preserving baseline without the option"
    );
    assert_eq!(
        result.usage,
        Usage {
            input_tokens: 5000,
            output_tokens: 300,
            cache_write_tokens: 100,
            cached_input_tokens: 4000,
            ..Default::default()
        },
        "billed from usage.iterations, not the zero top-level totals"
    );
    let block = result.block.unwrap();
    assert_eq!(block["type"], "compaction");
    assert_eq!(block["content"], "  Summary of the work.  ");
    assert_eq!(block["signature"], "sig-c");
    assert_eq!(block["encrypted_content"], "enc-msg_c");
}

fn two_iterations() -> String {
    sse_body(&[
        message_start("msg_c", Value::Null),
        block_start(
            0,
            json!({"type": "compaction", "content": "S", "encrypted_content": "e", "signature": "s"}),
        ),
        block_stop(0),
        message_delta(
            "compaction",
            json!({"output_tokens": 0, "iterations": [
                {"type": "message", "model": "claude-fable-5-1", "input_tokens": 100, "output_tokens": 10, "cache_creation_input_tokens": 1, "cache_read_input_tokens": 2},
                {"type": "compaction", "input_tokens": 1000, "output_tokens": 200, "cache_creation_input_tokens": 3, "cache_read_input_tokens": 4},
            ]}),
        ),
        message_stop(),
    ])
}

fn usage(i: i64, o: i64, w: i64, r: i64) -> Usage {
    Usage {
        input_tokens: i,
        output_tokens: o,
        cache_write_tokens: w,
        cached_input_tokens: r,
        ..Default::default()
    }
}

#[tokio::test]
async fn test_compact_conversation_usage_accounting() {
    // iterations are summed
    let srv = Server::new([two_iterations()]).await;
    let result = compact(&compaction_client(&srv, Value::Null), &[user("u")], &[], "")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.usage, usage(1100, 210, 4, 6));
    assert_eq!(
        result.iterations,
        vec![usage(100, 10, 1, 2), usage(1000, 200, 3, 4)],
        "each iteration is kept so it can be priced on its own"
    );

    // track_usage false reports nothing
    let srv = Server::new([two_iterations()]).await;
    let mut cfg = model_cfg("anthropic", "claude-fable-5-1", Value::Null);
    cfg.track_usage = Some(false);
    let client = Client::scripted(cfg, vec![], srv.url());
    let result = compact(&client, &[user("u")], &[], "")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.usage, Usage::default());
}

fn compaction_block(content: Value, signature: Value) -> (&'static str, Value) {
    block_start(
        0,
        json!({"type": "compaction", "content": content, "encrypted_content": "e", "signature": signature}),
    )
}

#[tokio::test]
async fn test_compact_conversation_safeguards() {
    let cases: Vec<(&str, String, &str)> = vec![
        (
            "stream ends before message_stop",
            sse_body(&[
                message_start("m", Value::Null),
                compaction_block(json!("S"), json!("s")),
                block_stop(0),
                message_delta("compaction", Value::Null),
            ]),
            "incomplete compaction response",
        ),
        (
            "model answered instead of compacting",
            text_reply("m", "I cannot compact this."),
            r#"unexpected compaction stop reason "end_turn""#,
        ),
        (
            "extra content block",
            sse_body(&[
                message_start("m", Value::Null),
                compaction_block(json!("S"), json!("s")),
                block_stop(0),
                block_start(1, json!({"type": "text", "text": "and"})),
                block_stop(1),
                message_delta("compaction", Value::Null),
                message_stop(),
            ]),
            "expected one compaction block",
        ),
        (
            "null content means compaction failed",
            sse_body(&[
                message_start("m", Value::Null),
                compaction_block(Value::Null, Value::Null),
                block_stop(0),
                message_delta("compaction", Value::Null),
                message_stop(),
            ]),
            "",
        ),
        (
            "blank content",
            sse_body(&[
                message_start("m", Value::Null),
                compaction_block(json!("  \n"), json!("s")),
                block_stop(0),
                message_delta("compaction", Value::Null),
                message_stop(),
            ]),
            "",
        ),
        (
            "unsigned block",
            sse_body(&[
                message_start("m", Value::Null),
                compaction_block(json!("S"), Value::Null),
                block_stop(0),
                message_delta("compaction", Value::Null),
                message_stop(),
            ]),
            "unsigned compaction block",
        ),
        (
            "refusal",
            sse_body(&[
                message_start("m", Value::Null),
                message_delta("refusal", Value::Null),
                message_stop(),
            ]),
            r#"unexpected compaction stop reason "refusal""#,
        ),
        (
            "empty signature",
            sse_body(&[
                message_start("m", Value::Null),
                compaction_block(json!("S"), json!("")),
                block_stop(0),
                message_delta("compaction", Value::Null),
                message_stop(),
            ]),
            "unsigned compaction block",
        ),
    ];
    for (name, reply, want) in cases {
        let srv = Server::new([reply]).await;
        let client = compaction_client(&srv, Value::Null);
        let got = compact(&client, &compactable_history(), &[cu_tool("read")], "").await;
        if want.is_empty() {
            assert!(got.unwrap().is_none(), "{name}");
        } else {
            let err = got.unwrap_err().to_string();
            assert!(err.contains(want), "{name}: {err}");
        }
    }
}

#[tokio::test]
async fn test_compact_conversation_safeguards_http_error() {
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let srv = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"compaction not available"}}"#,
        ))
        .mount(&srv)
        .await;
    let client = Client::scripted(
        model_cfg("anthropic", "claude-fable-5-1", Value::Null),
        vec![],
        &srv.uri(),
    );
    let err = compact(&client, &compactable_history(), &[], "")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("compaction not available"),
        "{err}"
    );
}

#[tokio::test]
async fn test_compact_conversation_safeguards_only_the_claude_api() {
    let srv = Server::new([compaction_reply("m", "S", "s")]).await;
    let client = Client::scripted(
        model_cfg("bedrock", "us.anthropic.claude-fable-5-1", Value::Null),
        vec![],
        srv.url(),
    );
    let err = compact(&client, &compactable_history(), &[], "")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("requires the Claude API"), "{err}");
    assert!(srv.requests().is_empty());
}

#[tokio::test]
async fn test_compact_conversation_safeguards_nothing_to_compact() {
    let srv = Server::new([compaction_reply("m", "S", "s")]).await;
    let got = compact(
        &compaction_client(&srv, Value::Null),
        &[system("only a prompt")],
        &[],
        "",
    )
    .await
    .unwrap();
    assert!(got.is_none());
    assert!(srv.requests().is_empty());
}

#[tokio::test]
async fn test_compact_conversation_safeguards_strict_named_tool() {
    let srv = Server::new([compaction_reply("m", "S", "s")]).await;
    let client = compaction_client(&srv, json!({"strict_tools": ["read"]}));
    let err = compact(&client, &compactable_history(), &[cu_tool("read")], "")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(r#"strict_tools: tool "read""#),
        "{err}"
    );
    assert!(srv.requests().is_empty());
}

/// Go `summaryMessage`: the prompt message the runtime builds from a result.
fn summary_message(result: CompactionResult) -> Message {
    Message {
        compaction: Some(result.clone()),
        ..user(&format!("{SUMMARY_MESSAGE_PREFIX}{}", result.summary))
    }
}

fn signed(block: Value) -> CompactionResult {
    CompactionResult {
        provider: PROVIDER_STATE_NAME.into(),
        summary: "S".into(),
        block: Some(block),
        ..Default::default()
    }
}

fn signed_block() -> Value {
    json!({"type":"compaction","content":"S","encrypted_content":"e","signature":"s"})
}

#[tokio::test]
async fn test_compaction_next_request_replays_block() {
    let srv = Server::new([
        compaction_reply("msg_c", "Summary.", "sig-c"),
        text_reply("msg_1", "continuing"),
    ])
    .await;
    let client = compaction_client(&srv, json!({"native_compaction": true}));
    let result = compact(&client, &compactable_history(), &[cu_tool("read")], "")
        .await
        .unwrap()
        .unwrap();

    let hist = vec![
        system("You are terse."),
        summary_message(result.clone()),
        user("u3"),
    ];
    let before = serde_json::to_string(&hist).unwrap();
    let reply = chat_turn(&client, &hist, &[cu_tool("read")]).await;
    assert_eq!(reply.content, "continuing");
    assert_eq!(serde_json::to_string(&hist).unwrap(), before);

    let req = request(&srv, 1);
    let b = body(&req);
    assert!(has(&req.betas, BETA_NATIVE_COMPACTION));
    assert_eq!(system_texts(&b), ["You are terse."]);
    assert_eq!(roles(&b), ["user", "user"]);
    let content = b["messages"][0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1);
    assert_eq!(
        content[0],
        result.block.unwrap(),
        "the signed block goes back verbatim"
    );
    assert!(
        !req.raw.contains("Summary.\"}"),
        "the readable summary is not sent alongside the block"
    );
}

#[tokio::test]
async fn test_compaction_standard_path_without_block() {
    for (name, compaction) in [
        (
            "foreign provider",
            CompactionResult {
                provider: "openai".into(),
                summary: "Summary.".into(),
                block: Some(json!({"type": "compaction"})),
                ..Default::default()
            },
        ),
        (
            "summary only",
            CompactionResult {
                provider: PROVIDER_STATE_NAME.into(),
                summary: "Summary.".into(),
                ..Default::default()
            },
        ),
    ] {
        let srv = Server::new([text_reply("msg_1", "ok")]).await;
        let client = Client::scripted(
            model_cfg(
                "anthropic",
                "claude-sonnet-4-6",
                json!({"native_compaction": true}),
            ),
            vec![],
            srv.url(),
        );
        chat_turn(&client, &[summary_message(compaction), user("u3")], &[]).await;
        let req = request(&srv, 0);
        assert!(!has(&req.betas, BETA_NATIVE_COMPACTION), "{name}");
        assert_eq!(roles(&body(&req)), ["user", "user"], "{name}");
        assert!(
            req.raw.contains(r#""Session Summary: Summary.""#),
            "{name}: the readable summary is sent as text"
        );
    }
}

#[tokio::test]
async fn test_compaction_edited_summary_is_not_replayed() {
    let srv = Server::new([text_reply("msg_1", "ok")]).await;
    let client = Client::scripted(
        model_cfg(
            "anthropic",
            "claude-sonnet-4-6",
            json!({"native_compaction": true}),
        ),
        vec![],
        srv.url(),
    );
    let mut redacted = summary_message(signed(signed_block()));
    redacted.content = format!("{SUMMARY_MESSAGE_PREFIX}[REDACTED]");
    chat_turn(&client, &[redacted, user("u3")], &[]).await;
    let req = request(&srv, 0);
    assert!(!has(&req.betas, BETA_NATIVE_COMPACTION));
    assert_eq!(roles(&body(&req)), ["user", "user"]);
    assert!(req.raw.contains(r#""Session Summary: [REDACTED]""#));
    assert!(
        !req.raw.contains(r#""encrypted_content""#),
        "a rewritten summary must not resurrect the signed block"
    );
}

#[tokio::test]
async fn test_compaction_rejects_malformed_history() {
    let with_block = |block: Value| summary_message(signed(block));
    let cases = [
        (
            "block after conversation",
            vec![
                user("u1"),
                Message::assistant("a1"),
                with_block(signed_block()),
                user("u2"),
            ],
            "signed compaction must precede conversation messages",
        ),
        // Go: the raw bytes `{"type":`; a `Value` is always valid JSON, so a
        // non-object stands in.
        (
            "invalid block json",
            vec![with_block(json!(r#"{"type":"#)), user("u2")],
            "invalid compaction block",
        ),
        (
            "unsigned block",
            vec![
                with_block(json!({"type":"compaction","content":"S"})),
                user("u2"),
            ],
            "requires content and signature",
        ),
        (
            "wrong block type",
            vec![
                with_block(json!({"type":"text","text":"S","signature":"s"})),
                user("u2"),
            ],
            "requires content and signature",
        ),
    ];
    for (name, hist, want) in cases {
        let srv = Server::new([text_reply("msg_1", "ok")]).await;
        let client = compaction_client(&srv, json!({"native_compaction": true}));
        let err = client
            .create_chat_completion_stream(&Context::background(), &hist, &[])
            .await
            .err()
            .unwrap_or_else(|| panic!("{name}: expected an error"));
        assert!(err.to_string().contains(want), "{name}: {err}");
        assert!(srv.requests().is_empty(), "{name}");
    }
}

#[tokio::test]
async fn test_compaction_only_block_can_resume() {
    let srv = Server::new([text_reply("msg_1", "continued")]).await;
    let client = compaction_client(
        &srv,
        json!({CACHE_PRESERVING_UPDATES_OPT: true, "native_compaction": true}),
    );
    let block = json!({"type":"compaction","content":"S","signature":"s"});
    chat_turn(&client, &[summary_message(signed(block))], &[]).await;
    let req = request(&srv, 0);
    assert_eq!(roles(&body(&req)), ["user"]);
    assert!(has(&req.betas, BETA_NATIVE_COMPACTION));
}

/// Go `directCompaction`: a signed block recorded by a Claude API client.
fn direct_compaction() -> CompactionResult {
    CompactionResult {
        provider: PROVIDER_STATE_NAME.into(),
        summary: "Summary.".into(),
        block: Some(json!({"type":"compaction","content":"Summary.","signature":"sig-c"})),
        ..Default::default()
    }
}

/// Only a client configured for native compaction replays the block.
#[tokio::test]
async fn test_compaction_not_replayed_without_native_compaction() {
    let srv = Server::new([text_reply("msg_1", "continuing")]).await;
    let client = compaction_client(&srv, Value::Null);
    let hist = [
        system("You are terse."),
        summary_message(direct_compaction()),
        user("u3"),
    ];
    chat_turn(&client, &hist, &[]).await;
    let req = request(&srv, 0);
    assert!(!has(&req.betas, BETA_NATIVE_COMPACTION));
    assert!(!req.raw.contains(r#""type":"compaction""#));
    assert!(req.raw.contains("Summary."));
}

/// Go `TestFastMode_Requests` "compaction carries speed and bills the
/// <served> tier" (speed_test.go `testCompactionServedSpeed`).
#[tokio::test]
async fn test_fast_mode_requests_compaction_served_speed() {
    for (served, want_tier) in [("fast", "fast"), ("standard", "")] {
        let reply = sse_body(&[
            message_start(
                "msg_c",
                json!({"usage": {"input_tokens": 0, "output_tokens": 0, "speed": served}}),
            ),
            compaction_block(json!("S"), json!("s")),
            block_stop(0),
            message_delta(
                "compaction",
                json!({"output_tokens": 0, "iterations": [{"type": "compaction", "input_tokens": 1000, "output_tokens": 200}]}),
            ),
            message_stop(),
        ]);
        let srv = Server::new([reply]).await;
        let client = compaction_client(&srv, json!({"speed": "fast"}));
        let result = compact(&client, &[user("u")], &[], "")
            .await
            .unwrap()
            .unwrap();
        let req = request(&srv, 0);
        assert_eq!(req.body["speed"], "fast", "{served}");
        assert!(
            has(
                &req.betas,
                crate::provider::anthropic::thinking::BETA_FAST_MODE
            ),
            "{served}"
        );
        assert_eq!(result.iterations.len(), 1, "{served}");
        assert_eq!(result.iterations[0].service_tier, want_tier, "{served}");
    }
}
