//! Port of `anthropic/conversation_updates.go` and `system_context.go`:
//! `cache_preserving_updates`, which keeps the cached request prefix stable
//! across a conversation.
//!
//! The first request fixes a baseline: the top-level `system`, `tools` and
//! `output_config.effort`. Later requests resend that baseline byte for byte
//! and express what changed as `role: system` messages after the last user
//! turn. Each assistant reply records the update that preceded it in
//! `ProviderState.request_context`; the next request replays every recorded
//! update at its original position. A change with no cache-preserving form
//! resets the baseline to the current request instead.
//!
//! The Go code rewrites typed SDK params; here the same steps run on the
//! JSON request body the client already builds.

use std::collections::{HashMap, HashSet};

use ruagent_core::chat::{has_unstored, Message, MessageRole, ProviderState};
use ruagent_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::convert::extract_system_blocks;
use super::fallbacks::fallback_targets;
use super::thinking::parse_claude_model;
use super::{Client, PROVIDER_STATE_NAME};
use crate::config::{ModelConfig, ProviderOpts};
use crate::provider::providerutil;

/// Go `cachePreservingUpdatesOpt`.
pub const CACHE_PRESERVING_UPDATES_OPT: &str = "cache_preserving_updates";

pub const BETA_MID_CONVERSATION_TOOL_CHANGES: &str = "mid-conversation-tool-changes-2026-07-01";
pub const BETA_MID_CONVERSATION_OUTPUT_CONFIG: &str = "mid-conversation-output-config-2026-07-01";
pub const BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT: &str =
    "mid-conversation-system-clear-at-2026-08-21";

/// Go `conversationContextVersion`: contexts of another version are ignored,
/// which just costs one cache miss.
pub const CONVERSATION_CONTEXT_VERSION: i64 = 1;

/// Go `cachePreservingUpdatesEnabled`.
pub fn cache_preserving_updates_enabled(opts: &ProviderOpts) -> bool {
    providerutil::get_provider_opt_bool(opts, CACHE_PRESERVING_UPDATES_OPT).unwrap_or(false)
}

/// Go `validateCachePreservingUpdates`: rejects models (and fallback models,
/// which get the same request shape) without mid-conversation system
/// messages, so a bad config fails at construction, not on turn two.
pub fn validate_cache_preserving_updates(cfg: &ModelConfig) -> Result<()> {
    if !cache_preserving_updates_enabled(&cfg.provider_opts) {
        return Ok(());
    }
    let fallbacks = fallback_targets(&cfg.provider_opts);
    for model in std::iter::once(&cfg.model).chain(&fallbacks) {
        if !supports_conversation_updates(model) {
            return Err(Error::Provider(format!(
                "anthropic: model {model:?} does not support {CACHE_PRESERVING_UPDATES_OPT} (requires Claude Opus 4.8+, Fable 5+ or Mythos 5+)"
            )));
        }
    }
    for model in &fallbacks {
        if supports_per_message_effort(&cfg.model) && !supports_per_message_effort(model) {
            return Err(Error::Provider(format!(
                "anthropic: cache_preserving_updates requires fallback {model:?} to support per-message effort"
            )));
        }
    }
    Ok(())
}

/// Go `supportsConversationUpdates`: Claude Opus 4.8+, Fable 5+, Mythos 5+.
pub fn supports_conversation_updates(model: &str) -> bool {
    parse_claude_model(model).is_some_and(|m| {
        m.at_least("opus", 4, 8) || m.at_least("fable", 5, 0) || m.at_least("mythos", 5, 0)
    })
}

/// Go `supportsPerMessageEffort`: Claude Opus 5, Fable 5.1, Mythos 5.1.
pub fn supports_per_message_effort(model: &str) -> bool {
    parse_claude_model(model).is_some_and(|m| {
        m.at_least("opus", 5, 0) || m.at_least("fable", 5, 1) || m.at_least("mythos", 5, 1)
    })
}

fn is_empty<T>(v: &[T]) -> bool {
    v.is_empty()
}

/// Go `conversationContext`: the per-turn record persisted on an assistant
/// message or a compaction summary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConversationContext {
    #[serde(rename = "v", default)]
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<RequestBaseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateRecord>,
}

/// Go `requestBaseline`: the request prefix replayed verbatim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RequestBaseline {
    #[serde(default, skip_serializing_if = "is_empty")]
    pub system: Vec<Value>,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub tools: Vec<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
}

/// Go `updateRecord`: one mid-conversation update.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateRecord {
    #[serde(default, skip_serializing_if = "is_empty")]
    pub texts: Vec<String>,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub declare_tools: Vec<Value>,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub add_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub remove_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub transient: Vec<String>,
}

impl UpdateRecord {
    fn is_empty(&self) -> bool {
        self.texts.is_empty()
            && self.add_tools.is_empty()
            && self.remove_tools.is_empty()
            && self.effort.is_empty()
            && self.transient.is_empty()
    }

    /// Go `hasContent`: content blocks are bound by the placement rule; an
    /// effort-only update is accepted anywhere.
    fn has_content(&self) -> bool {
        !self.texts.is_empty()
            || !self.add_tools.is_empty()
            || !self.remove_tools.is_empty()
            || !self.transient.is_empty()
    }

    /// Go `messages`: one persistent system message (text, tool_addition,
    /// tool_removal, effort), then one turn-scoped message for the
    /// transient texts.
    fn messages(&self) -> Vec<Value> {
        if self.is_empty() {
            return Vec::new();
        }
        let tool_change = |kind: &str, name: &str| json!({"type": kind, "tool": {"type": "tool_reference", "name": name}});
        let mut blocks: Vec<Value> = self
            .texts
            .iter()
            .map(|t| json!({"type": "text", "text": t}))
            .collect();
        blocks.extend(
            self.add_tools
                .iter()
                .map(|n| tool_change("tool_addition", n)),
        );
        blocks.extend(
            self.remove_tools
                .iter()
                .map(|n| tool_change("tool_removal", n)),
        );
        let mut out = Vec::new();
        if !blocks.is_empty() || !self.effort.is_empty() {
            let mut msg = json!({"role": "system", "content": blocks});
            if !self.effort.is_empty() {
                msg["output_config"] = json!({"effort": self.effort});
            }
            out.push(msg);
        }
        if !self.transient.is_empty() {
            let transient: Vec<Value> = self
                .transient
                .iter()
                .map(|t| json!({"type": "text", "text": t}))
                .collect();
            out.push(
                json!({"role": "system", "content": transient, "clear_at": "next_user_message"}),
            );
        }
        out
    }
}

/// Go `declaredTool`: `key` is the definition without `cache_control` and
/// `defer_loading`, so a tool keeps matching itself when the runtime marks it
/// deferred or moves the tool-list cache breakpoint.
#[derive(Debug, Clone)]
struct DeclaredTool {
    name: String,
    key: String,
    raw: Value,
}

/// Go `json.Marshal` of a decoded map: object keys sorted at every level.
fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), canonical(&m[k])))
                    .collect(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// Go `normalizeTool`: the chain alone decides deferral. Baseline tools are
/// sent loaded, tools declared later are deferred until their addition.
fn normalize_tool(raw: &Value, deferred: bool) -> std::result::Result<DeclaredTool, String> {
    let Value::Object(def) = raw else {
        return Err("decoding tool definition: not an object".into());
    };
    let name = def.get("name").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() {
        return Err("tool definition has no name".into());
    }
    let mut def = def.clone();
    def.remove("cache_control");
    def.remove("defer_loading");
    let mut stored = canonical(&Value::Object(def));
    let key = stored.to_string();
    if deferred {
        if let Value::Object(m) = &mut stored {
            m.insert("defer_loading".into(), Value::Bool(true));
        }
        stored = canonical(&stored);
    }
    Ok(DeclaredTool {
        name: name.to_owned(),
        key,
        raw: stored,
    })
}

/// Go `systemBlockText`.
fn system_block_text(raw: &Value) -> std::result::Result<String, String> {
    if !raw.is_object() {
        return Err("decoding system block: not an object".into());
    }
    Ok(raw
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned())
}

/// Go `requestSnapshot`: the current request as the caller built it.
struct RequestSnapshot {
    system: Vec<Value>,
    texts: Vec<String>,
    tools: Vec<DeclaredTool>,
    effort: String,
}

fn array<'a>(body: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    body.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn effort_of(body: &Map<String, Value>) -> String {
    body.get("output_config")
        .and_then(|o| o.get("effort"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn snapshot_request(body: &Map<String, Value>) -> std::result::Result<RequestSnapshot, String> {
    let mut snap = RequestSnapshot {
        system: Vec::new(),
        texts: Vec::new(),
        tools: Vec::new(),
        effort: effort_of(body),
    };
    for raw in array(body, "system") {
        snap.texts.push(system_block_text(raw)?);
        snap.system.push(raw.clone());
    }
    for raw in array(body, "tools") {
        snap.tools.push(normalize_tool(raw, false)?);
    }
    Ok(snap)
}

impl RequestSnapshot {
    fn baseline(&self) -> RequestBaseline {
        RequestBaseline {
            system: self.system.clone(),
            tools: self.tools.iter().map(|t| t.raw.clone()).collect(),
            effort: self.effort.clone(),
        }
    }
}

/// Go `effectiveState`: the baseline with every recorded update applied.
struct EffectiveState {
    baseline: RequestBaseline,
    texts: Vec<String>,
    declared: Vec<DeclaredTool>,
    offered: HashSet<String>,
    effort: String,
}

impl EffectiveState {
    fn new(b: &RequestBaseline) -> std::result::Result<Self, String> {
        let mut eff = Self {
            baseline: b.clone(),
            texts: Vec::new(),
            declared: Vec::new(),
            offered: HashSet::new(),
            effort: b.effort.clone(),
        };
        for raw in &b.system {
            eff.texts.push(system_block_text(raw)?);
        }
        for raw in &b.tools {
            eff.declare(raw, false)?;
        }
        Ok(eff)
    }

    fn declare(&mut self, raw: &Value, deferred: bool) -> std::result::Result<(), String> {
        let tool = normalize_tool(raw, deferred)?;
        if self.is_declared(&tool.name) {
            return Err(format!("tool {:?} declared twice", tool.name));
        }
        self.offered.insert(tool.name.clone());
        self.declared.push(tool);
        Ok(())
    }

    fn is_declared(&self, name: &str) -> bool {
        self.declared.iter().any(|t| t.name == name)
    }

    /// Go `apply`: rejects an update made against another baseline, whose
    /// replay would send tool changes the API rejects.
    fn apply(&mut self, u: &UpdateRecord) -> std::result::Result<(), String> {
        self.texts.extend(u.texts.iter().cloned());
        for raw in &u.declare_tools {
            self.declare(raw, true)?;
        }
        for name in &u.add_tools {
            if !self.is_declared(name) {
                return Err(format!("tool {name:?} added without a declaration"));
            }
            self.offered.insert(name.clone());
        }
        for name in &u.remove_tools {
            if !self.offered.remove(name) {
                return Err(format!("tool {name:?} removed while not offered"));
            }
        }
        if !u.effort.is_empty() {
            self.effort = u.effort.clone();
        }
        Ok(())
    }

    /// Go `plan`: the update that turns the state into `cur`; `Err` is the
    /// reason the change has no cache-preserving form.
    fn plan(
        &self,
        model: &str,
        cur: &RequestSnapshot,
    ) -> std::result::Result<UpdateRecord, String> {
        let mut u = UpdateRecord::default();
        let n = self.texts.len();
        if cur.texts.len() < n || cur.texts[..n] != self.texts[..] {
            return Err("system prompt changed beyond appending blocks".into());
        }
        u.texts = cur.texts[n..].to_vec();

        let declared: HashMap<&str, &DeclaredTool> =
            self.declared.iter().map(|t| (t.name.as_str(), t)).collect();
        let mut current = HashSet::new();
        for t in &cur.tools {
            current.insert(t.name.as_str());
            match declared.get(t.name.as_str()) {
                None => {
                    u.declare_tools.push(normalize_tool(&t.raw, true)?.raw);
                    u.add_tools.push(t.name.clone());
                }
                Some(d) if d.key != t.key => {
                    return Err(format!("definition of tool {:?} changed", t.name));
                }
                Some(_) if !self.offered.contains(&t.name) => u.add_tools.push(t.name.clone()),
                Some(_) => {}
            }
        }
        for t in &self.declared {
            if self.offered.contains(&t.name) && !current.contains(t.name.as_str()) {
                u.remove_tools.push(t.name.clone());
            }
        }

        if cur.effort != self.effort {
            if cur.effort.is_empty() {
                // The model default is not a level a system message can name.
                return Err(format!(
                    "effort {:?} unset, back to the model default",
                    self.effort
                ));
            }
            if !supports_per_message_effort(model) {
                return Err(format!(
                    "effort changed from {:?} to {:?} on a model without per-message effort",
                    self.effort, cur.effort
                ));
            }
            u.effort = cur.effort.clone();
        }
        Ok(u)
    }
}

/// Go `conversationChain`: the latest baseline and the updates recorded
/// after it (index of the assistant message carrying each).
#[derive(Default)]
struct ConversationChain {
    baseline: Option<RequestBaseline>,
    records: Vec<(usize, UpdateRecord)>,
}

fn load_conversation_chain(messages: &[Message]) -> ConversationChain {
    let mut chain = ConversationChain::default();
    for (i, msg) in messages.iter().enumerate() {
        let raw = match (&msg.provider_state, &msg.compaction) {
            (Some(s), _)
                if msg.role == MessageRole::Assistant && s.provider == PROVIDER_STATE_NAME =>
            {
                s.request_context.as_ref()
            }
            (_, Some(c)) if c.provider == PROVIDER_STATE_NAME => c.request_context.as_ref(),
            _ => None,
        };
        let Some(raw) = raw.filter(|v| !v.is_null()) else {
            continue;
        };
        let cc: ConversationContext = match serde_json::from_value(raw.clone()) {
            Ok(cc) => cc,
            Err(e) => {
                tracing::debug!(index = i, error = %e, "Anthropic: ignoring malformed conversation context");
                continue;
            }
        };
        if cc.version != CONVERSATION_CONTEXT_VERSION {
            tracing::debug!(
                index = i,
                version = cc.version,
                "Anthropic: ignoring conversation context of another version"
            );
            continue;
        }
        if cc.baseline.is_some() {
            chain.baseline = cc.baseline;
            chain.records.clear();
        }
        if let Some(u) = cc.update.filter(|u| !u.is_empty()) {
            if msg.role == MessageRole::Assistant {
                chain.records.push((i, u));
            }
        }
    }
    chain
}

/// Go `conversationUpdateResult`: what the caller persists after the request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConversationUpdateResult {
    /// Goes on the assistant reply's `ProviderState`; `None` when this turn
    /// recorded nothing.
    pub request_context: Option<Value>,
    /// A fresh baseline for a compaction: the prefix as the model saw it,
    /// every recorded update folded in.
    pub compaction_context: Option<Value>,
    /// The change had no update form and the baseline restarted.
    pub reset: bool,
}

fn context_value(cc: &ConversationContext) -> Value {
    serde_json::to_value(cc).expect("conversation context serializes")
}

fn role(m: &Value) -> &str {
    m.get("role").and_then(Value::as_str).unwrap_or("")
}

/// Go `applyConversationUpdates`: rewrites `body`'s `system`, `tools`,
/// `output_config.effort` and `messages` and appends the betas the new
/// messages need. `transient` texts are this turn's reminders and require a
/// conversation ending with a user turn.
pub fn apply_conversation_updates(
    model: &str,
    body: &mut Map<String, Value>,
    betas: &mut Vec<String>,
    messages: &[Message],
    transient: Vec<String>,
) -> Result<ConversationUpdateResult> {
    let cur = snapshot_request(body)
        .map_err(|e| Error::Provider(format!("anthropic {CACHE_PRESERVING_UPDATES_OPT}: {e}")))?;
    let converted = array(body, "messages").to_vec();
    let tail_accepts_system = converted.last().is_some_and(|m| role(m) != "assistant");
    if !transient.is_empty() && !tail_accepts_system {
        return Err(Error::Provider(format!(
            "anthropic {CACHE_PRESERVING_UPDATES_OPT}: turn-scoped system messages require the conversation to end with a user turn"
        )));
    }

    let mut result = ConversationUpdateResult {
        compaction_context: Some(context_value(&ConversationContext {
            version: CONVERSATION_CONTEXT_VERSION,
            baseline: Some(cur.baseline()),
            update: None,
        })),
        ..Default::default()
    };

    let chain = load_conversation_chain(messages);
    let Some(baseline) = &chain.baseline else {
        start_baseline(body, betas, &cur, transient, &mut result);
        return Ok(result);
    };
    let mut reset = |reason: String, result: &mut ConversationUpdateResult| {
        tracing::warn!(%reason, "Anthropic: restarting the cached request prefix");
        result.reset = true;
        start_baseline(body, betas, &cur, transient.clone(), result);
    };

    let mut eff = match EffectiveState::new(baseline) {
        Ok(eff) => eff,
        Err(e) => {
            reset(e, &mut result);
            return Ok(result);
        }
    };
    let Some(inserts) = align_records(messages, &converted, &chain.records) else {
        reset(
            "recorded updates do not align with the converted history".into(),
            &mut result,
        );
        return Ok(result);
    };
    for (_, update) in &chain.records {
        // Records are model-agnostic except per-message effort: a session
        // switched to a model without it must not replay one.
        if !update.effort.is_empty() && !supports_per_message_effort(model) {
            reset(
                format!(
                    "recorded per-message effort {:?} on a model without per-message effort",
                    update.effort
                ),
                &mut result,
            );
            return Ok(result);
        }
        if let Err(e) = eff.apply(update) {
            reset(e, &mut result);
            return Ok(result);
        }
    }
    let mut update = match eff.plan(model, &cur) {
        Ok(u) => u,
        Err(reason) => {
            reset(reason, &mut result);
            return Ok(result);
        }
    };
    if update.has_content() && !tail_accepts_system {
        reset(
            "conversation does not end with a user turn".into(),
            &mut result,
        );
        return Ok(result);
    }
    update.transient = transient.clone();
    if let Err(e) = eff.apply(&update) {
        reset(e, &mut result);
        return Ok(result);
    }

    let mut out = Vec::with_capacity(converted.len() + chain.records.len() * 2 + 2);
    for (j, msg) in converted.into_iter().enumerate() {
        if let Some(ins) = inserts.get(&j) {
            out.extend(ins.iter().cloned());
        }
        out.push(msg);
    }
    out.extend(update.messages());
    body.insert("messages".into(), Value::Array(out));
    let declared: Vec<Value> = eff.declared.iter().map(|t| t.raw.clone()).collect();
    apply_baseline(body, betas, &eff.baseline, declared);
    if !update.is_empty() {
        result.request_context = Some(context_value(&ConversationContext {
            version: CONVERSATION_CONTEXT_VERSION,
            baseline: None,
            update: Some(update),
        }));
    }
    Ok(result)
}

/// Go `startBaseline`: the current request becomes the baseline (minus tool
/// cache_control), plus this turn's transient reminders.
fn start_baseline(
    body: &mut Map<String, Value>,
    betas: &mut Vec<String>,
    cur: &RequestSnapshot,
    transient: Vec<String>,
    result: &mut ConversationUpdateResult,
) {
    let mut cc = ConversationContext {
        version: CONVERSATION_CONTEXT_VERSION,
        baseline: Some(cur.baseline()),
        update: None,
    };
    if !transient.is_empty() {
        let update = UpdateRecord {
            transient,
            ..Default::default()
        };
        if let Some(Value::Array(msgs)) = body.get_mut("messages") {
            msgs.extend(update.messages());
        }
        cc.update = Some(update);
    }
    let baseline = cc.baseline.clone().unwrap_or_default();
    let declared = cur.tools.iter().map(|t| t.raw.clone()).collect();
    apply_baseline(body, betas, &baseline, declared);
    result.request_context = Some(context_value(&cc));
}

/// Go `applyBaseline`: installs the baseline prefix verbatim plus the betas
/// the messages need.
fn apply_baseline(
    body: &mut Map<String, Value>,
    betas: &mut Vec<String>,
    b: &RequestBaseline,
    declared: Vec<Value>,
) {
    if b.system.is_empty() {
        body.remove("system");
    } else {
        body.insert("system".into(), Value::Array(b.system.clone()));
    }
    if declared.is_empty() {
        body.remove("tools");
    } else {
        body.insert("tools".into(), Value::Array(declared));
    }
    let output_config = body
        .entry("output_config")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(oc) = output_config {
        if b.effort.is_empty() {
            oc.remove("effort");
        } else {
            oc.insert("effort".into(), Value::String(b.effort.clone()));
        }
        if oc.is_empty() {
            body.remove("output_config");
        }
    }
    append_conversation_betas(betas, array(body, "messages"));
}

/// Go `appendConversationBetas`: one beta per feature the system messages use.
fn append_conversation_betas(betas: &mut Vec<String>, messages: &[Value]) {
    let (mut tool_changes, mut effort, mut clear_at) = (false, false, false);
    for msg in messages.iter().filter(|m| role(m) == "system") {
        effort |= msg
            .pointer("/output_config/effort")
            .and_then(Value::as_str)
            .is_some_and(|e| !e.is_empty());
        clear_at |= msg
            .get("clear_at")
            .and_then(Value::as_str)
            .is_some_and(|c| !c.is_empty());
        tool_changes |= msg
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|blocks| {
                blocks.iter().any(|b| {
                    matches!(
                        b.get("type").and_then(Value::as_str),
                        Some("tool_addition" | "tool_removal")
                    )
                })
            });
    }
    for (beta, needed) in [
        (BETA_MID_CONVERSATION_TOOL_CHANGES, tool_changes),
        (BETA_MID_CONVERSATION_OUTPUT_CONFIG, effort),
        (BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT, clear_at),
    ] {
        if needed && !betas.iter().any(|b| b == beta) {
            betas.push(beta.to_owned());
        }
    }
}

/// Go `alignRecords`: maps each recorded update to the converted message it
/// precedes. Chat and converted assistant turns pair in order by their
/// visible content (text and tool_use ids); turns without any are left out
/// on both sides. `None` when the pairing fails or an insertion point does
/// not follow a user turn.
fn align_records(
    messages: &[Message],
    converted: &[Value],
    records: &[(usize, UpdateRecord)],
) -> Option<HashMap<usize, Vec<Value>>> {
    let mut inserts: HashMap<usize, Vec<Value>> = HashMap::new();
    if records.is_empty() {
        return Some(inserts);
    }
    let chat: Vec<(usize, String)> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == MessageRole::Assistant)
        .map(|(i, m)| (i, chat_fingerprint(m)))
        .filter(|(_, fp)| !fp.is_empty())
        .collect();
    let conv: Vec<(usize, String)> = converted
        .iter()
        .enumerate()
        .filter(|(_, m)| role(m) == "assistant")
        .map(|(j, m)| (j, converted_fingerprint(m)))
        .filter(|(_, fp)| !fp.is_empty())
        .collect();
    if chat.len() != conv.len() || chat.iter().zip(&conv).any(|(a, b)| a.1 != b.1) {
        return None;
    }
    let position: HashMap<usize, usize> = chat.iter().zip(&conv).map(|(a, b)| (a.0, b.0)).collect();
    for (index, update) in records {
        let j = *position.get(index)?;
        if j == 0 || role(&converted[j - 1]) == "assistant" {
            return None;
        }
        inserts.entry(j).or_default().extend(update.messages());
    }
    Some(inserts)
}

/// Go `chatFingerprint`: the text, then one tool_use id per call.
fn chat_fingerprint(msg: &Message) -> String {
    let mut s = msg.content.clone();
    for call in &msg.tool_calls {
        s.push('\0');
        s.push_str(&call.id);
    }
    s
}

/// Go `convertedFingerprint`.
fn converted_fingerprint(msg: &Value) -> String {
    let (mut text, mut ids) = (String::new(), String::new());
    for block in msg
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => text.push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
            Some("tool_use") => {
                ids.push('\0');
                ids.push_str(block.get("id").and_then(Value::as_str).unwrap_or(""));
            }
            _ => {}
        }
    }
    text + &ids
}

/// Go `withRequestContext`: a copy of `state` carrying `request_context`,
/// or a content-less state when the response produced none.
pub fn with_request_context(
    state: Option<ProviderState>,
    request_context: Option<&Value>,
) -> Option<ProviderState> {
    let Some(rc) = request_context else {
        return state;
    };
    let mut sealed = state.unwrap_or_else(|| ProviderState {
        provider: PROVIDER_STATE_NAME.into(),
        content: Value::Array(Vec::new()),
        ..Default::default()
    });
    sealed.request_context = Some(rc.clone());
    Some(sealed)
}

impl Client {
    /// Go `recordsConversationUpdates`: a request with an unstored message
    /// does not record (its baseline and updates could never be replayed).
    pub(crate) fn records_conversation_updates(&self, messages: &[Message]) -> bool {
        cache_preserving_updates_enabled(&self.cfg.model_config.provider_opts)
            && !has_unstored(messages)
    }

    /// Go `betaSystemContext`: the stable top-level system blocks and the
    /// turn-scoped reminder texts. Only system messages are ever
    /// turn-scoped, so untrusted content is never promoted to a reminder.
    pub(crate) fn beta_system_context(&self, messages: &[Message]) -> (Vec<Value>, Vec<String>) {
        if !self.records_conversation_updates(messages) {
            return (extract_system_blocks(messages), Vec::new());
        }
        // A structured-output retry can end on an assistant turn. Keep
        // reminders top-level there; a cache reset beats an invalid placement.
        if messages
            .iter()
            .rev()
            .find(|m| m.role != MessageRole::System)
            .is_some_and(|m| m.role == MessageRole::Assistant)
        {
            return (extract_system_blocks(messages), Vec::new());
        }
        let (scoped, stable): (Vec<Message>, Vec<Message>) = messages
            .iter()
            .filter(|m| m.role == MessageRole::System)
            .cloned()
            .partition(|m| m.turn_scoped);
        let transient = extract_system_blocks(&scoped)
            .iter()
            .map(|b| b["text"].as_str().unwrap_or("").to_owned())
            .collect();
        (extract_system_blocks(&stable), transient)
    }
}

#[cfg(test)]
pub(crate) mod tests;
