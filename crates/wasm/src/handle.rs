//! Port of `handle.go` `sessionHandle` (wasm32 only): the JS object
//! `createSession` hands back, with `send`, `confirm`,
//! `respondToElicitation`, `restart`, `abort` and `close` over a
//! [`ChatSession`].
//!
//! Deviation: the browser runs one thread, so `confirm` and
//! `respondToElicitation` apply the answer before returning their (already
//! settled) promise; Go settles them on a goroutine while the turn waits.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Array, Function, Object, Promise, Reflect};
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::answers::{parse_decision, parse_elicitation_answer};
use crate::bridge::{first_arg, js_to_json, notify, promise, rejected_promise, to_js};
use crate::session::{Backend, ChatSession, Handle, ERR_RUN_ACTIVE};

pub(crate) type Method = Closure<dyn FnMut(Array) -> JsValue>;

thread_local! {
    /// Go `closedStubs`: a closed handle's methods, so late calls fail
    /// clearly; close stays idempotent and abort a no-op.
    static CLOSED_STUBS: JsValue = js_sys::eval(
        r#"({
  send: () => Promise.reject(new Error("session is closed")),
  confirm: () => Promise.reject(new Error("session is closed")),
  respondToElicitation: () => Promise.reject(new Error("session is closed")),
  restart: () => Promise.reject(new Error("session is closed")),
  abort: () => {},
  close: () => Promise.resolve(),
})"#,
    )
    .expect("closed stubs");

    /// Hands a Rust method every call argument, so it can tell a missing
    /// argument from `undefined` (Go `len(args)`).
    static VARIADIC: Function = js_sys::eval(
        "(function (f) { return function () { return f(Array.prototype.slice.call(arguments)); }; })",
    )
    .expect("variadic adapter")
    .unchecked_into();
}

struct SessionHandle<B: Backend> {
    session: RefCell<ChatSession<B>>,
    /// Answers and aborts reach a running turn through this, never
    /// through `session` (borrowed by the turn).
    handle: Handle,
    on_event: JsValue,
    obj: Object,
    /// `None` once released by `close` (Go `release sync.Once`).
    funcs: RefCell<Option<Vec<(&'static str, Method)>>>,
}

/// Go `newSessionHandle`: every method returns a Promise except `abort`,
/// which is synchronous and never fails.
pub fn new_session_handle<B: Backend + 'static>(
    session: ChatSession<B>,
    on_event: JsValue,
) -> JsValue {
    let h = Rc::new(SessionHandle {
        handle: session.handle(),
        session: RefCell::new(session),
        on_event,
        obj: Object::new(),
        funcs: RefCell::new(Some(Vec::new())),
    });
    method(&h, "send", |h, args| h.send(&args).into());
    method(&h, "confirm", |h, args| h.confirm(&args).into());
    method(&h, "respondToElicitation", |h, args| {
        h.respond_to_elicitation(&args).into()
    });
    method(&h, "restart", |h, _| h.restart().into());
    method(&h, "abort", |h, _| {
        h.handle.abort();
        JsValue::UNDEFINED
    });
    method(&h, "close", |h, _| h.close().into());
    h.obj.clone().into()
}

/// A JS function handing `f` every call argument as one array.
pub(crate) fn variadic(f: &Method) -> JsValue {
    VARIADIC
        .with(|v| v.call1(&JsValue::UNDEFINED, f.as_ref()))
        .unwrap_or(JsValue::UNDEFINED)
}

/// Go `method`: registers a JS function the handle releases on close.
/// The closures hold the handle, a cycle `close` breaks.
fn method<B: Backend + 'static>(
    h: &Rc<SessionHandle<B>>,
    name: &'static str,
    f: impl Fn(&Rc<SessionHandle<B>>, Array) -> JsValue + 'static,
) {
    let this = Rc::clone(h);
    let closure: Method = Closure::new(move |args: Array| f(&this, args));
    let _ = Reflect::set(&h.obj, &name.into(), &variadic(&closure));
    if let Some(funcs) = h.funcs.borrow_mut().as_mut() {
        funcs.push((name, closure));
    }
}

fn settled(r: Result<(), String>) -> Promise {
    match r {
        Ok(()) => Promise::resolve(&JsValue::UNDEFINED),
        Err(e) => rejected_promise(&e),
    }
}

impl<B: Backend + 'static> SessionHandle<B> {
    /// Go `send`: the turn is reserved before the promise is handed back,
    /// so `session.send(p); session.abort()` cancels it.
    fn send(self: &Rc<Self>, args: &Array) -> Promise {
        let Some(prompt) = first_arg(args).as_string() else {
            return rejected_promise("send: expected a prompt string");
        };
        if let Err(e) = self.session.borrow().reserve() {
            return rejected_promise(&e);
        }
        let h = Rc::clone(self);
        promise(async move {
            let mut session = h
                .session
                .try_borrow_mut()
                .map_err(|_| ERR_RUN_ACTIVE.to_string())?;
            session
                .run_reserved(&prompt, |event| h.emit(event))
                .map(|r| to_js(&r))
        })
    }

    /// Go `emit`: without a handler nobody can answer, so confirmations
    /// and elicitations are declined instead of stalling the turn.
    fn emit(&self, event: &Value) {
        if !self.on_event.is_function() {
            self.handle.answer(event, &Value::Null);
            return;
        }
        notify(&self.on_event, event);
    }

    /// Go `confirm`: `confirm(decision, reason?)` or
    /// `confirm({decision, toolName?, reason?})`.
    fn confirm(&self, args: &Array) -> Promise {
        if args.length() < 1 {
            return rejected_promise("confirm: expected a decision");
        }
        let mut d = parse_decision(&js_to_json(&args.get(0)));
        if let Some(reason) = args.get(1).as_string() {
            d.reason = reason;
        }
        settled(self.handle.confirm(&d.decision, &d.tool_name, &d.reason))
    }

    /// Go `respondToElicitation`: `respondToElicitation({id, action, content?})`.
    fn respond_to_elicitation(&self, args: &Array) -> Promise {
        let v = first_arg(args);
        if !v.is_object() || v.is_function() {
            return rejected_promise("respondToElicitation: expected {id, action, content?}");
        }
        let a = parse_elicitation_answer(&js_to_json(&v));
        if a.id.is_empty() {
            return rejected_promise("respondToElicitation: id is required");
        }
        settled(
            self.handle
                .respond_to_elicitation(&a.id, &a.action, a.content),
        )
    }

    /// Go `restart`.
    fn restart(self: &Rc<Self>) -> Promise {
        let h = Rc::clone(self);
        promise(async move {
            let mut session = h
                .session
                .try_borrow_mut()
                .map_err(|_| ERR_RUN_ACTIVE.to_string())?;
            session.restart().map(|()| JsValue::UNDEFINED)
        })
    }

    /// Go `close`: closes the session, then swaps every method for its
    /// closed stub and releases the closures, once.
    fn close(self: &Rc<Self>) -> Promise {
        let h = Rc::clone(self);
        promise(async move {
            let err = match h.session.try_borrow_mut() {
                Ok(mut session) => session.close(),
                Err(_) => Err(ERR_RUN_ACTIVE.to_string()),
            };
            if let Some(funcs) = h.funcs.borrow_mut().take() {
                CLOSED_STUBS.with(|stubs| {
                    for (name, _) in &funcs {
                        let stub =
                            Reflect::get(stubs, &(*name).into()).unwrap_or(JsValue::UNDEFINED);
                        let _ = Reflect::set(&h.obj, &(*name).into(), &stub);
                    }
                });
                drop(funcs);
            }
            err.map(|()| JsValue::UNDEFINED)
        })
    }
}
