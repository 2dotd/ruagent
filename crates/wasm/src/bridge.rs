//! Port of `bridge.go`'s JS glue (wasm32 only): error sentinels, promises,
//! event delivery to the page's `onEvent` and awaiting the thenables it
//! returns. The JSON-side helpers (`stringField`, `jsObjectToStringMap`,
//! `configToMap`, …) live in the portable modules.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use futures::channel::oneshot;
use futures::future::{select, Either};
use js_sys::{Array, Function, Object, Promise, Reflect, JSON};
use serde::Serialize as _;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// Go `context.Canceled.Error()`, what `awaitJS` returns once the turn ends.
pub const ERR_CANCELED: &str = "context canceled";

/// JSON value → plain JS value (maps become objects, like `js.ValueOf`).
pub fn to_js(v: &Value) -> JsValue {
    v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .unwrap_or(JsValue::UNDEFINED)
}

fn get(v: &JsValue, name: &str) -> JsValue {
    Reflect::get(v, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

/// Go `js.Value.Type() == js.TypeObject`: `typeof v === "object"`, not null.
fn is_object(v: &JsValue) -> bool {
    v.is_object() && !v.is_function()
}

/// Go `throwingError`: the `{__error}` sentinel the JS wrappers re-throw.
pub fn throwing_error(msg: &str) -> JsValue {
    let o = Object::new();
    let _ = Reflect::set(&o, &"__error".into(), &msg.into());
    o.into()
}

/// Go `jsError`: a JS `Error` for `Promise.reject`.
pub fn js_error(msg: &str) -> JsValue {
    js_sys::Error::new(msg).into()
}

/// Go `rejectedPromise`: rejects at once, for calls that fail before any
/// work starts.
pub fn rejected_promise(msg: &str) -> Promise {
    new_promise(|_, reject| {
        let _ = reject.call1(&JsValue::UNDEFINED, &js_error(msg));
    })
}

/// Go `newPromise`: the executor runs synchronously inside the `Promise`
/// constructor and gets `resolve`/`reject`.
pub fn new_promise(executor: impl FnOnce(Function, Function)) -> Promise {
    let mut executor = Some(executor);
    let mut cb = |resolve: Function, reject: Function| {
        if let Some(f) = executor.take() {
            f(resolve, reject);
        }
    };
    Promise::new(&mut cb)
}

/// Go `promise`: runs `fut` off the caller's stack (a microtask, where Go
/// starts a goroutine) and settles the promise with its result; errors
/// become rejections.
pub fn promise<F>(fut: F) -> Promise
where
    F: Future<Output = Result<JsValue, String>> + 'static,
{
    wasm_bindgen_futures::future_to_promise(async move { fut.await.map_err(|e| js_error(&e)) })
}

/// Go `emit`: calls `onEvent(payload)` and returns its result; undefined
/// when `onEvent` is not a function or throws (the throw is logged).
pub fn emit(on_event: &JsValue, payload: &Value) -> JsValue {
    let Some(f) = on_event.dyn_ref::<Function>() else {
        return JsValue::UNDEFINED;
    };
    match f.call1(&JsValue::UNDEFINED, &to_js(payload)) {
        Ok(v) => v,
        Err(e) => {
            warn("onEvent handler threw", &describe(&e));
            JsValue::UNDEFINED
        }
    }
}

/// Go `notify`: `emit` for side effects only. A returned promise is not
/// awaited; its rejection is logged instead of surfacing as unhandled.
pub fn notify(on_event: &JsValue, payload: &Value) {
    let result = emit(on_event, payload);
    if is_thenable(&result) {
        let p = Promise::resolve(&result);
        WARN_REJECTED.with(|warn_rejected| {
            if let Ok(then) = get(&p, "then").dyn_into::<Function>() {
                let _ = then.call2(&p, &JsValue::UNDEFINED, warn_rejected);
            }
        });
    }
}

fn warn(msg: &str, reason: &str) {
    web_sys::console::warn_2(&msg.into(), &reason.into());
}

thread_local! {
    /// Go `warnRejected`: one callback for the program's lifetime, shared
    /// by every `notify`.
    static WARN_REJECTED: Function = Closure::<dyn FnMut(JsValue)>::new(|reason: JsValue| {
        warn("onEvent handler rejected", &describe(&reason));
    })
    .into_js_value()
    .unchecked_into();

    /// Go `awaitGate`: settles a value into the callback exactly once and
    /// returns a disarm function.
    static AWAIT_GATE: Function = js_sys::eval(
        r#"(function (value, settle) {
  let armed = true;
  const once = (rejected) => (v) => {
    if (!armed) return;
    armed = false;
    settle(rejected, v);
  };
  Promise.resolve(value).then(once(false), once(true));
  return () => { armed = false; };
})"#,
    )
    .expect("await gate")
    .unchecked_into();
}

/// Go `isThenable`.
pub fn is_thenable(v: &JsValue) -> bool {
    is_object(v) && get(v, "then").is_function()
}

/// Go `awaitJS`: awaits a thenable until it settles or `cancelled`
/// completes (Go `ctx.Done()`); other values are returned as is. After
/// cancellation a late settlement is dropped on the JS side.
pub async fn await_js(v: JsValue, cancelled: impl Future<Output = ()>) -> Result<JsValue, String> {
    if !is_thenable(&v) {
        return Ok(v);
    }
    let (tx, rx) = oneshot::channel::<Result<JsValue, String>>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let settle =
        Closure::<dyn FnMut(JsValue, JsValue)>::new(move |rejected: JsValue, value: JsValue| {
            let Some(tx) = tx.borrow_mut().take() else {
                return;
            };
            let _ = tx.send(if rejected.is_truthy() {
                Err(format!("callback rejected: {}", describe(&value)))
            } else {
                Ok(value)
            });
        });
    let disarm = AWAIT_GATE.with(|gate| gate.call2(&JsValue::UNDEFINED, &v, settle.as_ref()));
    let cancelled = std::pin::pin!(cancelled);
    match select(rx, cancelled).await {
        Either::Left((Ok(result), _)) => result,
        Either::Left((Err(_), _)) => Err(ERR_CANCELED.into()),
        Either::Right(_) => {
            // JS and Rust never run at once, so nothing slips between the
            // disarm and dropping `settle`.
            if let Ok(f) = disarm.map(JsCast::unchecked_into::<Function>) {
                let _ = f.call0(&JsValue::UNDEFINED);
            }
            Err(ERR_CANCELED.into())
        }
    }
}

/// Go `firstArg`.
pub fn first_arg(args: &Array) -> JsValue {
    args.get(0)
}

/// Go `describe`: an Error's message, else `String(v)`.
pub fn describe(v: &JsValue) -> String {
    if is_object(v) {
        if let Some(m) = get(v, "message").as_string() {
            return m;
        }
    }
    let string: Function = get(&js_sys::global(), "String").unchecked_into();
    string
        .call1(&JsValue::UNDEFINED, v)
        .ok()
        .and_then(|s| s.as_string())
        .unwrap_or_default()
}

/// Go `stringifyJS`: `JSON.stringify` with JS exceptions (cycles, BigInt)
/// returned as errors.
pub fn stringify_js(v: &JsValue) -> Result<String, String> {
    match JSON::stringify(v) {
        Ok(s) => s
            .as_string()
            .ok_or_else(|| "JSON.stringify: value is not serializable".to_string()),
        Err(e) => Err(format!("JSON.stringify: {}", describe(&e))),
    }
}

/// Go `jsToJSON`: a JS value round-tripped through JSON; `null` when it
/// cannot be.
pub fn js_to_json(v: &JsValue) -> Value {
    stringify_js(v)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}
