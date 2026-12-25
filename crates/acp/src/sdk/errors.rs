//! Port of acp-go-sdk `errors.go`: JSON-RPC error values.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Go `RequestError`: a JSON-RPC error response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl std::fmt::Display for RequestError {
    /// Compact JSON, like Go's `Error()`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match serde_json::to_string(self) {
            Ok(s) => f.write_str(&s),
            Err(_) => write!(f, "code {}: {}", self.code, self.message),
        }
    }
}

impl std::error::Error for RequestError {}

impl RequestError {
    fn new(code: i64, message: &str, data: Option<Value>) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }

    pub fn parse_error(data: Option<Value>) -> Self {
        Self::new(-32700, "Parse error", data)
    }

    pub fn invalid_request(data: Option<Value>) -> Self {
        Self::new(-32600, "Invalid request", data)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            -32601,
            "Method not found",
            Some(json!({ "method": method })),
        )
    }

    pub fn invalid_params(data: Option<Value>) -> Self {
        Self::new(-32602, "Invalid params", data)
    }

    pub fn internal_error(data: Option<Value>) -> Self {
        Self::new(-32603, "Internal error", data)
    }

    pub fn request_cancelled(data: Option<Value>) -> Self {
        Self::new(-32800, "Request cancelled", data)
    }

    pub fn auth_required(data: Option<Value>) -> Self {
        Self::new(-32000, "Authentication required", data)
    }

    /// `{"error": msg}` data, the shape the Go SDK uses for wrapped errors.
    pub(crate) fn internal(msg: impl std::fmt::Display) -> Self {
        Self::internal_error(Some(json!({ "error": msg.to_string() })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_compact_json() {
        let e = RequestError::internal("boom");
        assert_eq!(
            e.to_string(),
            r#"{"code":-32603,"message":"Internal error","data":{"error":"boom"}}"#
        );
        assert_eq!(
            RequestError::invalid_request(None).to_string(),
            r#"{"code":-32600,"message":"Invalid request"}"#
        );
    }

    #[test]
    fn constructors() {
        assert_eq!(RequestError::parse_error(None).code, -32700);
        assert_eq!(
            RequestError::method_not_found("_x").data,
            Some(json!({"method": "_x"}))
        );
        assert_eq!(RequestError::invalid_params(None).code, -32602);
        assert_eq!(RequestError::request_cancelled(None).code, -32800);
        assert_eq!(
            RequestError::auth_required(None).message,
            "Authentication required"
        );
    }
}
