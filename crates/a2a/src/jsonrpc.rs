//! Port of a2a-go v2 `internal/jsonrpc` (envelope, method names, error
//! mapping) used by the HTTP handler.
//!
//! Wire shape matches the Go SDK exactly: responses are
//! `{"jsonrpc":"2.0","id":...,"result":...}` or `{"jsonrpc":"2.0","id":...,"error":{...}}`
//! with the error `data` field carrying the typed-details array (ErrorInfo
//! last, `timestamp` metadata in UTC RFC3339).

use serde_json::{Map, Value};

use crate::error::{A2aError, ErrorKind, Typed, PROTOCOL_DOMAIN};

/// JSON-RPC protocol version.
pub const VERSION: &str = "2.0";
/// `internal/jsonrpc.ContentJSON`.
pub const CONTENT_JSON: &str = "application/json";

/// JSON-RPC method names per A2A spec §7 (`internal/jsonrpc` constants).
pub const METHOD_MESSAGE_SEND: &str = "SendMessage";
pub const METHOD_MESSAGE_STREAM: &str = "SendStreamingMessage";
pub const METHOD_TASKS_GET: &str = "GetTask";
pub const METHOD_TASKS_LIST: &str = "ListTasks";
pub const METHOD_TASKS_CANCEL: &str = "CancelTask";
pub const METHOD_TASKS_RESUBSCRIBE: &str = "SubscribeToTask";
pub const METHOD_PUSH_CONFIG_GET: &str = "GetTaskPushNotificationConfig";
pub const METHOD_PUSH_CONFIG_SET: &str = "CreateTaskPushNotificationConfig";
pub const METHOD_PUSH_CONFIG_LIST: &str = "ListTaskPushNotificationConfigs";
pub const METHOD_PUSH_CONFIG_DELETE: &str = "DeleteTaskPushNotificationConfig";
pub const METHOD_GET_EXTENDED_AGENT_CARD: &str = "GetExtendedAgentCard";

/// Go `jsonrpc.Error`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(data) = &self.data {
            write!(
                f,
                "jsonrpc error {}: {} (data: {})",
                self.code, self.message, data
            )
        } else {
            write!(f, "jsonrpc error {}: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for RpcError {}

/// Go `jsonrpc.ServerRequest`. `id` accepts null, string or number
/// (`IsValidID`); anything else is an invalid request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ServerRequest {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    pub id: Value,
}

impl ServerRequest {
    /// `jsonrpc.IsValidID`.
    pub fn id_is_valid(&self) -> bool {
        matches!(&self.id, Value::Null | Value::String(_) | Value::Number(_))
    }
}

/// Go `jsonrpc.ServerResponse`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ServerResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl ServerResponse {
    /// Success response carrying an already-serialized result value.
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: VERSION.into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Error response.
    pub fn err(id: Value, error: RpcError) -> Self {
        Self {
            jsonrpc: VERSION.into(),
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// `jsonrpc.ToJSONRPCError`: map any error chain to the wire error object.
/// The ErrorInfo detail carries `reason`, `domain` and `timestamp` metadata;
/// extra details from [`A2aError`] ride along (first non-ErrorInfo detail
/// becomes `data`, matching Go's single-struct convention).
pub fn to_jsonrpc_error(err: &anyhow::Error) -> RpcError {
    match A2aError::from_chain(err) {
        Some(a2a_err) => a2a_error_to_rpc(&a2a_err),
        None => {
            // Plain (non-A2A) error: InternalError with default details.
            let kind = ErrorKind::InternalError;
            let mut data = Vec::new();
            let mut metadata = Map::new();
            metadata.insert(
                "timestamp".into(),
                Value::String(rfc3339_now_seconds()),
            );
            data.push(typed_to_value(Typed::error_info(
                kind.reason(),
                PROTOCOL_DOMAIN,
                Some(metadata),
            )));
            RpcError {
                code: kind.code(),
                message: err.to_string(),
                data: Some(Value::Array(data)),
            }
        }
    }
}

/// Same as [`to_jsonrpc_error`] but from a concrete [`A2aError`].
pub fn a2a_error_to_rpc(e: &A2aError) -> RpcError {
    let mut metadata = Map::new();
    metadata.insert("timestamp".into(), Value::String(rfc3339_now_seconds()));

    let mut data: Vec<Typed> = Vec::new();
    // Go appends ErrorInfo details (merging their metadata) and non-ErrorInfo
    // typed details; a Details map becomes one Struct detail.
    for d in &e.typed_details {
        if d.is_error_info() {
            if let Some(Value::Object(m)) = d.value.get("metadata") {
                for (k, v) in m {
                    metadata.insert(k.clone(), v.clone());
                }
            }
        } else {
            data.push(d.clone());
        }
    }
    if let Some(details) = &e.details {
        data.push(Typed::from_struct(details.clone()));
    }
    data.push(Typed::error_info(e.kind.reason(), PROTOCOL_DOMAIN, Some(metadata)));
    let data: Vec<Value> = data.into_iter().map(typed_to_value).collect();
    RpcError {
        code: e.kind.code(),
        message: e.display_message(),
        data: Some(Value::Array(data)),
    }
}

/// `Typed` details serialize to their wire objects; serialization of a
/// well-formed detail cannot fail.
fn typed_to_value(t: Typed) -> Value {
    serde_json::to_value(t).expect("Typed detail serializes")
}

/// `jsonrpc.FromJSONRPCError`: wire error back to an [`A2aError`].
pub fn from_jsonrpc_error(e: &RpcError) -> A2aError {
    let kind = ErrorKind::from_code(e.code);
    let message = if e.message.is_empty() {
        kind.text().to_string()
    } else {
        e.message.clone()
    };
    let mut result = A2aError::new(kind, message);

    // Parse `data` leniently: array of typed details, single typed detail,
    // or a plain struct (A2A v0.3 compatibility).
    let mut typed: Vec<Typed> = Vec::new();
    if let Some(data) = &e.data {
        if let Ok(arr) = serde_json::from_value::<Vec<Typed>>(data.clone()) {
            typed = arr;
        } else if let Ok(single) = serde_json::from_value::<Typed>(data.clone()) {
            typed.push(single);
        } else if let Ok(Value::Object(obj)) = serde_json::from_value::<Value>(data.clone()) {
            typed.push(Typed::from_struct(obj));
        }
    }

    let mut first_struct = true;
    for d in typed {
        if d.is_error_info() {
            if let Some(Value::Object(m)) = d.value.get("metadata") {
                result = result.with_error_info_meta(m.clone());
            }
        } else {
            if first_struct {
                result = result.with_details(d.value.clone());
                first_struct = false;
            }
            result.typed_details.push(d);
        }
    }
    result
}

/// UTC timestamp in Go `time.RFC3339` form (`2006-01-02T15:04:05Z07:00`,
/// seconds precision) used in ErrorInfo metadata.
fn rfc3339_now_seconds() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// Go `handleUnmarshalError`: type mismatches are InvalidParams, malformed
/// JSON is ParseError. serde_json surfaces type errors with "invalid type"
/// in the message; everything else counts as a parse failure.
pub fn classify_decode_error(err: &serde_json::Error) -> A2aError {
    let msg = err.to_string();
    let is_type = msg.contains("invalid type")
        || msg.contains("invalid value")
        || msg.contains("invalid length")
        || msg.contains("unknown variant")
        || msg.contains("missing field");
    if is_type {
        A2aError::new(ErrorKind::InvalidParams, format!("{}: {err}", ErrorKind::InvalidParams.text()))
    } else {
        A2aError::new(ErrorKind::ParseError, format!("{}: {err}", ErrorKind::ParseError.text()))
    }
}

/// Build an ErrorInfo detail value (exported for handler tests).
#[cfg(test)]
pub fn error_info_value(reason: &str) -> Value {
    serde_json::json!(Typed::error_info(reason, PROTOCOL_DOMAIN, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{ErrorKind, ERROR_INFO_TYPE};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn server_request_id_validity() {
        let mut r: ServerRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0", "method": "GetTask", "id": 1
        }))
        .unwrap();
        assert!(r.id_is_valid());
        r.id = Value::String("x".into());
        assert!(r.id_is_valid());
        r.id = Value::Null;
        assert!(r.id_is_valid());
        r.id = json!([1]);
        assert!(!r.id_is_valid());
        r.id = json!({"a": 1});
        assert!(!r.id_is_valid());
    }

    #[test]
    fn to_jsonrpc_error_maps_kind_to_code_and_details() {
        let err = A2aError::kind_only(ErrorKind::TaskNotFound).into_anyhow();
        let rpc = to_jsonrpc_error(&err);
        assert_eq!(rpc.code, -32001);
        assert_eq!(rpc.message, "task not found");
        let data = rpc.data.clone().unwrap();
        let arr = data.as_array().unwrap();
        // Single ErrorInfo detail with reason + domain + timestamp metadata.
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["@type"], ERROR_INFO_TYPE);
        assert_eq!(arr[0]["reason"], "TASK_NOT_FOUND");
        assert_eq!(arr[0]["domain"], PROTOCOL_DOMAIN);
        assert!(arr[0]["metadata"]["timestamp"].is_string());
    }

    #[test]
    fn to_jsonrpc_error_keeps_extra_details_and_meta() {
        let mut meta = Map::new();
        meta.insert("k".into(), Value::String("v".into()));
        let a2a_err = A2aError::new(ErrorKind::InvalidParams, "bad id")
            .with_details(json!({"extra": 1}).as_object().unwrap().clone())
            .with_error_info_meta(meta);
        let rpc = a2a_error_to_rpc(&a2a_err);
        assert_eq!(rpc.code, -32602);
        assert_eq!(rpc.message, "bad id");
        let arr = rpc.data.unwrap().as_array().unwrap().clone();
        // Struct detail first, ErrorInfo last (Go ordering).
        assert_eq!(arr[0]["@type"], "type.googleapis.com/google.protobuf.Struct");
        assert_eq!(arr[0]["extra"], 1);
        assert_eq!(arr[1]["@type"], ERROR_INFO_TYPE);
        assert_eq!(arr[1]["metadata"]["k"], "v");
    }

    #[test]
    fn plain_error_becomes_internal_error() {
        let err = anyhow::anyhow!("boom");
        let rpc = to_jsonrpc_error(&err);
        assert_eq!(rpc.code, -32603);
        assert_eq!(rpc.message, "boom");
        let arr = rpc.data.unwrap().as_array().unwrap().clone();
        assert_eq!(arr[0]["reason"], "INTERNAL_ERROR");
    }

    #[test]
    fn from_jsonrpc_error_round_trip() {
        let err = A2aError::kind_only(ErrorKind::TaskNotCancelable).into_anyhow();
        let rpc = to_jsonrpc_error(&err);
        let back = from_jsonrpc_error(&rpc);
        assert_eq!(back.kind, ErrorKind::TaskNotCancelable);
        assert_eq!(back.message, "task cannot be canceled");
    }

    #[test]
    fn from_jsonrpc_error_lenient_data_shapes() {
        // Array of details.
        let rpc = RpcError {
            code: -32001,
            message: String::new(),
            data: Some(json!([{"@type": ERROR_INFO_TYPE, "reason": "TASK_NOT_FOUND", "domain": PROTOCOL_DOMAIN}])),
        };
        let e = from_jsonrpc_error(&rpc);
        assert_eq!(e.kind, ErrorKind::TaskNotFound);
        assert_eq!(e.message, "task not found");

        // Single object detail.
        let rpc2 = RpcError {
            code: -32602,
            message: "x".into(),
            data: Some(json!({"@type": "type.googleapis.com/google.protobuf.Struct", "a": 1})),
        };
        let e2 = from_jsonrpc_error(&rpc2);
        assert_eq!(e2.details.unwrap()["a"], 1);

        // Plain struct (v0.3 compatibility).
        let rpc3 = RpcError {
            code: -32001,
            message: String::new(),
            data: Some(json!({"a": 1})),
        };
        let e3 = from_jsonrpc_error(&rpc3);
        assert_eq!(e3.details.unwrap()["a"], 1);
    }

    #[test]
    fn decode_error_classification() {
        let type_err = serde_json::from_str::<crate::types::GetTaskRequest>(r#"{"id": 5}"#)
            .unwrap_err();
        let e = classify_decode_error(&type_err);
        assert_eq!(e.kind, ErrorKind::InvalidParams);

        let parse_err = serde_json::from_str::<GetTaskShim>("{").unwrap_err();
        let e2 = classify_decode_error(&parse_err);
        assert_eq!(e2.kind, ErrorKind::ParseError);
    }

    #[derive(serde::Deserialize, Debug)]
    struct GetTaskShim {
        #[allow(dead_code)]
        id: String,
    }
}
