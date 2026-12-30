//! Port of `main.go` `main`, `createSessionJS`, `chatJS`, `abortJS` and
//! `runCompatChat` (wasm32 only): registers `globalThis.dockerAgent`.
//!
//! The session factory is a [`BrowserHost`] (Go's package-level
//! `browserHost`). The runtime crates do not build for wasm32 yet (see
//! `docs/port/wasm.md`), so the module start registers [`NoRuntime`], whose
//! calls reject with [`ERR_NO_RUNTIME`]; an embedder with a wasm32 backend
//! calls [`register`] with its own host instead.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::oneshot;
use js_sys::{Array, Object, Promise, Reflect};
use ruagent_core::chat::{Message, MessageRole};
use serde_json::Value;
use wasm_bindgen::prelude::*;

use crate::bindings::on_event_arg;
use crate::bridge::{
    await_js, emit, first_arg, is_thenable, js_to_json, notify, promise, rejected_promise,
    stringify_js, throwing_error, to_js,
};
use crate::events::Input;
use crate::handle::{new_session_handle, variadic, Method};
use crate::options::{parse_session_options, SessionOptions};
use crate::session::{Backend, ChatSession, Handle, Responder, ERR_ABORTED};

/// Why [`NoRuntime`] refuses: the agent runtime does not build for wasm32.
pub const ERR_NO_RUNTIME: &str =
    "the agent runtime is not available in this wasm build (see docs/port/wasm.md)";

/// Go `host`: what `createSession`/`chat`/`parseConfig`/`listAgents` run on.
pub trait BrowserHost: 'static {
    type Backend: Backend + 'static;
    /// Go `host.openSession`; `history` seeds the conversation (`chat()`).
    fn open_session(
        &self,
        opts: &SessionOptions,
        history: Vec<Message>,
    ) -> Result<ChatSession<Self::Backend>, String>;
    /// Go `config.Load` + `configToMap`.
    fn parse_config(&self, yaml: &str) -> Result<Value, String>;
    /// Go `config.Load` + the agent list of `listAgentsJS`.
    fn list_agents(&self, yaml: &str) -> Result<Value, String>;
}

/// A backend that cannot exist: [`NoRuntime`] never opens a session.
pub enum NoBackend {}

impl Backend for NoBackend {
    fn send(&mut self, _: &str) -> Result<Box<dyn Iterator<Item = Input> + '_>, String> {
        match *self {}
    }
    fn responder(&self) -> Arc<dyn Responder> {
        match *self {}
    }
    fn last_assistant_content(&self) -> String {
        match *self {}
    }
    fn restart(&mut self) -> Result<(), String> {
        match *self {}
    }
    fn close(&mut self) -> Result<(), String> {
        match *self {}
    }
}

/// The host registered at module start until the runtime builds for wasm32.
pub struct NoRuntime;

impl BrowserHost for NoRuntime {
    type Backend = NoBackend;
    fn open_session(
        &self,
        _: &SessionOptions,
        _: Vec<Message>,
    ) -> Result<ChatSession<NoBackend>, String> {
        Err(ERR_NO_RUNTIME.into())
    }
    fn parse_config(&self, _: &str) -> Result<Value, String> {
        Err(ERR_NO_RUNTIME.into())
    }
    fn list_agents(&self, _: &str) -> Result<Value, String> {
        Err(ERR_NO_RUNTIME.into())
    }
}

/// Go `compatRun`: the `chat()` call in flight, so `abort()` can cancel it.
#[derive(Default)]
struct CompatRun {
    cancelled: Cell<bool>,
    /// The turn's session once it is open.
    session: RefCell<Option<Handle>>,
    /// `awaitJS` waits bounded by the turn (Go `turnCtx`): dropping a
    /// sender ends its wait.
    waits: RefCell<Vec<oneshot::Sender<()>>>,
}

impl CompatRun {
    /// Go `cancel()`.
    fn cancel(&self) {
        self.cancelled.set(true);
        if let Some(h) = self.session.borrow().as_ref() {
            h.abort();
        }
        self.end_waits();
    }

    fn end_waits(&self) {
        self.waits.borrow_mut().clear();
    }

    fn done(&self) -> impl Future<Output = ()> {
        let (tx, rx) = oneshot::channel();
        if self.cancelled.get() {
            drop(tx);
        } else {
            self.waits.borrow_mut().push(tx);
        }
        async move {
            let _ = rx.await;
        }
    }
}

thread_local! {
    /// Go `compatState`: only one `chat()` runs at a time; starting
    /// another cancels the previous.
    static COMPAT: RefCell<Option<Rc<CompatRun>>> = const { RefCell::new(None) };
}

/// Go `main`'s module start: registers `globalThis.dockerAgent` over
/// [`NoRuntime`].
#[wasm_bindgen(start)]
pub fn start() {
    register(NoRuntime);
}

/// Go `main`: `globalThis.dockerAgent = {parseConfig, listAgents, chat,
/// abort, createSession}`. The functions live for the page's lifetime.
pub fn register<H: BrowserHost>(host: H) {
    let host = Rc::new(host);
    let api = Object::new();
    let set = |name: &str, f: Method| {
        let _ = Reflect::set(&api, &name.into(), &variadic(&f));
        f.forget();
    };
    let h = Rc::clone(&host);
    set(
        "_parseConfig",
        Closure::new(move |args: Array| parse_config_js(&*h, &args)),
    );
    let h = Rc::clone(&host);
    set(
        "_listAgents",
        Closure::new(move |args: Array| list_agents_js(&*h, &args)),
    );
    let h = Rc::clone(&host);
    set(
        "chat",
        Closure::new(move |args: Array| chat_js(&h, &args).into()),
    );
    set("abort", Closure::new(|_: Array| abort_js()));
    let h = Rc::clone(&host);
    set(
        "createSession",
        Closure::new(move |args: Array| create_session_js(&h, &args).into()),
    );
    let _ = Reflect::set(&js_sys::global(), &"dockerAgent".into(), &api);

    // Wrap _parseConfig and _listAgents with JS shims that detect the
    // {__error: "..."} sentinel and throw a real Error.
    let _ = js_sys::eval(
        r#"
(function () {
  function wrapSync(name) {
    const raw = globalThis.dockerAgent["_" + name];
    globalThis.dockerAgent[name] = function () {
      const r = raw.apply(null, arguments);
      if (r && typeof r === "object" && typeof r.__error === "string") {
        throw new Error(r.__error);
      }
      return r;
    };
    delete globalThis.dockerAgent["_" + name];
  }
  wrapSync("parseConfig");
  wrapSync("listAgents");
})();
"#,
    );
}

/// Go `args[0].String()` for the YAML argument.
fn yaml_arg(args: &Array) -> String {
    first_arg(args).as_string().unwrap_or_default()
}

/// Go `parseConfigJS`.
fn parse_config_js<H: BrowserHost>(host: &H, args: &Array) -> JsValue {
    if args.length() < 1 {
        return throwing_error("parseConfig: expected yaml string argument");
    }
    match host.parse_config(&yaml_arg(args)) {
        Ok(v) => to_js(&v),
        Err(e) => throwing_error(&format!("parseConfig: {e}")),
    }
}

/// Go `listAgentsJS`.
fn list_agents_js<H: BrowserHost>(host: &H, args: &Array) -> JsValue {
    if args.length() < 1 {
        return throwing_error("listAgents: expected yaml string argument");
    }
    match host.list_agents(&yaml_arg(args)) {
        Ok(v) => to_js(&v),
        Err(e) => throwing_error(&format!("listAgents: {e}")),
    }
}

/// Go `parseSessionOptions` over the JS options object.
fn session_options(v: &JsValue) -> Result<SessionOptions, String> {
    if !v.is_object() || v.is_function() {
        return Err("expected an options object".into());
    }
    parse_session_options(&js_to_json(v))
}

/// Go `createSessionJS`.
fn create_session_js<H: BrowserHost>(host: &Rc<H>, args: &Array) -> Promise {
    if args.length() < 1 {
        return rejected_promise("createSession: expected an options object");
    }
    let opts = match session_options(&args.get(0)) {
        Ok(o) => o,
        Err(e) => return rejected_promise(&format!("createSession: {e}")),
    };
    let on_event = on_event_arg(args);
    let host = Rc::clone(host);
    promise(async move {
        let session = host
            .open_session(&opts, Vec::new())
            .map_err(|e| format!("createSession: {e}"))?;
        Ok(new_session_handle(session, on_event))
    })
}

/// Go `abortJS`: cancels the in-flight `chat()` call.
fn abort_js() -> JsValue {
    COMPAT.with(|c| {
        if let Some(run) = c.borrow().as_ref() {
            run.cancel();
        }
    });
    JsValue::UNDEFINED
}

/// Go `jsToMessages`.
fn js_to_messages(v: &JsValue) -> Result<Vec<Message>, String> {
    if !Array::is_array(v) {
        return Err("messages must be an array".into());
    }
    let encoded = stringify_js(v)?;
    serde_json::from_str(&encoded).map_err(|e| format!("decoding messages: {e}"))
}

/// Go `chatJS`: the stateless API, one session per call, seeded with the
/// caller's message history and closed when the turn ends.
fn chat_js<H: BrowserHost>(host: &Rc<H>, args: &Array) -> Promise {
    if args.length() < 1 {
        return rejected_promise("chat: expected at least one argument (options object)");
    }
    let raw = args.get(0);
    let opts = match session_options(&raw) {
        Ok(o) => o,
        Err(e) => return rejected_promise(&format!("chat: {e}")),
    };
    let messages = Reflect::get(&raw, &"messages".into()).unwrap_or(JsValue::UNDEFINED);
    let mut messages = match js_to_messages(&messages) {
        Ok(m) => m,
        Err(e) => return rejected_promise(&format!("chat: parsing messages: {e}")),
    };
    if messages.last().is_none_or(|m| m.role != MessageRole::User) {
        return rejected_promise("chat: the last message must be from the user");
    }
    let prompt = messages.pop().map(|m| m.content).unwrap_or_default();
    let on_event = on_event_arg(args);

    // Register the cancellation before anything runs so an abort() issued
    // right after chat() returns is not lost.
    let run = Rc::new(CompatRun::default());
    COMPAT.with(|c| {
        if let Some(prev) = c.borrow_mut().replace(Rc::clone(&run)) {
            prev.cancel();
        }
    });

    let host = Rc::clone(host);
    promise(async move {
        let result = run_compat_chat(&*host, &run, &opts, messages, &prompt, &on_event);
        run.end_waits();
        COMPAT.with(|c| {
            let mut c = c.borrow_mut();
            if c.as_ref().is_some_and(|a| Rc::ptr_eq(a, &run)) {
                *c = None;
            }
        });
        result.map(|r| to_js(&r))
    })
}

/// Go `runCompatChat`: confirmation and elicitation events wait for the
/// handler's reply (a returned thenable is awaited until it settles or the
/// turn ends); every other event is a notification.
fn run_compat_chat<H: BrowserHost>(
    host: &H,
    run: &Rc<CompatRun>,
    opts: &SessionOptions,
    history: Vec<Message>,
    prompt: &str,
    on_event: &JsValue,
) -> Result<Value, String> {
    if run.cancelled.get() {
        return Err(ERR_ABORTED.into());
    }
    let mut session = match host.open_session(opts, history) {
        Ok(s) => s,
        Err(_) if run.cancelled.get() => return Err(ERR_ABORTED.into()),
        Err(e) => return Err(e),
    };
    let handle = session.handle();
    *run.session.borrow_mut() = Some(handle.clone());
    let result = session.reserve().and_then(|()| {
        if run.cancelled.get() {
            handle.abort();
        }
        session.run_reserved(prompt, |event| {
            match event["type"].as_str().unwrap_or_default() {
                "tool_confirmation" | "elicitation" => answer_from(run, &handle, on_event, event),
                _ => notify(on_event, event),
            }
        })
    });
    let _ = session.close();
    result
}

/// Go `awaitJS(turnCtx, emit(onEvent, event))` then `answer`: an abort or
/// the end of the turn declines what the page has not answered yet.
fn answer_from(run: &Rc<CompatRun>, handle: &Handle, on_event: &JsValue, event: &Value) {
    let reply = emit(on_event, event);
    if !is_thenable(&reply) {
        handle.answer(event, &js_to_json(&reply));
        return;
    }
    let (handle, event, done) = (handle.clone(), event.clone(), run.done());
    wasm_bindgen_futures::spawn_local(async move {
        let reply = await_js(reply, done)
            .await
            .map(|v| js_to_json(&v))
            .unwrap_or(Value::Null);
        handle.answer(&event, &reply);
    });
}
