//! Port of acp-go-sdk `extensions.go` (v0.13.5): ACP extension methods
//! (JSON-RPC methods whose names begin with `_`).
//!
//! Go splits this across `AgentSideConnection` and `ClientSideConnection`
//! (`handleWithExtensions`, `CallExtension`, `NotifyExtension`); those typed
//! connections land with `sdk::agent` / `sdk::client`. The dispatch logic and
//! the name validation are side-independent, so they are ported here as a
//! `MethodHandler` wrapper plus free functions over `Connection`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::{value::RawValue, Value};

use super::connection::{Connection, MethodHandler};
use super::errors::RequestError;

/// Go `ExtensionMethodHandler` interface: can be implemented by either an
/// Agent or a Client. ACP extension methods are JSON-RPC methods whose names
/// begin with `_`. Unrecognized methods should return
/// `RequestError::method_not_found`.
///
/// Deviation: Go returns `(any, error)` and maps arbitrary errors with
/// `toReqErr`; the Rust trait takes `RequestError` directly, like
/// `MethodHandler`.
#[async_trait]
pub trait ExtensionMethodHandler: Send + Sync {
    async fn handle_extension_method(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError>;
}

/// Go `validateExtensionMethodName`.
pub fn validate_extension_method_name(method: &str) -> Result<(), String> {
    if method.is_empty() {
        return Err("extension method name must be non-empty".to_string());
    }
    if !method.starts_with('_') {
        return Err(format!(
            "extension method name must start with '_' (got {method:?})"
        ));
    }
    Ok(())
}

/// Go `isExtensionMethodName`.
pub fn is_extension_method_name(method: &str) -> bool {
    method.starts_with('_')
}

/// Go `handleWithExtensions` (identical on both connection sides): extension
/// methods route to the optional `ExtensionMethodHandler` (MethodNotFound when
/// absent), everything else routes to the core handler (MethodNotFound when
/// absent, mirroring Go's generated dispatch for unknown methods).
pub struct ExtensionsDispatcher {
    extension: Option<Arc<dyn ExtensionMethodHandler>>,
    core: Option<Arc<dyn MethodHandler>>,
}

impl ExtensionsDispatcher {
    pub fn new(
        extension: Option<Arc<dyn ExtensionMethodHandler>>,
        core: Option<Arc<dyn MethodHandler>>,
    ) -> Self {
        Self { extension, core }
    }
}

#[async_trait]
impl MethodHandler for ExtensionsDispatcher {
    async fn handle(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        if is_extension_method_name(method) {
            let Some(h) = &self.extension else {
                return Err(RequestError::method_not_found(method));
            };
            return h.handle_extension_method(ctx, method, params).await;
        }
        match &self.core {
            Some(h) => h.handle(ctx, method, params).await,
            None => Err(RequestError::method_not_found(method)),
        }
    }
}

/// Error returned by `call_extension` / `notify_extension`: either the method
/// name failed validation (Go: plain `error`) or the JSON-RPC call failed
/// (Go: `*RequestError`).
#[derive(Debug)]
pub enum ExtensionError {
    InvalidMethodName(String),
    Request(RequestError),
}

impl fmt::Display for ExtensionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtensionError::InvalidMethodName(m) => write!(f, "{m}"),
            ExtensionError::Request(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ExtensionError {}

impl From<RequestError> for ExtensionError {
    fn from(e: RequestError) -> Self {
        ExtensionError::Request(e)
    }
}

/// Go `(*AgentSideConnection).CallExtension` / `(*ClientSideConnection).CallExtension`:
/// send an extension-method request and return the raw result.
///
/// Deviation: Go returns `json.RawMessage`; Rust returns `Value` (a missing
/// result decodes to `Value::Null`, matching Go's nil `RawMessage` semantics).
pub async fn call_extension(
    conn: &Connection,
    ctx: &Context,
    method: &str,
    params: Option<&Value>,
) -> Result<Value, ExtensionError> {
    validate_extension_method_name(method).map_err(ExtensionError::InvalidMethodName)?;
    conn.send_request(ctx, method, params)
        .await
        .map_err(ExtensionError::Request)
}

/// Go `(*AgentSideConnection).NotifyExtension` / `(*ClientSideConnection).NotifyExtension`:
/// send an extension-method notification.
pub async fn notify_extension(
    conn: &Connection,
    ctx: &Context,
    method: &str,
    params: Option<&Value>,
) -> Result<(), ExtensionError> {
    validate_extension_method_name(method).map_err(ExtensionError::InvalidMethodName)?;
    conn.send_notification(ctx, method, params)
        .await
        .map_err(ExtensionError::Request)
}
