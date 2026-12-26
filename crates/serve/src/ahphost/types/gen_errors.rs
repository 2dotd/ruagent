// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use serde::{Deserialize, Serialize};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.PermissionDeniedErrorData` (`errors.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PermissionDeniedErrorData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ResourceRequestParams>,
}

/// Port of `ahptypes.UnsupportedProtocolVersionErrorData` (`errors.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UnsupportedProtocolVersionErrorData {
    #[serde(default, rename = "supportedVersions")]
    pub supported_versions: Vec<String>,
}

/// Go `ErrorCodeAlreadyExists` (`errors.generated.go`).
pub const ERROR_CODE_ALREADY_EXISTS: i32 = -32010;

/// Go `ErrorCodeAuthRequired` (`errors.generated.go`).
pub const ERROR_CODE_AUTH_REQUIRED: i32 = -32007;

/// Go `ErrorCodeInternalError` (`errors.generated.go`).
pub const ERROR_CODE_INTERNAL_ERROR: i32 = -32603;

/// Go `ErrorCodeInvalidParams` (`errors.generated.go`).
pub const ERROR_CODE_INVALID_PARAMS: i32 = -32602;

/// Go `ErrorCodeInvalidRequest` (`errors.generated.go`).
pub const ERROR_CODE_INVALID_REQUEST: i32 = -32600;

/// Go `ErrorCodeMethodNotFound` (`errors.generated.go`).
pub const ERROR_CODE_METHOD_NOT_FOUND: i32 = -32601;

/// Go `ErrorCodeNotFound` (`errors.generated.go`).
pub const ERROR_CODE_NOT_FOUND: i32 = -32008;

/// Go `ErrorCodeParseError` (`errors.generated.go`).
pub const ERROR_CODE_PARSE_ERROR: i32 = -32700;

/// Go `ErrorCodePermissionDenied` (`errors.generated.go`).
pub const ERROR_CODE_PERMISSION_DENIED: i32 = -32009;

/// Go `ErrorCodeProviderNotFound` (`errors.generated.go`).
pub const ERROR_CODE_PROVIDER_NOT_FOUND: i32 = -32002;

/// Go `ErrorCodeSessionAlreadyExists` (`errors.generated.go`).
pub const ERROR_CODE_SESSION_ALREADY_EXISTS: i32 = -32003;

/// Go `ErrorCodeSessionNotFound` (`errors.generated.go`).
pub const ERROR_CODE_SESSION_NOT_FOUND: i32 = -32001;

/// Go `ErrorCodeTcpConnectionOpenFailed` (`errors.generated.go`).
pub const ERROR_CODE_TCP_CONNECTION_OPEN_FAILED: i32 = -32012;

/// Go `ErrorCodeTurnInProgress` (`errors.generated.go`).
pub const ERROR_CODE_TURN_IN_PROGRESS: i32 = -32004;

/// Go `ErrorCodeUnsupportedProtocolVersion` (`errors.generated.go`).
pub const ERROR_CODE_UNSUPPORTED_PROTOCOL_VERSION: i32 = -32005;
