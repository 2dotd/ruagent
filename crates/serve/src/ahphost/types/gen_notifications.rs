// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.ChannelCreditParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelCreditParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "consumedBytes")]
    pub consumed_bytes: i64,
}

/// Port of `ahptypes.ChannelFrameParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelFrameParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default)]
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#final: Option<bool>,
}

/// Port of `ahptypes.PartialSessionSummary` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<AnnotationsSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<URI>,
    #[serde(default, rename = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, rename = "modifiedAt", skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<SessionChatSummary>,
    #[serde(default, rename = "defaultChat", skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
}

/// Port of `ahptypes.SessionAddedParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionAddedParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default)]
    pub summary: SessionSummary,
}

/// Port of `ahptypes.SessionRemovedParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionRemovedParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default)]
    pub session: URI,
}

/// Port of `ahptypes.SessionSummaryChangedParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionSummaryChangedParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default)]
    pub session: URI,
    #[serde(default)]
    pub changes: PartialSessionSummary,
}

/// Port of `ahptypes.TcpDataParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TcpDataParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default)]
    pub data: String,
}

/// Port of `ahptypes.TcpEofParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TcpEofParams {
    #[serde(default)]
    pub channel: URI,
}

/// Port of `ahptypes.TcpResetParams` (`notifications.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TcpResetParams {
    #[serde(default)]
    pub channel: URI,
}
