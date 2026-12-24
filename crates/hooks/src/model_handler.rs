//! Port of `pkg/hooks/model_handler.go`, `shape_guard_decision.go` and
//! `shape_pre_tool_use_decision.go`: `type: model` hooks.

use std::sync::{Arc, LazyLock};

use anyhow::{anyhow, bail, Context as _};
use async_trait::async_trait;
use ruagent_config::latest::StructuredOutput;
use ruagent_core::context::Context;
use ruagent_support::concurrent::Map;
use serde_json::{json, Value};

use crate::config::{event_contract, Hook};
use crate::handler::{Handler, HandlerEnv, HandlerFactory, HandlerResult};
use crate::model_prompt::{parse_prompt, PromptRenderer};
use crate::protocol::raw_fields;
use crate::types::{Decision, EventType, HookSpecificOutput, Input, Output, DECISION_BLOCK_VALUE};

/// Go `ModelClient`: the runtime's seam to the provider stack.
#[async_trait]
pub trait ModelClient: Send + Sync {
    async fn ask(
        &self,
        ctx: &Context,
        model_spec: &str,
        system: &str,
        user: &str,
        schema: Option<&StructuredOutput>,
    ) -> anyhow::Result<String>;
}

/// Go `ResponseShape`: interprets a raw model reply as hook output.
pub type ResponseShape =
    Arc<dyn Fn(&str, Option<&Input>) -> Result<Option<Output>, String> + Send + Sync>;

/// Go `ShapeGuardDecision`.
pub const SHAPE_GUARD_DECISION: &str = "guard_decision";
/// Go `ShapePreToolUseDecision`.
pub const SHAPE_PRE_TOOL_USE_DECISION: &str = "pre_tool_use_decision";

struct ShapeRegistry {
    shapes: Map<String, ResponseShape>,
    schemas: Map<String, Option<StructuredOutput>>,
}

static SHAPES: LazyLock<ShapeRegistry> = LazyLock::new(|| {
    let r = ShapeRegistry {
        shapes: Map::new(),
        schemas: Map::new(),
    };
    r.shapes
        .store(SHAPE_GUARD_DECISION.into(), Arc::new(guard_decision_shape));
    r.schemas.store(
        SHAPE_GUARD_DECISION.into(),
        Some(decision_schema(
            SHAPE_GUARD_DECISION,
            "Allow or deny the operation",
            &["allow", "deny"],
        )),
    );
    r.shapes.store(
        SHAPE_PRE_TOOL_USE_DECISION.into(),
        Arc::new(pre_tool_use_decision_shape),
    );
    r.schemas.store(
        SHAPE_PRE_TOOL_USE_DECISION.into(),
        Some(decision_schema(
            SHAPE_PRE_TOOL_USE_DECISION,
            "Verdict for a single pre_tool_use call",
            &["allow", "ask", "deny"],
        )),
    );
    r
});

fn decision_schema(name: &str, description: &str, values: &[&str]) -> StructuredOutput {
    let schema = json!({
        "type": "object",
        "properties": {
            "decision": {"type": "string", "enum": values},
            "reason": {"type": "string"},
        },
        "required": ["decision", "reason"],
        "additionalProperties": false,
    });
    StructuredOutput {
        name: name.into(),
        description: description.into(),
        strict: true,
        schema: serde_json::from_value(schema).unwrap_or_default(),
        ..Default::default()
    }
}

/// Go `RegisterResponseShape`. The empty name is reserved for the default shape.
pub fn register_response_shape(name: &str, shape: ResponseShape) -> anyhow::Result<()> {
    if name.is_empty() {
        bail!("response shape name must not be empty");
    }
    SHAPES.shapes.store(name.into(), shape);
    Ok(())
}

/// Go `RegisterResponseSchema`.
pub fn register_response_schema(name: &str, schema: Option<StructuredOutput>) -> anyhow::Result<()> {
    if name.is_empty() {
        bail!("response schema name must not be empty");
    }
    SHAPES.schemas.store(name.into(), schema);
    Ok(())
}

pub(crate) fn lookup_shape(name: &str) -> Option<ResponseShape> {
    if name.is_empty() {
        return Some(Arc::new(default_shape));
    }
    SHAPES.shapes.load(&name.to_string())
}

pub(crate) fn lookup_schema(name: &str) -> Option<StructuredOutput> {
    if name.is_empty() {
        return None;
    }
    SHAPES.schemas.load(&name.to_string()).flatten()
}

/// Go `defaultShape`: the reply becomes additional_context.
fn default_shape(raw: &str, input: Option<&Input>) -> Result<Option<Output>, String> {
    let Some(input) = input else { return Ok(None) };
    Ok(Output::additional_context(input.hook_event_name.clone(), raw.trim()))
}

/// Go `modelSystemPrompt`.
pub const MODEL_SYSTEM_PROMPT: &str = "You are a hook running inside an autonomous agent.
Follow the user's instructions exactly and reply ONLY with content the
hook contract expects: when a JSON schema is supplied, return a single
JSON object matching it with no surrounding prose or markdown fences;
otherwise return concise free-form text suitable for direct injection
as additional context.";

struct NilClient;

#[async_trait]
impl ModelClient for NilClient {
    async fn ask(
        &self,
        _: &Context,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&StructuredOutput>,
    ) -> anyhow::Result<String> {
        bail!("model hook: no ModelClient configured (runtime did not register one)")
    }
}

/// Go `NewModelFactory`. `None` registers a client that errors on first use.
pub fn new_model_factory(client: Option<Arc<dyn ModelClient>>) -> HandlerFactory {
    let client = client.unwrap_or_else(|| Arc::new(NilClient));
    Arc::new(move |_: &HandlerEnv, hook: &Hook| {
        if hook.model.is_empty() {
            bail!("model hook requires a non-empty model");
        }
        if hook.prompt.is_empty() {
            bail!("model hook requires a non-empty prompt");
        }
        let shape = lookup_shape(&hook.schema).ok_or_else(|| {
            anyhow!(
                "model hook: unknown schema {:?} (register one with hooks.RegisterResponseShape)",
                hook.schema
            )
        })?;
        let render = parse_prompt(&hook.prompt).map_err(|e| anyhow!("model hook: {e}"))?;
        let system = if hook.system_prompt.is_empty() {
            MODEL_SYSTEM_PROMPT.to_string()
        } else {
            hook.system_prompt.clone()
        };
        Ok(Box::new(ModelHandler {
            client: client.clone(),
            model: hook.model.clone(),
            system,
            render,
            schema: lookup_schema(&hook.schema),
            shape,
        }) as Box<dyn Handler>)
    })
}

struct ModelHandler {
    client: Arc<dyn ModelClient>,
    model: String,
    system: String,
    render: PromptRenderer,
    schema: Option<StructuredOutput>,
    shape: ResponseShape,
}

#[async_trait]
impl Handler for ModelHandler {
    async fn run(&self, ctx: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        let input: Input = serde_json::from_slice(input).context("decode hook input")?;
        let prompt = (self.render)(&input).map_err(|e| anyhow!("render prompt: {e}"))?;
        let raw = self
            .client
            .ask(ctx, &self.model, &self.system, &prompt, self.schema.as_ref())
            .await
            .map_err(|e| anyhow!("model {}: {e:#}", self.model))?;
        let output = (self.shape)(&raw, Some(&input)).map_err(|e| anyhow!("interpret reply: {e}"))?;
        Ok(HandlerResult {
            output,
            ..Default::default()
        })
    }
}

/// Go `guardDecisionShape`: strict `{"decision","reason"}` string object.
pub(crate) fn guard_decision_shape(raw: &str, input: Option<&Input>) -> Result<Option<Output>, String> {
    if !input.is_some_and(|i| event_contract(&i.hook_event_name).can_block) {
        return Err("guard_decision requires a blocking event".into());
    }
    let fields = raw_fields(raw).map_err(|_| "invalid guard verdict".to_string())?;
    let mut decision = None;
    let mut reason = None;
    for (k, v) in fields.0 {
        let slot = match k.as_str() {
            "decision" => &mut decision,
            "reason" => &mut reason,
            _ => return Err("invalid guard verdict field".into()),
        };
        if slot.is_some() {
            return Err("duplicate guard verdict field".into());
        }
        let Ok(Value::String(s)) = serde_json::from_str::<Value>(v.get()) else {
            return Err("invalid guard verdict value".into());
        };
        *slot = Some(s);
    }
    let (Some(decision), Some(reason)) = (decision, reason) else {
        return Err("invalid guard verdict".into());
    };
    match decision.as_str() {
        "allow" => Ok(Some(Output {
            r#continue: Some(true),
            ..Default::default()
        })),
        "deny" => Ok(Some(Output {
            decision: DECISION_BLOCK_VALUE.into(),
            reason,
            ..Default::default()
        })),
        _ => Err("guard verdict must be allow or deny".into()),
    }
}

/// Go `preToolUseDecisionShape`: lenient about fences and prose.
pub(crate) fn pre_tool_use_decision_shape(
    raw: &str,
    input: Option<&Input>,
) -> Result<Option<Output>, String> {
    let body = extract_json_object(raw)?;
    let v: Value = serde_json::from_str(body).map_err(|e| format!("parse decision json: {e}"))?;
    let field = |k: &str| -> Result<String, String> {
        match v.get(k) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(other) => Err(format!(
                "parse decision json: json: cannot unmarshal {} into string field {k}",
                json_kind(other)
            )),
        }
    };
    let decision = normalize_decision(&field("decision")?)?;
    let mut reason = field("reason")?.trim().to_string();
    if reason.is_empty() {
        reason = "no reason provided".into();
    }
    let event = input
        .map(|i| i.hook_event_name.clone())
        .filter(|e| !e.is_empty())
        .unwrap_or(EventType::PRE_TOOL_USE);
    Ok(Some(Output {
        system_message: format!("🤖 model judge: {decision} — {reason}"),
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: event,
            permission_decision: decision,
            permission_decision_reason: reason,
            ..Default::default()
        }),
        ..Default::default()
    }))
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        _ => "string",
    }
}

/// Go `extractJSONObject`.
pub(crate) fn extract_json_object(raw: &str) -> Result<&str, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty model reply".into());
    }
    let s = strip_code_fence(s);
    match (s.find('{'), s.rfind('}')) {
        (Some(start), Some(end)) if end > start => Ok(&s[start..=end]),
        _ => Err("no JSON object in reply".into()),
    }
}

/// Go `stripCodeFence`.
fn strip_code_fence(s: &str) -> &str {
    if !s.starts_with("```") {
        return s;
    }
    let s = match s.find('\n') {
        Some(nl) => &s[nl + 1..],
        None => s,
    };
    let s = s.trim_end_matches([' ', '\n', '\t']);
    s.strip_suffix("```").unwrap_or(s).trim()
}

/// Go `normalizeDecision`.
pub(crate) fn normalize_decision(s: &str) -> Result<Decision, String> {
    match s.trim().to_lowercase().as_str() {
        "allow" => Ok(Decision::ALLOW),
        "ask" => Ok(Decision::ASK),
        "deny" => Ok(Decision::DENY),
        _ => Err(format!("invalid decision {s:?} (want allow|ask|deny)")),
    }
}
