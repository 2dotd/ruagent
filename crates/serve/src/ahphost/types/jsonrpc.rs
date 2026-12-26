//! Hand-written companion: `JsonRpcMessage` (Go
//! `messages.generated.go`). The generated `JsonRpc*` variant structs live
//! in `gen_messages.rs`; this file ports the probe-union wrapper whose
//! active variant is picked from the frame *shape*.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{JsonRpcErrorResponse, JsonRpcNotification, JsonRpcRequest, JsonRpcSuccessResponse};

/// Port of `ahptypes.JsonRpcMessage`: JSON-RPC 2.0 frame probe union. Go
/// models it as a struct of four pointers and picks one in `UnmarshalJSON`
/// by shape (JSON-RPC 2.0 rules):
///
/// - request:       has `id` and `method`
/// - notification:  has `method` but no `id`
/// - error-resp:    has `error`
/// - success-resp:  has `result`
///
/// A frame with none of `method`/`result`/`error` is an error
/// (`ahptypes: JSON-RPC message has no method/result/error`). The Go zero
/// value (no variant) marshals as `null`; the Rust `Null` variant carries
/// that state (Default, unreachable from wire input).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum JsonRpcMessage {
    Request(JsonRpcRequest),
    SuccessResponse(JsonRpcSuccessResponse),
    ErrorResponse(JsonRpcErrorResponse),
    Notification(JsonRpcNotification),
    /// Go's nil interface state: the zero value marshals as `null`. Not
    /// constructible from any wire input — decoding an unshapeable frame
    /// errors, matching Go's `no method/result/error`.
    #[default]
    Null,
}

impl JsonRpcMessage {
    /// Go `JsonRpcMessage.UnmarshalJSON`: probe the frame shape.
    pub fn from_value(value: Value) -> Result<Self, String> {
        let has_method = value.get("method").is_some();
        let has_id = value.get("id").is_some();
        let has_result = value.get("result").is_some();
        let has_error = value.get("error").is_some();
        if has_method && has_id {
            serde_json::from_value(value)
                .map(Self::Request)
                .map_err(|e| format!("JsonRpcRequest: {e}"))
        } else if has_method {
            serde_json::from_value(value)
                .map(Self::Notification)
                .map_err(|e| format!("JsonRpcNotification: {e}"))
        } else if has_error {
            serde_json::from_value(value)
                .map(Self::ErrorResponse)
                .map_err(|e| format!("JsonRpcErrorResponse: {e}"))
        } else if has_result {
            serde_json::from_value(value)
                .map(Self::SuccessResponse)
                .map_err(|e| format!("JsonRpcSuccessResponse: {e}"))
        } else {
            Err("ahptypes: JSON-RPC message has no method/result/error".into())
        }
    }

    /// Go `JsonRpcMessage.MarshalJSON`: probe order request → success →
    /// error → notification (Go marshals the concrete variant pointer);
    /// the nil state marshals as `null`.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Request(v) => serde_json::to_value(v).unwrap_or(Value::Null),
            Self::SuccessResponse(v) => serde_json::to_value(v).unwrap_or(Value::Null),
            Self::ErrorResponse(v) => serde_json::to_value(v).unwrap_or(Value::Null),
            Self::Notification(v) => serde_json::to_value(v).unwrap_or(Value::Null),
            Self::Null => Value::Null,
        }
    }
}

impl Serialize for JsonRpcMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for JsonRpcMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(serde::de::Error::custom)
    }
}
