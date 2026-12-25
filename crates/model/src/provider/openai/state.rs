//! Port of `provider/openai/response_state.go`: ordered Responses output kept
//! on the assistant message (`chat::OpenAIResponse`) and replayed verbatim on
//! the next request when nothing edited it, plus prompt-cache diagnostics.

use ruagent_core::chat::{Message, MessageRole, OpenAIResponse};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_core::Context;
use serde_json::{json, Map, Value};

use super::client::{is_chatgpt_provider, Client};
use crate::httpclient::session_id_from_context;
use crate::modelinfo;
use crate::provider::catalog;

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn opt_bool(cfg: &crate::config::ModelConfig, key: &str) -> bool {
    cfg.provider_opts
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Go `replayableResponseItem`.
pub fn replayable_response_item(item: &Value) -> bool {
    match s(item, "type") {
        "reasoning" => !s(item, "encrypted_content").is_empty(),
        "message" => {
            s(item, "role") == "assistant"
                && item
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|c| c.iter().any(|p| s(p, "type") == "output_text"))
        }
        "function_call" => !s(item, "call_id").is_empty() && !s(item, "name").is_empty(),
        "tool_search_call" | "tool_search_output" => s(item, "execution") == "server",
        _ => false,
    }
}

impl Client {
    /// Go `firstPartyResponses`: opaque state must not leak to another
    /// vendor's compatible endpoint.
    pub(crate) fn first_party_responses(&self) -> bool {
        let c = &self.cfg.model_config;
        if is_chatgpt_provider(c) {
            return c.base_url.is_empty() || catalog::is_default_endpoint("chatgpt", &c.base_url);
        }
        c.provider == "openai" && catalog::is_default_endpoint(&c.provider, self.cfg.endpoint())
    }

    /// Go `preservesResponseState`: native search needs ordered replay too.
    pub(crate) fn preserves_response_state(&self) -> bool {
        self.first_party_responses()
            && (opt_bool(&self.cfg.model_config, "preserve_reasoning")
                || self.cfg.native_tool_search_enabled())
    }

    /// Scoped to the resolved model: display aliases do not scope state.
    pub(crate) fn response_source(&self) -> String {
        format!(
            "{}/{}",
            self.cfg.model_config.provider, self.cfg.model_config.model
        )
    }

    pub(crate) fn cache_diagnostics_enabled(&self) -> bool {
        let c = &self.cfg.model_config;
        opt_bool(c, "cache_diagnostics")
            && c.provider == "openai"
            && self.first_party_responses()
            && modelinfo::openai_supports_explicit_prompt_cache(&c.model)
    }

    /// Go `configureResponseState`.
    pub(crate) fn configure_response_state(
        &self,
        ctx: &Context,
        body: &mut Map<String, Value>,
        messages: &[Message],
    ) {
        if self.preserves_response_state()
            && modelinfo::uses_reasoning_effort(&self.cfg.model_config.model)
        {
            body.insert("include".into(), json!(["reasoning.encrypted_content"]));
        }
        if !self.cache_diagnostics_enabled() {
            return;
        }
        let sid = session_id_from_context(ctx);
        if sid.is_empty() {
            return;
        }
        // Compare only against the latest assistant turn; never across a model switch.
        if let Some(msg) = messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::Assistant)
        {
            if let Some(state) = &msg.openai_response {
                if state.source == self.response_source()
                    && state.session_id == sid
                    && !state.id.is_empty()
                {
                    body.insert(
                        "prompt_cache_options".into(),
                        json!({"comparison_response_id": state.id}),
                    );
                }
            }
        }
    }

    /// Go `replayResponse`: replays the stored output only when content,
    /// reasoning, tool calls and source still match, so hook edits, tool
    /// sanitization and provider/model switches are never bypassed.
    pub(crate) fn replay_response(&self, msg: &Message) -> Option<Vec<Value>> {
        let state = msg.openai_response.as_ref()?;
        if !self.preserves_response_state()
            || state.source != self.response_source()
            || msg.role != MessageRole::Assistant
        {
            return None;
        }
        let (mut text, mut reasoning) = (String::new(), String::new());
        let mut has_state = false;
        let mut calls = Vec::new();
        let mut input = Vec::with_capacity(state.output.len());
        for raw in &state.output {
            if !replayable_response_item(raw) {
                return None;
            }
            match s(raw, "type") {
                "reasoning" => {
                    has_state = true;
                    for key in ["summary", "content"] {
                        for part in raw.get(key).and_then(Value::as_array).into_iter().flatten() {
                            reasoning.push_str(s(part, "text"));
                        }
                    }
                }
                "message" => {
                    has_state = has_state || !s(raw, "phase").is_empty();
                    for part in raw
                        .get("content")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        if s(part, "type") != "output_text" {
                            return None;
                        }
                        text.push_str(s(part, "text"));
                    }
                }
                "tool_search_call" | "tool_search_output" => has_state = true,
                "function_call" => calls.push(ToolCall {
                    id: s(raw, "call_id").into(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: s(raw, "name").into(),
                        arguments: s(raw, "arguments").into(),
                    },
                    provider_id: String::new(),
                }),
                _ => {}
            }
            input.push(raw.clone());
        }
        if !reasoning.is_empty() && reasoning != msg.reasoning_content {
            return None;
        }
        if !has_state
            || text != msg.content
            || calls != msg.tool_calls
            || !msg.multi_content.is_empty()
        {
            return None;
        }
        Some(input)
    }

    /// Go `filterToolSearchHistory`: loaded tool definitions cannot outlive
    /// the current permission-filtered catalog.
    pub(crate) fn filter_tool_search_history(
        &self,
        input: Vec<Value>,
        request_tools: &[Tool],
    ) -> Vec<Value> {
        let allowed: std::collections::HashSet<&str> =
            request_tools.iter().map(|t| t.name.as_str()).collect();
        let is_server =
            |item: &Value, t: &str| s(item, "type") == t && s(item, "execution") == "server";
        let mut keep = self.cfg.native_tool_search_enabled();
        for item in &input {
            if is_server(item, "tool_search_output") {
                for tool in item
                    .get("tools")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if s(tool, "type") != "function" || !allowed.contains(s(tool, "name")) {
                        keep = false;
                    }
                }
            }
        }
        if keep {
            return input;
        }
        // Server searches have no call_id, so calls and outputs drop together.
        input
            .into_iter()
            .filter(|i| !is_server(i, "tool_search_call") && !is_server(i, "tool_search_output"))
            .collect()
    }

    /// Template state for the stream adapter (Go `responseAdapter`).
    pub(crate) fn response_state_template(&self, ctx: &Context) -> Option<OpenAIResponse> {
        (self.preserves_response_state() || self.cache_diagnostics_enabled()).then(|| {
            OpenAIResponse {
                source: self.response_source(),
                session_id: session_id_from_context(ctx).to_owned(),
                ..Default::default()
            }
        })
    }
}

/// Go `logCacheDiagnostics`.
pub fn log_cache_diagnostics(ctx: &Context, response: &Value) {
    let Some(d) = response.get("prompt_cache_diagnostics") else {
        return;
    };
    if s(d, "type").is_empty() {
        return;
    }
    let cached = response
        .pointer("/usage/input_tokens_details/cached_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let int = |k: &str| d.get(k).and_then(serde_json::Value::as_i64).unwrap_or(0);
    let (reusable, missed) = (
        int("comparison_reusable_tokens"),
        int("cache_missed_tokens"),
    );
    tracing::debug!(
        session_id = %session_id_from_context(ctx),
        response_id = %s(response, "id"),
        r#type = %s(d, "type"),
        reason = %s(d, "reason"),
        comparison_reusable_tokens = reusable,
        cache_missed_tokens = missed,
        cached_tokens = cached,
        "OpenAI prompt cache diagnostics"
    );
}

#[cfg(test)]
mod tests;
