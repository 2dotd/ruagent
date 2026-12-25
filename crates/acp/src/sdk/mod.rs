//! Port of `github.com/coder/acp-go-sdk` v0.13.5 (JSON-RPC transport,
//! errors, extension methods). Protocol types follow the pinned schema in
//! `crates/acp/schema/`.

pub mod agent;
pub mod client;
pub mod connection;
pub mod errors;
pub mod extensions;
pub mod types_gen;

pub use connection::{Connection, MethodHandler};
pub use errors::RequestError;

use serde_json::{json, Value};

/// Go dispatch helper (`agent_gen.go` / `client_gen.go`): the failure mapping
/// of `json.Unmarshal(params, &p)` → `NewInvalidParams({"error": err.Error()})`.
/// Missing `params` behaves like Go's `json.Unmarshal(nil, &p)`
/// ("unexpected end of JSON input").
pub(crate) fn decode_params<T: serde::de::DeserializeOwned>(
    params: Option<&serde_json::value::RawValue>,
) -> Result<T, RequestError> {
    match params {
        Some(raw) => serde_json::from_str(raw.get())
            .map_err(|e| RequestError::invalid_params(Some(json!({"error": e.to_string()})))),
        None => Err(RequestError::invalid_params(Some(
            json!({"error": "unexpected end of JSON input"}),
        ))),
    }
}

/// Go dispatch helper: the failure mapping of `p.Validate()` →
/// `NewInvalidParams({"error": err.Error()})`.
pub(crate) fn validate_err(msg: String) -> RequestError {
    RequestError::invalid_params(Some(json!({"error": msg})))
}

/// Go connection helper: marshalling the `any` handler result into the
/// response `result` field.
pub(crate) fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, RequestError> {
    serde_json::to_value(v).map_err(RequestError::internal)
}

pub mod helpers;

#[cfg(test)]
#[path = "types_tests.rs"]
mod types_tests;

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod helpers_tests;

#[cfg(test)]
#[path = "extensions_tests.rs"]
mod extensions_tests;
