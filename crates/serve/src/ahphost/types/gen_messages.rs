// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Port of `ahptypes.JsonRpcError` (`messages.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct JsonRpcError {
    #[serde(default)]
    pub code: i32,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// Port of `ahptypes.JsonRpcErrorResponse` (`messages.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct JsonRpcErrorResponse {
    #[serde(default, rename = "jsonrpc")]
    pub json_rpc: JsonRpcVersion,
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub error: JsonRpcError,
}

/// Port of `ahptypes.JsonRpcNotification` (`messages.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    #[serde(default, rename = "jsonrpc")]
    pub json_rpc: JsonRpcVersion,
    #[serde(default)]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

/// Port of `ahptypes.JsonRpcRequest` (`messages.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    #[serde(default, rename = "jsonrpc")]
    pub json_rpc: JsonRpcVersion,
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

/// Port of `ahptypes.JsonRpcSuccessResponse` (`messages.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct JsonRpcSuccessResponse {
    #[serde(default, rename = "jsonrpc")]
    pub json_rpc: JsonRpcVersion,
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub result: serde_json::Value,
}

/// Port of `ahptypes.JsonRpcVersion` (`messages.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JsonRpcVersion {
    JsonRpcV2,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl JsonRpcVersion {
    /// Go `JsonRpcVersionJsonRpcV2`.
    pub const JSON_RPC_V2: Self = Self::JsonRpcV2;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::JsonRpcV2 => "2.0",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "2.0" => Self::JsonRpcV2,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for JsonRpcVersion {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for JsonRpcVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}
