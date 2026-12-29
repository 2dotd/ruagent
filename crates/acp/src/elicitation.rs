//! Port of docker-agent `pkg/acp/elicitation.go` and the request/response
//! checks of `elicitation_transport.go`: toolset elicitations during a turn
//! are forwarded to the client as `elicitation/create`, scoped to the
//! session, and the client's answer is validated before it reaches the
//! tool.
//!
//! Requests the client must not see are declined locally: empty or
//! oversized messages, OAuth flows, credential fields or labels, schemas
//! outside the flat MCP form subset, non-http(s) URLs, lossy numbers, and
//! modes the client did not advertise. Answers that fail the schema, carry
//! lossy numbers, or exceed the size cap become a decline.
//!
//! Deviation: the Go SDK form/URL types lack a top-level `sessionId`, so Go
//! smuggles it through `_meta` and rewrites the outbound line
//! (`elicitationWriter`), then inspects the raw response line
//! (`elicitationReader`). Here the request is serialized with `sessionId`
//! directly and the response is read as raw JSON, which gives the same
//! wire shape and the same checks without stream rewriting.

use std::sync::{Arc, Weak};

use ruagent_core::Context;
use ruagent_support::elicitationform as form;
use ruagent_tools::elicitation::{
    ElicitParams, ElicitationAction, ElicitationHandler, ElicitationResult,
};
use serde_json::{json, Map, Value};

use crate::sdk::agent::AgentSideConnection;
use crate::sdk::types_gen::{
    ElicitationCapabilities, UnstableElicitationSchema, CLIENT_METHOD_ELICITATION_CREATE,
};

/// Go `elicitationSessionKey` (elicitation_transport.go:20): reserved in
/// request metadata.
pub const ELICITATION_SESSION_KEY: &str = "docker-agent/internal-acp-session";

fn decline() -> ElicitationResult {
    ElicitationResult {
        action: ElicitationAction::Decline,
        ..Default::default()
    }
}

fn canceled() -> ruagent_core::Error {
    ruagent_core::Error::Other(anyhow::anyhow!("context canceled"))
}

/// Go `(*Agent).elicitationHandler` (elicitation.go:15): `None` when the
/// client advertised neither form nor URL elicitation.
pub fn elicitation_handler(
    conn: Option<Weak<AgentSideConnection>>,
    caps: Option<ElicitationCapabilities>,
    sid: &str,
) -> Option<ElicitationHandler> {
    let conn = conn?;
    let caps = caps.filter(|c| c.form.is_some() || c.url.is_some())?;
    let sid = sid.to_string();
    Some(Arc::new(move |ctx: Context, req: ElicitParams| {
        let conn = conn.clone();
        let caps = caps.clone();
        let sid = sid.clone();
        Box::pin(async move { elicit(&ctx, conn, &caps, &sid, req).await })
    }))
}

async fn elicit(
    ctx: &Context,
    conn: Weak<AgentSideConnection>,
    caps: &ElicitationCapabilities,
    sid: &str,
    req: ElicitParams,
) -> ruagent_core::Result<ElicitationResult> {
    if ctx.is_cancelled() {
        return Err(canceled());
    }
    let url = req.url.clone().unwrap_or_default();
    if req.message.is_empty() || req.message.len() + url.len() > form::MAX_BYTES {
        return Ok(decline());
    }
    let meta: Map<String, Value> = match &req.meta {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    if meta.contains_key(ELICITATION_SESSION_KEY) || form::oauth_flow(Some(&meta)) {
        return Ok(decline());
    }
    let trace = crate::trace_context::trace_meta(ctx, Some(&meta.clone().into_iter().collect()))
        .unwrap_or_default();
    let meta: Map<String, Value> = trace.into_iter().collect();
    let mode = req
        .mode
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| if url.is_empty() { "form" } else { "url" }.to_string());
    let mut params = Map::new();
    let mut schema = None;
    match mode.as_str() {
        "form" => {
            if caps.form.is_none()
                || form::credential_field(&req.message)
                || form::sensitive_labels(&meta)
            {
                return Ok(decline());
            }
            let input = req.requested_schema.clone().unwrap_or(Value::Null);
            let Ok(parsed) = form::parse(&input) else {
                return Ok(decline());
            };
            let Ok(typed) = serde_json::from_str::<UnstableElicitationSchema>(&parsed.raw) else {
                return Ok(decline());
            };
            params.insert("requestedSchema".into(), json!(typed));
            schema = Some(parsed);
        }
        "url" => {
            if caps.url.is_none() || !form::valid_url(&url) {
                return Ok(decline());
            }
            params.insert("url".into(), json!(url));
            params.insert(
                "elicitationId".into(),
                json!(uuid::Uuid::new_v4().to_string()),
            );
        }
        _ => return Ok(decline()),
    }
    // Generated SDK unions round-trip numbers through floats: refuse lossy
    // inputs up front (Go marshals the same trio).
    let original = json!({"Message": req.message, "Schema": req.requested_schema, "Meta": meta});
    let original = original.to_string();
    if original.len() > form::MAX_BYTES || !form::safe_numbers(&original) {
        return Ok(decline());
    }
    params.insert("mode".into(), json!(mode));
    params.insert("message".into(), json!(req.message));
    params.insert("sessionId".into(), json!(sid));
    if !meta.is_empty() {
        params.insert("_meta".into(), Value::Object(meta));
    }
    let encoded = Value::Object(params).to_string();
    if encoded.len() > form::MAX_BYTES {
        return Ok(decline());
    }
    if ctx.is_cancelled() {
        return Err(canceled());
    }
    let Some(conn) = conn.upgrade() else {
        return Ok(decline());
    };
    let raw = serde_json::value::RawValue::from_string(encoded).expect("valid JSON");
    let response = conn
        .send_request_raw(ctx, CLIENT_METHOD_ELICITATION_CREATE, Some(raw))
        .await;
    if ctx.is_cancelled() {
        return Err(canceled());
    }
    let Ok(Some(response)) = response else {
        return Ok(decline());
    };
    let text = response.get();
    let Ok(Value::Object(result)) = serde_json::from_str::<Value>(text) else {
        return Ok(decline());
    };
    if text.len() > form::MAX_BYTES {
        return Ok(decline());
    }
    match result.get("action").and_then(Value::as_str) {
        Some("accept") => {
            if mode == "url" {
                return Ok(ElicitationResult {
                    action: ElicitationAction::Accept,
                    ..Default::default()
                });
            }
            if !form::safe_numbers(text) {
                return Ok(decline());
            }
            let content = match result.get("content") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(c)) => c.clone(),
                Some(_) => return Ok(decline()),
            };
            if schema
                .as_ref()
                .is_some_and(|s| s.validate(&content).is_err())
            {
                return Ok(decline());
            }
            Ok(ElicitationResult {
                action: ElicitationAction::Accept,
                content: content.into_iter().collect(),
            })
        }
        Some("cancel") => Ok(ElicitationResult {
            action: ElicitationAction::Cancel,
            ..Default::default()
        }),
        _ => Ok(decline()),
    }
}
