//! Port of `provider/openai/tool_search.go` and the deferred-tool loading in
//! `client.go` (`supportsDeferredTools`, `injectDeferredToolLoads`).

use std::collections::HashMap;

use ruagent_core::schema::{ordered_schema_properties, without_search_only};
use ruagent_core::tools::Tool;
use ruagent_core::Result;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::client::Client;
use super::schema::convert_parameters_to_schema;
use crate::modelinfo;
use crate::provider::providerutil;

/// Responses `FunctionToolParam`; `defer_loading` only when set.
pub(crate) fn function_tool(tool: &Tool, defer_loading: bool) -> Result<Value> {
    let (mut params, strict) = convert_parameters_to_schema(&tool.parameters)?;
    ordered_schema_properties(&mut params);
    let mut v = json!({
        "type": "function",
        "name": tool.name,
        "description": tool.description,
        "parameters": params,
        "strict": strict,
    });
    if defer_loading {
        v["defer_loading"] = json!(true);
    }
    Ok(v)
}

impl Client {
    /// Go `supportsDeferredTools`: provider_opts override, else the model table.
    pub(crate) fn supports_deferred_tools(&self) -> bool {
        let c = &self.cfg.model_config;
        providerutil::get_provider_opt_bool(&c.provider_opts, "supports_deferred_tools")
            .unwrap_or_else(|| modelinfo::supports_deferred_tools(&c.provider, &c.model))
    }

    /// Go `hostedToolSearchTools`: with hosted search on, catalog tools become
    /// `defer_loading` declarations (sorted by name so activation cannot
    /// change the bytes) next to a server `tool_search` tool; otherwise
    /// search-only tools are dropped. `tools` is never mutated.
    pub(crate) fn hosted_tool_search_tools(
        &self,
        tools: &[Tool],
    ) -> Result<(Vec<Tool>, Vec<Value>)> {
        if !tools.iter().any(|t| t.in_catalog) {
            return Ok((tools.to_vec(), vec![]));
        }
        if !self.cfg.native_tool_search_enabled() {
            tracing::debug!(model = %self.cfg.model_config.model, "Dropping search-only catalog tools: hosted tool search is off for this model");
            return Ok((without_search_only(tools.to_vec()), vec![]));
        }
        let mut regular = Vec::with_capacity(tools.len());
        let mut hosted = Vec::new();
        for tool in tools {
            if !tool.in_catalog {
                let mut t = tool.clone();
                t.deferred = false;
                t.deferred_at_tool_call_id.clear();
                regular.push(t);
                continue;
            }
            hosted.push(function_tool(tool, true)?);
        }
        hosted.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        hosted.push(json!({"type": "tool_search", "execution": "server"}));
        Ok((regular, hosted))
    }
}

/// Go `injectDeferredToolLoads`: after the output of the call that activated
/// deferred tools, inserts a client tool_search call/output pair loading them.
pub fn inject_deferred_tool_loads(input: Vec<Value>, tools: &[Tool]) -> Result<Vec<Value>> {
    let mut by_call: HashMap<&str, Vec<&Tool>> = HashMap::new();
    for t in tools
        .iter()
        .filter(|t| t.deferred && !t.deferred_at_tool_call_id.is_empty())
    {
        by_call
            .entry(t.deferred_at_tool_call_id.as_str())
            .or_default()
            .push(t);
    }
    if by_call.is_empty() {
        return Ok(input);
    }
    let mut out = Vec::with_capacity(input.len() + 2 * by_call.len());
    for item in input {
        let call_id = (item["type"] == "function_call_output")
            .then(|| item["call_id"].as_str().map(str::to_owned))
            .flatten();
        out.push(item);
        let Some(call_id) = call_id else { continue };
        let Some(deferred) = by_call.get(call_id.as_str()) else {
            continue;
        };
        let mut loaded = Vec::with_capacity(deferred.len());
        let mut names = Vec::with_capacity(deferred.len());
        for t in deferred {
            loaded.push(function_tool(t, true)?);
            names.push(t.name.as_str());
        }
        let digest = hex::encode(Sha256::digest(format!("{call_id}:{}", names.join(","))));
        let load_id = format!("cagent_tool_load_{}", &digest[..16]);
        out.push(json!({
            "type": "tool_search_call",
            "arguments": {"query": names.join(" "), "limit": names.len()},
            "call_id": load_id,
            "execution": "client",
            "status": "completed",
        }));
        out.push(json!({
            "type": "tool_search_output",
            "tools": loaded,
            "call_id": load_id,
            "execution": "client",
            "status": "completed",
        }));
    }
    Ok(out)
}
