//! Port of the ElicitationHandler contract from `pkg/tools/elicitation.go`. Owner: ru-tools.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::context::Context;
use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ElicitationAction {
    #[default]
    Accept,
    Decline,
    Cancel,
}

/// MCP `ElicitParams` subset; the MCP crate converts from its wire type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ElicitParams {
    #[serde(default)]
    pub message: String,
    #[serde(
        default,
        rename = "requestedSchema",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ElicitationResult {
    pub action: ElicitationAction,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub content: BTreeMap<String, serde_json::Value>,
}

pub type ElicitationHandler = Arc<
    dyn Fn(Context, ElicitParams) -> BoxFuture<'static, Result<ElicitationResult>> + Send + Sync,
>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_json() {
        assert_eq!(
            serde_json::to_string(&ElicitationAction::Decline).unwrap(),
            "\"decline\""
        );
        assert_eq!(
            serde_json::to_value(ElicitationResult::default()).unwrap(),
            serde_json::json!({"action":"accept"})
        );
        let p: ElicitParams =
            serde_json::from_str(r#"{"message":"m","requestedSchema":{"type":"object"}}"#).unwrap();
        assert_eq!(p.message, "m");
        assert!(p.requested_schema.is_some());
    }
}
