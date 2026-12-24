//! Subset of docker-agent `pkg/modelsdev`: `ID`, canonical provider IDs and an
//! in-memory `Store` (the HTTP-fetching catalogue is deferred).

use std::collections::HashMap;
use std::fmt;

pub use ruagent_core::provider::ModelId;

/// Go `modelsdev.ID`; core already defines the same shape.
pub type Id = ModelId;

pub fn new_id(provider: &str, model: &str) -> Id {
    ModelId::new(provider, model)
}

/// Port of `ParseID` (error text matches Go).
pub fn parse_id(r: &str) -> Result<Id, String> {
    ModelId::parse(r)
        .ok_or_else(|| format!("invalid model reference {r:?}: expected 'provider/model' format"))
}

pub fn parse_id_or_zero(r: &str) -> Id {
    ModelId::parse(r).unwrap_or_default()
}

/// Go `ID.String()`: empty for the zero ID.
pub fn id_string(id: &Id) -> String {
    if id.provider.is_empty() && id.model.is_empty() {
        String::new()
    } else {
        format!("{}/{}", id.provider, id.model)
    }
}

pub fn canonical_provider_id(provider: &str) -> &str {
    match provider {
        "fireworks" => "fireworks-ai",
        "together" => "togetherai",
        "moonshot" => "moonshotai",
        "opencode-zen" => "opencode",
        other => other,
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Limit {
    pub context: i64,
    pub output: i64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Modalities {
    pub input: Vec<String>,
    pub output: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub reasoning: bool,
    pub tool_call: bool,
    pub limit: Limit,
    pub modalities: Modalities,
}

/// In-memory stand-in for `modelsdev.Store`; lookups never hit the network.
#[derive(Debug, Default, Clone)]
pub struct Store {
    models: HashMap<Id, Model>,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_model(mut self, id: Id, model: Model) -> Self {
        self.models.insert(id, model);
        self
    }

    pub fn get_model(&self, id: &Id) -> Result<&Model, String> {
        if id.provider.is_empty() || id.model.is_empty() {
            return Err(format!("invalid model ID: {:?}", id_string(id)));
        }
        self.models
            .get(id)
            .ok_or_else(|| format!("model {id} not found"))
    }
}

impl fmt::Display for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Store({} models)", self.models.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_id_cases() {
        assert_eq!(
            parse_id("openai/gpt-4o").unwrap(),
            new_id("openai", "gpt-4o")
        );
        assert_eq!(parse_id("dmr/ai/qwen3").unwrap().model, "ai/qwen3");
        assert_eq!(
            parse_id("x").unwrap_err(),
            "invalid model reference \"x\": expected 'provider/model' format"
        );
        assert_eq!(parse_id_or_zero("/x"), Id::default());
    }

    #[test]
    fn zero_id_string_is_empty() {
        assert_eq!(id_string(&Id::default()), "");
        assert_eq!(id_string(&new_id("a", "b")), "a/b");
    }

    #[test]
    fn canonical_ids() {
        assert_eq!(canonical_provider_id("fireworks"), "fireworks-ai");
        assert_eq!(canonical_provider_id("together"), "togetherai");
        assert_eq!(canonical_provider_id("moonshot"), "moonshotai");
        assert_eq!(canonical_provider_id("opencode-zen"), "opencode");
        assert_eq!(canonical_provider_id("chatgpt"), "chatgpt");
    }

    #[test]
    fn store_lookup() {
        let s = Store::new().with_model(
            new_id("openai", "m"),
            Model {
                limit: Limit {
                    context: 10,
                    output: 1,
                },
                ..Default::default()
            },
        );
        assert_eq!(
            s.get_model(&new_id("openai", "m")).unwrap().limit.context,
            10
        );
        assert!(s.get_model(&new_id("", "m")).is_err());
        assert!(s.get_model(&new_id("openai", "x")).is_err());
    }
}
