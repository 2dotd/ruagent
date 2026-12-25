//! Port of `oaistream/adapter.go`: Chat Completions chunk stream →
//! `MessageStreamResponse`s.

use std::collections::HashMap;
use std::pin::Pin;

use futures::{Stream, StreamExt};
use ruagent_core::chat::{FinishReason, MessageDelta, MessageStreamChoice, MessageStreamResponse, Usage};
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::types::ChatCompletionChunk;
use super::wrap::{wrap_stream_error, StreamError};
use crate::httpclient::Event;

pub type EventStream = Pin<Box<dyn Stream<Item = Result<Event>> + Send>>;

/// SDK `ssestream.Stream.Next` decoding: `[DONE]` ends the stream (`None`),
/// an event carrying a top-level `error` member is an in-band error.
pub fn decode_sse_json<T: DeserializeOwned>(ev: &Event) -> Option<Result<T>> {
    if ev.data.starts_with("[DONE]") {
        return None;
    }
    let value: Value = match serde_json::from_str(&ev.data) {
        Ok(v) => v,
        Err(e) => return Some(Err(Error::Json(e))),
    };
    if value.get("error").is_some_and(|e| !e.is_null()) && !ev.event.starts_with("thread.") {
        return Some(Err(wrap_stream_error(StreamError {
            data: ev.data.clone(),
        })));
    }
    Some(serde_json::from_value(value).map_err(Error::Json))
}

/// Go `StreamAdapter`.
pub struct StreamAdapter {
    events: EventStream,
    done: bool,
    last_finish_reason: Option<FinishReason>,
    /// stop/length/refusal held until the usage chunk; emitted at EOF otherwise.
    held_finish_reason: Option<FinishReason>,
    saw_refusal: bool,
    /// Only the first choice index seen is passed through (n > 1).
    selected: Option<i64>,
    tool_calls: HashMap<i64, String>,
    track_usage: bool,
    service_tier: String,
}

impl StreamAdapter {
    pub fn new(events: EventStream, track_usage: bool) -> Self {
        Self {
            events,
            done: false,
            last_finish_reason: None,
            held_finish_reason: None,
            saw_refusal: false,
            selected: None,
            tool_calls: HashMap::new(),
            track_usage,
            service_tier: String::new(),
        }
    }

    pub fn into_stream(self) -> MessageStream {
        Box::pin(futures::stream::unfold(self, |mut a| async move {
            a.recv().await.map(|r| (r, a))
        }))
    }

    /// Go `Recv`; `None` is `io.EOF`.
    pub async fn recv(&mut self) -> Option<Result<MessageStreamResponse>> {
        if self.done {
            return None;
        }
        let chunk = loop {
            match self.events.next().await {
                None => break None,
                Some(Err(e)) => {
                    self.done = true;
                    return Some(Err(e));
                }
                Some(Ok(ev)) => match decode_sse_json::<ChatCompletionChunk>(&ev) {
                    None => break None,
                    Some(Err(e)) => {
                        self.done = true;
                        return Some(Err(e));
                    }
                    Some(Ok(c)) => break Some(c),
                },
            }
        };
        let Some(chunk) = chunk else {
            self.done = true;
            return self.held_finish_reason.take().map(|held| {
                Ok(MessageStreamResponse {
                    choices: vec![MessageStreamChoice {
                        finish_reason: Some(held),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
            });
        };
        Some(Ok(self.convert(chunk)))
    }

    fn convert(&mut self, chunk: ChatCompletionChunk) -> MessageStreamResponse {
        if let Some(tier) = &chunk.service_tier {
            self.service_tier = tier.clone();
        }
        let has_usage = chunk.usage.is_some();
        let no_choices = chunk.choices.is_empty();
        let mut response = MessageStreamResponse {
            id: chunk.id,
            object: chunk.object,
            created: chunk.created,
            model: chunk.model,
            choices: Vec::with_capacity(chunk.choices.len()),
            usage: None,
            ..Default::default()
        };

        for choice in chunk.choices {
            let selected = *self.selected.get_or_insert(choice.index);
            if choice.index != selected {
                continue;
            }
            let mut finish = choice
                .finish_reason
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(FinishReason::from);
            // content_filter ends the turn like a refusal (Responses path does the same).
            if matches!(&finish, Some(FinishReason::Other(s)) if s == "content_filter") {
                finish = Some(FinishReason::Refusal);
            }
            let refusal = choice.delta.refusal.unwrap_or_default();
            if !refusal.is_empty() {
                self.saw_refusal = true;
            }
            if finish == Some(FinishReason::Stop) && self.saw_refusal {
                finish = Some(FinishReason::Refusal);
            }
            if self.track_usage
                && !has_usage
                && matches!(
                    finish,
                    Some(FinishReason::Stop | FinishReason::Length | FinishReason::Refusal)
                )
            {
                self.held_finish_reason = finish.take();
            }
            if let Some(f) = &finish {
                if *f != FinishReason::Null {
                    self.last_finish_reason = Some(f.clone());
                }
            }

            let reasoning = [&choice.delta.reasoning_content, &choice.delta.reasoning]
                .into_iter()
                .flatten()
                .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
                .unwrap_or_default()
                .to_owned();

            let mut delta = MessageDelta {
                role: choice.delta.role.unwrap_or_default(),
                content: choice.delta.content.unwrap_or_default() + &refusal,
                reasoning_content: reasoning,
                ..Default::default()
            };
            if let Some(fc) = choice.delta.function_call {
                delta.function_call = Some(FunctionCall {
                    name: fc.name.unwrap_or_default(),
                    arguments: fc.arguments.unwrap_or_default(),
                });
            }
            for tc in choice.delta.tool_calls {
                let mut id = tc.id.unwrap_or_default();
                if id.is_empty() {
                    if let Some(existing) = self.tool_calls.get(&tc.index) {
                        id = existing.clone();
                    }
                } else {
                    self.tool_calls.insert(tc.index, id.clone());
                }
                let f = tc.function.unwrap_or_default();
                delta.tool_calls.push(ToolCall {
                    id,
                    kind: tc.kind.unwrap_or_default(),
                    function: FunctionCall {
                        name: f.name.unwrap_or_default(),
                        arguments: f.arguments.unwrap_or_default(),
                    },
                    provider_id: String::new(),
                });
            }
            response.choices.push(MessageStreamChoice {
                index: choice.index,
                delta,
                finish_reason: finish,
            });
        }

        if let Some(usage) = chunk.usage {
            if self.track_usage {
                let mut u = Usage {
                    input_tokens: usage.prompt_tokens,
                    output_tokens: usage.completion_tokens,
                    service_tier: self.service_tier.clone(),
                    ..Default::default()
                };
                // The three input buckets are exclusive; details break down prompt_tokens.
                if let Some(d) = usage.prompt_tokens_details {
                    u.cached_input_tokens = d.cached_tokens;
                    u.cache_write_tokens = d.cache_write_tokens;
                    u.input_tokens -= d.cached_tokens + d.cache_write_tokens;
                }
                if let Some(d) = usage.completion_tokens_details {
                    u.reasoning_tokens = d.reasoning_tokens;
                }
                response.usage = Some(u);
            }
            // OpenAI sends usage in a final chunk without choices; a content
            // chunk that carries usage (Baseten) is not terminal.
            if no_choices {
                let mut finish = self
                    .held_finish_reason
                    .take()
                    .or_else(|| self.last_finish_reason.clone());
                if matches!(finish, None | Some(FinishReason::Null)) {
                    finish = Some(if self.saw_refusal {
                        FinishReason::Refusal
                    } else {
                        FinishReason::Stop
                    });
                }
                response.choices.push(MessageStreamChoice {
                    finish_reason: finish,
                    ..Default::default()
                });
            }
        }
        response
    }
}

/// Byte stream of an HTTP response → SSE events.
pub fn events_from_response(resp: reqwest::Response) -> EventStream {
    let bytes = resp.bytes_stream();
    Box::pin(
        crate::httpclient::EventStream::new(Box::pin(bytes))
            .map(|r| r.map_err(|e| Error::Provider(format!("stream error: {e}")))),
    )
}

#[cfg(test)]
pub(crate) mod tests;
