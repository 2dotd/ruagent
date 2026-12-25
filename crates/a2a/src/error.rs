//! Port of a2a-go v2 `a2a/errors.go`, `errordetails` and the error half of
//! `internal/jsonrpc` (code↔sentinel mapping, ErrorInfo details).
//!
//! Go models protocol errors as sentinel values wrapped with `%w` plus an
//! `*a2a.Error` carrying message/details; Rust keeps the same shape with an
//! [`ErrorKind`] enum (the sentinels) inside [`A2aError`] (the wrapper).
//! Handlers return `anyhow::Error` wrapping `A2aError`; the JSON-RPC layer
//! classifies via [`A2aError::from_chain`].

use serde_json::{Map, Value};

/// `a2a.ProtocolDomain`.
pub const PROTOCOL_DOMAIN: &str = "a2a-protocol.org";
/// `a2asrv.Version` (protocol version implemented by this port).
pub const PROTOCOL_VERSION: &str = "1.0";
/// `errordetails.ErrorInfoType`.
pub const ERROR_INFO_TYPE: &str = "type.googleapis.com/google.rpc.ErrorInfo";
/// `errordetails.StructType`.
pub const STRUCT_TYPE: &str = "type.googleapis.com/google.protobuf.Struct";

/// The protocol error sentinels (`a2a/errors.go`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    ParseError,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    InternalError,
    ServerError,
    TaskNotFound,
    TaskNotCancelable,
    PushNotificationNotSupported,
    UnsupportedOperation,
    UnsupportedContentType,
    InvalidAgentResponse,
    ExtendedCardNotConfigured,
    ExtensionSupportRequired,
    VersionNotSupported,
    Unauthenticated,
    Unauthorized,
}

impl ErrorKind {
    /// `a2a.ErrorReason` for the sentinel.
    pub fn reason(self) -> &'static str {
        match self {
            Self::ParseError => "PARSE_ERROR",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::MethodNotFound => "METHOD_NOT_FOUND",
            Self::InvalidParams => "INVALID_PARAMS",
            Self::InternalError => "INTERNAL_ERROR",
            Self::ServerError => "SERVER_ERROR",
            Self::TaskNotFound => "TASK_NOT_FOUND",
            Self::TaskNotCancelable => "TASK_NOT_CANCELABLE",
            Self::PushNotificationNotSupported => "PUSH_NOTIFICATION_NOT_SUPPORTED",
            Self::UnsupportedOperation => "UNSUPPORTED_OPERATION",
            Self::UnsupportedContentType => "CONTENT_TYPE_NOT_SUPPORTED",
            Self::InvalidAgentResponse => "INVALID_AGENT_RESPONSE",
            Self::ExtendedCardNotConfigured => "EXTENDED_AGENT_CARD_NOT_CONFIGURED",
            Self::ExtensionSupportRequired => "EXTENSION_SUPPORT_REQUIRED",
            Self::VersionNotSupported => "VERSION_NOT_SUPPORTED",
            Self::Unauthenticated => "UNAUTHENTICATED",
            Self::Unauthorized => "UNAUTHORIZED",
        }
    }

    /// The sentinel's `Error()` text (used as the default JSON-RPC message).
    pub fn text(self) -> &'static str {
        match self {
            Self::ParseError => "parse error",
            Self::InvalidRequest => "invalid request",
            Self::MethodNotFound => "method not found",
            Self::InvalidParams => "invalid params",
            Self::InternalError => "internal error",
            Self::ServerError => "server error",
            Self::TaskNotFound => "task not found",
            Self::TaskNotCancelable => "task cannot be canceled",
            Self::PushNotificationNotSupported => "push notification not supported",
            Self::UnsupportedOperation => "this operation is not supported",
            Self::UnsupportedContentType => "incompatible content types",
            Self::InvalidAgentResponse => "invalid agent response",
            Self::ExtendedCardNotConfigured => "extended card not configured",
            Self::ExtensionSupportRequired => "extension support required",
            Self::VersionNotSupported => "this version is not supported",
            Self::Unauthenticated => "unauthenticated",
            Self::Unauthorized => "permission denied",
        }
    }

    /// JSON-RPC error code (`internal/jsonrpc` `codeToError`).
    pub fn code(self) -> i32 {
        match self {
            Self::ParseError => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
            Self::InternalError => -32603,
            Self::ServerError => -32000,
            Self::TaskNotFound => -32001,
            Self::TaskNotCancelable => -32002,
            Self::PushNotificationNotSupported => -32003,
            Self::UnsupportedOperation => -32004,
            Self::UnsupportedContentType => -32005,
            Self::InvalidAgentResponse => -32006,
            Self::ExtendedCardNotConfigured => -32007,
            Self::ExtensionSupportRequired => -32008,
            Self::VersionNotSupported => -32009,
            Self::Unauthenticated => -31401,
            Self::Unauthorized => -31403,
        }
    }

    /// Inverse of [`ErrorKind::code`]; unknown codes map to InternalError.
    pub fn from_code(code: i32) -> Self {
        match code {
            -32700 => Self::ParseError,
            -32600 => Self::InvalidRequest,
            -32601 => Self::MethodNotFound,
            -32602 => Self::InvalidParams,
            -32603 => Self::InternalError,
            -32000 => Self::ServerError,
            -32001 => Self::TaskNotFound,
            -32002 => Self::TaskNotCancelable,
            -32003 => Self::PushNotificationNotSupported,
            -32004 => Self::UnsupportedOperation,
            -32005 => Self::UnsupportedContentType,
            -32006 => Self::InvalidAgentResponse,
            -32007 => Self::ExtendedCardNotConfigured,
            -32008 => Self::ExtensionSupportRequired,
            -32009 => Self::VersionNotSupported,
            -31401 => Self::Unauthenticated,
            -31403 => Self::Unauthorized,
            _ => Self::InternalError,
        }
    }
}

impl std::fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// `errordetails.Typed`: a detail object with a `@type` discriminator.
#[derive(Debug, Clone, PartialEq)]
pub struct Typed {
    pub type_url: String,
    pub value: Map<String, Value>,
}

impl Typed {
    /// `errordetails.NewTyped`.
    pub fn new(type_url: impl Into<String>, value: Map<String, Value>) -> Self {
        Self {
            type_url: type_url.into(),
            value,
        }
    }

    /// `errordetails.NewErrorInfo`.
    pub fn error_info(reason: &str, domain: &str, metadata: Option<Map<String, Value>>) -> Self {
        let mut value = Map::new();
        value.insert("reason".into(), Value::String(reason.into()));
        value.insert("domain".into(), Value::String(domain.into()));
        if let Some(m) = metadata.filter(|m| !m.is_empty()) {
            value.insert("metadata".into(), Value::Object(m));
        }
        Self::new(ERROR_INFO_TYPE, value)
    }

    /// `errordetails.NewFromStruct`.
    pub fn from_struct(details: Map<String, Value>) -> Self {
        Self::new(STRUCT_TYPE, details)
    }

    /// `true` when this detail is the ErrorInfo type.
    pub fn is_error_info(&self) -> bool {
        self.type_url == ERROR_INFO_TYPE
    }
}

impl serde::Serialize for Typed {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Marshal a clone with "@type" merged in; the original stays immutable.
        let mut merged = self.value.clone();
        merged.insert("@type".into(), Value::String(self.type_url.clone()));
        merged.serialize(s)
    }
}

impl<'de> serde::Deserialize<'de> for Typed {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut value = Map::<String, Value>::deserialize(d)?;
        let type_url = match value.remove("@type") {
            Some(Value::String(t)) => t,
            // Missing or non-string "@type" defaults to Struct and keeps the
            // original entry (Go unmarshals into a plain map first).
            other => {
                if let Some(v) = other {
                    value.insert("@type".into(), v);
                }
                STRUCT_TYPE.to_string()
            }
        };
        Ok(Self { type_url, value })
    }
}

/// `a2a.Error`: protocol error with client-visible message and details.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}", self.display_message())]
pub struct A2aError {
    /// The sentinel this error wraps (`errors.Is` target in Go).
    pub kind: ErrorKind,
    /// Human-readable description returned to clients; empty falls back to
    /// the sentinel text.
    pub message: String,
    /// `a2a.Error.Details`: structured data (first non-ErrorInfo detail).
    pub details: Option<Map<String, Value>>,
    /// `a2a.Error.TypedDetails`.
    pub typed_details: Vec<Typed>,
}

impl A2aError {
    /// `a2a.NewError(err, message)`.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            details: None,
            typed_details: Vec::new(),
        }
    }

    /// Shorthand for a bare sentinel with its default text.
    pub fn kind_only(kind: ErrorKind) -> Self {
        Self::new(kind, kind.text())
    }

    /// `a2a.Error.Error()`.
    pub fn display_message(&self) -> String {
        if !self.message.is_empty() {
            self.message.clone()
        } else {
            self.kind.text().to_string()
        }
    }

    /// `a2a.ErrorReason(e)`.
    pub fn reason(&self) -> String {
        self.kind.reason().to_string()
    }

    /// `a2a.Error.WithDetails`.
    pub fn with_details(mut self, details: Map<String, Value>) -> Self {
        self.details = Some(details);
        self
    }

    /// `a2a.Error.ErrorInfo()`: returns the ErrorInfo detail, creating it if
    /// absent (reason + domain, metadata empty).
    pub fn error_info(&mut self) -> &mut Typed {
        let idx = self
            .typed_details
            .iter()
            .position(|d| d.is_error_info())
            .unwrap_or_else(|| {
                self.typed_details
                    .push(Typed::error_info(self.kind.reason(), PROTOCOL_DOMAIN, None));
                self.typed_details.len() - 1
            });
        &mut self.typed_details[idx]
    }

    /// `a2a.Error.WithErrorInfoMeta`: merge string metadata into the
    /// ErrorInfo detail's `metadata` value.
    pub fn with_error_info_meta(mut self, meta: Map<String, Value>) -> Self {
        let detail = self.error_info();
        let entry = detail
            .value
            .entry("metadata".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(m) = entry {
            for (k, v) in meta {
                m.insert(k, v);
            }
        }
        self
    }

    /// `a2a.Error.WithTypedDetails`.
    pub fn with_typed_details(mut self, details: Vec<Typed>) -> Self {
        self.typed_details.extend(details);
        self
    }

    /// Wraps an error for `anyhow` context chains: `A2aError` implements
    /// `std::error::Error` via thiserror, so `downcast_ref` finds it through
    /// `context()` wrapping.
    pub fn into_anyhow(self) -> anyhow::Error {
        anyhow::Error::new(self)
    }

    /// Finds the [`A2aError`] in an error chain (Go's `errors.As`).
    pub fn from_chain(err: &anyhow::Error) -> Option<A2aError> {
        err.downcast_ref::<A2aError>().cloned()
    }

    /// Classifies any error: the wrapped [`A2aError`] kind when present,
    /// otherwise InternalError (Go's `ErrorReason` default).
    pub fn kind_of(err: &anyhow::Error) -> ErrorKind {
        Self::from_chain(err).map(|e| e.kind).unwrap_or(ErrorKind::InternalError)
    }
}

/// Convenience constructor for the common sentinel errors, mirroring the Go
/// package-level vars (`a2a.ErrTaskNotFound` etc.).
#[macro_export]
macro_rules! a2a_err {
    ($kind:ident) => {
        $crate::error::A2aError::kind_only($crate::error::ErrorKind::$kind)
    };
    ($kind:ident, $($arg:tt)*) => {
        $crate::error::A2aError::new($crate::error::ErrorKind::$kind, format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn error_info_round_trip() {
        let t = Typed::error_info("TASK_NOT_FOUND", PROTOCOL_DOMAIN, None);
        let json = serde_json::to_value(&t).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"@type": ERROR_INFO_TYPE, "domain": PROTOCOL_DOMAIN, "reason": "TASK_NOT_FOUND"})
        );
        let back: Typed = serde_json::from_value(json).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn error_info_with_metadata_round_trip() {
        let mut meta = Map::new();
        meta.insert("k".into(), Value::String("v".into()));
        let t = Typed::error_info("R", PROTOCOL_DOMAIN, Some(meta));
        let json = serde_json::to_value(&t).unwrap();
        assert_eq!(json["metadata"]["k"], Value::String("v".into()));
    }

    #[test]
    fn typed_missing_at_type_defaults_to_struct() {
        let t: Typed = serde_json::from_str(r#"{"foo":"bar"}"#).unwrap();
        assert_eq!(t.type_url, STRUCT_TYPE);
        assert_eq!(t.value["foo"], Value::String("bar".into()));
    }

    #[test]
    fn typed_non_string_at_type_kept_and_defaults_to_struct() {
        let t: Typed = serde_json::from_str(r#"{"@type":123,"foo":"bar"}"#).unwrap();
        assert_eq!(t.type_url, STRUCT_TYPE);
        assert_eq!(t.value["@type"], serde_json::json!(123));
        assert_eq!(t.value["foo"], Value::String("bar".into()));
    }

    #[test]
    fn typed_serialize_does_not_mutate_source() {
        let t = Typed::new(ERROR_INFO_TYPE, Map::new());
        let _ = serde_json::to_string(&t).unwrap();
        assert!(t.value.is_empty());
    }

    #[test]
    fn kind_code_reason_table_consistent() {
        let all = [
            ErrorKind::ParseError,
            ErrorKind::InvalidRequest,
            ErrorKind::MethodNotFound,
            ErrorKind::InvalidParams,
            ErrorKind::InternalError,
            ErrorKind::ServerError,
            ErrorKind::TaskNotFound,
            ErrorKind::TaskNotCancelable,
            ErrorKind::PushNotificationNotSupported,
            ErrorKind::UnsupportedOperation,
            ErrorKind::UnsupportedContentType,
            ErrorKind::InvalidAgentResponse,
            ErrorKind::ExtendedCardNotConfigured,
            ErrorKind::ExtensionSupportRequired,
            ErrorKind::VersionNotSupported,
            ErrorKind::Unauthenticated,
            ErrorKind::Unauthorized,
        ];
        for k in all {
            assert_eq!(ErrorKind::from_code(k.code()), k, "{k:?}");
            assert!(!k.reason().is_empty());
        }
        assert_eq!(ErrorKind::from_code(-32099), ErrorKind::InternalError);
    }

    #[test]
    fn a2a_error_display_prefers_message() {
        let e = A2aError::new(ErrorKind::TaskNotFound, "no such task abc");
        assert_eq!(e.to_string(), "no such task abc");
        let e2 = A2aError::kind_only(ErrorKind::TaskNotFound);
        assert_eq!(e2.to_string(), "task not found");
        assert_eq!(e2.reason(), "TASK_NOT_FOUND");
    }

    #[test]
    fn error_info_meta_merges_into_existing_detail() {
        let mut meta = Map::new();
        meta.insert("timestamp".into(), Value::String("t".into()));
        let e = A2aError::kind_only(ErrorKind::TaskNotFound).with_error_info_meta(meta);
        let info = e.typed_details.iter().find(|d| d.is_error_info()).unwrap();
        assert_eq!(info.value["metadata"]["timestamp"], Value::String("t".into()));
        assert_eq!(info.value["reason"], Value::String("TASK_NOT_FOUND".into()));
    }
}
