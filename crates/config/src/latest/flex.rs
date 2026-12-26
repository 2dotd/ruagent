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

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::types::{BudgetConfig, Config};
    use serde_json::Value;
    use std::collections::BTreeMap;

    // ------------------------------------------------------------------
    // Budget YAML decoding (Go pkg/config/latest/budget_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestBudgetParsesDurationFromYAML.
    #[test]
    fn budget_parses_duration_from_yaml() {
        let src = "\
agents:
  root:
    model: openai/gpt-4o
    description: d
    instruction: i
budget:
  max_cost: 0.50
  max_tokens: 100000
  max_time: 10m
";
        let cfg: Config = crate::strict::from_slice(src.as_bytes()).expect("parse");
        let b = cfg.budget.as_ref().expect("budget");
        assert!((b.max_cost - 0.50).abs() < 1e-9, "{}", b.max_cost);
        assert_eq!(b.max_tokens, 100000);
        assert_eq!(b.max_time.duration(), GoDuration::from_secs(10 * 60));
        assert!(!BudgetConfig::is_zero(cfg.budget.as_ref()));
    }

    /// Port of Go TestBudgetAbsentIsUnbudgeted: a nil budget reads as inert,
    /// not as a zero ceiling.
    #[test]
    fn budget_absent_is_unbudgeted() {
        let src = "\
agents:
  root:
    model: openai/gpt-4o
    description: d
    instruction: i
";
        let cfg: Config = crate::strict::from_slice(src.as_bytes()).expect("parse");
        assert!(cfg.budget.is_none());
        assert!(
            BudgetConfig::is_zero(cfg.budget.as_ref()),
            "a nil budget must read as inert, not as a zero ceiling"
        );
    }

    /// Port of Go TestNamedBudgetsParseAndBind.
    #[test]
    fn named_budgets_parse_and_bind() {
        let src = "\
budgets:
  tight:
    max_cost: 0.10
  roomy:
    max_tokens: 1000000
    max_time: 30m
agents:
  root:
    model: openai/gpt-4o
    description: d
    instruction: i
    budgets: [tight]
  developer:
    model: openai/gpt-4o
    description: d
    instruction: i
    budgets: [tight, roomy]
";
        let cfg: Config = crate::strict::from_slice(src.as_bytes()).expect("parse");
        assert_eq!(cfg.budgets.len(), 2);
        let tight = cfg.budgets.get("tight").expect("tight");
        assert!((tight.max_cost - 0.10).abs() < 1e-9, "{}", tight.max_cost);
        let roomy = cfg.budgets.get("roomy").expect("roomy");
        assert_eq!(roomy.max_tokens, 1000000);
        assert_eq!(roomy.max_time.duration(), GoDuration::from_secs(30 * 60));

        let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for a in cfg.agents.iter() {
            by_name.insert(a.name.clone(), a.budgets.clone());
        }
        assert_eq!(by_name.get("root"), Some(&vec!["tight".to_string()]));
        assert_eq!(
            by_name.get("developer"),
            Some(&vec!["tight".to_string(), "roomy".to_string()])
        );
    }

    /// Port of Go TestAgentBudgetsRejectsUnknownName. Go rejects at
    /// `yaml.Unmarshal` time (validation inside UnmarshalYAML); the Rust port
    /// surfaces the same error from `Config::validate`.
    #[test]
    fn agent_budgets_rejects_unknown_name() {
        let src = "\
budgets:
  tight:
    max_cost: 0.10
agents:
  root:
    model: openai/gpt-4o
    description: d
    instruction: i
    budgets: [tihgt]
";
        let cfg: Config = crate::strict::from_slice(src.as_bytes()).expect("parse");
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("unknown budget \"tihgt\""), "{err:?}");
    }

    /// Port of Go TestAgentWithoutBudgetsIsValid.
    #[test]
    fn agent_without_budgets_is_valid() {
        let src = "\
budgets:
  tight:
    max_cost: 0.10
agents:
  root:
    model: openai/gpt-4o
    description: d
    instruction: i
";
        let cfg: Config = crate::strict::from_slice(src.as_bytes()).expect("parse");
        assert!(cfg.agents.iter().next().expect("agent").budgets.is_empty());
    }

    /// Port of Go TestBudgetPartialLeavesOthersUnlimited.
    #[test]
    fn budget_partial_leaves_others_unlimited() {
        let src = "\
agents:
  root:
    model: openai/gpt-4o
    description: d
    instruction: i
budget:
  max_time: 30s
";
        let cfg: Config = crate::strict::from_slice(src.as_bytes()).expect("parse");
        let b = cfg.budget.as_ref().expect("budget");
        assert_eq!(b.max_time.duration(), GoDuration::from_secs(30));
        assert_eq!(b.max_cost, 0.0);
        assert_eq!(b.max_tokens, 0);
        assert!(!BudgetConfig::is_zero(cfg.budget.as_ref()));
    }

    // ------------------------------------------------------------------
    // Cost round-trip (Go pkg/config/latest/cost_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestModelConfigCostYAMLRoundTrip: a model carrying a cost
    /// override must not collapse to the "provider/model" shorthand on
    /// marshal, or the override would be lost.
    #[test]
    fn model_config_cost_yaml_round_trip() {
        const IN: &str = "\
provider: internal-llm
model: gpt-4o
cost:
  input: 1.25
  output: 5
  cache_read: 0.125
  cache_write: 1.5625
";
        let f: FlexibleModelConfig =
            crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let cost = f.cost.as_ref().expect("cost should be parsed");
        assert!((cost.input - 1.25).abs() < 0.0001, "{}", cost.input);
        assert!((cost.output - 5.0).abs() < 0.0001, "{}", cost.output);
        assert!((cost.cache_read - 0.125).abs() < 0.0001, "{}", cost.cache_read);
        assert!(
            (cost.cache_write - 1.5625).abs() < 0.0001,
            "{}",
            cost.cache_write
        );
        assert!(
            !f.is_shorthand_only(),
            "cost override must defeat shorthand marshalling"
        );

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        let cost = rt.cost.as_ref().expect("cost should survive a marshal round-trip");
        assert!((cost.input - 1.25).abs() < 0.0001, "{}", cost.input);
        assert!((cost.output - 5.0).abs() < 0.0001, "{}", cost.output);
    }

    // ------------------------------------------------------------------
    // RAG toolset YAML (Go pkg/config/latest/rag_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestRAGToolset_MarshalYAML_IndexingTimeout: an explicit
    /// "0s" (unbounded) must round-trip distinctly from an omitted field
    /// (which defaults to 30m via GetIndexingTimeout), so the Go duration
    /// String() is written directly rather than the Duration's own marshal
    /// (which renders zero as "").
    #[test]
    fn rag_toolset_marshal_yaml_indexing_timeout() {
        let build = |indexing_timeout: Option<Duration>| RAGToolset(Toolset {
            r#type: "rag".into(),
            rag_config: Some(RAGConfig {
                indexing_timeout,
                ..Default::default()
            }),
            ..Default::default()
        });
        // omitted
        let out = serde_yaml::to_string(&build(None)).expect("marshal");
        assert!(!out.contains("indexing_timeout"), "{out:?}");
        // explicit zero (unbounded)
        let out = serde_yaml::to_string(&build(Some(Duration(GoDuration::ZERO)))).expect("marshal");
        assert!(out.contains("indexing_timeout: 0s"), "{out:?}");
        // explicit value
        let out =
            serde_yaml::to_string(&build(Some(Duration(GoDuration::from_secs(2 * 60 * 60))))).expect("marshal");
        assert!(out.contains("indexing_timeout: 2h0m0s"), "{out:?}");
    }

    /// Port of Go TestRAGToolset_UnmarshalYAML_IndexingTimeout: the
    /// top-level "rag:" spelling (flattened alongside docs/strategies),
    /// mirroring the inline "rag_config:" spelling exercised elsewhere.
    #[test]
    fn rag_toolset_unmarshal_yaml_indexing_timeout() {
        let input = "\
tool:
  description: test
indexing_timeout: 2h
docs: [./docs]
strategies:
  - type: bm25
";
        let toolset: RAGToolset =
            crate::strict::from_slice(input.as_bytes()).expect("parse");
        let cfg = toolset.rag_config.as_ref().expect("rag_config");
        let explicit = cfg.indexing_timeout.as_ref().expect("explicit indexing_timeout");
        assert_eq!(explicit.duration(), GoDuration::from_secs(2 * 60 * 60));
        assert_eq!(cfg.get_indexing_timeout(), GoDuration::from_secs(2 * 60 * 60));
    }

    /// Port of Go TestRAGConfig_UnmarshalYAML_InlineIndexingTimeout (all 3
    /// rows): the "rag_config:" inline spelling used directly on an agent's
    /// toolset.
    #[test]
    fn rag_config_unmarshal_yaml_inline_indexing_timeout() {
        let cases: &[(&str, GoDuration)] = &[
            ("tool: {}", GoDuration::from_secs(30 * 60)),
            ("tool: {}\nindexing_timeout: 0s\n", GoDuration::ZERO),
            ("tool: {}\nindexing_timeout: 2h\n", GoDuration::from_secs(2 * 60 * 60)),
        ];
        for (i, (src, want)) in cases.iter().enumerate() {
            let cfg: RAGConfig =
                crate::strict::from_slice(src.as_bytes()).unwrap_or_else(|e| panic!("case {i}: {e}"));
            assert_eq!(cfg.get_indexing_timeout(), *want, "case {i}");
        }
    }

    // ------------------------------------------------------------------
    // Model capabilities YAML (Go pkg/config/latest/capabilities_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestModelConfigCapabilitiesYAMLRoundTrip.
    #[test]
    fn model_config_capabilities_yaml_round_trip() {
        const IN: &str = "\
provider: ollama
model: llava
capabilities:
  image: true
  pdf: false
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let caps = f.capabilities.as_ref().expect("capabilities should be parsed");
        assert!(caps.image);
        assert!(!caps.pdf);

        // A model carrying a capabilities override must not collapse to the
        // "provider/model" shorthand on marshal, or the override would be lost.
        assert!(!f.is_shorthand_only(), "capabilities override must defeat shorthand marshalling");

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        let caps = rt.capabilities.as_ref().expect("capabilities should survive a marshal round-trip");
        assert!(caps.image);
        assert!(!caps.pdf);
    }

    /// Port of Go TestModelConfigCapabilitiesAudioVideoYAMLRoundTrip.
    #[test]
    fn model_config_capabilities_audio_video_yaml_round_trip() {
        const IN: &str = "\
provider: vision-proxy
model: gemini-2.5-pro
capabilities:
  image: true
  pdf: true
  audio: true
  video: true
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let caps = f.capabilities.as_ref().expect("capabilities should be parsed");
        assert!(caps.audio);
        assert!(caps.video);

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        let caps = rt.capabilities.as_ref().expect("capabilities should survive a marshal round-trip");
        assert!(caps.audio);
        assert!(caps.video);
    }

    /// Port of Go TestModelConfigCapabilitiesAudioVideoOmittedDefaultsFalse:
    /// within a present capabilities block, omitted audio/video resolve to
    /// false rather than falling back to models.dev.
    #[test]
    fn model_config_capabilities_audio_video_omitted_defaults_false() {
        const IN: &str = "\
provider: ollama
model: llava
capabilities:
  image: true
  pdf: false
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let caps = f.capabilities.as_ref().expect("capabilities");
        assert!(!caps.audio);
        assert!(!caps.video);
    }

    /// Port of Go TestModelConfigShorthandOnlyWithoutCapabilities.
    #[test]
    fn model_config_shorthand_only_without_capabilities() {
        const IN: &str = "provider: openai\nmodel: gpt-4o\n";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        assert!(f.capabilities.is_none());
        assert!(f.is_shorthand_only(), "a bare provider/model must still marshal as shorthand");
    }

    /// Port of Go TestModelConfigBypassModelsGatewayYAMLRoundTrip.
    #[test]
    fn model_config_bypass_models_gateway_yaml_round_trip() {
        const IN: &str = "\
provider: anthropic
model: claude-sonnet-5-5
bypass_models_gateway: true
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        assert!(f.bypass_models_gateway, "bypass_models_gateway should be parsed");

        // A model carrying only the bypass flag (plus provider/model) must
        // not collapse to the shorthand on marshal, or the flag would be lost.
        assert!(
            !f.is_shorthand_only(),
            "bypass_models_gateway must defeat shorthand marshalling"
        );

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        assert!(
            rt.bypass_models_gateway,
            "bypass_models_gateway should survive a marshal round-trip; got:\n{out}"
        );
    }

    // ------------------------------------------------------------------
    // Output capabilities YAML (Go pkg/config/latest/output_capabilities_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestModelConfigOutputCapabilitiesYAMLRoundTrip.
    #[test]
    fn model_config_output_capabilities_yaml_round_trip() {
        const IN: &str = "\
provider: google
model: gemini-2.5-flash-image
output_capabilities:
  image: true
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let out_caps = f.output_capabilities.as_ref().expect("output_capabilities should be parsed");
        assert_eq!(out_caps.image, Some(true));

        assert!(
            !f.is_shorthand_only(),
            "output_capabilities override must defeat shorthand marshalling"
        );

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        let out_caps = rt
            .output_capabilities
            .as_ref()
            .expect("output_capabilities should survive a marshal round-trip");
        assert_eq!(out_caps.image, Some(true));
    }

    /// Port of Go TestModelConfigOutputCapabilitiesFalseYAMLRoundTrip: an
    /// explicit `image: false` is distinguishable from a block without
    /// `image`.
    #[test]
    fn model_config_output_capabilities_false_yaml_round_trip() {
        const IN: &str = "\
provider: google
model: gemini-2.5-flash
output_capabilities:
  image: false
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let out_caps = f
            .output_capabilities
            .as_ref()
            .expect("an explicit false block should still be parsed as present");
        assert_eq!(out_caps.image, Some(false));
    }

    /// Port of Go TestModelConfigShorthandOnlyWithoutOutputCapabilities.
    #[test]
    fn model_config_shorthand_only_without_output_capabilities() {
        const IN: &str = "provider: openai\nmodel: gpt-4o\n";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        assert!(f.output_capabilities.is_none());
        assert!(f.is_shorthand_only(), "a bare provider/model must still marshal as shorthand");
    }

    /// Port of Go TestModelConfigOutputCapabilitiesOmittedStaysNil.
    #[test]
    fn model_config_output_capabilities_omitted_stays_nil() {
        const IN: &str = "provider: google\nmodel: gemini-2.5-flash\n";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        assert!(f.output_capabilities.is_none());
    }

    /// Port of Go TestModelConfigOutputCapabilitiesEmptyBlockLeavesImageUnset.
    #[test]
    fn model_config_output_capabilities_empty_block_leaves_image_unset() {
        const IN: &str = "\
provider: google
model: gemini-2.5-flash-image
output_capabilities: {}
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        let out_caps = f.output_capabilities.as_ref().expect("empty block should still be present");
        assert_eq!(out_caps.image, None);
    }

    // ------------------------------------------------------------------
    // Description YAML (Go pkg/config/latest/description_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestModelConfigDescriptionYAMLRoundTrip.
    #[test]
    fn model_config_description_yaml_round_trip() {
        const IN: &str = "\
provider: anthropic
model: claude-haiku-4-5
description: Fast and cheap; good for summaries.
";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        assert_eq!(f.description, "Fast and cheap; good for summaries.");

        // A model carrying a description must not collapse to the
        // "provider/model" shorthand on marshal, or the description would be lost.
        assert!(
            !f.is_shorthand_only(),
            "description must defeat shorthand marshalling"
        );

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        assert_eq!(
            rt.description, "Fast and cheap; good for summaries.",
            "description should survive a marshal round-trip; got:\n{out}"
        );
    }

    // ------------------------------------------------------------------
    // Context window YAML (Go pkg/config/latest/context_window_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestModelConfigContextWindowYAMLRoundTrip.
    #[test]
    fn model_config_context_window_yaml_round_trip() {
        const IN: &str = "provider: openai\nmodel: gpt-4o\ncontext_window: 64000\n";
        let f: FlexibleModelConfig = crate::strict::from_slice(IN.as_bytes()).expect("parse");
        assert_eq!(f.context_window, Some(64000));
        assert!(f.provider_opts.is_empty(), "context_window must stay out of provider_opts");
        assert_eq!(f.declared_context_window(), 64000);
        assert!(
            !f.is_shorthand_only(),
            "context_window must defeat shorthand marshalling"
        );

        let out = serde_yaml::to_string(&f).expect("marshal");
        let rt: FlexibleModelConfig =
            crate::strict::from_slice(out.as_bytes()).expect("round-trip parse");
        assert_eq!(f.0, rt.0);
    }

    // ------------------------------------------------------------------
    // Stream idle timeout (Go pkg/config/latest/stream_idle_timeout_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestStreamIdleTimeoutParsingAndRoundTrip (14 inputs ×
    /// yaml/json). YAML and JSON both decode through the same buffered
    /// deserializer, so one input set covers both formats.
    #[test]
    fn stream_idle_timeout_parsing_and_round_trip() {
        let cases: &[(&str, Option<GoDuration>)] = &[
            ("\"1m30s\"", Some(GoDuration::from_secs(90))),
            ("\"1ns\"", Some(GoDuration::from_nanos(1))),
            ("-1", Some(StreamIdleTimeout::DISABLED)),
            ("0", None),
            ("-2", None),
            ("2", None),
            ("\"-1\"", None),
            ("\"-1ns\"", None),
            ("\"0s\"", None),
            ("\"\"", None),
            ("\"bogus\"", None),
            ("1.5", None),
            ("true", None),
            ("[]", None),
        ];
        for (input, want) in cases {
            for format in ["yaml", "json"] {
                let got: Result<StreamIdleTimeout, String> = if format == "yaml" {
                    serde_yaml::from_str::<StreamIdleTimeout>(input).map_err(|e| e.to_string())
                } else {
                    serde_json::from_str::<StreamIdleTimeout>(input).map_err(|e| e.to_string())
                };
                match want {
                    None => assert!(got.is_err(), "{format} {input}: expected error"),
                    Some(want_dur) => {
                        let got = got.unwrap_or_else(|e| panic!("{format} {input}: {e}"));
                        assert_eq!(got.0, *want_dur, "{format} {input}");
                        // Round-trip: marshal and re-parse in the same format.
                        let again: StreamIdleTimeout = if format == "yaml" {
                            let s = serde_yaml::to_string(&got).expect("marshal yaml");
                            serde_yaml::from_str(&s).expect("re-parse yaml")
                        } else {
                            let s = serde_json::to_string(&got).expect("marshal json");
                            serde_json::from_str(&s).expect("re-parse json")
                        };
                        assert_eq!(got, again, "{format} {input} round-trip");
                    }
                }
            }
        }
    }

    /// Port of Go TestFlexibleModelTimeoutRoundTrip: a disabled timeout
    /// marshals as the bare integer -1 (not a duration string) and parses
    /// back identically.
    #[test]
    fn flexible_model_timeout_round_trip() {
        let original = FlexibleModelConfig(ModelConfig {
            provider: "openai".into(),
            model: "gpt".into(),
            stream_idle_timeout: Some(StreamIdleTimeout::disabled()),
            ..Default::default()
        });
        let data = serde_yaml::to_string(&original).expect("marshal");
        assert!(data.contains("stream_idle_timeout: -1"), "{data:?}");
        let result: FlexibleModelConfig =
            crate::strict::from_slice(data.as_bytes()).expect("unmarshal");
        assert_eq!(original, result);
    }

    /// Port of Go TestStreamIdleTimeoutOmittedAndNullInherit (yaml + json ×
    /// omitted/null): both spellings leave the runtime and model timeouts
    /// unset (inherit).
    #[test]
    fn stream_idle_timeout_omitted_and_null_inherit() {
        let cases: &[(&str, &str)] = &[
            (
                "runtime: {}\nmodels:\n  x: {}\n",
                r#"{"runtime":{},"models":{"x":{}}}"#,
            ),
            (
                "runtime:\n  stream_idle_timeout: null\nmodels:\n  x:\n    stream_idle_timeout: null\n",
                r#"{"runtime":{"stream_idle_timeout":null},"models":{"x":{"stream_idle_timeout":null}}}"#,
            ),
        ];
        for (yaml_src, json_src) in cases {
            for (format, src) in [("yaml", *yaml_src), ("json", *json_src)] {
                let cfg: Config = if format == "yaml" {
                    crate::strict::from_slice(src.as_bytes()).expect("yaml parse")
                } else {
                    serde_json::from_str(src).expect("json parse")
                };
                let rt = cfg.runtime.as_ref().expect("runtime");
                assert!(rt.stream_idle_timeout.is_none(), "{format}");
                assert!(cfg.models.get("x").expect("model x").stream_idle_timeout.is_none(), "{format}");
            }
        }
    }

    // ------------------------------------------------------------------
    // Auto-injected identity (Go pkg/config/latest/auto_injected_identity_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestAutoInjectedIdentityIsNotConfigurable: strict decoding
    /// rejects `auto_injected` (unknown field); lenient decoding ignores it
    /// and the marker stays false — it only ever comes from the runtime.
    #[test]
    fn auto_injected_identity_is_not_configurable() {
        let src = "type: builtin\ncommand: redact_secrets\nauto_injected: true\n";
        let err = crate::strict::from_slice::<HookDefinition>(src.as_bytes())
            .expect_err("strict mode must reject auto_injected");
        assert!(err.to_string().contains("auto_injected"), "{err:?}");

        let hook = crate::strict::lenient(|| crate::strict::from_slice::<HookDefinition>(src.as_bytes()))
            .expect("lenient mode must ignore auto_injected");
        assert!(!hook.auto_injected);
    }

    // ------------------------------------------------------------------
    // Toolset max_output_bytes round-trip
    // (Go pkg/config/latest/openapi_output_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestToolsetMaxOutputBytesRoundTrip (3 rows × json/yaml).
    #[test]
    fn toolset_max_output_bytes_round_trip() {
        for value in [None, Some(0), Some(1024)] {
            let toolset = Toolset {
                r#type: "openapi".into(),
                url: "https://api.example.com/spec.yaml".into(),
                max_output_bytes: value,
                ..Default::default()
            };

            // JSON round-trip.
            let json_data = serde_json::to_string(&toolset).expect("json marshal");
            let json_fields: serde_json::Map<String, Value> =
                serde_json::from_str(&json_data).expect("json fields");
            let from_json: Toolset = serde_json::from_str(&json_data).expect("json parse");
            assert_eq!(from_json.max_output_bytes, value);

            // YAML round-trip.
            let yaml_data = serde_yaml::to_string(&toolset).expect("yaml marshal");
            let yaml_fields: serde_yaml::Mapping =
                serde_yaml::from_str(&yaml_data).expect("yaml fields");
            let from_yaml: Toolset =
                crate::strict::from_slice(yaml_data.as_bytes()).expect("yaml parse");
            assert_eq!(from_yaml.max_output_bytes, value);

            match value {
                None => {
                    assert!(!json_fields.contains_key("max_output_bytes"), "{json_data}");
                    assert!(
                        !yaml_fields.contains_key(serde_yaml::Value::String("max_output_bytes".into())),
                        "{yaml_data}"
                    );
                }
                Some(v) => {
                    assert_eq!(json_fields.get("max_output_bytes"), Some(&Value::Number(v.into())));
                    assert_eq!(
                        yaml_fields.get(serde_yaml::Value::String("max_output_bytes".into())),
                        Some(&serde_yaml::Value::Number(v.into()))
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // ThinkingBudget (Go pkg/config/types_test.go)
    // ------------------------------------------------------------------

    /// Go's test wrapper: an anonymous struct with one `thinking_budget`
    /// field (yaml/json tags applied via serde rename).
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct ThinkingBudgetDoc {
        #[serde(rename = "thinking_budget")]
        thinking_budget: Option<ThinkingBudget>,
    }

    /// Port of Go TestThinkingBudget_MarshalUnmarshal_String.
    #[test]
    fn thinking_budget_marshal_unmarshal_string() {
        let doc: ThinkingBudgetDoc =
            serde_yaml::from_str("thinking_budget: minimal").expect("unmarshal");
        let b = doc.thinking_budget.as_ref().expect("present");
        assert_eq!(b.effort, "minimal");
        assert_eq!(b.tokens, 0);
        let out = serde_yaml::to_string(&doc).expect("marshal");
        assert_eq!(out, "thinking_budget: minimal\n");
    }

    /// Port of Go TestThinkingBudget_MarshalUnmarshal_Integer.
    #[test]
    fn thinking_budget_marshal_unmarshal_integer() {
        let doc: ThinkingBudgetDoc =
            serde_yaml::from_str("thinking_budget: 8192").expect("unmarshal");
        let b = doc.thinking_budget.as_ref().expect("present");
        assert!(b.effort.is_empty());
        assert_eq!(b.tokens, 8192);
        let out = serde_yaml::to_string(&doc).expect("marshal");
        assert_eq!(out, "thinking_budget: 8192\n");
    }

    /// Port of Go TestThinkingBudget_MarshalUnmarshal_NegativeInteger
    /// (e.g. -1 for Gemini dynamic thinking).
    #[test]
    fn thinking_budget_marshal_unmarshal_negative_integer() {
        let doc: ThinkingBudgetDoc =
            serde_yaml::from_str("thinking_budget: -1").expect("unmarshal");
        let b = doc.thinking_budget.as_ref().expect("present");
        assert!(b.effort.is_empty());
        assert_eq!(b.tokens, -1);
        let out = serde_yaml::to_string(&doc).expect("marshal");
        assert_eq!(out, "thinking_budget: -1\n");
    }

    /// Port of Go TestThinkingBudget_MarshalUnmarshal_Zero
    /// (e.g. 0 for Gemini no thinking).
    #[test]
    fn thinking_budget_marshal_unmarshal_zero() {
        let doc: ThinkingBudgetDoc =
            serde_yaml::from_str("thinking_budget: 0").expect("unmarshal");
        let b = doc.thinking_budget.as_ref().expect("present");
        assert!(b.effort.is_empty());
        assert_eq!(b.tokens, 0);
        let out = serde_yaml::to_string(&doc).expect("marshal");
        assert_eq!(out, "thinking_budget: 0\n");
    }

    /// Port of Go TestThinkingBudget_IsDisabled (all 7 rows).
    #[test]
    fn thinking_budget_is_disabled() {
        let rows: &[(&str, Option<ThinkingBudget>, bool)] = &[
            ("nil", None, false),
            ("zero tokens", Some(ThinkingBudget { tokens: 0, ..Default::default() }), true),
            ("none effort", Some(ThinkingBudget::effort("none")), true),
            ("positive tokens", Some(ThinkingBudget::tokens(8192)), false),
            ("medium effort", Some(ThinkingBudget::effort("medium")), false),
            ("adaptive effort", Some(ThinkingBudget::effort("adaptive")), false),
            ("negative tokens (dynamic)", Some(ThinkingBudget::tokens(-1)), false),
        ];
        for (name, b, want) in rows {
            assert_eq!(
                *want,
                b.as_ref().map(ThinkingBudget::is_disabled).unwrap_or(false),
                "row {name}"
            );
        }
    }

    /// Port of Go TestThinkingBudget_UnmarshalYAML_InvalidEffort (both rows).
    #[test]
    fn thinking_budget_unmarshal_yaml_invalid_effort() {
        let rows: &[(&str, &str)] = &[
            ("typo", "thinking_budget: adaptative\n"),
            ("invalid adaptive effort", "thinking_budget: adaptive/ultra\n"),
        ];
        for (name, input) in rows {
            let res: Result<ThinkingBudgetDoc, _> = serde_yaml::from_str(input);
            let e = res.expect_err(&format!("row {name}: expected error")).to_string();
            assert!(e.contains("invalid thinking_budget effort"), "row {name}: {e:?}");
        }
    }

    /// Port of Go TestThinkingBudget_UnmarshalYAML_AdaptiveWithEffort
    /// (all 6 rows).
    #[test]
    fn thinking_budget_unmarshal_yaml_adaptive_with_effort() {
        let rows: &[(&str, &str)] = &[
            ("adaptive", "thinking_budget: adaptive\n"),
            ("adaptive/low", "thinking_budget: adaptive/low\n"),
            ("adaptive/medium", "thinking_budget: adaptive/medium\n"),
            ("adaptive/high", "thinking_budget: adaptive/high\n"),
            ("adaptive/xhigh", "thinking_budget: adaptive/xhigh\n"),
            ("adaptive/max", "thinking_budget: adaptive/max\n"),
        ];
        for (name, input) in rows {
            let doc: ThinkingBudgetDoc =
                serde_yaml::from_str(input).unwrap_or_else(|e| panic!("row {name}: {e}"));
            let b = doc.thinking_budget.expect("present");
            assert_eq!(*name, b.effort, "row {name}");
            assert!(b.is_adaptive(), "row {name}");
        }
    }

    /// Port of Go TestThinkingBudget_UnmarshalJSON_InvalidEffort.
    #[test]
    fn thinking_budget_unmarshal_json_invalid_effort() {
        let res: Result<ThinkingBudgetDoc, _> =
            serde_json::from_str(r#"{"thinking_budget": "adaptative"}"#);
        let e = res.expect_err("expected error").to_string();
        assert!(
            e.contains(r#"invalid thinking_budget effort "adaptative""#),
            "{e:?}"
        );
    }

    /// Port of Go TestThinkingBudget_IsAdaptive (all 9 rows).
    #[test]
    fn thinking_budget_is_adaptive() {
        let rows: &[(&str, Option<ThinkingBudget>, bool)] = &[
            ("nil", None, false),
            ("adaptive", Some(ThinkingBudget::effort("adaptive")), true),
            ("adaptive/high", Some(ThinkingBudget::effort("adaptive/high")), true),
            ("adaptive/low", Some(ThinkingBudget::effort("adaptive/low")), true),
            ("adaptive/medium", Some(ThinkingBudget::effort("adaptive/medium")), true),
            ("adaptive/xhigh", Some(ThinkingBudget::effort("adaptive/xhigh")), true),
            ("adaptive/max", Some(ThinkingBudget::effort("adaptive/max")), true),
            ("medium", Some(ThinkingBudget::effort("medium")), false),
            ("tokens", Some(ThinkingBudget::tokens(8192)), false),
        ];
        for (name, b, want) in rows {
            assert_eq!(*want, b.as_ref().is_some_and(ThinkingBudget::is_adaptive), "row {name}");
        }
    }

    /// Port of Go TestThinkingBudget_AdaptiveEffort (all 9 rows). Go returns
    /// (effort, ok); Rust returns Option<String>.
    #[test]
    fn thinking_budget_adaptive_effort() {
        let rows: &[(&str, Option<ThinkingBudget>, &str, bool)] = &[
            ("nil", None, "", false),
            ("adaptive defaults to high", Some(ThinkingBudget::effort("adaptive")), "high", true),
            ("adaptive/low", Some(ThinkingBudget::effort("adaptive/low")), "low", true),
            ("adaptive/medium", Some(ThinkingBudget::effort("adaptive/medium")), "medium", true),
            ("adaptive/high", Some(ThinkingBudget::effort("adaptive/high")), "high", true),
            ("adaptive/xhigh", Some(ThinkingBudget::effort("adaptive/xhigh")), "xhigh", true),
            ("adaptive/max", Some(ThinkingBudget::effort("adaptive/max")), "max", true),
            ("not adaptive", Some(ThinkingBudget::effort("medium")), "", false),
            ("tokens", Some(ThinkingBudget::tokens(8192)), "", false),
        ];
        for (name, b, want_effort, want_ok) in rows {
            let got = b.as_ref().and_then(ThinkingBudget::adaptive_effort);
            assert_eq!(*want_ok, got.is_some(), "row {name}");
            assert_eq!(*want_effort, got.unwrap_or_default(), "row {name}");
        }
    }

    /// Port of Go TestThinkingBudget_EffortTokens (all 9 rows; Bedrock
    /// token table via ruagent_support::effort).
    #[test]
    fn thinking_budget_effort_tokens() {
        let rows: &[(&str, Option<ThinkingBudget>, i64, bool)] = &[
            ("nil", None, 0, false),
            ("minimal", Some(ThinkingBudget::effort("minimal")), 1024, true),
            ("low", Some(ThinkingBudget::effort("low")), 2048, true),
            ("medium", Some(ThinkingBudget::effort("medium")), 8192, true),
            ("high", Some(ThinkingBudget::effort("high")), 16384, true),
            ("adaptive", Some(ThinkingBudget::effort("adaptive")), 0, false),
            ("none", Some(ThinkingBudget::effort("none")), 0, false),
            ("explicit tokens", Some(ThinkingBudget::tokens(4096)), 0, false),
            ("empty effort", Some(ThinkingBudget::default()), 0, false),
        ];
        for (name, b, want_tokens, want_ok) in rows {
            let got = b.as_ref().and_then(ThinkingBudget::effort_tokens);
            assert_eq!(*want_ok, got.is_some(), "row {name}");
            assert_eq!(*want_tokens, got.unwrap_or(0), "row {name}");
        }
    }

    // ------------------------------------------------------------------
    // Agents (Go pkg/config/types_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestAgents_UnmarshalYAML_RejectsUnknownFields:
    /// "instructions" (plural) is not a valid field; strict decode must
    /// reject it so typos don't silently drop config.
    #[test]
    fn agents_unmarshal_yaml_rejects_unknown_fields() {
        const SRC: &str = "agents:\n  root:\n    model: openai/gpt-4o\n    instructions: \"You are a helpful assistant.\"\n";
        let res: Result<Config, _> = crate::strict::from_slice(SRC.as_bytes());
        let e = res.expect_err("expected error").to_string();
        assert!(e.contains("instructions"), "{e:?}");
    }

    /// Port of Go TestAgents_UnmarshalYAML_AcceptsValidConfig.
    #[test]
    fn agents_unmarshal_yaml_accepts_valid_config() {
        const SRC: &str = "agents:\n  root:\n    model: openai/gpt-4o\n    instruction: \"You are a helpful assistant.\"\n";
        let cfg: Config = crate::strict::from_slice(SRC.as_bytes()).expect("valid config");
        assert_eq!(cfg.agents.len(), 1);
        assert_eq!(cfg.agents[0].name, "root");
        assert_eq!(cfg.agents[0].instruction, "You are a helpful assistant.");
    }

    /// Port of Go TestAgents_UnmarshalYAML_InstructionList: the list form is
    /// input sugar; parts are joined by a blank line and marshalling emits
    /// the joined string.
    #[test]
    fn agents_unmarshal_yaml_instruction_list() {
        const SRC: &str = "agents:\n  root:\n    model: openai/gpt-4o\n    instruction:\n      - |\n        You are a helpful assistant.\n      - Always be concise.\n  other:\n    model: openai/gpt-4o\n    instruction: [\"Single item.\"]\n";
        let cfg: Config = crate::strict::from_slice(SRC.as_bytes()).expect("valid config");
        assert_eq!(cfg.agents.len(), 2);
        // Parts are joined by a blank line, like several instruction_file
        // entries; the block scalar keeps its trailing newline.
        assert_eq!(
            cfg.agents[0].instruction,
            "You are a helpful assistant.\n\n\nAlways be concise."
        );
        assert_eq!(cfg.agents[1].instruction, "Single item.");

        // Marshalling emits the joined string: the list form is input sugar.
        let out = serde_yaml::to_string(&cfg).expect("marshal");
        assert!(!out.contains("- Always be concise."), "{out:?}");
    }

    /// Port of Go TestAgents_UnmarshalYAML_InstructionListRejectsNonStrings.
    #[test]
    fn agents_unmarshal_yaml_instruction_list_rejects_non_strings() {
        const SRC: &str = "agents:\n  root:\n    model: openai/gpt-4o\n    instruction:\n      - Be helpful.\n      - 42\n";
        let res: Result<Config, _> = crate::strict::from_slice(SRC.as_bytes());
        let e = res.expect_err("expected error").to_string();
        assert!(
            e.contains("agent root: instruction must be a string or a list of strings"),
            "{e:?}"
        );
    }

    // ------------------------------------------------------------------
    // RAGStrategyConfig (Go pkg/config/types_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestRAGStrategyConfig_MarshalUnmarshal_FlattenedParams:
    /// params are flattened during unmarshal and remain flattened after
    /// marshal (no "params:" key).
    #[test]
    fn rag_strategy_config_marshal_unmarshal_flattened_params() {
        const SRC: &str = "type: chunked-embeddings\nmodel: embeddinggemma\ndatabase: ./rag/test.db\nthreshold: 0.5\nvector_dimensions: 768\n";
        let strategy: RAGStrategyConfig = serde_yaml::from_str(SRC).expect("parse");
        assert_eq!(strategy.r#type, "chunked-embeddings");
        assert_eq!(strategy.database.as_string(), "./rag/test.db");
        assert_eq!(
            strategy.params.get("model").and_then(Value::as_str),
            Some("embeddinggemma")
        );
        let threshold = strategy
            .params
            .get("threshold")
            .and_then(Value::as_f64)
            .expect("threshold");
        assert!((threshold - 0.5).abs() < 1e-9, "{threshold}");
        // YAML may unmarshal numbers as different numeric types
        let dims = strategy
            .params
            .get("vector_dimensions")
            .and_then(Value::as_f64)
            .expect("vector_dimensions");
        assert!((dims - 768.0).abs() < 1e-9, "{dims}");

        let out = serde_yaml::to_string(&strategy).expect("marshal");
        assert!(out.contains("type: chunked-embeddings"), "{out:?}");
        assert!(out.contains("model: embeddinggemma"), "{out:?}");
        assert!(out.contains("threshold: 0.5"), "{out:?}");
        assert!(out.contains("vector_dimensions: 768"), "{out:?}");
        assert!(!out.contains("params:"), "{out:?}");

        // Unmarshal again to verify round-trip.
        let strategy2: RAGStrategyConfig = serde_yaml::from_str(&out).expect("round trip");
        assert_eq!(strategy.r#type, strategy2.r#type);
        assert_eq!(strategy.params.get("model"), strategy2.params.get("model"));
        assert_eq!(strategy.params.get("threshold"), strategy2.params.get("threshold"));
        let dims2 = strategy2
            .params
            .get("vector_dimensions")
            .and_then(Value::as_f64)
            .expect("vector_dimensions");
        assert!((dims2 - 768.0).abs() < 1e-9, "{dims2}");
    }

    /// Port of Go TestRAGStrategyConfig_MarshalUnmarshal_WithDatabase:
    /// database stays a simple string, not nested with sub-fields.
    #[test]
    fn rag_strategy_config_marshal_unmarshal_with_database() {
        const SRC: &str = "type: chunked-embeddings\ndatabase: ./test.db\nmodel: test-model\n";
        let strategy: RAGStrategyConfig = serde_yaml::from_str(SRC).expect("parse");
        let out = serde_yaml::to_string(&strategy).expect("marshal");
        assert!(out.contains("database: ./test.db"), "{out:?}");
        assert!(!out.contains("  value:"), "{out:?}");
        assert!(out.contains("model: test-model"), "{out:?}");
        assert!(!out.contains("params:"), "{out:?}");
    }

    /// Port of Go TestRAGStrategyConfig_Unmarshal_Limit (all 23 subcases).
    ///
    /// Adaptation: Go's JSON path hands parseRAGStrategyLimit an
    /// encoding/json `json.RawMessage` token, so JSON decimals surface the
    /// raw text ("got 2.5"); Rust buffers every format into
    /// serde_yaml::Value, so JSON decimals report the shared "a decimal
    /// number" text. Accept/reject parity is preserved; the three
    /// JSON-decimal rows assert the common error prefix instead of Go's
    /// token text.
    #[test]
    fn rag_strategy_config_unmarshal_limit() {
        const BAD: &str = "limit must be an integer of at least 1, got ";
        let max_int = i64::MAX.to_string();

        struct Row {
            name: &'static str,
            input: String,
            json: bool,
            round_trip: bool,
            want_limit: i64,
            want_err: Option<String>,
            want_params: Option<BTreeMap<String, Value>>,
        }
        let rows = vec![
            Row { name: "integer limit", input: "type: bm25\nlimit: 10\n".into(), json: false, round_trip: false, want_limit: 10, want_err: None, want_params: None },
            Row { name: "no limit", input: "type: bm25\nk1: 1.5\n".into(), json: false, round_trip: false, want_limit: 0, want_err: None, want_params: None },
            Row { name: "json integer limit", input: r#"{"type":"bm25","limit":10}"#.into(), json: true, round_trip: false, want_limit: 10, want_err: None, want_params: None },
            Row { name: "json maximum limit", input: format!(r#"{{"type":"bm25","limit":{max_int},"k1":1.5,"nested":{{"threshold":0.25}},"weights":[1,2.5]}}"#), json: true, round_trip: false, want_limit: i64::MAX, want_err: None, want_params: Some(BTreeMap::from([
                ("k1".to_string(), serde_json::json!(1.5)),
                ("nested".to_string(), serde_json::json!({"threshold": 0.25})),
                ("weights".to_string(), serde_json::json!([1, 2.5])),
            ])) },
            Row { name: "json maximum limit round trip", input: String::new(), json: true, round_trip: true, want_limit: i64::MAX, want_err: None, want_params: None },
            Row { name: "maximum limit", input: format!("type: bm25\nlimit: {max_int}\n"), json: false, round_trip: false, want_limit: i64::MAX, want_err: None, want_params: None },
            Row { name: "int tag", input: "type: bm25\nlimit: !!int 7\n".into(), json: false, round_trip: false, want_limit: 7, want_err: None, want_params: None },
            Row { name: "int tag zero", input: "type: bm25\nlimit: !!int 0\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}0")), want_params: None },
            Row { name: "null", input: "type: bm25\nlimit:\n".into(), json: false, round_trip: false, want_limit: 0, want_err: None, want_params: None },
            Row { name: "json null", input: r#"{"type":"bm25","limit":null}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: None, want_params: None },
            Row { name: "negative", input: "type: bm25\nlimit: -1\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}-1")), want_params: None },
            Row { name: "zero", input: "type: bm25\nlimit: 0\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}0")), want_params: None },
            Row { name: "fraction", input: "type: bm25\nlimit: 2.5\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}a decimal number")), want_params: None },
            Row { name: "whole decimal", input: "type: bm25\nlimit: 1.0\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}a decimal number")), want_params: None },
            Row { name: "string", input: "type: bm25\nlimit: x\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}\"x\"")), want_params: None },
            Row { name: "quoted number", input: "type: bm25\nlimit: \"10\"\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}\"10\"")), want_params: None },
            Row { name: "overflow", input: "type: bm25\nlimit: 18446744073709551615\n".into(), json: false, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}18446744073709551615")), want_params: None },
            Row { name: "json negative", input: r#"{"type":"bm25","limit":-3}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}-3")), want_params: None },
            Row { name: "json fraction", input: r#"{"type":"bm25","limit":2.5}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: Some(BAD.into()), want_params: None },
            Row { name: "json rounded fraction", input: r#"{"type":"bm25","limit":1.0000000000000001}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: Some(BAD.into()), want_params: None },
            Row { name: "json whole decimal", input: r#"{"type":"bm25","limit":1.0}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: Some(BAD.into()), want_params: None },
            Row { name: "json quoted number", input: r#"{"type":"bm25","limit":"10"}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}\"10\"")), want_params: None },
            Row { name: "json overflow", input: r#"{"type":"bm25","limit":18446744073709551615}"#.into(), json: true, round_trip: false, want_limit: 0, want_err: Some(format!("{BAD}18446744073709551615")), want_params: None },
        ];

        for row in &rows {
            let input = if row.round_trip {
                serde_json::to_string(&RAGStrategyConfig {
                    r#type: "bm25".into(),
                    limit: row.want_limit,
                    ..Default::default()
                })
                .expect("marshal round trip")
            } else {
                row.input.clone()
            };
            let res: Result<RAGStrategyConfig, String> = if row.json {
                serde_json::from_str(&input).map_err(|e| e.to_string())
            } else {
                serde_yaml::from_str(&input).map_err(|e| e.to_string())
            };
            if let Some(want) = &row.want_err {
                let e = res.expect_err(&format!("row {}: expected error", row.name));
                assert!(e.contains(want), "row {}: {e:?} lacks {want:?}", row.name);
                continue;
            }
            let strategy =
                res.unwrap_or_else(|e| panic!("row {}: unexpected error: {e}", row.name));
            assert_eq!(row.want_limit, strategy.limit, "row {}", row.name);
            // limit is a known field, so it must not leak into the params
            assert!(!strategy.params.contains_key("limit"), "row {}", row.name);
            if let Some(want) = &row.want_params {
                assert_eq!(want, &strategy.params, "row {}", row.name);
            }
        }
    }
}
