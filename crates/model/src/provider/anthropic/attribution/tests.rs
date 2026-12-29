//! Ports of `server_fallback_test.go`, `sticky_attribution_test.go` and
//! `fallback_billing_test.go`, driven through a real client against the
//! scripted server (`anthropictest`).

use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{FinishReason, Message, MessageRole, ServerFallback, Usage};
use ruagent_core::tools::ToolCall;
use ruagent_core::Context;
use serde_json::{json, Value};

use super::*;
use crate::config::{CostConfig, ModelConfig, ModelConfigExt};
use crate::modelsdev;
use crate::provider::anthropic::anthropictest::{
    fallback_before_output_reply, fallback_billing_reply, fallback_chain_reply,
    fallback_mid_output_reply, sticky_message_usage_reply, sticky_reply, sticky_truncated_reply,
    text_reply, BillingHop, Server,
};
use crate::provider::anthropic::replay::replay_content;
use crate::provider::anthropic::{Client, PROVIDER_STATE_NAME};
use crate::provider::provider_state::attach_provider_state;

const FROM: &str = "claude-opus-4-8";
const TO: &str = "claude-sonnet-4-6";

fn cfg(model: &str, provider_opts: Value) -> ModelConfig {
    let mut c = ModelConfig::new("anthropic", model);
    c.provider_opts = provider_opts
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    c
}

/// Go `fallbackClient`.
fn fallback_client(url: &str) -> Client {
    Client::scripted(cfg(FROM, json!({"fallbacks": [TO]})), vec![], url)
}

async fn stream(client: &Client, messages: &[Message]) -> ServedStream {
    client
        .create_served_stream(&Context::background(), messages, &[])
        .await
        .unwrap()
}

async fn fallback_stream(reply: &str) -> (Server, ServedStream) {
    let srv = Server::new([reply]).await;
    let s = stream(&fallback_client(srv.url()), &[Message::user("q")]).await;
    (srv, s)
}

/// Go `drainMarkers`.
async fn drain_markers(s: &mut ServedStream) -> Vec<ServerFallback> {
    let mut markers = Vec::new();
    while let Some(resp) = s.next().await {
        for c in resp.unwrap().choices {
            markers.extend(c.delta.server_fallback);
        }
    }
    markers
}

/// Go `finalAttempts`.
async fn final_attempts(s: &mut ServedStream) -> Vec<UsageAttempt> {
    let mut attempts = Vec::new();
    while let Some(resp) = s.next().await {
        let resp = resp.unwrap();
        if !resp.usage_attempts.is_empty() {
            attempts = resp.usage_attempts;
        }
    }
    attempts
}

fn marker(from: &str, to: &str) -> ServerFallback {
    ServerFallback {
        from: from.into(),
        to: to.into(),
    }
}

/// Removes the first `content_block_start` … `content_block_stop` event pair.
fn strip_first_block(reply: &str) -> String {
    let start = reply.find("event: content_block_start").unwrap();
    let mut end = reply.find("event: content_block_stop").unwrap();
    end += reply[end..].find("\n\n").unwrap() + 2;
    format!("{}{}", &reply[..start], &reply[end..])
}

#[tokio::test]
async fn test_server_fallback_stream() {
    let sticky = sticky_reply("m", TO, "hi");
    let cases: Vec<(&str, String, Vec<ServerFallback>, &str)> = vec![
        (
            "before output",
            fallback_before_output_reply("m", FROM, TO, "cyber", "hi"),
            vec![marker(FROM, TO)],
            TO,
        ),
        (
            "mid output",
            fallback_mid_output_reply("m", FROM, TO, "before", "after", "t1"),
            vec![marker(FROM, TO)],
            TO,
        ),
        (
            "two hops",
            fallback_chain_reply("m", &[FROM, "claude-opus-4-7", TO]),
            vec![marker(FROM, "claude-opus-4-7"), marker("claude-opus-4-7", TO)],
            TO,
        ),
        ("sticky routing", sticky.clone(), vec![], TO),
        // Other iteration types (compaction, advisor) don't name the server.
        (
            "sticky routing among other iterations",
            sticky.replacen(
                r#""iterations":["#,
                &format!(
                    r#""iterations":[{{"type":"compaction","model":"{FROM}","input_tokens":1,"output_tokens":1}},"#
                ),
                1,
            ),
            vec![],
            TO,
        ),
        // message_start names "claude-test", not the dispatched model: a
        // response model alone is no fallback.
        ("no fallback", text_reply("m", "hi", 10), vec![], ""),
    ];
    for (name, reply, markers, served) in cases {
        let (_srv, mut s) = fallback_stream(&reply).await;
        assert_eq!(drain_markers(&mut s).await, markers, "{name}");
        let model = s.served_by();
        if served.is_empty() {
            assert!(model.is_none(), "{name}");
            continue;
        }
        let model = model.unwrap_or_else(|| panic!("{name}: no serving model"));
        assert_eq!(
            modelsdev::id_string(&model.id),
            format!("anthropic/{served}"),
            "{name}"
        );
        assert_eq!(model.config.model_config.model, served, "{name}");
    }
}

/// Go `TestServerFallbackStream` "a superseded tool call doesn't make the
/// turn a tool turn".
#[tokio::test]
async fn test_server_fallback_stream_superseded_tool_call() {
    let (_srv, mut s) = fallback_stream(&fallback_mid_output_reply(
        "m", FROM, TO, "before", "after", "t1",
    ))
    .await;
    let mut finish = None;
    while let Some(resp) = s.next().await {
        for c in resp.unwrap().choices {
            if c.finish_reason.is_some() {
                finish = c.finish_reason;
            }
        }
    }
    assert_eq!(finish, Some(FinishReason::Stop));
}

/// Go `TestServerFallbackStream` "stream cut after the marker".
#[tokio::test]
async fn test_server_fallback_stream_cut_after_marker() {
    let reply = fallback_mid_output_reply("m", FROM, TO, "before", "after", "t1");
    let at = reply.find(r#""type":"fallback""#).unwrap();
    let cut = at + reply[at..].find("event: content_block_start").unwrap();
    let (_srv, mut s) = fallback_stream(&reply[..cut]).await;
    assert_eq!(drain_markers(&mut s).await, vec![marker(FROM, TO)]);
    let model = s.served_by().expect("the handoff happened before the cut");
    assert_eq!(model.config.model_config.model, TO);
}

/// Go `fallbackTurn`: a recorded assistant turn after a server fallback.
fn fallback_turn(
    raw: &str,
    content: &str,
    reasoning: &str,
    signature: &str,
    calls: &[&str],
) -> Message {
    let mut msg = Message {
        role: MessageRole::Assistant,
        content: content.into(),
        reasoning_content: reasoning.into(),
        thinking_signature: signature.into(),
        tool_calls: calls
            .iter()
            .map(|id| ToolCall::function(*id, "read", "{}"))
            .collect(),
        ..Default::default()
    };
    attach_provider_state(
        &mut msg,
        Some(ruagent_core::chat::ProviderState {
            provider: PROVIDER_STATE_NAME.into(),
            version: ruagent_core::chat::PROVIDER_STATE_VERSION,
            model: TO.into(),
            content: serde_json::from_str(raw).unwrap(),
            ..Default::default()
        }),
    );
    serde_json::from_value(serde_json::to_value(&msg).unwrap()).unwrap()
}

const FB_MARKER: &str = r#"{"type":"fallback","from":{"model":"claude-opus-4-8"},"to":{"model":"claude-sonnet-4-6"},"trigger":{"type":"refusal","category":"cyber"}}"#;
const FB_MARKER2: &str = r#"{"type":"fallback","from":{"model":"claude-sonnet-4-6"},"to":{"model":"claude-opus-4-7"},"trigger":{"type":"refusal","category":"cyber"}}"#;
const FB_DECLINED: &str = r#"{"type":"thinking","thinking":"declined","signature":"sig-d"}"#;
const FB_NEW: &str = r#"{"type":"thinking","thinking":"new","signature":"sig-n"}"#;

/// Go `blockTypes`.
fn block_types(blocks: &[Value]) -> Vec<String> {
    blocks
        .iter()
        .map(|b| {
            let mut t = b["type"].as_str().unwrap_or("").to_owned();
            if let Some(id) = b.get("id").and_then(Value::as_str) {
                t = format!("{t}:{id}");
            }
            t
        })
        .collect()
}

fn replayed(msg: &Message, beta: bool) -> Vec<Value> {
    replay_content(msg, beta)
        .unwrap()
        .expect("replayed raw, not rebuilt")
}

#[test]
fn test_server_fallback_projection() {
    let cases = [
        (
            "mid output",
            fallback_turn(
                &format!(
                    r#"[{FB_DECLINED},{{"type":"text","text":"before "}},{{"type":"tool_use","id":"t-declined","name":"read","input":{{}}}},{FB_MARKER},{FB_NEW},{{"type":"text","text":"after"}},{{"type":"tool_use","id":"t-kept","name":"read","input":{{}}}}]"#
                ),
                "before after",
                "new",
                "sig-n",
                &["t-kept"],
            ),
            vec!["text", "fallback", "thinking", "text", "tool_use:t-kept"],
            vec!["text", "thinking", "text", "tool_use:t-kept"],
        ),
        (
            "two markers",
            fallback_turn(
                &format!(
                    r#"[{{"type":"text","text":"a "}},{FB_MARKER},{{"type":"redacted_thinking","data":"r"}},{{"type":"text","text":"b "}},{FB_MARKER2},{{"type":"text","text":"c"}}]"#
                ),
                "a b c",
                "",
                "",
                &[],
            ),
            vec!["text", "fallback", "text", "fallback", "text"],
            vec!["text", "text", "text"],
        ),
        (
            "server tools before the marker",
            fallback_turn(
                &format!(
                    r#"[{{"type":"server_tool_use","id":"s-paired","name":"web_search","input":{{"query":"q"}}}},{{"type":"web_search_tool_result","tool_use_id":"s-paired","content":[]}},{{"type":"server_tool_use","id":"s-open","name":"web_search","input":{{"query":"q"}}}},{FB_MARKER},{{"type":"text","text":"answer"}}]"#
                ),
                "answer",
                "",
                "",
                &[],
            ),
            vec![
                "server_tool_use:s-paired",
                "web_search_tool_result",
                "fallback",
                "text",
            ],
            vec!["server_tool_use:s-paired", "web_search_tool_result", "text"],
        ),
    ];
    for (name, msg, with_markers, plain) in cases {
        assert_eq!(block_types(&replayed(&msg, true)), with_markers, "{name}");
        assert_eq!(block_types(&replayed(&msg, false)), plain, "{name}");
    }

    // A marker must not reach the standard converter.
    let msg = fallback_turn(
        &format!(
            r#"[{FB_DECLINED},{{"type":"text","text":"before "}},{FB_MARKER},{{"type":"text","text":"after"}}]"#
        ),
        "before after",
        "",
        "",
        &[],
    );
    assert_eq!(block_types(&replayed(&msg, false)), vec!["text", "text"]);

    // Signed thinking after the marker is replayed verbatim.
    let msg = fallback_turn(
        &format!(r#"[{FB_DECLINED},{FB_MARKER},{FB_NEW},{{"type":"text","text":"x"}}]"#),
        "x",
        "new",
        "sig-n",
        &[],
    );
    let data = serde_json::to_string(&replayed(&msg, true)).unwrap();
    assert!(data.contains(r#""signature":"sig-n""#));
    assert!(!data.contains("sig-d"));
}

/// Two concurrent streams on one client: the one that fell back reports its
/// markers and serving model, the other reports neither.
#[tokio::test]
async fn test_server_fallback_state_per_stream() {
    use wiremock::matchers::{body_string_contains, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let srv = MockServer::start().await;
    let sse = |body: String| {
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(body)
    };
    Mock::given(method("POST"))
        .and(body_string_contains("falls-back"))
        .respond_with(sse(fallback_mid_output_reply(
            "m1", FROM, TO, "before ", "after", "t1",
        )))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .respond_with(sse(text_reply("m2", "plain", 10)))
        .mount(&srv)
        .await;
    let client = fallback_client(&srv.uri());

    let run = |prompt: &'static str| {
        let client = &client;
        async move {
            let mut s = stream(client, &[Message::user(prompt)]).await;
            let markers = drain_markers(&mut s).await;
            let served = s.served_by().map(|m| m.config.model_config.model);
            (markers, served)
        }
    };
    let (fell_back, plain) = tokio::join!(run("falls-back"), run("plain"));
    assert_eq!(fell_back, (vec![marker(FROM, TO)], Some(TO.to_owned())));
    assert_eq!(plain, (vec![], None));
}

/// The runtime can read ServedBy while another task still streams, after a
/// cancellation or an idle timeout.
#[tokio::test]
async fn test_served_by_while_streaming() {
    for (name, reply) in [
        (
            "marker",
            fallback_mid_output_reply("m", FROM, TO, "before", "after", "t1"),
        ),
        ("early sticky", sticky_truncated_reply("m", TO, "partial")),
    ] {
        let (_srv, mut s) = fallback_stream(&reply).await;
        let served = s.served_handle();
        let reader = tokio::spawn(async move { while s.next().await.is_some() {} });
        while !reader.is_finished() {
            served.served_by();
            tokio::task::yield_now().await;
        }
        reader.await.unwrap();
        let model = served.served_by().unwrap_or_else(|| panic!("{name}"));
        assert_eq!(model.id.model, TO, "{name}");
    }
}

/// Each attempt is billed at its own model; a declined attempt that produced
/// no output is billed only in the categories Anthropic bills.
#[tokio::test]
async fn test_server_fallback_attempts() {
    type Case = (&'static str, String, Vec<(&'static str, bool)>);
    let cases: Vec<Case> = vec![
        (
            "mid output",
            fallback_mid_output_reply("m", FROM, TO, "before", "after", "t1"),
            vec![(FROM, true), (TO, true)],
        ),
        (
            "before output, unbilled category",
            fallback_before_output_reply("m", FROM, TO, "cyber", "hi"),
            vec![(FROM, false), (TO, true)],
        ),
        (
            "before output, billed category",
            fallback_before_output_reply("m", FROM, TO, "bio", "hi"),
            vec![(FROM, true), (TO, true)],
        ),
        (
            "two hops",
            fallback_chain_reply("m", &[FROM, "claude-opus-4-7", TO]),
            vec![(FROM, true), ("claude-opus-4-7", true), (TO, true)],
        ),
        ("sticky routing", sticky_reply("m", TO, "hi"), vec![(TO, true)]),
        // Without a marker for the declined hop, its category is unknown: bill it.
        (
            "marker missing",
            strip_first_block(&fallback_before_output_reply("m", FROM, TO, "cyber", "hi")),
            vec![(FROM, true), (TO, true)],
        ),
        ("no fallback", text_reply("m", "hi", 10), vec![]),
        (
            "other iterations only",
            text_reply("m", "hi", 10).replacen(
                r#""output_tokens":7"#,
                &format!(
                    r#""output_tokens":7,"iterations":[{{"type":"compaction","model":"{FROM}","input_tokens":5,"output_tokens":1}}]"#
                ),
                1,
            ),
            vec![],
        ),
    ];
    for (name, reply, want) in cases {
        let (_srv, mut s) = fallback_stream(&reply).await;
        let attempts = final_attempts(&mut s).await;
        let got: Vec<(&str, bool)> = attempts
            .iter()
            .map(|a| (a.model.as_str(), a.billed))
            .collect();
        assert_eq!(got, want, "{name}");
        for (i, a) in attempts.iter().enumerate() {
            // The scripted iterations report 10 fresh, 3 cache-read and 4
            // cache-write input tokens, and 7 output tokens.
            assert_eq!(
                a.usage(),
                Usage {
                    input_tokens: 10,
                    cached_input_tokens: 3,
                    cache_write_tokens: 4,
                    output_tokens: a.output_tokens,
                    ..Default::default()
                },
                "{name}"
            );
            assert_eq!(
                a.dispatched,
                name != "marker missing" && i == 0 && a.model == FROM,
                "{name}: dispatch requires a marker echoing the requested model"
            );
        }
    }
}

struct StickyCase {
    name: &'static str,
    model: &'static str,
    opts: Value,
    reply: String,
    early: &'static str,
    fin: &'static str,
    history: &'static str,
}

#[tokio::test]
async fn test_sticky_serving_model() {
    const LATER: &str = "claude-haiku-4-5";
    let explicit = || json!({"fallbacks": [TO]});
    let case = |name, model, opts, reply, early, fin| StickyCase {
        name,
        model,
        opts,
        reply,
        early,
        fin,
        history: "",
    };
    let cases = vec![
        case(
            "truncated explicit",
            FROM,
            explicit(),
            sticky_truncated_reply("m", TO, "partial"),
            TO,
            TO,
        ),
        StickyCase {
            history: TO,
            ..case(
                "truncated history Claude 5",
                "claude-sonnet-5-5",
                Value::Null,
                sticky_truncated_reply("m", TO, "partial"),
                TO,
                TO,
            )
        },
        case(
            "message-only usage",
            FROM,
            explicit(),
            sticky_message_usage_reply("m", TO, "answer"),
            TO,
            "",
        ),
        StickyCase {
            history: "claude-sonnet-5-5-20261001",
            ..case(
                "history alias collision",
                "claude-sonnet-5-5",
                Value::Null,
                sticky_message_usage_reply("m", "claude-sonnet-5-5-20261001", "answer"),
                "claude-sonnet-5-5-20261001",
                "",
            )
        },
        case(
            "ordinary Claude5 alias",
            "claude-sonnet-5-5",
            Value::Null,
            sticky_message_usage_reply("m", "claude-sonnet-5-5-20261001", "answer"),
            "",
            "",
        ),
        case(
            "ordinary Opus5 alias",
            "claude-opus-5",
            json!({"interleaved_thinking": true}),
            sticky_message_usage_reply("m", "claude-opus-5-20260724", "answer"),
            "",
            "",
        ),
        case(
            "ordinary alias",
            "claude-sonnet-4-6",
            json!({"interleaved_thinking": true}),
            sticky_message_usage_reply("m", "claude-sonnet-4-6-20260217", "answer"),
            "",
            "",
        ),
        case(
            "empty start",
            "claude-sonnet-5-5",
            Value::Null,
            sticky_truncated_reply("m", "", "partial"),
            "",
            "",
        ),
        case(
            "same model",
            "claude-sonnet-5-5",
            Value::Null,
            sticky_truncated_reply("m", "claude-sonnet-5-5", "partial"),
            "",
            "",
        ),
        case(
            "default is not explicit evidence",
            FROM,
            json!({"fallbacks": "default"}),
            sticky_truncated_reply("m", TO, "partial"),
            "",
            "",
        ),
        case(
            "unlisted target",
            FROM,
            explicit(),
            sticky_truncated_reply("m", LATER, "partial"),
            "",
            "",
        ),
        case(
            "usage overrides provisional",
            FROM,
            explicit(),
            sticky_reply("m", LATER, "answer").replacen(
                &format!(r#""model":"{LATER}""#),
                &format!(r#""model":"{TO}""#),
                1,
            ),
            TO,
            LATER,
        ),
        case(
            "marker overrides provisional and usage",
            FROM,
            explicit(),
            fallback_before_output_reply("m", TO, LATER, "cyber", "answer")
                .replacen(
                    &format!(r#""model":"{LATER}""#),
                    &format!(r#""model":"{TO}""#),
                    1,
                )
                .replace(
                    &format!(r#""model":"{LATER}","output_tokens":7,"type":"fallback_message""#),
                    &format!(r#""model":"{TO}","output_tokens":7,"type":"fallback_message""#),
                ),
            TO,
            LATER,
        ),
    ];
    for tc in cases {
        let srv = Server::new([tc.reply.as_str()]).await;
        let mut c = cfg(tc.model, tc.opts);
        c.display_model = "configured-alias".into();
        c.cost = Some(CostConfig {
            input: 100.0,
            output: 200.0,
            ..Default::default()
        });
        let client = Client::scripted(c, vec![], srv.url());
        let mut messages = vec![Message::user("q")];
        if !tc.history.is_empty() {
            let raw = format!(
                r#"[{{"type":"fallback","from":{{"model":"claude-opus-4-8"}},"to":{{"model":{:?}}},"trigger":{{"type":"refusal","category":"cyber"}}}},{{"type":"text","text":"prior"}}]"#,
                tc.history
            );
            messages.push(fallback_turn(&raw, "prior", "", "", &[]));
            messages.push(Message::user("next"));
        }
        let mut s = stream(&client, &messages).await;
        assert!(
            s.served_by().is_none(),
            "{}: attribution must not precede message_start",
            tc.name
        );
        s.next().await.unwrap().unwrap();
        let early = s.served_by();
        assert_eq!(
            early.as_ref().map(|m| m.id.model.as_str()).unwrap_or(""),
            tc.early,
            "{}: early",
            tc.name
        );
        if let Some(m) = &early {
            assert!(
                m.config.model_config.display_model.is_empty(),
                "{}",
                tc.name
            );
            assert!(m.config.model_config.cost.is_none(), "{}", tc.name);
        }
        drain_markers(&mut s).await;
        let fin = s.served_by();
        assert_eq!(
            fin.as_ref().map(|m| m.id.model.as_str()).unwrap_or(""),
            tc.fin,
            "{}: final",
            tc.name
        );
        assert_eq!(
            ruagent_core::provider::Provider::id(&client).model,
            "configured-alias"
        );
        assert_eq!(client.model_config().model, tc.model);
        assert!(client.model_config().cost.is_some());
    }
}

#[tokio::test]
async fn test_sticky_serving_model_stays_per_stream() {
    let srv = Server::new([
        sticky_truncated_reply("sticky", TO, "partial"),
        sticky_truncated_reply("ordinary", FROM, "ordinary"),
    ])
    .await;
    let client = fallback_client(srv.url());
    let mut first = stream(&client, &[Message::user("q")]).await;
    let mut second = stream(&client, &[Message::user("q")]).await;
    let (a, b) = tokio::join!(
        async {
            drain_markers(&mut first).await;
            first.served_by()
        },
        async {
            drain_markers(&mut second).await;
            second.served_by()
        }
    );
    assert_eq!(a.unwrap().id.model, TO);
    assert!(b.is_none());
    assert_eq!(ruagent_core::provider::Provider::id(&client).model, FROM);
}

fn hop(model: &str, category: Value, iterations: &[[i64; 4]]) -> BillingHop {
    BillingHop {
        model: model.into(),
        category,
        iterations: iterations.to_vec(),
        ..Default::default()
    }
}

fn attempt(model: &str, billed: bool, dispatched: bool, t: [i64; 4]) -> UsageAttempt {
    UsageAttempt {
        model: model.into(),
        billed,
        dispatched,
        input_tokens: t[0],
        output_tokens: t[1],
        cached_input_tokens: t[2],
        cache_write_tokens: t[3],
    }
}

#[tokio::test]
async fn test_fallback_billing_evidence_and_hops() {
    const A: &str = "claude-opus-4-8";
    const B: &str = "claude-opus-4-7";
    const C: &str = "claude-sonnet-4-6";
    const ZERO: [i64; 4] = [10, 0, 3, 4];
    const OUTPUT: [i64; 4] = [10, 7, 3, 4];
    const TWO_ZERO: [[i64; 4]; 2] = [[10, 0, 3, 4], [20, 0, 5, 6]];
    const OUT_THEN_ZERO: [[i64; 4]; 2] = [[10, 7, 3, 4], [20, 0, 5, 6]];
    let null = || Value::Null;
    let missing = |model: &str| BillingHop {
        missing_category: true,
        ..hop(model, Value::Null, &[ZERO])
    };
    type Mutate = Option<Box<dyn Fn(&str) -> String>>;
    let m = |f: Box<dyn Fn(&str) -> String>| -> Mutate { Some(f) };
    let strip_details = |from: &'static str, to: &'static str| -> Mutate {
        Some(Box::new(move |s: &str| s.replace(from, to)))
    };
    type Case = (
        &'static str,
        Vec<BillingHop>,
        bool,
        Mutate,
        Vec<UsageAttempt>,
    );
    let cases: Vec<Case> = vec![
        (
            "explicit null before output",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(A, false, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "missing category is billed",
            vec![missing(A), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(A, true, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "empty category is billed",
            vec![hop(A, json!(""), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(A, true, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "invalid category is billed",
            vec![hop(A, json!(42), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(A, true, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "exhausted chain terminal null",
            vec![
                hop(A, json!("cyber"), &[ZERO]),
                hop(B, json!("general_harms"), &[ZERO]),
                hop(C, null(), &[ZERO]),
            ],
            true,
            None,
            vec![
                attempt(A, false, true, ZERO),
                attempt(B, false, false, ZERO),
                attempt(C, false, false, ZERO),
            ],
        ),
        (
            "terminal missing category is billed",
            vec![hop(A, null(), &[ZERO]), missing(C)],
            true,
            None,
            vec![attempt(A, false, true, ZERO), attempt(C, true, false, ZERO)],
        ),
        (
            "terminal missing details is billed",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[ZERO])],
            true,
            strip_details(r#""stop_details":{"category":null,"type":"refusal"},"#, ""),
            vec![attempt(A, false, true, ZERO), attempt(C, true, false, ZERO)],
        ),
        (
            "terminal null details is billed",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[ZERO])],
            true,
            strip_details(
                r#""stop_details":{"category":null,"type":"refusal"}"#,
                r#""stop_details":null"#,
            ),
            vec![attempt(A, false, true, ZERO), attempt(C, true, false, ZERO)],
        ),
        (
            "wrong trigger type is unknown evidence",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            strip_details(
                r#""trigger":{"category":null,"type":"refusal"}"#,
                r#""trigger":{"category":null,"type":"other"}"#,
            ),
            vec![
                attempt(A, true, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "wrong stop details type is unknown evidence",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[ZERO])],
            true,
            strip_details(
                r#""stop_details":{"category":null,"type":"refusal"}"#,
                r#""stop_details":{"category":null,"type":"other"}"#,
            ),
            vec![attempt(A, false, true, ZERO), attempt(C, true, false, ZERO)],
        ),
        (
            "successful empty fallback is billed",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[ZERO])],
            false,
            None,
            vec![attempt(A, false, true, ZERO), attempt(C, true, false, ZERO)],
        ),
        (
            "primary output before a zero output row still billed",
            vec![hop(A, null(), &OUT_THEN_ZERO), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(A, true, true, [30, 7, 8, 10]),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "intermediate output before a zero output row still billed",
            vec![
                hop(A, null(), &[ZERO]),
                hop(B, null(), &OUT_THEN_ZERO),
                hop(C, null(), &[OUTPUT]),
            ],
            false,
            None,
            vec![
                attempt(A, false, true, ZERO),
                attempt(B, true, false, [30, 7, 8, 10]),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "exhausted terminal output in earlier row still billed",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &OUT_THEN_ZERO)],
            true,
            None,
            vec![
                attempt(A, false, true, ZERO),
                attempt(C, true, false, [30, 7, 8, 10]),
            ],
        ),
        (
            "all zero output iterations exempt the whole hop",
            vec![hop(A, null(), &TWO_ZERO), hop(C, null(), &TWO_ZERO)],
            true,
            None,
            vec![
                attempt(A, false, true, [30, 0, 8, 10]),
                attempt(C, false, false, [30, 0, 8, 10]),
            ],
        ),
        (
            "all primary iterations retain dispatch identity",
            vec![hop(A, json!("bio"), &TWO_ZERO), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(A, true, true, [30, 0, 8, 10]),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "same count wrong marker model",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[ZERO])],
            true,
            strip_details(
                r#""from":{"model":"claude-opus-4-8"}"#,
                r#""from":{"model":"wrong"}"#,
            ),
            vec![attempt(A, true, false, ZERO), attempt(C, true, false, ZERO)],
        ),
        (
            "same count wrong marker target",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[ZERO])],
            true,
            strip_details(
                r#""to":{"model":"claude-sonnet-4-6"}"#,
                r#""to":{"model":"wrong"}"#,
            ),
            vec![attempt(A, true, true, ZERO), attempt(C, true, true, ZERO)],
        ),
        (
            "marker count mismatch remains billed",
            vec![
                hop(A, null(), &[ZERO]),
                hop(B, null(), &[ZERO]),
                hop(C, null(), &[ZERO]),
            ],
            true,
            m(Box::new(strip_first_block)),
            vec![
                attempt(A, true, false, ZERO),
                attempt(B, true, false, ZERO),
                attempt(C, true, false, ZERO),
            ],
        ),
        (
            "other iteration types do not create model hops",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            strip_details(
                r#""iterations":["#,
                r#""iterations":[{"type":"compaction","model":"other","input_tokens":123,"output_tokens":9},"#,
            ),
            vec![
                attempt(A, false, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "alias from echo aligns with dated usage model",
            vec![
                BillingHop {
                    from: A.into(),
                    ..hop("claude-opus-4-8-20260901", null(), &[ZERO])
                },
                hop(C, null(), &[OUTPUT]),
            ],
            false,
            None,
            vec![
                attempt("claude-opus-4-8-20260901", false, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "sticky tool loop is not dispatched",
            vec![hop(C, null(), &[[10, 0, 3, 4], [20, 7, 5, 6]])],
            false,
            None,
            vec![attempt(C, true, false, [30, 7, 8, 10])],
        ),
        (
            "sticky model later declines",
            vec![hop(B, null(), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            None,
            vec![
                attempt(B, false, false, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "three hop mixed refusal evidence",
            vec![
                hop(A, null(), &[ZERO]),
                hop(B, json!("bio"), &[ZERO]),
                hop(C, null(), &[OUTPUT]),
            ],
            false,
            None,
            vec![
                attempt(A, false, true, ZERO),
                attempt(B, true, false, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "misaligned runs retain only primary prefix dispatch",
            vec![hop(A, null(), &[ZERO]), hop(C, null(), &[OUTPUT])],
            false,
            strip_details(
                r#""iterations":["#,
                r#""iterations":[{"type":"message","model":"unexpected","input_tokens":1,"output_tokens":0},"#,
            ),
            vec![
                attempt("unexpected", true, true, [1, 0, 0, 0]),
                attempt(A, true, true, ZERO),
                attempt(C, true, false, OUTPUT),
            ],
        ),
        (
            "repeated nonadjacent model is a separate hop",
            vec![
                hop(A, null(), &[ZERO]),
                hop(B, null(), &[ZERO]),
                hop(A, null(), &[OUTPUT]),
            ],
            false,
            None,
            vec![
                attempt(A, false, true, ZERO),
                attempt(B, false, false, ZERO),
                attempt(A, true, false, OUTPUT),
            ],
        ),
    ];
    for (name, hops, exhausted, mutate, want) in cases {
        let mut reply = fallback_billing_reply("m", exhausted, &hops);
        if let Some(f) = mutate {
            let mutated = f(&reply);
            assert_ne!(
                reply, mutated,
                "{name}: mutation must exercise malformed evidence"
            );
            reply = mutated;
        }
        let (_srv, mut s) = fallback_stream(&reply).await;
        assert_eq!(final_attempts(&mut s).await, want, "{name}");
    }
}

#[tokio::test]
async fn test_fallback_billing_categories() {
    for category in [
        Value::Null,
        json!(""),
        json!(42),
        json!("cyber"),
        json!("general_harms"),
        json!("bio"),
        json!("frontier_llm"),
        json!("reasoning_extraction"),
    ] {
        for terminal in [false, true] {
            let hops = [
                hop(FROM, category.clone(), &[[10, 0, 3, 4]]),
                hop(TO, category.clone(), &[[10, 0, 3, 4]]),
            ];
            let (_srv, mut s) =
                fallback_stream(&fallback_billing_reply("m", terminal, &hops)).await;
            let attempts = final_attempts(&mut s).await;
            assert_eq!(attempts.len(), 2, "{category}/{terminal}");
            let billed = matches!(
                category.as_str(),
                Some("" | "bio" | "frontier_llm" | "reasoning_extraction")
            ) || category == json!(42);
            assert_eq!(attempts[0].billed, billed, "{category}/{terminal}");
            assert_eq!(
                attempts[1].billed,
                !terminal || billed,
                "{category}/{terminal}"
            );
        }
    }
}

#[tokio::test]
async fn test_fallback_before_output_null_category() {
    let reply = fallback_before_output_reply("m", FROM, TO, "", "hi");
    assert!(reply.contains(r#""category":null"#));
    let (_srv, mut s) = fallback_stream(&reply).await;
    let attempts = final_attempts(&mut s).await;
    assert_eq!(attempts.len(), 2);
    assert!(!attempts[0].billed);
    assert!(attempts[1].billed);
}
