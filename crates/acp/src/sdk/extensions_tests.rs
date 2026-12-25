//! Tests for the extension-method layer (`extensions.rs`).
//!
//! The SDK's `TestExtensionMethods_*` cases in `acp_test.go` drive the full
//! agent/client stack and stay pending until `sdk::agent` / `sdk::client`
//! land; this module ports their dispatch semantics at the connection level
//! plus the name-validation and `CallExtension`/`NotifyExtension` paths.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::{json, value::RawValue, Value};
use tokio::io::{
    duplex, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
};
use tokio::sync::mpsc::UnboundedReceiver;

use super::extensions::*;
use super::*;

const WAIT: Duration = Duration::from_secs(2);

/// `MethodHandler` from a closure (same shape as the connection test harness).
struct FnHandler<F>(F);

#[async_trait]
impl<F, Fut> MethodHandler for FnHandler<F>
where
    F: Fn(Context, String, Option<Box<RawValue>>) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<Value, RequestError>> + Send,
{
    async fn handle(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        (self.0)(ctx, method.to_string(), params).await
    }
}

/// `ExtensionMethodHandler` from a closure.
struct FnExtHandler<F>(F);

#[async_trait]
impl<F, Fut> ExtensionMethodHandler for FnExtHandler<F>
where
    F: Fn(Context, String, Option<Box<RawValue>>) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<Value, RequestError>> + Send,
{
    async fn handle_extension_method(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        (self.0)(ctx, method.to_string(), params).await
    }
}

/// A connection under test plus the raw peer side of the pipe.
struct Peer {
    write: WriteHalf<DuplexStream>,
    lines: UnboundedReceiver<String>,
}

impl Peer {
    async fn send(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let l = tokio::time::timeout(WAIT, self.lines.recv())
            .await
            .expect("timed out")
            .expect("closed");
        serde_json::from_str(&l).unwrap()
    }
}

fn raw_pair(h: Option<Arc<dyn MethodHandler>>) -> (Connection, Peer) {
    let (ours, theirs) = duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    let conn = Connection::new(h, w, r);
    let (tr, tw): (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) = tokio::io::split(theirs);
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut br = BufReader::new(tr).lines();
        while let Ok(Some(l)) = br.next_line().await {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    (conn, Peer { write: tw, lines })
}

// --- name validation (Go validateExtensionMethodName / isExtensionMethodName) ---

#[test]
fn validate_extension_method_name_rules() {
    assert_eq!(
        validate_extension_method_name(""),
        Err("extension method name must be non-empty".to_string())
    );
    assert_eq!(
        validate_extension_method_name("noUnderscore"),
        Err("extension method name must start with '_' (got \"noUnderscore\")".to_string())
    );
    assert!(validate_extension_method_name("_").is_ok());
    assert!(validate_extension_method_name("_session/custom").is_ok());
}

#[test]
fn is_extension_method_name_rules() {
    assert!(is_extension_method_name("_x"));
    assert!(is_extension_method_name("_"));
    assert!(!is_extension_method_name(""));
    assert!(!is_extension_method_name("x"));
    assert!(!is_extension_method_name("$/cancel_request"));
    assert!(!is_extension_method_name("session/new"));
}

// --- dispatch (Go handleWithExtensions) ---

#[tokio::test]
async fn extension_method_routed_to_extension_handler() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    let ext: Arc<dyn ExtensionMethodHandler> = Arc::new(FnExtHandler(
        move |_ctx: Context, method: String, params: Option<Box<RawValue>>| {
            let seen = seen2.clone();
            async move {
                let echoed = json!({ "echo": method });
                seen.lock()
                    .unwrap()
                    .push((method, params.map(|p| p.get().to_string())));
                Ok(echoed)
            }
        },
    ));
    let core = Arc::new(FnHandler(|_ctx, method: String, _params| async move {
        panic!("core handler must not see extension method {method}")
    }));
    let disp = ExtensionsDispatcher::new(Some(ext), Some(core));
    let (_c, mut peer) = raw_pair(Some(Arc::new(disp)));
    peer.send(r#"{"jsonrpc":"2.0","id":7,"method":"_echo","params":{"x":1}}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg["result"], json!({ "echo": "_echo" }), "{msg}");
    assert_eq!(msg["id"], json!(7));
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[("_echo".to_string(), Some(r#"{"x":1}"#.to_string()))][..]
    );
}

#[tokio::test]
async fn extension_method_without_handler_returns_method_not_found() {
    // Go: `h, ok := a.agent.(ExtensionMethodHandler); if !ok -> NewMethodNotFound`.
    let core: Arc<dyn MethodHandler> = Arc::new(FnHandler(|_ctx, m: String, _p| async move {
        Ok(json!({ "core": m }))
    }));
    let disp = ExtensionsDispatcher::new(None, Some(core));
    let (_c, mut peer) = raw_pair(Some(Arc::new(disp)));
    peer.send(r#"{"jsonrpc":"2.0","id":1,"method":"_nope","params":{}}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg["error"]["code"], json!(-32601), "{msg}");
    assert_eq!(msg["error"]["data"]["method"], json!("_nope"), "{msg}");
}

#[tokio::test]
async fn non_extension_method_routed_to_core_handler() {
    let ext: Arc<dyn ExtensionMethodHandler> =
        Arc::new(FnExtHandler(|_ctx, m: String, _p| async move {
            panic!("extension handler must not see core method {m}")
        }));
    let core: Arc<dyn MethodHandler> =
        Arc::new(FnHandler(|_ctx, method: String, _params| async move {
            Ok(json!({ "core": method }))
        }));
    let disp = ExtensionsDispatcher::new(Some(ext), Some(core));
    let (_c, mut peer) = raw_pair(Some(Arc::new(disp)));
    peer.send(r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{}}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg["result"], json!({ "core": "session/new" }), "{msg}");
}

#[tokio::test]
async fn core_method_without_core_handler_returns_method_not_found() {
    let ext: Arc<dyn ExtensionMethodHandler> =
        Arc::new(FnExtHandler(|_ctx, m: String, _p| async move {
            panic!("extension handler must not see core method {m}")
        }));
    let disp = ExtensionsDispatcher::new(Some(ext), None);
    let (_c, mut peer) = raw_pair(Some(Arc::new(disp)));
    peer.send(r#"{"jsonrpc":"2.0","id":3,"method":"session/new","params":{}}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg["error"]["code"], json!(-32601), "{msg}");
    assert_eq!(
        msg["error"]["data"]["method"],
        json!("session/new"),
        "{msg}"
    );
}

#[tokio::test]
async fn extension_handler_error_propagates() {
    // Go: `resp, err := h.HandleExtensionMethod(...); if err != nil -> toReqErr(err)`.
    let ext: Arc<dyn ExtensionMethodHandler> = Arc::new(FnExtHandler(|_ctx, _m, _p| async move {
        Err(RequestError::internal_error(Some(
            json!({ "error": "boom" }),
        )))
    }));
    let disp = ExtensionsDispatcher::new(Some(ext), None);
    let (_c, mut peer) = raw_pair(Some(Arc::new(disp)));
    peer.send(r#"{"jsonrpc":"2.0","id":4,"method":"_fail","params":{}}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg["error"]["code"], json!(-32603), "{msg}");
    assert_eq!(msg["error"]["data"]["error"], json!("boom"), "{msg}");
}

#[tokio::test]
async fn unknown_extension_notification_sends_no_response() {
    // Go connection.go: `-32601` + `_`-prefixed notification errors are
    // ignored (no response line on the wire).
    let disp = ExtensionsDispatcher::new(None, None);
    let (_c, mut peer) = raw_pair(Some(Arc::new(disp)));
    peer.send(r#"{"jsonrpc":"2.0","method":"_unknown_note","params":{}}"#)
        .await;
    // Nothing must come back within the wait window.
    let r = tokio::time::timeout(Duration::from_millis(150), peer.next()).await;
    assert!(r.is_err(), "unexpected response to extension notification");
}

// --- CallExtension / NotifyExtension (Go validation + send) ---

#[tokio::test]
async fn call_extension_rejects_invalid_method_names() {
    let (c, mut peer) = raw_pair(None);
    match call_extension(&c, &Context::background(), "x", None).await {
        Err(ExtensionError::InvalidMethodName(m)) => {
            assert!(m.contains("must start with '_'"), "{m}");
        }
        other => panic!("expected invalid name, got {other:?}"),
    }
    match call_extension(&c, &Context::background(), "", None).await {
        Err(ExtensionError::InvalidMethodName(m)) => {
            assert_eq!(m, "extension method name must be non-empty");
        }
        other => panic!("expected invalid name, got {other:?}"),
    }
    // Nothing may hit the wire for rejected names.
    let r = tokio::time::timeout(Duration::from_millis(150), peer.next()).await;
    assert!(r.is_err(), "rejected call_extension sent a line");
}

#[tokio::test]
async fn call_extension_roundtrip() {
    let (c, mut peer) = raw_pair(None);
    let c2 = c.clone();
    let task = tokio::spawn(async move {
        call_extension(
            &c2,
            &Context::background(),
            "_echo",
            Some(&json!({ "x": 1 })),
        )
        .await
    });
    let req = peer.next().await;
    assert_eq!(req["method"], json!("_echo"), "{req}");
    assert_eq!(req["params"], json!({ "x": 1 }), "{req}");
    let id = req["id"].as_i64().expect("request id");
    peer.send(&format!(
        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"ok":true}}}}"#
    ))
    .await;
    let got = task.await.unwrap().expect("call_extension ok");
    assert_eq!(got, json!({ "ok": true }));
}

#[tokio::test]
async fn call_extension_propagates_request_error() {
    let (c, mut peer) = raw_pair(None);
    let c2 = c.clone();
    let task =
        tokio::spawn(
            async move { call_extension(&c2, &Context::background(), "_nope", None).await },
        );
    let req = peer.next().await;
    let id = req["id"].as_i64().expect("request id");
    peer.send(&format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"Method not found","data":{{"method":"_nope"}}}}}}"#
    ))
    .await;
    match task.await.unwrap() {
        Err(ExtensionError::Request(e)) => {
            assert_eq!(e.code, -32601);
            assert_eq!(e.data, Some(json!({ "method": "_nope" })));
        }
        other => panic!("expected request error, got {other:?}"),
    }
}

#[tokio::test]
async fn notify_extension_sends_notification() {
    let (c, mut peer) = raw_pair(None);
    notify_extension(
        &c,
        &Context::background(),
        "_note",
        Some(&json!({ "i": 1 })),
    )
    .await
    .expect("notify ok");
    let msg = peer.next().await;
    assert_eq!(msg["method"], json!("_note"), "{msg}");
    assert_eq!(msg["params"], json!({ "i": 1 }), "{msg}");
    assert!(
        msg.get("id").is_none(),
        "notification must not carry an id: {msg}"
    );
}

#[tokio::test]
async fn notify_extension_rejects_invalid_method_names() {
    let (c, mut peer) = raw_pair(None);
    match notify_extension(&c, &Context::background(), "nope", None).await {
        Err(ExtensionError::InvalidMethodName(_)) => {}
        other => panic!("expected invalid name, got {other:?}"),
    }
    let r = tokio::time::timeout(Duration::from_millis(150), peer.next()).await;
    assert!(r.is_err(), "rejected notify_extension sent a line");
}
