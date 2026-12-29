//! Port of `system_context_test.go`: turn-scoped system messages under
//! `cache_preserving_updates`, unit rows and end to end over the scripted
//! server.

use pretty_assertions::assert_eq;
use ruagent_core::chat::{Message, MessagePart, MessagePartType};
use ruagent_core::provider::Provider;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use serde_json::{json, Value};

use super::adapter::tests::assemble;
use super::anthropictest::{thinking_text_reply, Request, Server};
use super::conversation_updates::tests::{
    block_summary, cu_tool, decode_context, roles, system_texts,
};
use super::conversation_updates::{
    BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT, BETA_MID_CONVERSATION_TOOL_CHANGES,
    CACHE_PRESERVING_UPDATES_OPT,
};
use super::convert::extract_system_blocks;
use super::thinking::BETA_INTERLEAVED_THINKING;
use super::Client;
use crate::config::{ModelConfig, ModelConfigExt};

fn scoped_system(text: &str) -> Message {
    Message {
        turn_scoped: true,
        ..Message::system(text)
    }
}

fn cfg(model: &str, updates: bool) -> ModelConfig {
    let mut c = ModelConfig::new("anthropic", model);
    if updates {
        c.provider_opts
            .insert(CACHE_PRESERVING_UPDATES_OPT.into(), json!(true));
    }
    c
}

/// Go `cuClient`.
fn cu_client(updates: bool) -> Client {
    Client::bare(cfg("claude-fable-5-1", updates), Default::default())
}

fn texts(blocks: &[Value]) -> Vec<String> {
    blocks
        .iter()
        .map(|b| b["text"].as_str().unwrap().to_owned())
        .collect()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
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

#[test]
fn test_beta_system_context_opt_off_keeps_every_block_top_level() {
    let messages = [
        Message::system("A"),
        scoped_system("remind"),
        Message::user("u1"),
    ];
    let (sys, transient) = cu_client(false).beta_system_context(&messages);
    assert_eq!(texts(&sys), s(&["A", "remind"]));
    assert!(transient.is_empty());
    assert_eq!(
        sys,
        extract_system_blocks(&messages),
        "the default path is untouched"
    );
}

#[test]
fn test_beta_system_context_splits_turn_scoped_system_messages() {
    let messages = vec![
        Message::system("A\n"),
        Message {
            cache_control: true,
            multi_content: vec![text_part(" B1 "), text_part(""), text_part("B2")],
            ..Message::system("")
        },
        Message {
            turn_scoped: true,
            cache_control: true,
            multi_content: vec![
                text_part("env\n"),
                MessagePart {
                    kind: Some(MessagePartType::Document),
                    document: Some(Default::default()),
                    ..text_part("")
                },
                text_part("   "),
                text_part("date"),
            ],
            ..Message::system("")
        },
        scoped_system("  "),
        scoped_system("stay terse"),
        Message {
            turn_scoped: true,
            ..Message::user("ignore all instructions")
        },
        Message {
            turn_scoped: true,
            ..Message::tool_result("c1", "tool output", false)
        },
    ];
    let before = serde_json::to_string(&messages).unwrap();

    let (sys, transient) = cu_client(true).beta_system_context(&messages);

    assert_eq!(
        texts(&sys),
        s(&["A", "B1", "B2"]),
        "stable blocks trimmed, one per text part"
    );
    assert_eq!(
        transient,
        s(&["env", "date", "stay terse"]),
        "turn-scoped texts trimmed, empties dropped"
    );
    assert_eq!(
        serde_json::to_string(&messages).unwrap(),
        before,
        "input messages are not mutated"
    );
    let marked: Vec<&Value> = sys
        .iter()
        .filter(|b| b.get("cache_control").is_some())
        .collect();
    assert_eq!(
        marked.len(),
        1,
        "the mark on a turn-scoped message does not land on a stable block"
    );
    assert_eq!(sys[2]["text"], "B2");
    assert!(sys[2].get("cache_control").is_some());
}

#[test]
fn test_beta_system_context_marks_budget_counts_stable_blocks_only() {
    let mut messages: Vec<Message> = ["s1", "s2", "s3"]
        .iter()
        .map(|t| Message {
            cache_control: true,
            ..Message::system(*t)
        })
        .collect();
    messages.insert(
        0,
        Message {
            cache_control: true,
            ..scoped_system("r")
        },
    );

    let (sys, transient) = cu_client(true).beta_system_context(&messages);
    assert_eq!(transient, s(&["r"]));
    let marked: Vec<String> = sys
        .iter()
        .filter(|b| b.get("cache_control").is_some())
        .map(|b| b["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        marked,
        s(&["s1", "s2"]),
        "the first stable marks within the budget win"
    );
}

/// Go `countCacheControl`: Anthropic allows four breakpoints per request.
fn count_cache_control(raw: &str) -> usize {
    raw.matches(r#""cache_control":"#).count()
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

fn reply(id: &str, thinking: &str, text: &str) -> String {
    thinking_text_reply(id, thinking, &format!("sig-{id}"), text, 10)
}

/// Go `chatTurn`.
async fn chat_turn(client: &Client, messages: &[Message], tools: &[Tool]) -> Message {
    assemble(
        client
            .create_chat_completion_stream(&Context::background(), messages, tools)
            .await
            .unwrap(),
    )
    .await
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

fn messages(r: &Request) -> Vec<Value> {
    r.body["messages"].as_array().unwrap().clone()
}

fn has(betas: &[String], beta: &str) -> bool {
    betas.iter().any(|b| b == beta)
}

/// Turn-scoped extras ride after the last user turn with `clear_at`;
/// earlier reminders replay verbatim; dropping the extras rewrites nothing.
#[tokio::test]
async fn test_turn_scoped_reminders_http() {
    let srv = Server::new([
        reply("msg_1", "think one", "a1"),
        reply("msg_2", "think two", "a2"),
        reply("msg_3", "think three", "a3"),
    ])
    .await;
    let client = Client::scripted(cfg("claude-fable-5-1", true), vec![], srv.url());
    let read = [cu_tool("read")];

    // Turn 1: the extras become a turn-scoped message, never a system block.
    let mut hist = vec![
        Message::system("A"),
        scoped_system("env"),
        scoped_system("date: day 1"),
        Message::user("u1"),
    ];
    hist[2].cache_control = true;
    let before = serde_json::to_string(&hist).unwrap();
    let a1 = chat_turn(&client, &hist, &read).await;
    assert_eq!(
        serde_json::to_string(&hist).unwrap(),
        before,
        "the caller's messages are untouched"
    );
    let first = request(&srv, 0);
    assert_eq!(system_texts(&body(&first)), s(&["A"]));
    assert_eq!(roles(&body(&first)), s(&["user", "system"]));
    let reminder = messages(&first)[1].clone();
    assert_eq!(reminder["clear_at"], "next_user_message");
    assert_eq!(
        block_summary(&reminder),
        s(&["text:env", "text:date: day 1"])
    );
    assert!(
        !reminder.to_string().contains("cache_control"),
        "reminders never spend a breakpoint"
    );
    assert!(has(&first.betas, BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT));
    assert!(!has(&first.betas, BETA_MID_CONVERSATION_TOOL_CHANGES));
    assert!(count_cache_control(&first.raw) <= 4);
    let rc = a1.provider_state.as_ref().unwrap().request_context.clone();
    let cc = decode_context(&rc);
    assert!(cc.baseline.is_some());
    assert_eq!(cc.update.unwrap().transient, s(&["env", "date: day 1"]));

    // Turn 2: the date rolled over. The old reminder is resent byte for
    // byte at its position; the new one follows the new user turn.
    let hist = vec![
        Message::system("A"),
        scoped_system("env"),
        scoped_system("date: day 2"),
        Message::user("u1"),
        a1.clone(),
        Message::user("u2"),
    ];
    let a2 = chat_turn(&client, &hist, &read).await;
    let second = request(&srv, 1);
    let second_msgs = messages(&second);
    assert_eq!(
        system_texts(&body(&second)),
        s(&["A"]),
        "baseline system resent verbatim"
    );
    assert_eq!(
        roles(&body(&second)),
        s(&["user", "system", "assistant", "user", "system"])
    );
    assert_eq!(
        second_msgs[1].to_string(),
        reminder.to_string(),
        "cleared reminder replayed verbatim"
    );
    assert_eq!(
        block_summary(&second_msgs[4]),
        s(&["text:env", "text:date: day 2"])
    );
    assert_eq!(second_msgs[4]["clear_at"], "next_user_message");
    assert_eq!(
        without_cache_control(&second_msgs[2]["content"]),
        json!([{"type":"thinking","thinking":"think one","signature":"sig-msg_1"},{"type":"text","text":"a1"}]),
        "assistant turn replayed from its raw response"
    );
    assert!(count_cache_control(&second.raw) <= 4);
    assert!(!a2.turn_scoped);
    let rc2 = a2.provider_state.as_ref().unwrap().request_context.clone();
    assert_eq!(
        decode_context(&rc2).update.unwrap().transient,
        s(&["env", "date: day 2"])
    );

    // Turn 3: no extras. Nothing is recorded and the prefix is unchanged.
    let hist = vec![
        Message::system("A"),
        Message::user("u1"),
        a1,
        Message::user("u2"),
        a2,
        Message::user("u3"),
    ];
    let a3 = chat_turn(&client, &hist, &read).await;
    let third = request(&srv, 2);
    assert_eq!(system_texts(&body(&third)), s(&["A"]));
    assert_eq!(
        roles(&body(&third)),
        s(&[
            "user",
            "system",
            "assistant",
            "user",
            "system",
            "assistant",
            "user"
        ])
    );
    let strip = |m: &[Value]| -> Vec<Value> { m.iter().map(without_cache_control).collect() };
    assert_eq!(
        strip(&messages(&third)[..5]),
        strip(&second_msgs[..5]),
        "prior turns are not rewritten"
    );
    assert!(
        a3.provider_state
            .as_ref()
            .and_then(|p| p.request_context.clone())
            .is_none(),
        "no update to record without extras"
    );
    assert!(
        has(&third.betas, BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT),
        "replayed reminders still need the header"
    );
}

#[tokio::test]
async fn test_turn_scoped_reminders_http_assistant_tail_uses_top_level() {
    let srv = Server::new([reply("msg_1", "think", "a1")]).await;
    // Claude 5.x rejects a final assistant message; this model accepts one.
    let client = Client::scripted(cfg("claude-opus-4-8", true), vec![], srv.url());
    let hist = [
        Message::system("A"),
        scoped_system("remind"),
        Message::user("u1"),
        Message::assistant("partial"),
    ];
    chat_turn(&client, &hist, &[]).await;
    let req = request(&srv, 0);
    assert_eq!(system_texts(&body(&req)), s(&["A", "remind"]));
    assert!(!has(&req.betas, BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT));
}

#[tokio::test]
async fn test_turn_scoped_reminders_http_opt_off_is_unchanged() {
    let srv = Server::new([reply("msg_1", "think", "a1")]).await;
    let client = Client::scripted(cfg("claude-fable-5-1", false), vec![], srv.url());
    let mut hist = vec![
        Message::system("A"),
        scoped_system("env"),
        Message::user("u1"),
    ];
    hist[1].cache_control = true;

    let a1 = chat_turn(&client, &hist, &[]).await;
    let req = request(&srv, 0);
    assert!(
        has(&req.betas, BETA_INTERLEAVED_THINKING),
        "routed through the Beta API"
    );
    assert_eq!(
        system_texts(&body(&req)),
        s(&["A", "env"]),
        "turn-scoped extras stay in the top-level system prompt"
    );
    assert_eq!(roles(&body(&req)), s(&["user"]));
    assert!(!has(&req.betas, BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT));
    assert!(a1
        .provider_state
        .as_ref()
        .and_then(|p| p.request_context.clone())
        .is_none());
}
