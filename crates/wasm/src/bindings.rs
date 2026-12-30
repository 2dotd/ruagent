//! `wasm-bindgen` exports (Go `main` registering `globalThis.dockerAgent`).
//!
//! Exposed: the event projector and the reply parsers, which hosts that
//! run the agent loop elsewhere (e.g. the API server's SSE stream) use to
//! drive the same UI. `parseConfig`/`listAgents`/`createSession`/`chat` are
//! blocked: the crates they need do not build for wasm32 yet (see
//! `docs/port/wasm.md`); the JS glue they use is in [`crate::bridge`] and
//! [`crate::handle`].

use js_sys::Array;
use wasm_bindgen::prelude::*;

use crate::answers::{parse_decision, parse_elicitation_answer};
use crate::bridge::{js_to_json, to_js};
use crate::events::{Input, Projector};

/// Go `onEventArg`: the `onEvent` callback of `createSession`/`chat`.
pub fn on_event_arg(args: &Array) -> JsValue {
    let f = args.get(1);
    if f.is_function() {
        f
    } else {
        JsValue::UNDEFINED
    }
}

/// Go `eventProjector`, one per session.
#[wasm_bindgen(js_name = EventProjector)]
#[derive(Default)]
pub struct JsProjector(Projector);

#[wasm_bindgen(js_class = EventProjector)]
impl JsProjector {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Projects one runtime event (wire JSON) into zero or more page events.
    pub fn project(&mut self, event: JsValue) -> JsValue {
        let out = self.0.project(&Input::Runtime(js_to_json(&event)));
        to_js(&serde_json::Value::Array(out))
    }
}

/// Go `parseDecision`: `{decision, toolName, reason}`.
#[wasm_bindgen(js_name = parseDecision)]
pub fn js_parse_decision(reply: JsValue) -> JsValue {
    let d = parse_decision(&js_to_json(&reply));
    to_js(&serde_json::json!({"decision": d.decision, "toolName": d.tool_name, "reason": d.reason}))
}

/// Go `parseElicitationAnswer`: `{id, action, content}`.
#[wasm_bindgen(js_name = parseElicitationAnswer)]
pub fn js_parse_elicitation_answer(reply: JsValue) -> JsValue {
    let a = parse_elicitation_answer(&js_to_json(&reply));
    to_js(&serde_json::json!({"id": a.id, "action": a.action, "content": a.content}))
}
