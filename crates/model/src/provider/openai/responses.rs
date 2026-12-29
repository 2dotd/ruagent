//! Port of the Responses API path of `provider/openai`: request building
//! (`CreateResponseStream`, `convertMessagesToResponseInput`,
//! `convertToolResultOutput`) and the SSE event adapter
//! (`response_stream.go`).
//!
//! Response-state replay lives in `state`, hosted tool search and deferred
//! tools in `tool_search`. Pending: WebSocket transport, ChatGPT request
//! policy, prompt-cache breakpoints.

use std::collections::{BTreeMap, HashMap, HashSet};

use ruagent_core::chat::{
    FinishReason, ImageUrlDetail, Message, MessageDelta, MessagePartType, MessageRole,
    MessageStreamChoice, MessageStreamResponse, OpenAIResponse, Usage,
};
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_core::{Context, Error, Result};
use ruagent_support::modelerrors::{self, StatusError};
use serde_json::{json, Map, Value};

use super::attachments::convert_document;
use super::chatgpt::apply_chatgpt_responses_policy;
use super::client::{
    clamp_max_tokens, is_chatgpt_provider, openai_reasoning_effort, sends_real_none_effort,
    service_tier, Client, NO_THINKING_MIN_OUTPUT_TOKENS,
};
use super::prompt_cache::{mark_response_cache_breakpoint, sends_explicit_cache_breakpoints};
use super::state::{log_cache_diagnostics, replayable_response_item};
use super::tool_search::{function_tool, inject_deferred_tool_loads};
use crate::modelinfo;
use crate::provider::oaistream::{self, decode_sse_json, EventStream};

const ORPHAN_OUTPUT: &str = "(no output — tool call was not executed)";

/// Go `responseImageDetail`.
pub fn response_image_detail(detail: Option<ImageUrlDetail>) -> &'static str {
    match detail {
        Some(ImageUrlDetail::High) => "high",
        Some(ImageUrlDetail::Low) => "low",
        _ => "auto",
    }
}

fn input_text(text: &str) -> Value {
    json!({"type": "input_text", "text": text})
}

fn easy_message(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
}

impl Client {
    /// Go `convertToolResultOutput`: multimodal output stays with its call ID.
    fn convert_tool_result_output(&self, msg: &Message) -> Value {
        let mut content = Vec::new();
        let has_text_part = msg
            .multi_content
            .iter()
            .any(|p| p.kind == Some(MessagePartType::Text));
        if !msg.content.is_empty() && !has_text_part {
            content.push(input_text(&msg.content));
        }
        for part in &msg.multi_content {
            match part.kind {
                Some(MessagePartType::Text) => content.push(input_text(&part.text)),
                Some(MessagePartType::ImageUrl) => {
                    if let Some(img) = &part.image_url {
                        content.push(json!({
                            "type": "input_image",
                            "image_url": img.url,
                            "detail": response_image_detail(img.detail),
                        }));
                    }
                }
                Some(MessagePartType::Document) => {
                    if let Some(doc) = &part.document {
                        content.extend(convert_document(doc, &self.caps()));
                    }
                }
                _ => {}
            }
        }
        match content.len() {
            0 => json!(msg.content),
            1 if content[0]["type"] == "input_text" => content[0]["text"].clone(),
            _ => Value::Array(content),
        }
    }

    /// Go `convertMessagesToResponseInput` (without state replay or cache
    /// breakpoints; see module docs).
    pub fn convert_messages_to_response_input(&self, messages: &[Message]) -> Vec<Value> {
        let mark_breakpoints = sends_explicit_cache_breakpoints(
            &self.endpoint_config(),
            self.cfg.model_options.openai_vendor(),
        );
        let mut input: Vec<Value> = Vec::new();
        for msg in messages {
            if let Some(replay) = self.replay_response(msg) {
                input.extend(replay);
                continue;
            }
            let start = input.len();
            if msg.role == MessageRole::Assistant
                && msg.tool_calls.is_empty()
                && msg.multi_content.is_empty()
                && msg.content.trim().is_empty()
            {
                continue;
            }
            match msg.role {
                MessageRole::User => {
                    if msg.multi_content.is_empty() {
                        input.push(easy_message("user", &msg.content));
                    } else {
                        let mut parts = Vec::new();
                        for part in &msg.multi_content {
                            match part.kind {
                                Some(MessagePartType::Text) => parts.push(input_text(&part.text)),
                                Some(MessagePartType::ImageUrl) => {
                                    if let Some(img) = &part.image_url {
                                        parts.push(json!({
                                            "type": "input_image",
                                            "image_url": img.url,
                                            "detail": response_image_detail(img.detail),
                                        }));
                                    }
                                }
                                Some(MessagePartType::Document) => {
                                    if let Some(doc) = &part.document {
                                        parts.extend(convert_document(doc, &self.caps()));
                                    }
                                }
                                _ => {}
                            }
                        }
                        input.push(json!({"role": "user", "content": parts}));
                    }
                }
                MessageRole::Assistant => {
                    if msg.tool_calls.is_empty() {
                        input.push(easy_message("assistant", &msg.content));
                    } else {
                        // Text before tool calls goes out as its own message.
                        if !msg.content.trim().is_empty() {
                            input.push(easy_message("assistant", &msg.content));
                        }
                        for tc in msg.tool_calls.iter().filter(|t| t.kind == "function") {
                            input.push(json!({
                                "type": "function_call",
                                "call_id": tc.id,
                                "name": tc.function.name,
                                "arguments": tc.function.arguments,
                            }));
                        }
                    }
                }
                MessageRole::System => {
                    let parts: Vec<Value> = if msg.multi_content.is_empty() {
                        vec![input_text(&msg.content)]
                    } else {
                        msg.multi_content
                            .iter()
                            .filter(|p| p.kind == Some(MessagePartType::Text))
                            .map(|p| input_text(&p.text))
                            .collect()
                    };
                    input.push(json!({"role": "system", "content": parts}));
                }
                MessageRole::Tool => input.push(json!({
                    "type": "function_call_output",
                    "call_id": msg.tool_call_id,
                    "output": self.convert_tool_result_output(msg),
                })),
            }
            // Only this message's items: a content-less message marks nothing.
            if mark_breakpoints && msg.cache_control {
                mark_response_cache_breakpoint(&mut input[start..]);
            }
        }

        // The Responses API rejects orphaned function calls (e.g. after a
        // cancelled tool run), so each one gets a placeholder output.
        let mut pending: Vec<String> = Vec::new();
        let mut answered: HashSet<String> = HashSet::new();
        for item in &input {
            match item["type"].as_str() {
                Some("function_call") => {
                    if let Some(id) = item["call_id"].as_str() {
                        pending.push(id.to_owned());
                    }
                }
                Some("function_call_output") => {
                    if let Some(id) = item["call_id"].as_str() {
                        answered.insert(id.to_owned());
                    }
                }
                _ => {}
            }
        }
        let mut seen = HashSet::new();
        for id in pending {
            if answered.contains(&id) || !seen.insert(id.clone()) {
                continue;
            }
            tracing::warn!(call_id = %id, "Injecting placeholder output for orphaned function call");
            input.push(
                json!({"type": "function_call_output", "call_id": id, "output": ORPHAN_OUTPUT}),
            );
        }
        input
    }

    /// Go `CreateResponseStream` request body (`responses.ResponseNewParams`).
    pub fn build_responses_request(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<Value> {
        if messages.is_empty() {
            return Err(Error::Provider("at least one message is required".into()));
        }
        let c = &self.cfg.model_config;
        let o = &self.cfg.model_options;
        let messages = self.with_claude_schema_instruction(messages);
        let all_tools = tools;
        let (tools, hosted) = self.hosted_tool_search_tools(tools)?;

        let input = self.convert_messages_to_response_input(&messages);
        let mut input = self.filter_tool_search_history(input, all_tools);
        let deferred_enabled = self.supports_deferred_tools();
        if deferred_enabled {
            input = inject_deferred_tool_loads(input, &tools)?;
        }

        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        body.insert("input".into(), Value::Array(input));
        body.insert("stream".into(), json!(true));
        self.configure_response_state(ctx, &mut body, &messages);
        let tier = service_tier(&c.provider_opts);
        if !tier.is_empty() {
            body.insert("service_tier".into(), json!(tier));
        }
        if let Some(t) = c.temperature {
            body.insert("temperature".into(), json!(t));
        }
        if let Some(t) = c.top_p {
            body.insert("top_p".into(), json!(t));
        }
        if let Some(m) = c.max_tokens.filter(|m| *m > 0) {
            body.insert(
                "max_output_tokens".into(),
                json!(clamp_max_tokens(m, self.context_limit(), &c.model)),
            );
        }

        let mut list = Vec::with_capacity(tools.len() + hosted.len());
        for tool in tools.iter().filter(|t| !(deferred_enabled && t.deferred)) {
            let v = function_tool(tool, false)?;
            if v["strict"] == false {
                tracing::debug!(tool_name = %tool.name, "Tool not compatible with OpenAI strict mode, falling back");
            }
            list.push(v);
        }
        list.extend(hosted);
        if !list.is_empty() {
            body.insert("tools".into(), Value::Array(list));
            body.insert("tool_choice".into(), json!("auto"));
            if let Some(p) = c.parallel_tool_calls {
                body.insert("parallel_tool_calls".into(), json!(p));
            }
        }

        // Hidden reasoning counts against max_output_tokens, so NoThinking
        // still sends an explicit low/none effort.
        if modelinfo::uses_reasoning_effort(&c.model) {
            if o.no_thinking() {
                let e = if sends_real_none_effort(c, o.openai_vendor()) {
                    "none"
                } else {
                    "low"
                };
                body.insert("reasoning".into(), json!({"effort": e}));
                if c.max_tokens
                    .is_some_and(|m| m > 0 && m < NO_THINKING_MIN_OUTPUT_TOKENS)
                {
                    body.insert(
                        "max_output_tokens".into(),
                        json!(NO_THINKING_MIN_OUTPUT_TOKENS),
                    );
                }
            } else {
                let mut reasoning = Map::new();
                reasoning.insert("summary".into(), json!("detailed"));
                if let Some(b) = &c.thinking_budget {
                    reasoning.insert("effort".into(), json!(openai_reasoning_effort(b)?));
                }
                body.insert("reasoning".into(), Value::Object(reasoning));
            }
        } else if c.thinking_budget.as_ref().is_some_and(|b| !b.is_disabled()) {
            self.warn_thinking_budget_ignored();
        }

        if let Some(so) = o.structured_output() {
            body.insert(
                "text".into(),
                json!({"format": {
                    "type": "json_schema",
                    "name": so.name,
                    "description": so.description,
                    "schema": so.schema,
                    "strict": so.strict,
                }}),
            );
        }
        if is_chatgpt_provider(c) {
            apply_chatgpt_responses_policy(&mut body);
        }
        Ok(Value::Object(body))
    }

    /// Go `CreateResponseStream` over SSE.
    pub(crate) async fn create_response_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        let body = self.build_responses_request(ctx, messages, tools)?;
        super::response_logging::log_responses_request(ctx, &body, messages);
        if ruagent_core::chat::has_unstored(messages) {
            // A WebSocket response is chained to the next one, with its input.
        } else if let Some(pool) = &self.ws_pool {
            let mut ws_body = body.as_object().cloned().unwrap_or_default();
            if self.preserves_response_state() {
                // Full-history replay must not also chain connection history.
                ws_body.insert("previous_response_id".into(), Value::Null);
            }
            match pool.stream(ctx, ws_body).await {
                Ok(events) => return Ok(self.response_adapter(ctx, events).into_stream()),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(err) => {
                    tracing::warn!(error = %err, "WebSocket stream failed, falling back to SSE")
                }
            }
        } else if self.uses_websocket_transport() {
            tracing::debug!(model = %self.cfg.model_config.model, "WebSocket transport requested but unavailable here, using SSE");
        }
        let req = self.build_post("responses", &body)?;
        let resp = self.send(ctx, req).await?;
        let events = oaistream::events_from_response(resp);
        Ok(self.response_adapter(ctx, events).into_stream())
    }

    /// Go `responseAdapter`.
    pub(crate) fn response_adapter(
        &self,
        ctx: &Context,
        events: EventStream,
    ) -> ResponseStreamAdapter {
        let mut a = ResponseStreamAdapter::new(events, self.cfg.track_usage_enabled());
        a.response_state = self.response_state_template(ctx);
        a.preserve_output = self.preserves_response_state();
        if self.cache_diagnostics_enabled() {
            a.diagnostics_ctx = Some(ctx.clone());
        }
        a
    }

    fn uses_websocket_transport(&self) -> bool {
        self.cfg
            .model_config
            .provider_opts
            .get("transport")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("websocket"))
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn first_non_empty<'a>(vals: &[&'a str]) -> &'a str {
    vals.iter().copied().find(|v| !v.is_empty()).unwrap_or("")
}

fn i64_field(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn is_text_content_part(t: &str) -> bool {
    t == "text" || t == "output_text"
}

#[derive(Hash, PartialEq, Eq, Clone)]
enum PartKey {
    Item(String, i64),
    Output(i64, i64),
}

/// Go `ResponseStreamAdapter`.
pub struct ResponseStreamAdapter {
    events: EventStream,
    done: bool,
    track_usage: bool,
    service_tier: String,
    failure: Option<Error>,
    item_call_ids: HashMap<String, String>,
    item_has_content: HashSet<String>,
    /// Copilot reuses output_index across events with inconsistent item IDs.
    output_has_content: HashSet<i64>,
    part_has_content: HashSet<PartKey>,
    item_has_args: HashSet<String>,
    pending_args: HashMap<String, String>,
    /// Final arguments were received; later deltas are stale.
    item_args_final: HashSet<String>,
    saw_refusal: bool,
    /// Template for the state attached to the terminal chunk.
    pub(crate) response_state: Option<OpenAIResponse>,
    pub(crate) preserve_output: bool,
    response_items: BTreeMap<i64, Value>,
    /// Set when prompt-cache diagnostics are logged on completion.
    pub(crate) diagnostics_ctx: Option<Context>,
}

fn text_choice(content: String) -> MessageStreamChoice {
    MessageStreamChoice {
        delta: MessageDelta {
            content,
            role: "assistant".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn reasoning_choice(content: String) -> MessageStreamChoice {
    MessageStreamChoice {
        delta: MessageDelta {
            reasoning_content: content,
            role: "assistant".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn tool_choice(id: &str, name: &str, args: &str) -> MessageStreamChoice {
    MessageStreamChoice {
        delta: MessageDelta {
            tool_calls: vec![ToolCall {
                id: id.into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: args.into(),
                },
                provider_id: String::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    }
}

impl ResponseStreamAdapter {
    pub fn new(events: EventStream, track_usage: bool) -> Self {
        Self {
            events,
            done: false,
            track_usage,
            service_tier: String::new(),
            failure: None,
            item_call_ids: HashMap::new(),
            item_has_content: HashSet::new(),
            output_has_content: HashSet::new(),
            part_has_content: HashSet::new(),
            item_has_args: HashSet::new(),
            pending_args: HashMap::new(),
            item_args_final: HashSet::new(),
            saw_refusal: false,
            response_state: None,
            preserve_output: false,
            response_items: BTreeMap::new(),
            diagnostics_ctx: None,
        }
    }

    pub fn into_stream(self) -> MessageStream {
        Box::pin(futures::stream::unfold(self, |mut a| async move {
            a.recv().await.map(|r| (r, a))
        }))
    }

    fn mark_content_emitted(&mut self, ev: &Value, item_id: &str) {
        self.item_has_content.insert(item_id.to_owned());
        let out = i64_field(ev, "output_index");
        if let Some(o) = out {
            self.output_has_content.insert(o);
        }
        if let Some(ci) = i64_field(ev, "content_index") {
            self.part_has_content
                .insert(PartKey::Item(item_id.to_owned(), ci));
            if let Some(o) = out {
                self.part_has_content.insert(PartKey::Output(o, ci));
            }
        }
    }

    fn has_emitted_content(&self, ev: &Value, item_id: &str) -> bool {
        self.item_has_content.contains(item_id)
            || i64_field(ev, "output_index").is_some_and(|o| self.output_has_content.contains(&o))
    }

    fn has_emitted_part(&self, ev: &Value, item_id: &str, idx: i64) -> bool {
        self.part_has_content
            .contains(&PartKey::Item(item_id.to_owned(), idx))
            || i64_field(ev, "output_index")
                .is_some_and(|o| self.part_has_content.contains(&PartKey::Output(o, idx)))
    }

    fn has_emitted_parts(&self, ev: &Value, item_id: &str, n: usize) -> bool {
        (0..n as i64).any(|i| self.has_emitted_part(ev, item_id, i))
    }

    /// Go `usage`: nil when untracked or not reported.
    fn usage(&self, u: Option<&Value>) -> Option<Usage> {
        let u = u?;
        if !self.track_usage || i64_field(u, "total_tokens").unwrap_or(0) <= 0 {
            return None;
        }
        let details = |k: &str, f: &str| u.get(k).and_then(|d| i64_field(d, f)).unwrap_or(0);
        let cached = details("input_tokens_details", "cached_tokens");
        let write = details("input_tokens_details", "cache_write_tokens");
        Some(Usage {
            input_tokens: i64_field(u, "input_tokens").unwrap_or(0) - cached - write,
            output_tokens: i64_field(u, "output_tokens").unwrap_or(0),
            cached_input_tokens: cached,
            cache_write_tokens: write,
            reasoning_tokens: details("output_tokens_details", "reasoning_tokens"),
            service_tier: self.service_tier.clone(),
            ..Default::default()
        })
    }

    /// Go `Recv`; `None` is `io.EOF`.
    pub async fn recv(&mut self) -> Option<Result<MessageStreamResponse>> {
        if let Some(e) = self.failure.take() {
            self.done = true;
            return Some(Err(e));
        }
        if self.done {
            return None;
        }
        use futures::StreamExt;
        let ev: Value = match self.events.next().await {
            None => {
                self.done = true;
                return None;
            }
            Some(Err(e)) => {
                self.done = true;
                return Some(Err(e));
            }
            Some(Ok(raw)) => match decode_sse_json::<Value>(&raw) {
                None => {
                    self.done = true;
                    return None;
                }
                Some(Err(e)) => {
                    self.done = true;
                    return Some(Err(e));
                }
                Some(Ok(v)) => v,
            },
        };
        Some(self.handle(ev))
    }

    fn handle(&mut self, ev: Value) -> Result<MessageStreamResponse> {
        let resp_obj = ev.get("response").cloned().unwrap_or(Value::Null);
        if let Some(t) = resp_obj.get("service_tier").and_then(Value::as_str) {
            self.service_tier = t.to_owned();
        }
        let kind = s(&ev, "type").to_owned();
        let item_id = s(&ev, "item_id").to_owned();
        let mut out = MessageStreamResponse::default();
        tracing::debug!(r#type = %kind, "Stream event received");

        match kind.as_str() {
            "response.output_text.delta" => {
                let content = first_non_empty(&[s(&ev, "delta"), s(&ev, "text")]).to_owned();
                if !content.is_empty() {
                    self.mark_content_emitted(&ev, &item_id);
                    out.choices = vec![text_choice(content)];
                }
            }
            "response.refusal.delta" => {
                let d = s(&ev, "delta").to_owned();
                if !d.is_empty() {
                    self.saw_refusal = true;
                    self.mark_content_emitted(&ev, &item_id);
                    out.choices = vec![text_choice(d)];
                }
            }
            "response.content_part.delta" => {
                let part_text = ev.get("part").map(|p| s(p, "text")).unwrap_or("");
                let content =
                    first_non_empty(&[s(&ev, "delta"), s(&ev, "text"), s(&ev, "code"), part_text])
                        .to_owned();
                if !content.is_empty() {
                    self.mark_content_emitted(&ev, &item_id);
                    out.choices = vec![text_choice(content)];
                }
            }
            "response.output_item.added" => {
                let item = ev.get("item").cloned().unwrap_or(Value::Null);
                if s(&item, "type") == "function_call" {
                    let call_id = first_non_empty(&[s(&item, "call_id"), s(&item, "id"), &item_id])
                        .to_owned();
                    let key = first_non_empty(&[s(&item, "id"), &item_id]).to_owned();
                    self.item_call_ids.insert(key.clone(), call_id.clone());
                    // Compatible providers may put the name at top level.
                    let name = first_non_empty(&[s(&ev, "name"), s(&item, "name")]).to_owned();
                    if !name.is_empty() {
                        let args = self.pending_args.remove(&key).unwrap_or_default();
                        if !args.is_empty() {
                            self.item_has_args.insert(key.clone());
                        }
                        out.choices = vec![tool_choice(&call_id, &name, &args)];
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let args = first_non_empty(&[s(&ev, "delta"), s(&ev, "arguments")]).to_owned();
                // Argument text never reaches the log, only its length.
                tracing::debug!(item_id = %item_id, "Function call arguments delta received");
                if self.item_args_final.contains(&item_id) {
                    tracing::debug!(item_id = %item_id, "Ignoring arguments delta after final arguments");
                } else if let Some(call_id) = self.item_call_ids.get(&item_id).cloned() {
                    if !args.is_empty() {
                        tracing::debug!(item_id = %item_id, call_id = %call_id, delta_length = args.len(), "Emitting arguments delta");
                        self.item_has_args.insert(item_id.clone());
                        out.choices = vec![tool_choice(&call_id, "", &args)];
                    }
                } else if !args.is_empty() {
                    self.pending_args
                        .entry(item_id.clone())
                        .or_default()
                        .push_str(&args);
                }
            }
            "response.function_call_arguments.done" => {
                let args = s(&ev, "arguments").to_owned();
                if !args.is_empty() {
                    self.item_args_final.insert(item_id.clone());
                    if !self.item_has_args.contains(&item_id) {
                        if let Some(call_id) = self.item_call_ids.get(&item_id).cloned() {
                            self.item_has_args.insert(item_id.clone());
                            out.choices = vec![tool_choice(&call_id, "", &args)];
                        } else {
                            // Authoritative snapshot replaces partial deltas.
                            self.pending_args.insert(item_id.clone(), args);
                        }
                    }
                }
            }
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                let d = s(&ev, "delta").to_owned();
                if !d.is_empty() {
                    out.choices = vec![reasoning_choice(d)];
                }
            }
            "response.output_item.done" => {
                let item = ev.get("item").cloned().unwrap_or(Value::Null);
                if self.preserve_output && replayable_response_item(&item) {
                    if let Some(idx) = i64_field(&ev, "output_index") {
                        self.response_items.insert(idx, item.clone());
                    }
                }
                let id = first_non_empty(&[&item_id, s(&item, "id")]).to_owned();
                if s(&item, "type") == "message" {
                    let content = item
                        .get("content")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let emitted = self.has_emitted_content(&ev, &id)
                        && !self.has_emitted_parts(&ev, &id, content.len());
                    let mut text = String::new();
                    for (i, part) in content.iter().enumerate() {
                        let pt = s(part, "type");
                        let mut part_text = s(part, "text");
                        if pt == "refusal" && !s(part, "refusal").is_empty() {
                            self.saw_refusal = true;
                            part_text = s(part, "refusal");
                        } else if !is_text_content_part(pt) {
                            part_text = "";
                        }
                        if emitted || self.has_emitted_part(&ev, &id, i as i64) {
                            continue;
                        }
                        text.push_str(part_text);
                    }
                    if !text.is_empty() {
                        out.choices.push(text_choice(text));
                        self.mark_content_emitted(&ev, &id);
                    }
                }
                // Last resort: arguments only present in the item snapshot.
                if s(&item, "type") == "function_call" && !self.item_has_args.contains(&id) {
                    let args = s(&item, "arguments").to_owned();
                    if !args.is_empty() {
                        let call_id = self.item_call_ids.get(&id).cloned().unwrap_or_else(|| {
                            first_non_empty(&[s(&item, "call_id"), &id]).to_owned()
                        });
                        self.item_has_args.insert(id.clone());
                        self.item_args_final.insert(id.clone());
                        out.choices.push(tool_choice(&call_id, "", &args));
                    }
                }
            }
            "response.done" | "response.completed" => {
                let has_tool_calls = resp_obj
                    .get("output")
                    .and_then(Value::as_array)
                    .is_some_and(|o| o.iter().any(|x| s(x, "type") == "function_call"));
                let finish = if self.saw_refusal {
                    FinishReason::Refusal
                } else if has_tool_calls {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                };
                out.choices = vec![MessageStreamChoice {
                    finish_reason: Some(finish),
                    ..Default::default()
                }];
            }
            "response.incomplete" => {
                let reason = resp_obj
                    .get("incomplete_details")
                    .map(|d| s(d, "reason"))
                    .unwrap_or("");
                if tracing::enabled!(tracing::Level::DEBUG) {
                    let usage = resp_obj.get("usage");
                    let count = |v: Option<&Value>| v.and_then(Value::as_i64).unwrap_or(0);
                    let output_items = resp_obj
                        .get("output")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    let output_tokens = count(usage.and_then(|u| u.get("output_tokens")));
                    let reasoning_tokens = count(
                        usage
                            .and_then(|u| u.get("output_tokens_details"))
                            .and_then(|d| d.get("reasoning_tokens")),
                    );
                    tracing::debug!(
                        reason = %reason,
                        response_id = %s(&resp_obj, "id"),
                        output_items,
                        output_tokens,
                        reasoning_tokens,
                        response_raw = %super::response_logging::redact_response(&resp_obj),
                        "Response incomplete"
                    );
                }
                let finish = if reason == "content_filter" {
                    FinishReason::Refusal
                } else {
                    FinishReason::Length
                };
                out.choices = vec![MessageStreamChoice {
                    finish_reason: Some(finish),
                    ..Default::default()
                }];
            }
            "response.failed" => {
                let e = resp_obj.get("error").cloned().unwrap_or(Value::Null);
                let msg = format!(
                    "openai response failed ({}): {} [response_id={}]",
                    s(&e, "code"),
                    s(&e, "message"),
                    s(&resp_obj, "id")
                );
                tracing::error!(code = %s(&e, "code"), message = %s(&e, "message"), "Response failed");
                let err = wrap_failed_response_error(&e, msg);
                if let Some(usage) = self.usage(resp_obj.get("usage")) {
                    // The failed response is billed: report its usage first.
                    self.failure = Some(err);
                    return Ok(MessageStreamResponse {
                        usage: Some(usage),
                        ..Default::default()
                    });
                }
                self.done = true;
                return Err(err);
            }
            "response.output_text.done"
            | "response.refusal.done"
            | "response.created"
            | "response.in_progress"
            | "response.content_part.done"
            | "response.content_part.added"
            | "response.reasoning_text.done"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done" => {}
            other => {
                tracing::info!(r#type = %other, "Unhandled stream event type");
                if tracing::enabled!(tracing::Level::DEBUG) {
                    tracing::debug!(
                        r#type = %other,
                        raw = %super::response_logging::redact_response(&ev),
                        "Unhandled stream event payload"
                    );
                }
            }
        }

        let complete = matches!(kind.as_str(), "response.completed" | "response.done");
        let terminal = complete || kind == "response.incomplete";
        if terminal {
            out.usage = self.usage(resp_obj.get("usage"));
        }
        if let (Some(template), true) = (&self.response_state, terminal) {
            let mut state = template.clone();
            state.id = s(&resp_obj, "id").to_owned();
            let output = resp_obj
                .get("output")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if self.preserve_output && !output.is_empty() {
                for (i, item) in output.iter().enumerate() {
                    // Terminal snapshots may omit encrypted reasoning that item.done carried.
                    if s(item, "type") == "reasoning" && s(item, "encrypted_content").is_empty() {
                        if let Some(raw) = self.response_items.get(&(i as i64)) {
                            state.output.push(raw.clone());
                            continue;
                        }
                    }
                    if replayable_response_item(item) {
                        state.output.push(item.clone());
                    }
                }
            } else {
                state.output.extend(self.response_items.values().cloned());
            }
            if out.choices.is_empty() {
                out.choices.push(MessageStreamChoice::default());
            }
            out.choices[0].delta.openai_response = Some(state);
        }
        if complete {
            if let Some(ctx) = &self.diagnostics_ctx {
                log_cache_diagnostics(ctx, &resp_obj);
            }
        }
        Ok(out)
    }
}

/// Go `wrapFailedResponseError`: an overload inside a 200 stream becomes a
/// retryable 503 carrying the error's header hints.
fn wrap_failed_response_error(e: &Value, msg: String) -> Error {
    let code = s(e, "code");
    let kind = s(e, "type");
    if code != "server_is_overloaded"
        && code != "service_unavailable"
        && kind != "service_unavailable_error"
    {
        return Error::Provider(msg);
    }
    let retry = e
        .get("headers")
        .and_then(Value::as_object)
        .map(|h| modelerrors::retry_after_from_headers(h.iter()))
        .unwrap_or_default();
    StatusError::new(503, msg).with_retry_after(retry).into()
}

#[cfg(test)]
mod tests;
