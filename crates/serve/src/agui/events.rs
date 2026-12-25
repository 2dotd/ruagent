//! Port of the AG-UI Go SDK wire types the server emits, from
//! `ag-ui/sdks/community/go/pkg/core/events`. The SDK is a dependency of the
//! Go server; here the handful of types the translator and server touch are
//! ported as serde structs with the SDK's exact JSON field names, so the wire
//! stays identical.
//!
//! Ported so far (more arrive with the modules that need them):
//! - [`TokenUsage`] (SDK `events/token_usage.go`).

use serde::{Deserialize, Serialize};

/// SDK `events.TokenUsage`: a numeric-only, per-(provider, model) token usage
/// summary. Deliberately carries no content-bearing or identifying fields —
/// usage feeds anonymous telemetry. Counts are options because zero is
/// meaningful data: a call that produced no output tokens is not the same as
/// a call that did not report the figure (Go `*int64`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TokenUsage {
    /// The model provider label (e.g. "openai", "google").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// The model label (e.g. "gemini-3.5-flash").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The number of tokens in the prompt.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "inputTokens"
    )]
    pub input_tokens: Option<i64>,
    /// The number of tokens in the completion.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "outputTokens"
    )]
    pub output_tokens: Option<i64>,
    /// The total across input and output.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "totalTokens"
    )]
    pub total_tokens: Option<i64>,
    /// The number of tokens spent on reasoning.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "reasoningTokens"
    )]
    pub reasoning_tokens: Option<i64>,
    /// The number of prompt tokens served from cache.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "cachedInputTokens"
    )]
    pub cached_input_tokens: Option<i64>,
    /// The number of prompt tokens written to the cache, a part of
    /// inputTokens like cachedInputTokens.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "cacheWriteInputTokens"
    )]
    pub cache_write_input_tokens: Option<i64>,
}

impl TokenUsage {
    /// SDK `TokenUsage.Validate`: the peer SDKs constrain every count to a
    /// non-negative integer, and the SDK refuses a negative at the source
    /// rather than at the receiver.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("inputTokens", self.input_tokens),
            ("outputTokens", self.output_tokens),
            ("totalTokens", self.total_tokens),
            ("reasoningTokens", self.reasoning_tokens),
            ("cachedInputTokens", self.cached_input_tokens),
            ("cacheWriteInputTokens", self.cache_write_input_tokens),
        ] {
            if value.is_some_and(|v| v < 0) {
                return Err(format!("TokenUsage validation failed: {name} must not be negative"));
            }
        }
        Ok(())
    }
}

/// SDK `events.TokenCount`: populates a count.
pub fn token_count(count: i64) -> Option<i64> {
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // The wire names and the omit-empty shape, per the SDK's tags.
    #[test]
    fn token_usage_json_names_and_omits() {
        let u = TokenUsage {
            provider: "google".into(),
            model: "gemini-3".into(),
            input_tokens: token_count(12),
            output_tokens: token_count(0),
            total_tokens: token_count(12),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&u).unwrap(),
            json!({"provider":"google","model":"gemini-3","inputTokens":12,"outputTokens":0,"totalTokens":12})
        );
        // A zero is data and survives; an absent count does not appear.
        let bare = TokenUsage {
            model: "m".into(),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({"model":"m"})
        );
        let round: TokenUsage = serde_json::from_value(serde_json::to_value(&u).unwrap()).unwrap();
        assert_eq!(round, u);
    }

    // SDK Validate: negative counts are refused.
    #[test]
    fn token_usage_validate_refuses_negative() {
        let ok = TokenUsage {
            input_tokens: token_count(0),
            ..Default::default()
        };
        assert!(ok.validate().is_ok());
        let bad = TokenUsage {
            output_tokens: token_count(-1),
            ..Default::default()
        };
        let err = bad.validate().unwrap_err();
        assert!(err.contains("outputTokens must not be negative"), "{err}");
    }
}
