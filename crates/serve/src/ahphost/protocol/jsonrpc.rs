//! Port of `pkg/ahphost/protocol/jsonrpc.go`: the JSON-RPC 2.0 message
//! shapes, the handler error type, and the frame builders.

use serde_json::Value;

use crate::ahphost::types::{
    JsonRpcError, ERROR_CODE_INVALID_PARAMS, ERROR_CODE_PARSE_ERROR,
};

/// Go `rpcMessage`: any JSON-RPC 2.0 message. The id stays raw so it is
/// echoed back exactly, whatever its JSON type (Go `json.RawMessage`; an
/// explicit `"id": null` counts as present, matching Go's `len(m.ID) > 0`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RpcMessage {
    #[serde(rename = "jsonrpc")]
    pub json_rpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl RpcMessage {
    /// Go `rpcMessage.isRequest`.
    pub fn is_request(&self) -> bool {
        !self.method.as_deref().unwrap_or("").is_empty() && self.id.is_some()
    }

    /// Go `rpcMessage.isNotification`.
    pub fn is_notification(&self) -> bool {
        !self.method.as_deref().unwrap_or("").is_empty() && self.id.is_none()
    }
}

/// Go `Error`: a JSON-RPC error a handler returns to its caller. Other
/// errors reach the caller as internal errors. `code` is unused on the
/// action-rejection path, where only the message travels as the rejection
/// reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub code: i32,
    pub message: String,
    pub data: Option<Value>,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl Error {
    /// Go `Errorf`, with a formatted message.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Go `Errorf` with structured error data.
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

/// Go `Errorf`.
pub fn errorf(code: i32, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

/// Go `InvalidParams`.
pub fn invalid_params(message: impl Into<String>) -> Error {
    Error::new(ERROR_CODE_INVALID_PARAMS, message)
}

/// Go `toWireError`: an `Error` travels with its code, message and data;
/// anything else becomes an internal error. In the port every handler error
/// is already an [`Error`], so this only normalises the shape.
pub fn to_wire_error(err: &Error) -> JsonRpcError {
    JsonRpcError {
        code: err.code,
        message: err.message.clone(),
        data: err.data.clone(),
    }
}

/// Go `notificationFrame`: a server-initiated notification. Params are
/// already-encoded JSON (Go `json.RawMessage`).
pub fn notification_frame(method: &str, params: &[u8]) -> Vec<u8> {
    let frame = serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": serde_json::from_slice::<Value>(params).unwrap_or(Value::Null),
    });
    serde_json::to_vec(&frame).unwrap_or_default()
}

/// Go `resultFrame`. The port's results are pre-serialised values (the
/// method wrappers encode them), so this is infallible.
pub fn result_frame(id: &Value, result: &Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    }))
    .unwrap_or_default()
}

/// Go `errorFrame`: a missing id becomes an explicit `null`.
pub fn error_frame(id: Option<&Value>, err: &Error) -> Vec<u8> {
    let id = id.cloned().unwrap_or(Value::Null);
    serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": to_wire_error(err),
    }))
    .unwrap_or_default()
}

/// Go `decodeParams`: missing params are invalid; so are params that do
/// not fit the method's parameter type.
pub fn decode_params<T: serde::de::DeserializeOwned>(raw: Option<&Value>) -> Result<T, Error> {
    let Some(raw) = raw else {
        return Err(invalid_params("missing params"));
    };
    serde_json::from_value::<T>(raw.clone())
        .map_err(|e| invalid_params(format!("invalid params: {e}")))
}

/// Go's `-32700` literal in `conn.serve`'s parse-error path.
pub const PARSE_ERROR: i32 = ERROR_CODE_PARSE_ERROR;