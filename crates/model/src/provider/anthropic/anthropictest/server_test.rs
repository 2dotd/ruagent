//! Port of `anthropictest/server_test.go`.

use ruagent_platform::httpclient::sse::Decoder;
use serde_json::Value;

use super::*;
use crate::provider::anthropic::adapter::Accumulator;

async fn post(srv: &Server, body: &str) -> String {
    reqwest::Client::new()
        .post(format!("{}/v1/messages", srv.url()))
        .header("anthropic-beta", "a, b")
        .body(body.to_owned())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

// Go TestServerRepliesAndRecords.
#[tokio::test]
async fn test_server_replies_and_records() {
    let srv = Server::new([text_reply("msg_1", "hi", 42)]).await;
    let body = post(&srv, r#"{"model":"m"}"#).await;

    assert!(body.contains(r#""input_tokens":42"#), "{body}");
    assert!(body.contains("event: message_stop"), "{body}");
    let got = srv.requests();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].path, "/v1/messages");
    assert_eq!(got[0].betas, ["a", "b"]);
    assert_eq!(got[0].body["model"], "m");
}

#[tokio::test]
async fn last_reply_repeats() {
    let srv = Server::new(["first", "second"]).await;
    let mut got = Vec::new();
    for _ in 0..3 {
        got.push(post(&srv, "not json").await);
    }
    assert_eq!(got, ["first", "second", "second"]);
    let requests = srv.requests();
    assert!(
        requests[0].body.is_empty(),
        "non-JSON body leaves the map empty"
    );
    assert_eq!(requests[0].raw, "not json");
}

/// SDK `BetaMessage.Accumulate` over a reply fetched from the server.
async fn accumulate(reply: String) -> Accumulator {
    let srv = Server::new([reply]).await;
    let mut decoder = Decoder::new();
    decoder.feed(post(&srv, r#"{"model":"claude-a"}"#).await.as_bytes());
    decoder.finish();
    let mut msg = Accumulator::default();
    while let Some(ev) = decoder.next_event() {
        let value: Value = serde_json::from_str(&ev.data).unwrap();
        msg.accumulate(&ev.event, &value).unwrap();
    }
    msg
}

// Go TestFallbackRepliesAccumulate: the fallback replies must parse with the
// accumulator, which relabels the message with the model that served it.
#[tokio::test]
async fn test_fallback_replies_accumulate() {
    for (name, reply, markers) in [
        (
            "before output",
            fallback_before_output_reply("m1", "claude-a", "claude-b", "cyber", "hi"),
            1,
        ),
        (
            "mid output",
            fallback_mid_output_reply("m2", "claude-a", "claude-b", "before", "after", "t1"),
            1,
        ),
        ("sticky", sticky_reply("m3", "claude-b", "hi"), 0),
    ] {
        let msg = accumulate(reply).await;
        assert_eq!(msg.model, "claude-b", "{name}");
        let got = msg
            .content
            .iter()
            .filter(|b| b["type"] == "fallback")
            .count();
        assert_eq!(got, markers, "{name}");
        assert!(!msg.iterations.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn compaction_and_billing_replies_accumulate() {
    let msg = accumulate(compaction_reply("c1", "summary", "sig", &[[5, 2], [3, 1]])).await;
    assert_eq!(msg.content[0]["content"], "summary");
    assert_eq!(msg.content[0]["encrypted_content"], "enc-c1");
    assert_eq!(msg.content[0]["signature"], "sig");
    assert_eq!(msg.stop_reason, "compaction");
    assert_eq!(msg.iterations.len(), 2);

    let hops = [
        BillingHop {
            model: "claude-a".into(),
            iterations: vec![[1, 0, 0, 0]],
            category: Value::Null,
            ..Default::default()
        },
        BillingHop {
            model: "claude-b".into(),
            iterations: vec![[2, 3, 4, 5]],
            missing_category: true,
            ..Default::default()
        },
    ];
    let msg = accumulate(fallback_billing_reply("b1", true, &hops)).await;
    assert_eq!(msg.model, "claude-b");
    assert_eq!(msg.stop_reason, "refusal");
    assert_eq!(msg.stop_details, serde_json::json!({"type": "refusal"}));
    assert!(msg.content[0]["trigger"]["category"].is_null());
    assert_eq!(msg.usage.input_tokens, 2);
    assert_eq!(msg.usage.cache_creation_input_tokens, 5);

    let msg = accumulate(recovery_tool_reply("r1", true)).await;
    assert_eq!(msg.model, "claude-sonnet-4-6");
    let names: Vec<_> = msg
        .content
        .iter()
        .filter_map(|b| b["name"].as_str())
        .collect();
    assert_eq!(names, ["record", "record\" path=\"x"]);

    let msg = accumulate(sticky_message_usage_reply("s1", "claude-b", "hi")).await;
    assert_eq!(msg.iterations[0]["type"], "message");
    let msg = accumulate(sticky_truncated_reply("s2", "claude-b", "hi")).await;
    assert!(msg.iterations.is_empty(), "cut before message_delta");
}
