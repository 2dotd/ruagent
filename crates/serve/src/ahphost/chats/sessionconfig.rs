//! Port of `pkg/ahphost/chats/sessionconfig.go`.

use std::collections::BTreeMap;

use ruagent_runtime::session::safety::{min_safety_policy, SafetyPolicy};
use serde_json::Value;

use super::prompt::label_or;
use super::Chats;
use crate::ahphost::protocol::{errorf, invalid_params, Error};
use crate::ahphost::types::{
    SessionConfigCompletionsParams, SessionConfigCompletionsResult, SessionConfigPropertySchema,
    SessionConfigSchema, SessionConfigValueItem, ERROR_CODE_PROVIDER_NOT_FOUND,
};

/// Go `safetyKey`: the session setting for the tool safety policy.
pub(crate) const SAFETY_KEY: &str = "safety";

/// Go `safetyChoices`: the policies, strictest first, with what they do in
/// a session whose calls clients approve.
const SAFETY_CHOICES: [(SafetyPolicy, &str, &str); 4] = [
    (
        SafetyPolicy::Strict,
        "Strict",
        "Every tool call waits for approval.",
    ),
    (
        SafetyPolicy::Balanced,
        "Balanced",
        "Safe calls run; others wait for approval.",
    ),
    (
        SafetyPolicy::Restricted,
        "Restricted",
        "Safe calls run; others are denied.",
    ),
    (
        SafetyPolicy::Autonomous,
        "Autonomous",
        "Every call runs without approval.",
    ),
];

pub(crate) type Values = BTreeMap<String, Value>;

/// Go `allowedSafety`: the policies no looser than the server's.
fn allowed_safety(ceiling: SafetyPolicy) -> Vec<SafetyPolicy> {
    SAFETY_CHOICES
        .iter()
        .filter(|(p, _, _)| min_safety_policy(*p, ceiling) == *p)
        .map(|(p, _, _)| *p)
        .collect()
}

/// Go `sessionConfigSchema`: describes a session's settings under the
/// server's policy.
pub(crate) fn session_config_schema(ceiling: SafetyPolicy) -> SessionConfigSchema {
    let mut safety = SessionConfigPropertySchema {
        r#type: "string".into(),
        title: "Tool safety".into(),
        description: Some(format!(
            "How tool calls are approved. The server allows {} at most.",
            ceiling.as_str()
        )),
        default: Some(Value::String(ceiling.as_str().into())),
        session_mutable: Some(true),
        ..SessionConfigPropertySchema::default()
    };
    let allowed = allowed_safety(ceiling);
    for (policy, label, help) in SAFETY_CHOICES {
        if allowed.contains(&policy) {
            safety.r#enum.push(Value::String(policy.as_str().into()));
            safety.enum_labels.push(label.into());
            safety.enum_descriptions.push(help.into());
        }
    }
    SessionConfigSchema {
        r#type: "object".into(),
        properties: BTreeMap::from([(SAFETY_KEY.to_string(), safety)]),
        ..SessionConfigSchema::default()
    }
}

/// Go `resolveSessionValues`: checks settings against the schema and fills
/// in the defaults of those left out.
pub(crate) fn resolve_session_values(
    ceiling: SafetyPolicy,
    given: &Values,
) -> Result<Values, String> {
    let mut values = Values::from([(
        SAFETY_KEY.to_string(),
        Value::String(ceiling.as_str().into()),
    )]);
    for (key, raw) in given {
        if key != SAFETY_KEY {
            return Err(format!("unknown setting {key:?}"));
        }
        // Go decodes into the string type as is: no alias normalization.
        let policy = match raw {
            Value::String(s) => exact_policy(s),
            _ => None,
        };
        if !policy.is_some_and(|p| allows(ceiling, p)) {
            return Err(format!(
                "safety must be one of {}",
                join_policies(&allowed_safety(ceiling))
            ));
        }
        values.insert(key.clone(), raw.clone());
    }
    Ok(values)
}

/// Go `sessionSafety`: reads the safety setting of resolved values.
pub(crate) fn session_safety(values: &Values, fallback: SafetyPolicy) -> SafetyPolicy {
    match values.get(SAFETY_KEY) {
        Some(Value::String(s)) if !s.is_empty() => {
            exact_policy(s).unwrap_or(SafetyPolicy::parse(s))
        }
        _ => fallback,
    }
}

fn exact_policy(s: &str) -> Option<SafetyPolicy> {
    SAFETY_CHOICES
        .iter()
        .map(|(p, _, _)| *p)
        .find(|p| p.as_str() == s)
}

fn allows(ceiling: SafetyPolicy, policy: SafetyPolicy) -> bool {
    allowed_safety(ceiling).contains(&policy)
}

fn join_policies(policies: &[SafetyPolicy]) -> String {
    policies
        .iter()
        .map(|p| p.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

impl Chats {
    /// Go `sessionConfigCompletions`: lists the values of a setting
    /// matching a query.
    pub(crate) fn session_config_completions(
        &self,
        p: SessionConfigCompletionsParams,
    ) -> Result<SessionConfigCompletionsResult, Error> {
        let provider = p
            .provider
            .clone()
            .unwrap_or_else(|| self.backend.default_provider());
        if !self.has_provider(&provider) {
            return Err(errorf(
                ERROR_CODE_PROVIDER_NOT_FOUND,
                format!("no agent provider {provider:?}"),
            ));
        }
        if p.property != SAFETY_KEY {
            return Err(invalid_params(format!("unknown setting {:?}", p.property)));
        }
        let mut result = SessionConfigCompletionsResult::default();
        let query = label_or(p.query.as_deref(), "").to_lowercase();
        let ceiling = self.backend.safety(&provider);
        for (policy, label, help) in SAFETY_CHOICES {
            if !allows(ceiling, policy) || !label.to_lowercase().contains(&query) {
                continue;
            }
            result.items.push(SessionConfigValueItem {
                value: policy.as_str().into(),
                label: label.into(),
                description: Some(help.into()),
            });
        }
        Ok(result)
    }
}
