//! Port of `bedrock/adapter.go`: adapts decoded Converse-Stream events to
//! `chat.MessageStream`.
//!
//! Bedrock sends MessageStop before Metadata, but the runtime expects usage
//! before FinishReason, so the finish reason is buffered until metadata
//! arrives — and flushed on channel close if metadata never comes.
//!
//! Deviation: Go's `Recv` re-reads the closed channel and re-emits the same
//! stream error forever; ruagent ends the stream after the first error (the
//! runtime treats the first error as terminal, matching the anthropic
//! StreamAdapter). Stream framing errors carry no HTTP status, so they pass
//! through unwrapped (Go's non-`ResponseError` path in `wrapBedrockError`).

use futures::StreamExt;
use ruagent_core::chat::{
    FinishReason, MessageDelta, MessageStreamChoice, MessageStreamResponse, Usage,
};
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::ToolCall;
use ruagent_core::{Error, Result};
use serde_json::Value;

use super::eventstream::{Event, EventStream};
use super::native_blocks::BlockRecorder;

/// Go `streamAdapter`: adapts Bedrock's ConverseStreamEventStream to
/// chat.MessageStream.
pub struct StreamAdapter {
    events: EventStream,
    model: String,
    track_usage: bool,

    // State for accumulating tool call data.
    current_tool_id: String,
    current_tool_name: String,

    // Native content blocks, replayed verbatim on the next turn.
    recorder: BlockRecorder,

    // Buffered state for proper event ordering: Bedrock sends MessageStop
    // before Metadata, but runtime expects usage before FinishReason.
    pending_finish_reason: Option<FinishReason>,
    pending_usage: Option<Usage>,
    metadata_received: bool,

    /// Set once the stream ended or failed; later `recv`s return `None`.
    done: bool,
}

impl StreamAdapter {
    /// Go `newStreamAdapter`.
    pub fn new(events: EventStream, model: &str, track_usage: bool) -> Self {
        Self {
            events,
            model: model.to_owned(),
            track_usage,
            current_tool_id: String::new(),
            current_tool_name: String::new(),
            recorder: BlockRecorder::new(model),
            pending_finish_reason: None,
            pending_usage: None,
            metadata_received: false,
            done: false,
        }
    }

    pub fn into_stream(self) -> MessageStream {
        Box::pin(futures::stream::unfold(self, |mut a| async move {
            a.recv().await.map(|r| (r, a))
        }))
    }

    /// Go `Recv`: the next completion chunk. `None` is `io.EOF`.
    pub async fn recv(&mut self) -> Option<Result<MessageStreamResponse>> {
        if self.done {
            return None;
        }
        // If we have both finish reason and usage buffered, emit the final
        // response. This handles both event orderings: MessageStop→Metadata
        // and Metadata→MessageStop.
        if self.pending_finish_reason.is_some() && self.metadata_received {
            let finish = self.pending_finish_reason.take().unwrap();
            let usage = self.pending_usage.take();
            self.metadata_received = false;
            tracing::debug!(
                finish_reason = finish.as_str(),
                has_usage = usage.is_some(),
                "Bedrock stream: emitting buffered final response"
            );
            return Some(Ok(self.final_response(finish, usage)));
        }
        match self.events.next().await {
            None => {
                self.done = true;
                // If we have a pending finish reason but never got metadata,
                // emit it now.
                if let Some(finish) = self.pending_finish_reason.take() {
                    let usage = self.pending_usage.take();
                    tracing::debug!(
                        finish_reason = finish.as_str(),
                        has_usage = usage.is_some(),
                        "Bedrock stream: channel closed, emitting pending finish reason without metadata"
                    );
                    Some(Ok(self.final_response(finish, usage)))
                } else {
                    tracing::debug!("Bedrock stream: channel closed, returning EOF");
                    None
                }
            }
            Some(Err(err)) => {
                self.done = true;
                tracing::debug!(error = %err, "Bedrock stream: error on channel close");
                Some(Err(err))
            }
            Some(Ok(event)) => match self.handle_event(event) {
                Ok(resp) => Some(Ok(resp)),
                Err(err) => {
                    self.done = true;
                    Some(Err(err))
                }
            },
        }
    }

    /// The terminal chunk: finish reason plus the recorded provider state.
    fn final_response(&self, finish: FinishReason, usage: Option<Usage>) -> MessageStreamResponse {
        MessageStreamResponse {
            object: "chat.completion.chunk".into(),
            model: self.model.clone(),
            choices: vec![MessageStreamChoice {
                index: 0,
                delta: MessageDelta {
                    role: "assistant".into(),
                    provider_state: self.recorder.state(),
                    ..Default::default()
                },
                finish_reason: Some(finish),
            }],
            usage,
            ..Default::default()
        }
    }

    fn handle_event(&mut self, event: Event) -> Result<MessageStreamResponse> {
        // The Go SDK decodes events into typed members; a malformed body is
        // a stream error.
        let payload: Value = serde_json::from_slice(&event.payload)
            .map_err(|e| Error::Provider(format!("bedrock stream: invalid event payload: {e}")))?;
        let mut delta = MessageDelta {
            role: "assistant".into(),
            ..Default::default()
        };
        match event.event_type.as_str() {
            "messageStart" => {
                let role = payload
                    .pointer("/messageStart/role")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                tracing::debug!(role, "Bedrock stream: message start");
            }
            "contentBlockStart" => {
                // Handle content block start - tool use or text.
                let idx = block_index(&payload, "contentBlockStart");
                if let Some(tu) = payload.pointer("/contentBlockStart/start/toolUse") {
                    self.current_tool_id = str_of(tu, "toolUseId");
                    self.current_tool_name = str_of(tu, "name");
                    self.recorder
                        .start(idx, &self.current_tool_id, &self.current_tool_name);

                    // Emit initial tool call.
                    delta.tool_calls = vec![ToolCall::function(
                        self.current_tool_id.clone(),
                        self.current_tool_name.clone(),
                        "",
                    )];
                }
            }
            "contentBlockDelta" => {
                // Handle content block delta - text or tool input.
                if let Some(dv) = payload.pointer("/contentBlockDelta/delta") {
                    let idx = block_index(&payload, "contentBlockDelta");
                    self.recorder.delta(idx, dv);
                    if let Some(text) = dv.get("text").and_then(Value::as_str) {
                        delta.content = text.to_owned();
                    } else if let Some(input) = dv.pointer("/toolUse/input").and_then(Value::as_str)
                    {
                        // Emit partial tool call with input delta.
                        delta.tool_calls =
                            vec![ToolCall::function(self.current_tool_id.clone(), "", input)];
                    } else if let Some(rc) = dv.get("reasoningContent") {
                        // Handle reasoning content (text, signature, redacted).
                        if let Some(text) = rc.get("text").and_then(Value::as_str) {
                            delta.reasoning_content = text.to_owned();
                        } else if let Some(sig) = rc.get("signature").and_then(Value::as_str) {
                            delta.thinking_signature = sig.to_owned();
                        } else if rc.get("redactedContent").is_some() {
                            // Opaque bytes: kept only in the recorded native blocks.
                        } else {
                            // Go: `unknown reasoning delta type: %T` on the
                            // unrecognized reasoning-delta member.
                            return Err(Error::Provider(format!(
                                "unknown reasoning delta type: reasoningContent {rc}"
                            )));
                        }
                    }
                }
            }
            "contentBlockStop" => {
                let idx = block_index(&payload, "contentBlockStop");
                self.recorder.stop(idx);
                tracing::debug!(index = idx, "Bedrock stream: content block stop");
            }
            "messageStop" => {
                // Buffer the finish reason - don't emit it yet, wait for
                // metadata with usage.
                let reason = payload
                    .pointer("/messageStop/stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                self.pending_finish_reason = Some(match reason {
                    "tool_use" => FinishReason::ToolCalls,
                    "end_turn" | "stop_sequence" => FinishReason::Stop,
                    "max_tokens" | "model_context_window_exceeded" => FinishReason::Length,
                    "guardrail_intervened" | "content_filtered" => FinishReason::Refusal,
                    _ => FinishReason::Stop,
                });
                tracing::debug!(
                    stop_reason = reason,
                    metadata_already_received = self.metadata_received,
                    "Bedrock stream: message stop (buffered)"
                );
            }
            "metadata" => {
                // Metadata event with usage info - capture and mark received.
                self.metadata_received = true;
                if let Some(usage) = payload.pointer("/metadata/usage") {
                    if self.track_usage {
                        self.pending_usage = Some(Usage {
                            input_tokens: int_of(usage, "inputTokens"),
                            output_tokens: int_of(usage, "outputTokens"),
                            cached_input_tokens: int_of(usage, "cacheReadInputTokens"),
                            cache_write_tokens: int_of(usage, "cacheWriteInputTokens"),
                            ..Default::default()
                        });
                    } else {
                        tracing::debug!("Bedrock stream: usage NOT captured (trackUsage is false)");
                    }
                }
            }
            other => {
                tracing::debug!(event_type = other, "Bedrock stream: unknown event type");
            }
        }
        Ok(MessageStreamResponse {
            object: "chat.completion.chunk".into(),
            model: self.model.clone(),
            choices: vec![MessageStreamChoice {
                index: 0,
                delta,
                finish_reason: None,
            }],
            ..Default::default()
        })
    }
}

/// Go `derefInt32(ev.Value.ContentBlockIndex)`.
fn block_index(payload: &Value, key: &str) -> i64 {
    payload
        .pointer(&format!("/{key}/contentBlockIndex"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// Go `derefString`.
fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// Go `derefInt32`.
fn int_of(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::bedrock::convert::convert_assistant_content;
    use crate::provider::bedrock::native_blocks::NativeBlock;
    use crate::provider::bedrock::types::{self, ContentBlock};
    use crate::provider::bedrock::PROVIDER_STATE_NAME;
    use ruagent_core::chat::{
        attach_provider_state, replayable_provider_state, Message, MessageDelta, MessageRole,
        ProviderState, PROVIDER_STATE_VERSION,
    };
    use ruagent_core::tools::ToolCall;
    use serde_json::json;
    use std::collections::HashMap;

    const MODEL: &str = "anthropic.claude-sonnet-5-5";

    fn event(event_type: &str, payload: Value) -> Event {
        Event {
            message_type: "event".into(),
            event_type: event_type.into(),
            error_code: String::new(),
            error_message: String::new(),
            payload: serde_json::to_vec(&payload).unwrap(),
        }
    }

    fn tool_start(idx: i64, id: &str, name: &str) -> Event {
        event(
            "contentBlockStart",
            json!({"contentBlockStart": {"contentBlockIndex": idx, "start": {"toolUse": {"toolUseId": id, "name": name}}}}),
        )
    }

    fn reasoning_text(idx: i64, text: &str) -> Event {
        event(
            "contentBlockDelta",
            json!({"contentBlockDelta": {"contentBlockIndex": idx, "delta": {"reasoningContent": {"text": text}}}}),
        )
    }

    fn reasoning_signature(idx: i64, sig: &str) -> Event {
        event(
            "contentBlockDelta",
            json!({"contentBlockDelta": {"contentBlockIndex": idx, "delta": {"reasoningContent": {"signature": sig}}}}),
        )
    }

    fn reasoning_redacted(idx: i64, data: &[u8]) -> Event {
        event(
            "contentBlockDelta",
            json!({"contentBlockDelta": {"contentBlockIndex": idx, "delta": {"reasoningContent": {"redactedContent": types::encode(data)}}}}),
        )
    }

    fn text_delta(idx: i64, text: &str) -> Event {
        event(
            "contentBlockDelta",
            json!({"contentBlockDelta": {"contentBlockIndex": idx, "delta": {"text": text}}}),
        )
    }

    fn tool_input_delta(idx: i64, input: &str) -> Event {
        event(
            "contentBlockDelta",
            json!({"contentBlockDelta": {"contentBlockIndex": idx, "delta": {"toolUse": {"input": input}}}}),
        )
    }

    fn block_stop(idx: i64) -> Event {
        event(
            "contentBlockStop",
            json!({"contentBlockStop": {"contentBlockIndex": idx}}),
        )
    }

    fn message_stop(reason: &str) -> Event {
        event(
            "messageStop",
            json!({"messageStop": {"stopReason": reason}}),
        )
    }

    fn metadata() -> Event {
        event("metadata", json!({"metadata": {}}))
    }

    fn metadata_with(usage: Value) -> Event {
        event("metadata", json!({"metadata": {"usage": usage}}))
    }

    /// Go `scriptedAdapter`: a stream of the given events, then the error
    /// (Go's fakeReader delivers the queued events, then closes and reports
    /// `err`).
    fn scripted(err: Option<Error>, events: Vec<Event>) -> StreamAdapter {
        let stream: EventStream = Box::pin(futures::stream::iter(
            events.into_iter().map(Ok).chain(err.into_iter().map(Err)),
        ));
        StreamAdapter::new(stream, MODEL, true)
    }

    /// Go `drain`: reads the stream to the end and returns every delta plus
    /// the final error.
    async fn drain(a: &mut StreamAdapter) -> (Vec<MessageDelta>, Option<Error>) {
        let mut deltas = Vec::new();
        for _ in 0..100 {
            match a.recv().await {
                None => return (deltas, None),
                Some(Ok(resp)) => deltas.push(resp.choices[0].delta.clone()),
                Some(Err(err)) => return (deltas, Some(err)),
            }
        }
        panic!("stream did not end");
    }

    /// Go `finalState`.
    fn final_state(deltas: &[MessageDelta]) -> Option<&ProviderState> {
        let mut state = None;
        for d in deltas {
            if d.provider_state.is_some() {
                state = d.provider_state.as_ref();
            }
        }
        state
    }

    /// Go `decodeBlocks`.
    fn decode_blocks(state: Option<&ProviderState>) -> Vec<NativeBlock> {
        let state = state.expect("state");
        assert_eq!(state.provider, PROVIDER_STATE_NAME);
        assert_eq!(state.version, PROVIDER_STATE_VERSION);
        assert_eq!(state.model, MODEL);
        serde_json::from_value(state.content.clone()).unwrap()
    }

    // Go adapter_test.go TestStreamAdapter_RecordsInterleavedBlocks.
    #[tokio::test]
    async fn test_stream_adapter_records_interleaved_blocks() {
        let (deltas, err) = drain(&mut scripted(
            None,
            vec![
                reasoning_text(0, "a"),
                reasoning_signature(0, "s1"),
                block_stop(0),
                text_delta(1, "hi"),
                block_stop(1),
                tool_start(2, "t1", "f"),
                tool_input_delta(2, r#"{"x":"#),
                tool_input_delta(2, "1}"),
                block_stop(2),
                reasoning_text(3, "b"),
                reasoning_signature(3, "s2"),
                block_stop(3),
                message_stop("tool_use"),
                metadata(),
            ],
        ))
        .await;
        assert!(err.is_none(), "{err:?}");

        assert_eq!(
            decode_blocks(final_state(&deltas)),
            vec![
                NativeBlock {
                    rtype: "reasoning".into(),
                    text: "a".into(),
                    signature: "s1".into(),
                    ..Default::default()
                },
                NativeBlock {
                    rtype: "text".into(),
                    text: "hi".into(),
                    ..Default::default()
                },
                NativeBlock {
                    rtype: "tool_use".into(),
                    id: "t1".into(),
                    name: "f".into(),
                    input: Some(json!({"x": 1})),
                    ..Default::default()
                },
                NativeBlock {
                    rtype: "reasoning".into(),
                    text: "b".into(),
                    signature: "s2".into(),
                    ..Default::default()
                },
            ]
        );
    }

    // Go adapter_test.go TestStreamAdapter_RedactedReasoningKeepsBytes.
    #[tokio::test]
    async fn test_stream_adapter_redacted_reasoning_keeps_bytes() {
        let data = vec![0xff, 0x00, 0x80];
        let (deltas, err) = drain(&mut scripted(
            None,
            vec![
                reasoning_redacted(0, &data),
                block_stop(0),
                text_delta(1, "ok"),
                block_stop(1),
                message_stop("end_turn"),
                metadata(),
            ],
        ))
        .await;
        assert!(err.is_none(), "{err:?}");

        assert_eq!(
            decode_blocks(final_state(&deltas)),
            vec![
                NativeBlock {
                    rtype: "redacted_reasoning".into(),
                    data: data.clone(),
                    ..Default::default()
                },
                NativeBlock {
                    rtype: "text".into(),
                    text: "ok".into(),
                    ..Default::default()
                },
            ]
        );
        for d in &deltas {
            assert!(
                d.thinking_signature.is_empty(),
                "redacted bytes must not be streamed as a signature"
            );
        }
    }

    // Go adapter_test.go TestStreamAdapter_NoStateWhenIncomplete.
    #[tokio::test]
    async fn test_stream_adapter_no_state_when_incomplete() {
        // Unstopped block.
        let (deltas, err) = drain(&mut scripted(
            None,
            vec![
                reasoning_text(0, "a"),
                reasoning_signature(0, "s1"),
                message_stop("end_turn"),
                metadata(),
            ],
        ))
        .await;
        assert!(err.is_none(), "{err:?}");
        assert!(final_state(&deltas).is_none());

        // Stream error.
        let (deltas, err) = drain(&mut scripted(
            Some(Error::Provider("boom".into())),
            vec![text_delta(0, "partial"), block_stop(0)],
        ))
        .await;
        assert!(err.is_some());
        assert!(final_state(&deltas).is_none());
    }

    // Go adapter_test.go TestStreamAdapter_SparseIndexes.
    #[tokio::test]
    async fn test_stream_adapter_sparse_indexes() {
        let (deltas, err) = drain(&mut scripted(
            None,
            vec![
                text_delta(2, "second"),
                block_stop(2),
                text_delta(0, "first"),
                block_stop(0),
                message_stop("end_turn"),
                metadata(),
            ],
        ))
        .await;
        assert!(err.is_none(), "{err:?}");

        assert_eq!(
            decode_blocks(final_state(&deltas)),
            vec![
                NativeBlock {
                    rtype: "text".into(),
                    text: "first".into(),
                    ..Default::default()
                },
                NativeBlock {
                    rtype: "text".into(),
                    text: "second".into(),
                    ..Default::default()
                },
            ]
        );
    }

    // Go adapter_test.go TestStreamAdapter_Usage (2-case table; the
    // "omitted counts" case sends an empty usage object, whose nil int32
    // fields all deref to zero).
    #[tokio::test]
    async fn test_stream_adapter_usage() {
        let cases: Vec<(Value, Usage)> = vec![
            (
                json!({"inputTokens": 1500, "outputTokens": 500, "cacheReadInputTokens": 100, "cacheWriteInputTokens": 50}),
                Usage {
                    input_tokens: 1500,
                    output_tokens: 500,
                    cached_input_tokens: 100,
                    cache_write_tokens: 50,
                    ..Default::default()
                },
            ),
            (json!({}), Usage::default()),
        ];
        for (usage, want) in cases {
            let events = vec![message_stop("end_turn"), metadata_with(usage)];
            let mut got = Vec::new();
            let mut a = scripted(None, events);
            loop {
                match a.recv().await {
                    None => break,
                    Some(Ok(resp)) => {
                        if let Some(u) = resp.usage {
                            got.push(u);
                        }
                    }
                    Some(Err(err)) => panic!("{err}"),
                }
            }
            assert_eq!(got, vec![want]);
        }
    }

    // Go adapter_test.go TestStreamAdapter_FinishReason (4-case table).
    #[tokio::test]
    async fn test_stream_adapter_finish_reason() {
        let cases = [
            ("end_turn", FinishReason::Stop),
            ("tool_use", FinishReason::ToolCalls),
            ("max_tokens", FinishReason::Length),
            ("model_context_window_exceeded", FinishReason::Length),
        ];
        for (reason, want) in cases {
            let mut a = scripted(
                None,
                vec![
                    text_delta(0, "partial"),
                    block_stop(0),
                    message_stop(reason),
                    metadata(),
                ],
            );
            let mut got = Vec::new();
            loop {
                match a.recv().await {
                    None => break,
                    Some(Ok(resp)) => {
                        for c in &resp.choices {
                            if let Some(fr) = &c.finish_reason {
                                got.push(fr.clone());
                            }
                        }
                    }
                    Some(Err(err)) => panic!("{err}"),
                }
            }
            assert_eq!(got, vec![want], "{reason}");
        }
    }

    // Rust-new: deref helpers (Go TestDerefInt32/TestDerefString live in
    // client_test.go and port with client.rs; these cover the adapter-local
    // copies).
    #[test]
    fn test_deref_helpers() {
        assert_eq!(int_of(&json!({}), "inputTokens"), 0);
        assert_eq!(int_of(&json!({"inputTokens": 7}), "inputTokens"), 7);
        assert_eq!(str_of(&json!({}), "toolUseId"), "");
        assert_eq!(str_of(&json!({"toolUseId": "t"}), "toolUseId"), "t");
    }

    // ---------------------------------------------------------------------
    // roundtrip_test.go
    // ---------------------------------------------------------------------

    /// `accumulate` builds the assistant message from streamed deltas with
    /// the rules of `pkg/runtime/streaming.go`: content and reasoning are
    /// concatenated, the signature is last-wins, tool calls merge by ID with
    /// concatenated arguments, and the provider state comes from the terminal
    /// chunk.
    fn accumulate(deltas: Vec<MessageDelta>) -> Message {
        let mut msg = Message {
            role: MessageRole::Assistant,
            ..Default::default()
        };
        let mut state = None;
        let mut index: HashMap<String, usize> = HashMap::new();
        for d in deltas {
            msg.content.push_str(&d.content);
            msg.reasoning_content.push_str(&d.reasoning_content);
            if !d.thinking_signature.is_empty() {
                msg.thinking_signature = d.thinking_signature.clone();
            }
            if d.provider_state.is_some() {
                state = d.provider_state;
            }
            for tc in d.tool_calls {
                let i = match index.get(&tc.id) {
                    Some(&i) => i,
                    None => {
                        let i = msg.tool_calls.len();
                        index.insert(tc.id.clone(), i);
                        msg.tool_calls
                            .push(ToolCall::function(tc.id.clone(), "", ""));
                        i
                    }
                };
                if !tc.function.name.is_empty() {
                    msg.tool_calls[i]
                        .function
                        .name
                        .clone_from(&tc.function.name);
                }
                msg.tool_calls[i]
                    .function
                    .arguments
                    .push_str(&tc.function.arguments);
            }
        }
        attach_provider_state(&mut msg, state);
        msg
    }

    // Go roundtrip_test.go TestNativeReasoning_RoundTrip.
    #[tokio::test]
    async fn test_native_reasoning_round_trip() {
        let data = vec![0xff, 0x00, 0x80];
        let (deltas, err) = drain(&mut scripted(
            None,
            vec![
                reasoning_text(0, "plan "),
                reasoning_text(0, "it"),
                reasoning_signature(0, "s1"),
                block_stop(0),
                tool_start(1, "t1", "read"),
                tool_input_delta(1, r#"{"path":"#),
                tool_input_delta(1, r#""a"}"#),
                block_stop(1),
                reasoning_redacted(2, &data),
                block_stop(2),
                reasoning_signature(3, "s2"),
                block_stop(3),
                text_delta(4, "done"),
                block_stop(4),
                message_stop("tool_use"),
                metadata(),
            ],
        ))
        .await;
        assert!(err.is_none(), "{err:?}");

        let produced = accumulate(deltas);
        assert!(
            replayable_provider_state(&produced, PROVIDER_STATE_NAME).is_some(),
            "the producing turn must be replayable"
        );

        let raw = serde_json::to_string(&produced).unwrap();
        let reloaded: Message = serde_json::from_str(&raw).unwrap();

        let blocks = convert_assistant_content(&reloaded, false);
        assert_eq!(blocks.len(), 5);

        assert_eq!(
            blocks[0],
            ContentBlock::ReasoningText {
                text: "plan it".into(),
                signature: "s1".into()
            }
        );
        assert_eq!(
            blocks[1],
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "read".into(),
                input: json!({"path": "a"}),
            }
        );
        assert_eq!(blocks[2], ContentBlock::RedactedContent(data.clone()));
        assert_eq!(
            blocks[3],
            ContentBlock::ReasoningText {
                text: String::new(),
                signature: "s2".into()
            }
        );
        assert_eq!(blocks[4], ContentBlock::Text("done".into()));
    }
}
