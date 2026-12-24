//! Types from `pkg/config/latest/types.go` (and stream_idle_timeout.go) whose
//! Go implementation has custom `UnmarshalYAML`/`MarshalYAML` — "flexible"
//! shapes such as bool-or-list, scalar-or-object, or flattened maps.
//!
//! Each `Deserialize` buffers into a `serde_yaml::Value`, mirrors the Go
//! branch order, and decodes struct branches through [`strict::from_value`] so
//! unknown keys are still rejected.

use std::collections::BTreeMap;

use serde::de::{DeserializeOwned, Error as DeError};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_yaml::Value as YValue;

use super::types::{
    AgentConfig, HookDefinition, HookMatcherConfig, InlineSkill, ModelConfig, RAGConfig, Toolset,
};
use crate::godur::GoDuration;
use crate::strict;
use ruagent_support::effort;

fn yvalue<'de, D: Deserializer<'de>>(d: D) -> Result<YValue, D::Error> {
    YValue::deserialize(d)
}

fn strict_de<T: DeserializeOwned, E: DeError>(v: YValue) -> Result<T, E> {
    strict::from_value_de(v)
}

/// Integer view of a YAML scalar (Go `unmarshal(&n)` with an int target).
fn as_int(v: &YValue) -> Option<i64> {
    match v {
        YValue::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// SafetyMode

/// Declarative safety-mode default (`runtime.safety`, `agents.<n>.safety`).
/// Only the four canonical session modes are valid in config files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SafetyMode(pub String);

impl SafetyMode {
    /// Prompts on every tool call.
    pub const STRICT: &'static str = "strict";
    /// Auto-approves classifier-safe calls only.
    pub const BALANCED: &'static str = "balanced";
    /// Auto-approves classifier-safe calls and denies everything else.
    pub const RESTRICTED: &'static str = "restricted";
    /// Auto-approves every call (legacy yolo).
    pub const AUTONOMOUS: &'static str = "autonomous";

    pub fn new(s: impl Into<String>) -> Self {
        SafetyMode(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Accepts the four canonical modes and empty (unset).
    pub fn validate(&self) -> Result<(), String> {
        match self.0.as_str() {
            "" | Self::STRICT | Self::BALANCED | Self::RESTRICTED | Self::AUTONOMOUS => Ok(()),
            other => Err(format!(
                "invalid safety mode {other:?} (valid: strict, balanced, restricted, autonomous)"
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Duration

/// Go `latest.Duration`: a duration written as a Go duration string ("1m",
/// "2h30m") or an integer number of seconds. Zero marshals as "".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration(pub GoDuration);

impl Duration {
    pub const fn from_secs(s: i64) -> Self {
        Duration(GoDuration::from_secs(s))
    }

    pub fn duration(&self) -> GoDuration {
        self.0
    }

    pub fn is_zero(&self) -> bool {
        self.0.is_zero()
    }
}

impl std::ops::Deref for Duration {
    type Target = GoDuration;
    fn deref(&self) -> &GoDuration {
        &self.0
    }
}

impl std::fmt::Display for Duration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for Duration {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.is_zero() {
            s.serialize_str("")
        } else {
            s.serialize_str(&self.0.to_string())
        }
    }
}

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match yvalue(d)? {
            YValue::String(s) if s.is_empty() => Ok(Duration::default()),
            YValue::String(s) => GoDuration::parse(&s)
                .map(Duration)
                .map_err(|e| D::Error::custom(format!("invalid duration format {s:?}: {e}"))),
            v => match as_int(&v) {
                Some(secs) => Ok(Duration::from_secs(secs)),
                None => Err(D::Error::custom(format!(
                    "cannot unmarshal {} into Go value of type string",
                    crate::types::go_type_name(&v)
                ))),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// StreamIdleTimeout

/// A positive duration, or `-1` to disable the stream idle timer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamIdleTimeout(pub GoDuration);

impl StreamIdleTimeout {
    pub const DISABLED: GoDuration = GoDuration::from_nanos(-1);
    const ERR: &'static str = "must be a positive duration or integer -1 to disable";

    pub fn disabled() -> Self {
        StreamIdleTimeout(Self::DISABLED)
    }

    pub fn is_disabled(&self) -> bool {
        self.0 == Self::DISABLED
    }

    /// Go `(*StreamIdleTimeout).Validate` (nil receivers are valid).
    pub fn validate(this: Option<&Self>) -> Result<(), String> {
        match this {
            Some(d) if d.0 != Self::DISABLED && d.0.nanos() <= 0 => Err(Self::ERR.into()),
            _ => Ok(()),
        }
    }

    fn parse(s: &str) -> Result<Self, String> {
        let v = GoDuration::parse(s).map_err(|e| format!("invalid duration {s:?}: {e}"))?;
        if v.nanos() <= 0 {
            return Err(Self::ERR.into());
        }
        Ok(StreamIdleTimeout(v))
    }
}

impl Serialize for StreamIdleTimeout {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        StreamIdleTimeout::validate(Some(self)).map_err(serde::ser::Error::custom)?;
        if self.is_disabled() {
            s.serialize_i64(-1)
        } else {
            s.serialize_str(&self.0.to_string())
        }
    }
}

impl<'de> Deserialize<'de> for StreamIdleTimeout {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = yvalue(d)?;
        if let Some(n) = as_int(&v) {
            return if n == -1 {
                Ok(Self::disabled())
            } else {
                Err(D::Error::custom(Self::ERR))
            };
        }
        match v {
            YValue::String(s) => Self::parse(&s).map_err(D::Error::custom),
            _ => Err(D::Error::custom(Self::ERR)),
        }
    }
}

// ---------------------------------------------------------------------------
// InstructionFiles

/// One or more instruction file paths: a string or a list of strings. Empty
/// entries are dropped; a single path marshals back as a scalar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionFiles(pub Vec<String>);

impl InstructionFiles {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    fn non_empty<I: IntoIterator<Item = String>>(paths: I) -> Self {
        InstructionFiles(paths.into_iter().filter(|p| !p.is_empty()).collect())
    }
}

impl Serialize for InstructionFiles {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0.as_slice() {
            [] => s.serialize_none(),
            [one] => s.serialize_str(one),
            many => many.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for InstructionFiles {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        const ERR: &str = "instruction_file must be a string or a list of strings";
        match yvalue(d)? {
            YValue::String(s) => Ok(Self::non_empty([s])),
            YValue::Null => Ok(Self::default()),
            YValue::Sequence(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        YValue::String(s) => out.push(s),
                        _ => return Err(D::Error::custom(ERR)),
                    }
                }
                Ok(Self::non_empty(out))
            }
            _ => Err(D::Error::custom(ERR)),
        }
    }
}

// ---------------------------------------------------------------------------
// Agents

/// Agents in declaration order. YAML/JSON form is a mapping keyed by agent
/// name (Go `latest.Agents` with its ordered `yaml.MapSlice` decoding).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Agents(pub Vec<AgentConfig>);

impl Agents {
    /// Go `Agents.First`; panics when empty like Go.
    pub fn first(&self) -> &AgentConfig {
        self.0.first().expect("no agents configured")
    }

    pub fn lookup(&self, name: &str) -> Option<&AgentConfig> {
        self.0.iter().find(|a| a.name == name)
    }

    pub fn lookup_mut(&mut self, name: &str) -> Option<&mut AgentConfig> {
        self.0.iter_mut().find(|a| a.name == name)
    }

    /// Go `Agents.Update`: applies `f` to the named agent; false when absent.
    pub fn update(&mut self, name: &str, f: impl FnOnce(&mut AgentConfig)) -> bool {
        match self.lookup_mut(name) {
            Some(a) => {
                f(a);
                true
            }
            None => false,
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|a| a.name.as_str())
    }
}

impl std::ops::Deref for Agents {
    type Target = Vec<AgentConfig>;
    fn deref(&self) -> &Vec<AgentConfig> {
        &self.0
    }
}

impl std::ops::DerefMut for Agents {
    fn deref_mut(&mut self) -> &mut Vec<AgentConfig> {
        &mut self.0
    }
}

impl From<Vec<AgentConfig>> for Agents {
    fn from(v: Vec<AgentConfig>) -> Self {
        Agents(v)
    }
}

impl Serialize for Agents {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for a in &self.0 {
            m.serialize_entry(&a.name, a)?;
        }
        m.end()
    }
}

/// Go `joinInstructionList`: `instruction: [a, b]` becomes "a\n\nb".
pub(crate) fn join_instruction_list(fields: &mut YValue) -> Result<(), String> {
    let YValue::Mapping(m) = fields else {
        return Ok(());
    };
    let Some(YValue::Sequence(list)) = m.get("instruction") else {
        return Ok(());
    };
    let mut parts = Vec::with_capacity(list.len());
    for v in list {
        match v {
            YValue::String(s) => parts.push(s.as_str()),
            _ => return Err("instruction must be a string or a list of strings".into()),
        }
    }
    let joined = parts.join("\n\n");
    m.insert(YValue::from("instruction"), YValue::String(joined));
    Ok(())
}

impl<'de> Deserialize<'de> for Agents {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let items = match yvalue(d)? {
            YValue::Null => return Ok(Agents::default()),
            YValue::Mapping(m) => m,
            other => {
                return Err(D::Error::custom(format!(
                    "agents must be a mapping of agent names, got {}",
                    crate::types::go_type_name(&other)
                )))
            }
        };
        let mut agents = Vec::with_capacity(items.len());
        for (k, mut v) in items {
            let YValue::String(name) = k else {
                return Err(D::Error::custom("agent name must be a string"));
            };
            join_instruction_list(&mut v)
                .map_err(|e| D::Error::custom(format!("agent {name}: {e}")))?;
            if v.is_null() {
                v = YValue::Mapping(Default::default());
            }
            let mut agent: AgentConfig = strict::from_value(v).map_err(|e| {
                D::Error::custom(format!("failed to unmarshal agent config for {name}: {e}"))
            })?;
            agent.name = name;
            agents.push(agent);
        }
        Ok(Agents(agents))
    }
}

// ---------------------------------------------------------------------------
// MCPToolset / RAGToolset

/// A reusable MCP server definition from the top-level `mcps` section. The
/// type is implicit (always "mcp").
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct MCPToolset(pub Toolset);

impl std::ops::Deref for MCPToolset {
    type Target = Toolset;
    fn deref(&self) -> &Toolset {
        &self.0
    }
}

impl std::ops::DerefMut for MCPToolset {
    fn deref_mut(&mut self) -> &mut Toolset {
        &mut self.0
    }
}

impl<'de> Deserialize<'de> for MCPToolset {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut ts: Toolset = strict_de(yvalue(d)?)?;
        ts.r#type = "mcp".into();
        ts.validate().map_err(D::Error::custom)?;
        Ok(MCPToolset(ts))
    }
}

/// A reusable RAG source from the top-level `rag` section. RAG config fields
/// are written flat alongside the toolset fields (instruction, tools, name, defer).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RAGToolset(pub Toolset);

impl std::ops::Deref for RAGToolset {
    type Target = Toolset;
    fn deref(&self) -> &Toolset {
        &self.0
    }
}

impl std::ops::DerefMut for RAGToolset {
    fn deref_mut(&mut self) -> &mut Toolset {
        &mut self.0
    }
}

impl Serialize for RAGToolset {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let r = &self.0;
        let mut m = BTreeMap::<&str, serde_json::Value>::new();
        let j = |v: &dyn erased::Ser| v.to_json();
        if !r.instruction.is_empty() {
            m.insert("instruction", j(&r.instruction));
        }
        if !r.tools.is_empty() {
            m.insert("tools", j(&r.tools));
        }
        if !r.name.is_empty() {
            m.insert("name", j(&r.name));
        }
        if !r.defer.is_empty() {
            m.insert("defer", j(&r.defer));
        }
        if let Some(cfg) = &r.rag_config {
            m.insert("tool", j(&cfg.tool));
            if !cfg.docs.is_empty() {
                m.insert("docs", j(&cfg.docs));
            }
            if let Some(v) = cfg.respect_vcs {
                m.insert("respect_vcs", j(&v));
            }
            if let Some(t) = &cfg.indexing_timeout {
                // Go writes Duration.String() here, so an explicit 0 stays "0s".
                m.insert("indexing_timeout", j(&t.0.to_string()));
            }
            if !cfg.strategies.is_empty() {
                m.insert("strategies", j(&cfg.strategies));
            }
            m.insert("results", j(&cfg.results));
        }
        m.serialize(s)
    }
}

mod erased {
    pub trait Ser {
        fn to_json(&self) -> serde_json::Value;
    }
    impl<T: serde::Serialize> Ser for T {
        fn to_json(&self) -> serde_json::Value {
            serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
        }
    }
}

impl<'de> Deserialize<'de> for RAGToolset {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = yvalue(d)?;
        let mut raw = match v {
            YValue::Mapping(m) => m,
            YValue::Null => Default::default(),
            other => {
                return Err(D::Error::custom(format!(
                    "rag entry must be a mapping, got {}",
                    crate::types::go_type_name(&other)
                )))
            }
        };
        let mut tf = Toolset {
            r#type: "rag".into(),
            ..Default::default()
        };
        if let Some(YValue::String(s)) = raw.remove("instruction") {
            tf.instruction = s;
        }
        if let Some(YValue::String(s)) = raw.remove("name") {
            tf.name = s;
        }
        if let Some(YValue::Sequence(items)) = raw.remove("tools") {
            tf.tools = items
                .into_iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect();
        }
        if let Some(dv) = raw.remove("defer") {
            tf.defer = strict::lenient(|| strict::from_value(dv)).unwrap_or_default();
        }
        let cfg: RAGConfig = strict_de(YValue::Mapping(raw))?;
        tf.rag_config = Some(cfg);
        Ok(RAGToolset(tf))
    }
}

// ---------------------------------------------------------------------------
// SkillsConfig

pub const SKILL_SOURCE_LOCAL: &str = "local";

const ERR_SKILLS_FORMAT: &str =
    "skills must be a boolean or a list of skill sources, names, and/or inline skill definitions";

/// Skill discovery sources, name filters and inline definitions. YAML accepts
/// `true`/`false` or a list mixing sources ("local", URLs), names and inline
/// skill mappings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkillsConfig {
    /// Where to load skills from: "local" and/or HTTP(S) URLs.
    pub sources: Vec<String>,
    /// Optional name filter over loaded skills.
    pub include: Vec<String>,
    /// Skills defined directly in the agent config.
    pub inline: Vec<InlineSkill>,
}

fn is_remote_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn is_skill_source(item: &str) -> bool {
    item == SKILL_SOURCE_LOCAL || is_remote_url(item)
}

impl SkillsConfig {
    pub fn enabled(&self) -> bool {
        !self.sources.is_empty() || !self.inline.is_empty()
    }

    pub fn has_local(&self) -> bool {
        self.sources.iter().any(|s| s == SKILL_SOURCE_LOCAL)
    }

    pub fn remote_urls(&self) -> Vec<String> {
        self.sources
            .iter()
            .filter(|s| is_remote_url(s))
            .cloned()
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty() && self.include.is_empty() && self.inline.is_empty()
    }

    pub fn set_from_bool(&mut self, b: bool) {
        self.include.clear();
        self.inline.clear();
        self.sources = if b {
            vec![SKILL_SOURCE_LOCAL.into()]
        } else {
            Vec::new()
        };
    }

    fn set_from_list(&mut self, items: Vec<SkillListItem>) {
        *self = SkillsConfig::default();
        for item in items {
            match item {
                SkillListItem::Inline(s) => self.inline.push(*s),
                SkillListItem::Str(s) if is_skill_source(&s) => self.sources.push(s),
                SkillListItem::Str(s) => self.include.push(s),
            }
        }
        if self.sources.is_empty() && !self.include.is_empty() {
            self.sources = vec![SKILL_SOURCE_LOCAL.into()];
        }
    }

    fn marshal_value(&self) -> serde_json::Value {
        use serde_json::Value as J;
        if self.is_empty() {
            return J::Bool(false);
        }
        if self.include.is_empty() && self.inline.is_empty() && self.sources == [SKILL_SOURCE_LOCAL]
        {
            return J::Bool(true);
        }
        let mut sources: &[String] = &self.sources;
        if !self.include.is_empty() && self.sources == [SKILL_SOURCE_LOCAL] {
            sources = &[];
        }
        let mut out: Vec<J> = Vec::new();
        out.extend(sources.iter().cloned().map(J::String));
        out.extend(self.include.iter().cloned().map(J::String));
        out.extend(
            self.inline
                .iter()
                .map(|i| serde_json::to_value(i).unwrap_or(J::Null)),
        );
        J::Array(out)
    }
}

enum SkillListItem {
    Str(String),
    Inline(Box<InlineSkill>),
}

impl Serialize for SkillsConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.marshal_value().serialize(s)
    }
}

impl<'de> Deserialize<'de> for SkillsConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut out = SkillsConfig::default();
        match yvalue(d)? {
            YValue::Bool(b) => out.set_from_bool(b),
            YValue::Null => out.set_from_bool(false),
            YValue::Sequence(items) => {
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        YValue::String(s) => parsed.push(SkillListItem::Str(s)),
                        m @ YValue::Mapping(_) => {
                            let inline: InlineSkill = strict::from_value(m).map_err(|e| {
                                D::Error::custom(format!("invalid inline skill: {e}"))
                            })?;
                            parsed.push(SkillListItem::Inline(Box::new(inline)));
                        }
                        _ => return Err(D::Error::custom(ERR_SKILLS_FORMAT)),
                    }
                }
                out.set_from_list(parsed);
            }
            _ => return Err(D::Error::custom(ERR_SKILLS_FORMAT)),
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// FlexibleModelConfig

/// A model given either as a "provider/model" shorthand or a full definition.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlexibleModelConfig(pub ModelConfig);

impl FlexibleModelConfig {
    fn is_shorthand_only(&self) -> bool {
        let m = &self.0;
        let bare = ModelConfig {
            provider: m.provider.clone(),
            model: m.model.clone(),
            ..Default::default()
        };
        // name/display_model are not serialized, so they don't count.
        let mut cmp = m.clone();
        cmp.name.clear();
        cmp.display_model.clear();
        cmp == bare
    }
}

impl std::ops::Deref for FlexibleModelConfig {
    type Target = ModelConfig;
    fn deref(&self) -> &ModelConfig {
        &self.0
    }
}

impl Serialize for FlexibleModelConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.is_shorthand_only() {
            s.serialize_str(&format!("{}/{}", self.0.provider, self.0.model))
        } else {
            self.0.serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for FlexibleModelConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = yvalue(d)?;
        if let YValue::String(s) = &v {
            if !s.is_empty() {
                let parsed = super::parse_model_ref(s).map_err(|_| {
                    D::Error::custom(format!(
                        "invalid model shorthand {s:?}: expected format 'provider/model'"
                    ))
                })?;
                return Ok(FlexibleModelConfig(parsed));
            }
        }
        Ok(FlexibleModelConfig(strict_de(v)?))
    }
}

// ---------------------------------------------------------------------------
// DeferConfig

/// Which tools are deferred: `true` (all), or a list of tool names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeferConfig {
    /// All tools are deferred.
    pub defer_all: bool,
    /// Specific tool names to defer (ignored when `defer_all`).
    pub tools: Vec<String>,
}

impl DeferConfig {
    pub fn is_empty(&self) -> bool {
        !self.defer_all && self.tools.is_empty()
    }
}

impl Serialize for DeferConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.defer_all {
            s.serialize_bool(true)
        } else if self.tools.is_empty() {
            s.serialize_bool(false)
        } else {
            self.tools.serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for DeferConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Go silently ignores any other shape.
        Ok(match yvalue(d)? {
            YValue::Bool(b) => DeferConfig {
                defer_all: b,
                tools: Vec::new(),
            },
            YValue::Sequence(items) if items.iter().all(YValue::is_string) => DeferConfig {
                defer_all: false,
                tools: items
                    .into_iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect(),
            },
            _ => DeferConfig::default(),
        })
    }
}

// ---------------------------------------------------------------------------
// ThinkingBudget

/// Reasoning budget: an integer token count or an effort level string (see
/// [`effort::valid_names`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkingBudget {
    /// Effort level (e.g. "medium", "adaptive/high"); takes precedence over tokens.
    pub effort: String,
    /// Explicit token budget.
    pub tokens: i64,
}

impl ThinkingBudget {
    pub fn tokens(n: i64) -> Self {
        ThinkingBudget {
            effort: String::new(),
            tokens: n,
        }
    }

    pub fn effort(e: impl Into<String>) -> Self {
        ThinkingBudget {
            effort: e.into(),
            tokens: 0,
        }
    }

    /// Thinking is explicitly off: zero tokens with no effort, or effort "none".
    pub fn is_disabled(&self) -> bool {
        (self.tokens == 0 && self.effort.is_empty()) || self.effort.eq_ignore_ascii_case("none")
    }

    pub fn is_adaptive(&self) -> bool {
        let norm = self.effort.trim().to_lowercase();
        norm == "adaptive" || norm.starts_with("adaptive/")
    }

    pub fn effort_level(&self) -> Option<effort::Level> {
        effort::parse(&self.effort)
    }

    /// For adaptive budgets, the effort ("high" when unspecified).
    pub fn adaptive_effort(&self) -> Option<String> {
        if !self.is_adaptive() {
            return None;
        }
        let norm = self.effort.trim().to_lowercase();
        match norm.strip_prefix("adaptive/") {
            Some(after) if !after.is_empty() => Some(after.to_string()),
            _ => Some("high".into()),
        }
    }

    /// Token budget an effort level maps to (Bedrock table).
    pub fn effort_tokens(&self) -> Option<i64> {
        self.effort_level().and_then(effort::bedrock_tokens)
    }
}

impl Serialize for ThinkingBudget {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if !self.effort.is_empty() {
            s.serialize_str(&self.effort)
        } else {
            s.serialize_i64(self.tokens)
        }
    }
}

impl<'de> Deserialize<'de> for ThinkingBudget {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = yvalue(d)?;
        if let Some(n) = as_int(&v) {
            return Ok(ThinkingBudget::tokens(n));
        }
        match v {
            YValue::String(s) => {
                if !effort::is_valid(&s) {
                    return Err(D::Error::custom(format!(
                        "invalid thinking_budget effort {s:?}: must be one of {}",
                        effort::valid_names()
                    )));
                }
                Ok(ThinkingBudget::effort(s))
            }
            // Go leaves the zero value for any other shape.
            _ => Ok(ThinkingBudget::default()),
        }
    }
}

// ---------------------------------------------------------------------------
// TaskBudget

/// Total tokens a model may spend across an agentic task (Anthropic
/// `output_config.task_budget`). An integer or `{type: tokens, total: N}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskBudget {
    pub r#type: String,
    pub total: i64,
}

impl TaskBudget {
    pub fn is_zero(this: Option<&Self>) -> bool {
        this.is_none_or(|t| t.total <= 0)
    }

    /// The wire form `{type, total}`, or None when unset.
    pub fn as_map(&self) -> Option<serde_json::Map<String, serde_json::Value>> {
        if self.total <= 0 {
            return None;
        }
        let typ = if self.r#type.is_empty() {
            "tokens"
        } else {
            &self.r#type
        };
        let mut m = serde_json::Map::new();
        m.insert("type".into(), typ.into());
        m.insert("total".into(), self.total.into());
        Some(m)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.total < 0 {
            return Err(format!(
                "task_budget.total must be non-negative, got {}",
                self.total
            ));
        }
        if !self.r#type.is_empty() && self.r#type != "tokens" {
            return Err(format!(
                "task_budget.type {:?} is not supported (only \"tokens\")",
                self.r#type
            ));
        }
        Ok(())
    }
}

impl Serialize for TaskBudget {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.r#type.is_empty() || self.r#type == "tokens" {
            return s.serialize_i64(self.total);
        }
        let mut m = s.serialize_map(Some(2))?;
        m.serialize_entry("type", &self.r#type)?;
        m.serialize_entry("total", &self.total)?;
        m.end()
    }
}

impl<'de> Deserialize<'de> for TaskBudget {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = yvalue(d)?;
        let t = if let Some(n) = as_int(&v) {
            TaskBudget {
                r#type: "tokens".into(),
                total: n,
            }
        } else {
            #[derive(Deserialize)]
            struct Raw {
                #[serde(default)]
                r#type: String,
                #[serde(default)]
                total: i64,
            }
            let raw: Raw = strict::from_value(v).map_err(|_| {
                D::Error::custom("task_budget must be an integer or a {type,total} object")
            })?;
            TaskBudget {
                r#type: raw.r#type,
                total: raw.total,
            }
        };
        t.validate().map_err(D::Error::custom)?;
        Ok(t)
    }
}

// ---------------------------------------------------------------------------
// RAG

pub(crate) fn default_rag_results_config() -> RAGResultsConfig {
    RAGResultsConfig {
        limit: 15,
        deduplicate: true,
        ..Default::default()
    }
}

/// Default indexing timeout when `indexing_timeout` is omitted.
pub const DEFAULT_RAG_INDEXING_TIMEOUT: GoDuration = GoDuration::from_secs(30 * 60);

/// Path to the strategy's sqlite database (Go stores an opaque value that
/// must be a string).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RAGDatabaseConfig {
    value: Option<String>,
}

impl RAGDatabaseConfig {
    pub fn new(path: impl Into<String>) -> Self {
        RAGDatabaseConfig {
            value: Some(path.into()),
        }
    }

    pub fn as_string(&self) -> &str {
        self.value.as_deref().unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_none()
    }
}

impl Serialize for RAGDatabaseConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(s)
    }
}

impl<'de> Deserialize<'de> for RAGDatabaseConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match yvalue(d)? {
            YValue::String(s) => Ok(RAGDatabaseConfig::new(s)),
            _ => Err(D::Error::custom(
                "database must be a string path to a sqlite database",
            )),
        }
    }
}

/// Document chunking parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RAGChunkingConfig {
    #[serde(default, skip_serializing_if = "super::types::is_zero")]
    pub size: i64,
    #[serde(default, skip_serializing_if = "super::types::is_zero")]
    pub overlap: i64,
    #[serde(default, skip_serializing_if = "super::types::is_false")]
    pub respect_word_boundaries: bool,
    /// Use AST-aware chunking for source files when available.
    #[serde(default, skip_serializing_if = "super::types::is_false")]
    pub code_aware: bool,
}

/// Retrieval results shaping. Omitted fields take Go's YAML defaults
/// (limit 15, deduplicate true).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawRAGResultsConfig")]
pub struct RAGResultsConfig {
    /// Maximum number of results to return (top K).
    #[serde(default, skip_serializing_if = "super::types::is_zero")]
    pub limit: i64,
    /// How to combine results from multiple strategies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fusion: Option<super::types::RAGFusionConfig>,
    /// Optional reranking configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reranking: Option<RAGRerankingConfig>,
    /// Remove duplicate documents across strategies.
    #[serde(default, skip_serializing_if = "super::types::is_false")]
    pub deduplicate: bool,
    /// Include relevance scores in results.
    #[serde(default, skip_serializing_if = "super::types::is_false")]
    pub include_score: bool,
    /// Return full document content instead of matched chunks.
    #[serde(default, skip_serializing_if = "super::types::is_false")]
    pub return_full_content: bool,
}

#[allow(clippy::derivable_impls)]
impl Default for RAGResultsConfig {
    fn default() -> Self {
        // Go zero value (used for RAGConfig{} literals); YAML decoding applies
        // default_rag_results_config instead.
        RAGResultsConfig {
            limit: 0,
            fusion: None,
            reranking: None,
            deduplicate: false,
            include_score: false,
            return_full_content: false,
        }
    }
}

#[derive(Deserialize)]
struct RawRAGResultsConfig {
    #[serde(default)]
    limit: i64,
    #[serde(default)]
    fusion: Option<super::types::RAGFusionConfig>,
    #[serde(default)]
    reranking: Option<RAGRerankingConfig>,
    #[serde(default)]
    deduplicate: Option<bool>,
    #[serde(default)]
    include_score: Option<bool>,
    #[serde(default)]
    return_full_content: Option<bool>,
}

impl From<RawRAGResultsConfig> for RAGResultsConfig {
    fn from(raw: RawRAGResultsConfig) -> Self {
        let mut r = default_rag_results_config();
        if raw.limit != 0 {
            r.limit = raw.limit;
        }
        r.fusion = raw.fusion;
        r.reranking = raw.reranking;
        if let Some(v) = raw.deduplicate {
            r.deduplicate = v;
        }
        if let Some(v) = raw.include_score {
            r.include_score = v;
        }
        if let Some(v) = raw.return_full_content {
            r.return_full_content = v;
        }
        r
    }
}

fn default_rerank_threshold() -> f64 {
    0.5
}

/// Optional reranking of retrieved results.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RAGRerankingConfig {
    /// Model reference for reranking.
    #[serde(default)]
    pub model: String,
    /// Only rerank the top K results (0 = all).
    #[serde(default, skip_serializing_if = "super::types::is_zero")]
    pub top_k: i64,
    /// Minimum score after reranking (default 0.5).
    #[serde(
        default = "default_rerank_threshold",
        skip_serializing_if = "super::types::is_zero"
    )]
    pub threshold: f64,
    /// Domain-specific relevance criteria to guide scoring.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub criteria: String,
}

/// One retrieval strategy (chunked-embeddings, bm25, …). Known keys are
/// typed; every other key is kept in `params` and written back flat.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RAGStrategyConfig {
    pub r#type: String,
    pub docs: Vec<String>,
    pub database: RAGDatabaseConfig,
    pub chunking: RAGChunkingConfig,
    pub limit: i64,
    pub params: BTreeMap<String, serde_json::Value>,
}

/// Go `parseRAGStrategyLimit`.
fn parse_rag_strategy_limit(v: &YValue) -> Result<i64, String> {
    let shown = match v {
        YValue::Null => return Ok(0),
        YValue::Number(n) => {
            if let Some(i) = n
                .as_i64()
                .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            {
                if i >= 1 {
                    return Ok(i);
                }
                i.to_string()
            } else if n.is_f64() {
                "a decimal number".to_string()
            } else {
                n.to_string()
            }
        }
        YValue::String(s) => format!("{s:?}"),
        other => serde_yaml::to_string(other)
            .unwrap_or_default()
            .trim()
            .to_string(),
    };
    Err(format!(
        "limit must be an integer of at least 1, got {shown}"
    ))
}

fn coerce_to_int(v: &YValue) -> i64 {
    match v {
        YValue::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

impl<'de> Deserialize<'de> for RAGStrategyConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut raw = match yvalue(d)? {
            YValue::Mapping(m) => m,
            other => {
                return Err(D::Error::custom(format!(
                    "strategy must be a mapping, got {}",
                    crate::types::go_type_name(&other)
                )))
            }
        };
        let mut s = RAGStrategyConfig::default();
        if let Some(YValue::String(t)) = raw.get("type").cloned() {
            s.r#type = t;
            raw.remove("type");
        }
        if let Some(YValue::Sequence(docs)) = raw.get("docs").cloned() {
            s.docs = docs
                .iter()
                .map(|d| d.as_str().unwrap_or_default().to_string())
                .collect();
            raw.remove("docs");
        }
        if let Some(YValue::String(p)) = raw.remove("database") {
            s.database = RAGDatabaseConfig::new(p);
        }
        {
            if let Some(YValue::Mapping(m)) = raw.remove("chunking") {
                if let Some(v) = m.get("size") {
                    s.chunking.size = coerce_to_int(v);
                }
                if let Some(v) = m.get("overlap") {
                    s.chunking.overlap = coerce_to_int(v);
                }
                if let Some(YValue::Bool(b)) = m.get("respect_word_boundaries") {
                    s.chunking.respect_word_boundaries = *b;
                }
                if let Some(YValue::Bool(b)) = m.get("code_aware") {
                    s.chunking.code_aware = *b;
                }
            }
        }
        if let Some(limit) = raw.remove("limit") {
            s.limit = parse_rag_strategy_limit(&limit).map_err(D::Error::custom)?;
        }
        for (k, v) in raw {
            let key = k.as_str().map(str::to_string).unwrap_or_else(|| {
                serde_yaml::to_string(&k)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            });
            let jv: serde_json::Value = serde_yaml::from_value(v).map_err(D::Error::custom)?;
            s.params.insert(key, jv);
        }
        Ok(s)
    }
}

impl Serialize for RAGStrategyConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = BTreeMap::<String, serde_json::Value>::new();
        if !self.r#type.is_empty() {
            m.insert("type".into(), self.r#type.clone().into());
        }
        if !self.docs.is_empty() {
            m.insert(
                "docs".into(),
                serde_json::to_value(&self.docs).unwrap_or_default(),
            );
        }
        if !self.database.is_empty() {
            m.insert("database".into(), self.database.as_string().into());
        }
        let c = &self.chunking;
        if c.size > 0 || c.overlap > 0 || c.respect_word_boundaries {
            m.insert(
                "chunking".into(),
                serde_json::to_value(c).unwrap_or_default(),
            );
        }
        if self.limit > 0 {
            m.insert("limit".into(), self.limit.into());
        }
        for (k, v) in &self.params {
            m.insert(k.clone(), v.clone());
        }
        m.serialize(s)
    }
}

// ---------------------------------------------------------------------------
// Hooks

/// A hook event's hooks: a single hook or a list of hooks.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct HookDefinitions(pub Vec<HookDefinition>);

/// A tool-matched hook event's matchers: a single matcher or a list.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct HookMatcherConfigs(pub Vec<HookMatcherConfig>);

macro_rules! list_or_one {
    ($ty:ident, $item:ty, $err:literal) => {
        impl $ty {
            pub fn is_empty(&self) -> bool {
                self.0.is_empty()
            }
            pub fn len(&self) -> usize {
                self.0.len()
            }
        }
        impl std::ops::Deref for $ty {
            type Target = Vec<$item>;
            fn deref(&self) -> &Vec<$item> {
                &self.0
            }
        }
        impl std::ops::DerefMut for $ty {
            fn deref_mut(&mut self) -> &mut Vec<$item> {
                &mut self.0
            }
        }
        impl From<Vec<$item>> for $ty {
            fn from(v: Vec<$item>) -> Self {
                $ty(v)
            }
        }
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let v = yvalue(d)?;
                if v.is_null() {
                    return Ok($ty::default());
                }
                if let Ok(many) = strict::from_value::<Vec<$item>>(v.clone()) {
                    return Ok($ty(many));
                }
                match strict::from_value::<$item>(v) {
                    Ok(one) => Ok($ty(vec![one])),
                    Err(_) => Err(D::Error::custom($err)),
                }
            }
        }
    };
}

list_or_one!(
    HookDefinitions,
    HookDefinition,
    "hook event must be a hook or a list of hooks"
);
list_or_one!(
    HookMatcherConfigs,
    HookMatcherConfig,
    "hook event must be a matcher or a list of matchers"
);
