//! `wasm-bindgen` exports (Go `main` registering `globalThis.dockerAgent`).
//!
//! Exposed: the event projector and the reply parsers, which hosts that
//! run the agent loop elsewhere (e.g. the API server's SSE stream) use to
//! drive the same UI. `parseConfig`/`listAgents`/`createSession`/`chat` are
//! blocked: the crates they need do not build for wasm32 yet (see
//! `docs/port/wasm.md`).

use wasm_bindgen::prelude::*;

use crate::answers::{parse_decision, parse_elicitation_answer};
use crate::events::{Input, Projector};

fn to_js(v: &serde_json::Value) -> Result<JsValue, JsValue> {
    v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

use serde::Serialize as _;

fn from_js(v: JsValue) -> serde_json::Value {
    serde_wasm_bindgen::from_value(v).unwrap_or(serde_json::Value::Null)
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
    pub fn project(&mut self, event: JsValue) -> Result<JsValue, JsValue> {
        let out = self.0.project(&Input::Runtime(from_js(event)));
        to_js(&serde_json::Value::Array(out))
    }
}

/// Go `parseDecision`: `{decision, toolName, reason}`.
#[wasm_bindgen(js_name = parseDecision)]
pub fn js_parse_decision(reply: JsValue) -> Result<JsValue, JsValue> {
    let d = parse_decision(&from_js(reply));
    to_js(&serde_json::json!({"decision": d.decision, "toolName": d.tool_name, "reason": d.reason}))
}

/// Go `parseElicitationAnswer`: `{id, action, content}`.
#[wasm_bindgen(js_name = parseElicitationAnswer)]
pub fn js_parse_elicitation_answer(reply: JsValue) -> Result<JsValue, JsValue> {
    let a = parse_elicitation_answer(&from_js(reply));
    to_js(&serde_json::json!({"id": a.id, "action": a.action, "content": a.content}))
}
