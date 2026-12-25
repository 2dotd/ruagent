//! Port of `oaistream/adapter_test.go`.

use super::*;
use bytes::Bytes;
use pretty_assertions::assert_eq;

/// SSE text → event stream, optionally ending in a transport error.
pub(crate) fn events(sse: &str, trailing_err: bool) -> EventStream {
    let mut items: Vec<std::result::Result<Bytes, String>> = vec![Ok(Bytes::from(sse.to_owned()))];
    if trailing_err {
        items.push(Err("unexpected EOF".into()));
    }
    let bytes = futures::stream::iter(items);
    Box::pin(
        crate::httpclient::EventStream::new(Box::pin(bytes)).map(|r| r.map_err(Error::Provider)),
    )
}

fn adapter(sse: &str, track: bool) -> StreamAdapter {
    StreamAdapter::new(events(sse, false), track)
}

async fn next(a: &mut StreamAdapter) -> MessageStreamResponse {
    a.recv().await.expect("chunk").expect("no error")
}

fn fr(c: &MessageStreamChoice) -> &str {
    c.finish_reason.as_ref().map_or("", FinishReason::as_str)
}

#[tokio::test]
async fn reasoning_content() {
    let sse = r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Let me think"},"finish_reason":null}]}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{"reasoning_content":" about this"},"finish_reason":null}]}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{"content":"Hello!"},"finish_reason":null}]}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

data: [DONE]

"#;
    let mut a = adapter(sse, false);
    let r = next(&mut a).await;
    assert_eq!(r.choices.len(), 1);
    assert_eq!(r.choices[0].delta.reasoning_content, "Let me think");
    assert_eq!(r.choices[0].delta.content, "");
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].delta.reasoning_content, " about this");
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].delta.content, "Hello!");
    assert_eq!(r.choices[0].delta.reasoning_content, "");
    let r = next(&mut a).await;
    assert_eq!(fr(&r.choices[0]), "stop");
    assert!(a.recv().await.is_none());
}

#[tokio::test]
async fn reasoning_field() {
    let sse = r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"Qwen3.5","choices":[{"index":0,"delta":{"role":"assistant","reasoning":"The user","name":"assistant"}}]}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"Qwen3.5","choices":[{"index":0,"delta":{"role":"assistant","reasoning":" wants help","name":"assistant"}}]}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"Qwen3.5","choices":[{"index":0,"delta":{"role":"assistant","name":"assistant"},"finish_reason":"stop"}]}

data: [DONE]

"#;
    let mut a = adapter(sse, false);
    assert_eq!(
        next(&mut a).await.choices[0].delta.reasoning_content,
        "The user"
    );
    assert_eq!(
        next(&mut a).await.choices[0].delta.reasoning_content,
        " wants help"
    );
    assert_eq!(fr(&next(&mut a).await.choices[0]), "stop");
    assert!(a.recv().await.is_none());
}

#[tokio::test]
async fn content_chunk_with_usage_is_not_terminal() {
    let sse = r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{"role":"assistant","content":"Hi"},"finish_reason":null}],"usage":{"prompt_tokens":10,"completion_tokens":1,"total_tokens":11}}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":1,"total_tokens":11}}

data: [DONE]

"#;
    let mut a = adapter(sse, true);
    let r = next(&mut a).await;
    assert_eq!(r.choices.len(), 1);
    assert_eq!(r.choices[0].delta.content, "Hi");
    assert_eq!(fr(&r.choices[0]), "");
    let u = r.usage.unwrap();
    assert_eq!((u.input_tokens, u.output_tokens), (10, 1));
    let r = next(&mut a).await;
    assert_eq!(fr(&r.choices[0]), "stop");
}

#[tokio::test]
async fn usage_prompt_cache_buckets() {
    let sse = r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{"role":"assistant","content":"Hi"},"finish_reason":null}]}

data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7,"total_tokens":107,"prompt_tokens_details":{"cached_tokens":20,"cache_write_tokens":30},"completion_tokens_details":{"reasoning_tokens":3}}}

data: [DONE]

"#;
    let mut a = adapter(sse, true);
    assert_eq!(next(&mut a).await.choices[0].delta.content, "Hi");
    let u = next(&mut a).await.usage.unwrap();
    assert_eq!(u.input_tokens, 50);
    assert_eq!(u.cached_input_tokens, 20);
    assert_eq!(u.cache_write_tokens, 30);
    assert_eq!(u.output_tokens, 7);
    assert_eq!(u.reasoning_tokens, 3);
    assert_eq!(u.prompt_tokens(), 100);
}

#[tokio::test]
async fn no_reasoning_content() {
    let sse = r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"test","choices":[{"index":0,"delta":{"role":"assistant","content":"Hi"},"finish_reason":null}]}

data: [DONE]

"#;
    let mut a = adapter(sse, false);
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].delta.content, "Hi");
    assert_eq!(r.choices[0].delta.reasoning_content, "");
}

#[tokio::test]
async fn service_tier() {
    for (name, early, fin, want) in [
        ("fast", "", r#""fast""#, "fast"),
        ("priority alias", "", r#""priority""#, "priority"),
        ("ultrafast", "", r#""ultrafast""#, "ultrafast"),
        ("early tier retained", r#""fast""#, "", "fast"),
        (
            "terminal downgrade wins",
            r#""fast""#,
            r#""default""#,
            "default",
        ),
        (
            "null retains earlier tier",
            r#""ultrafast""#,
            "null",
            "ultrafast",
        ),
        ("missing tier", "", "", ""),
        ("null tier", "", "null", ""),
        (
            "unknown tier preserved",
            "",
            r#""future-tier""#,
            "future-tier",
        ),
    ] {
        let early = if early.is_empty() {
            String::new()
        } else {
            format!(r#","service_tier":{early}"#)
        };
        let fin = if fin.is_empty() {
            String::new()
        } else {
            format!(r#","service_tier":{fin}"#)
        };
        let sse = format!(
            "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-6-astra\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"Hi\"}}}}]{early}}}\n\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-6-astra\",\"choices\":[],\"usage\":{{\"prompt_tokens\":100,\"completion_tokens\":7,\"total_tokens\":107,\"prompt_tokens_details\":{{\"cached_tokens\":20,\"cache_write_tokens\":30}},\"completion_tokens_details\":{{\"reasoning_tokens\":3}}}}{fin}}}\n\ndata: [DONE]\n\n"
        );
        for tracking in [true, false] {
            let mut a = adapter(&sse, tracking);
            next(&mut a).await;
            let r = next(&mut a).await;
            if !tracking {
                assert!(r.usage.is_none(), "{name}");
                continue;
            }
            let u = r.usage.expect(name);
            assert_eq!(u.service_tier, want, "{name}");
            assert_eq!(u.input_tokens, 50, "{name}");
            assert_eq!(u.prompt_tokens(), 100, "{name}");
            assert_eq!(u.output_tokens, 7, "{name}");
            assert_eq!(u.reasoning_tokens, 3, "{name}");
        }
    }
}

const CHUNK_CONTENT: &str = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi\"},\"finish_reason\":null}]}\n\n";
const CHUNK_USAGE_ONLY: &str = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"test\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":1,\"total_tokens\":11}}\n\n";
const CHUNK_DONE: &str = "data: [DONE]\n\n";

fn finish_chunk(reason: &str) -> String {
    format!("data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"test\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"{reason}\"}}]}}\n\n")
}

/// Go `collectFinish`: finish reasons, whether usage rode along, terminal error.
async fn collect_finish(a: &mut StreamAdapter) -> (Vec<String>, Vec<bool>, Option<Error>) {
    let (mut reasons, mut with_usage) = (vec![], vec![]);
    loop {
        match a.recv().await {
            None => return (reasons, with_usage, None),
            Some(Err(e)) => return (reasons, with_usage, Some(e)),
            Some(Ok(r)) => {
                for c in &r.choices {
                    if c.finish_reason.is_some() {
                        reasons.push(fr(c).to_owned());
                        with_usage.push(r.usage.is_some());
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn held_finish_reason() {
    type Case<'a> = (&'a str, String, bool, Vec<&'a str>, Vec<bool>);
    let cases: Vec<Case> = vec![
        (
            "length then usage chunk",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_USAGE_ONLY}{CHUNK_DONE}",
                finish_chunk("length")
            ),
            true,
            vec!["length"],
            vec![true],
        ),
        (
            "stop then usage chunk",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_USAGE_ONLY}{CHUNK_DONE}",
                finish_chunk("stop")
            ),
            true,
            vec!["stop"],
            vec![true],
        ),
        (
            "tool_calls then usage chunk",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_USAGE_ONLY}{CHUNK_DONE}",
                finish_chunk("tool_calls")
            ),
            true,
            vec!["tool_calls", "tool_calls"],
            vec![false, true],
        ),
        (
            "stop, no usage, DONE",
            format!("{CHUNK_CONTENT}{}{CHUNK_DONE}", finish_chunk("stop")),
            true,
            vec!["stop"],
            vec![false],
        ),
        (
            "length, no usage, DONE",
            format!("{CHUNK_CONTENT}{}{CHUNK_DONE}", finish_chunk("length")),
            true,
            vec!["length"],
            vec![false],
        ),
        (
            "length, no usage, no DONE",
            format!("{CHUNK_CONTENT}{}", finish_chunk("length")),
            true,
            vec!["length"],
            vec![false],
        ),
        (
            "no finish reason at all",
            format!("{CHUNK_CONTENT}{CHUNK_DONE}"),
            true,
            vec![],
            vec![],
        ),
        (
            "usage chunk without finish",
            format!("{CHUNK_CONTENT}{CHUNK_USAGE_ONLY}{CHUNK_DONE}"),
            true,
            vec!["stop"],
            vec![true],
        ),
        (
            "track_usage off passes length through",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_USAGE_ONLY}{CHUNK_DONE}",
                finish_chunk("length")
            ),
            false,
            vec!["length", "length"],
            vec![false, false],
        ),
        (
            "content_filter then usage chunk",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_USAGE_ONLY}{CHUNK_DONE}",
                finish_chunk("content_filter")
            ),
            true,
            vec!["refusal"],
            vec![true],
        ),
        (
            "content_filter, no usage, DONE",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_DONE}",
                finish_chunk("content_filter")
            ),
            true,
            vec!["refusal"],
            vec![false],
        ),
        (
            "track_usage off maps content_filter",
            format!(
                "{CHUNK_CONTENT}{}{CHUNK_DONE}",
                finish_chunk("content_filter")
            ),
            false,
            vec!["refusal"],
            vec![false],
        ),
    ];
    for (name, sse, track, want, want_usage) in cases {
        let mut a = adapter(&sse, track);
        let (reasons, with_usage, err) = collect_finish(&mut a).await;
        assert!(err.is_none(), "{name}: {err:?}");
        assert_eq!(reasons, want, "{name}");
        assert_eq!(with_usage, want_usage, "{name}");
    }
}

#[tokio::test]
async fn held_finish_reason_not_emitted_on_transport_error() {
    let body = format!("{CHUNK_CONTENT}{}", finish_chunk("stop"));
    let mut a = StreamAdapter::new(events(&body, true), true);
    let (reasons, _, err) = collect_finish(&mut a).await;
    assert!(err.is_some());
    assert!(reasons.is_empty());
}

#[tokio::test]
async fn refusal() {
    let refusal_chunk = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"refusal\":\"I can't help.\"},\"finish_reason\":null}]}\n\n";
    for track in [true, false] {
        let sse = format!(
            "{refusal_chunk}{}{CHUNK_USAGE_ONLY}{CHUNK_DONE}",
            finish_chunk("stop")
        );
        let mut a = adapter(&sse, track);
        let (mut content, mut reasons) = (String::new(), vec![]);
        while let Some(r) = a.recv().await {
            for c in r.unwrap().choices {
                content.push_str(&c.delta.content);
                if c.finish_reason.is_some() {
                    reasons.push(fr(&c).to_owned());
                }
            }
        }
        assert_eq!(content, "I can't help.");
        assert_eq!(reasons[0], "refusal", "track={track}");
    }
}

#[tokio::test]
async fn refusal_per_choice() {
    let chunk = |choices: String| {
        format!("data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"test\",\"choices\":[{choices}]}}\n\n")
    };
    let text = |i: i32, s: &str| {
        format!("{{\"index\":{i},\"delta\":{{\"role\":\"assistant\",\"content\":{s:?}}},\"finish_reason\":null}}")
    };
    let refusal = |i: i32, s: &str| {
        format!("{{\"index\":{i},\"delta\":{{\"role\":\"assistant\",\"refusal\":{s:?}}},\"finish_reason\":null}}")
    };
    let stop = |i: i32| format!("{{\"index\":{i},\"delta\":{{}},\"finish_reason\":\"stop\"}}");
    let tail = format!("{CHUNK_USAGE_ONLY}{CHUNK_DONE}");
    let cases = vec![
        (
            "refusal in the other choice",
            chunk(format!("{},{}", text(0, "Fine."), refusal(1, "No.")))
                + &chunk(format!("{},{}", stop(0), stop(1)))
                + &tail,
            "Fine.",
            "stop",
        ),
        (
            "refusal in the read choice",
            chunk(format!("{},{}", refusal(0, "No."), text(1, "Fine.")))
                + &chunk(format!("{},{}", stop(0), stop(1)))
                + &tail,
            "No.",
            "refusal",
        ),
        (
            "other choice finishes last",
            chunk(format!("{},{}", text(0, "Fine."), refusal(1, "No.")))
                + &chunk(stop(0))
                + &chunk(stop(1))
                + &tail,
            "Fine.",
            "stop",
        ),
        (
            "other choice refuses and finishes first",
            chunk(text(0, "Fine"))
                + &chunk(refusal(1, "No."))
                + &chunk(stop(1))
                + &chunk(text(0, "."))
                + &chunk(stop(0))
                + &tail,
            "Fine.",
            "stop",
        ),
    ];
    for (name, sse, want_content, want) in cases {
        for track in [true, false] {
            let mut a = adapter(&sse, track);
            let (mut content, mut reasons) = (String::new(), vec![]);
            while let Some(r) = a.recv().await {
                for c in r.unwrap().choices {
                    assert_eq!(
                        c.index, 0,
                        "{name}: only the first choice is passed through"
                    );
                    content.push_str(&c.delta.content);
                    if c.finish_reason.is_some() {
                        reasons.push(fr(&c).to_owned());
                    }
                }
            }
            assert_eq!(content, want_content, "{name}/{track}");
            assert_eq!(reasons[0], want, "{name}/{track}");
        }
    }
}

#[tokio::test]
async fn tool_call_ids_remembered_across_deltas() {
    let sse = r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"shell","arguments":""}}]}}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"cmd\":"}}]}}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"ls\"}"}}]},"finish_reason":"tool_calls"}]}

data: [DONE]

"#;
    let mut a = adapter(sse, false);
    let first = next(&mut a).await;
    let tc = &first.choices[0].delta.tool_calls[0];
    assert_eq!(
        (tc.id.as_str(), tc.kind.as_str(), tc.function.name.as_str()),
        ("call_1", "function", "shell")
    );
    let mut args = String::new();
    for _ in 0..2 {
        let r = next(&mut a).await;
        let tc = &r.choices[0].delta.tool_calls[0];
        assert_eq!(tc.id, "call_1");
        args.push_str(&tc.function.arguments);
    }
    assert_eq!(args, r#"{"cmd":"ls"}"#);
}

#[tokio::test]
async fn malformed_json_chunk_errors() {
    let mut a = adapter("data: {not json\n\n", false);
    assert!(matches!(a.recv().await, Some(Err(Error::Json(_)))));
    assert!(a.recv().await.is_none(), "stream ends after an error");
}

#[tokio::test]
async fn non_string_reasoning_ignored() {
    let sse = r#"data: {"choices":[{"index":0,"delta":{"reasoning":{"summary":"x"},"reasoning_content":"real"}}]}

data: {"choices":[{"index":0,"delta":{"reasoning":{"summary":"x"}}}]}

"#;
    let mut a = adapter(sse, false);
    assert_eq!(
        next(&mut a).await.choices[0].delta.reasoning_content,
        "real"
    );
    assert_eq!(next(&mut a).await.choices[0].delta.reasoning_content, "");
}

#[tokio::test]
async fn in_band_error_event() {
    let sse = "data: {\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow\",\"headers\":{\"retry-after\":\"2\"}}}\n\n";
    let mut a = adapter(sse, false);
    match a.recv().await {
        Some(Err(Error::Status {
            status,
            retry_after,
            ..
        })) => {
            assert_eq!(status, 429);
            assert_eq!(retry_after, Some(std::time::Duration::from_secs(2)));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn function_call_delta_converted() {
    let sse = r#"data: {"choices":[{"index":0,"delta":{"function_call":{"name":"f","arguments":"{}"}}}]}

"#;
    let mut a = adapter(sse, false);
    let fc = next(&mut a).await.choices[0]
        .delta
        .function_call
        .clone()
        .unwrap();
    assert_eq!((fc.name.as_str(), fc.arguments.as_str()), ("f", "{}"));
}

#[tokio::test]
async fn into_stream_yields_all_chunks() {
    let sse = format!("{CHUNK_CONTENT}{}{CHUNK_DONE}", finish_chunk("stop"));
    let all: Vec<_> = adapter(&sse, false).into_stream().collect().await;
    assert_eq!(all.len(), 2);
}
