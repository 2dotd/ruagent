// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.SessionSummaryChangedParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummaryChangedParams {
    pub channel: URI,
    pub session: URI,
    pub changes: PartialSessionSummary,
}

/// Port of `ahptypes.PartialSessionSummary` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartialSessionSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<AnnotationsSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<URI>,
    #[serde(rename = "createdAt", default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(rename = "modifiedAt", default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<SessionChatSummary>,
    #[serde(rename = "defaultChat", default, skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
}

/// Port of `ahptypes.SessionRemovedParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRemovedParams {
    pub channel: URI,
    pub session: URI,
}

/// Port of `ahptypes.SessionAddedParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAddedParams {
    pub channel: URI,
    pub summary: SessionSummary,
}
