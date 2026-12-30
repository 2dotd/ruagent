//! Port of `pkg/hooks/executor.go` and `pipeline.go`: compile hook config,
//! dispatch events, run hooks under timeouts, aggregate verdicts.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::bail;
use regex::Regex;
use ruagent_config::hook_events::Rewrite;
use ruagent_core::context::Context;
use ruagent_platform::telemetry::genai;
use serde_json::{Map, Value};
use tracing::Instrument;

use crate::config::{event_contract, Config, Hook, MatcherConfig};
use crate::handler::{is_content_guard, HandlerEnv, HandlerResult, Registry, DEFAULT_REGISTRY};
use crate::protocol::{parse_content_guard_output, parse_stdout_json, validate_output};
use crate::types::{
    Decision, EventType, HookResult, HookSpecificOutput, Input, Output, ERROR_POLICY_BLOCK,
    ERROR_POLICY_IGNORE,
};

/// Go `matcher`: compiled tool-name regex plus hooks. `None` matches all.
#[derive(Clone)]
pub(crate) struct CompiledMatcher {
    pattern: Option<Regex>,
    hooks: Vec<Hook>,
}

impl CompiledMatcher {
    pub(crate) fn matches(&self, tool_name: &str) -> bool {
        self.pattern.as_ref().is_none_or(|p| p.is_match(tool_name))
    }
}

/// Go `Executor`: dispatches configured hooks. Cheap to clone.
#[derive(Clone)]
pub struct Executor {
    working_dir: String,
    env: Option<Vec<String>>,
    registry: Arc<Registry>,
    events: Arc<HashMap<EventType, Vec<CompiledMatcher>>>,
}

/// Go `hookResult`: one hook's raw outcome plus a post-execution error.
#[derive(Debug, Clone, Default)]
pub(crate) struct HookRun {
    pub(crate) res: HandlerResult,
    pub(crate) hook: Hook,
    pub(crate) err: Option<String>,
}

impl HookRun {
    #[cfg(test)]
    pub(crate) fn output(output: Output) -> Self {
        HookRun {
            res: HandlerResult {
                output: Some(output),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

impl Executor {
    /// Go `NewExecutor`: backed by [`DEFAULT_REGISTRY`]. `env: None` inherits
    /// the process environment.
    pub fn new(config: Option<&Config>, working_dir: &str, env: Option<Vec<String>>) -> Self {
        Self::with_registry(config, working_dir, env, None)
    }

    /// Go `NewExecutorWithRegistry`.
    pub fn with_registry(
        config: Option<&Config>,
        working_dir: &str,
        env: Option<Vec<String>>,
        registry: Option<Arc<Registry>>,
    ) -> Self {
        Executor {
            working_dir: working_dir.to_string(),
            env,
            registry: registry.unwrap_or_else(|| DEFAULT_REGISTRY.clone()),
            events: Arc::new(compile_events(config)),
        }
    }

    /// Go `ForWorkingDir`: same compiled config, different directory.
    pub fn for_working_dir(&self, dir: &str) -> Self {
        Executor {
            working_dir: dir.to_string(),
            ..self.clone()
        }
    }

    pub fn working_dir(&self) -> &str {
        &self.working_dir
    }

    /// Go `Has`: whether any hooks are configured for `event`.
    pub fn has(&self, event: &EventType) -> bool {
        self.events.get(event).is_some_and(|m| !m.is_empty())
    }

    /// Go `Dispatch`: runs the matching hooks and aggregates their verdicts.
    /// Sets `input.hook_event_name` and defaults `input.cwd`. Rewrite events
    /// run sequentially, the rest concurrently.
    pub async fn dispatch(
        &self,
        ctx: &Context,
        event: &EventType,
        input: &mut Input,
    ) -> anyhow::Result<HookResult> {
        let contract = event_contract(event);
        if contract.name.is_empty() {
            bail!("unknown hook event {:?}", event.as_str());
        }
        let hooks = self.hooks_for(event, &input.tool_name);
        if hooks.is_empty() {
            return Ok(HookResult::allowed());
        }
        let span = tracing::info_span!(
            "hook",
            otel.name = format!("hook.{event}"),
            cagent.hook.event = event.as_str(),
            cagent.hook.count = hooks.len(),
            cagent.agent.name = input.agent_name.as_str(),
            gen_ai.conversation.id = input.session_id.as_str(),
            gen_ai.tool.name = tracing::field::Empty,
            cagent.hook.allowed = tracing::field::Empty,
            cagent.hook.exit_code = tracing::field::Empty,
            cagent.hook.decision = tracing::field::Empty,
            cagent.hook.decision_reason = tracing::field::Empty,
            cagent.hook.permission_allowed = tracing::field::Empty,
            cagent.hook.modified_input = tracing::field::Empty,
            cagent.hook.summary_provided = tracing::field::Empty,
            cagent.hook.transition_agent = tracing::field::Empty,
            cagent.hook.message = tracing::field::Empty,
            cagent.hook.additional_context = tracing::field::Empty,
            cagent.hook.system_message = tracing::field::Empty,
            cagent.hook.summary = tracing::field::Empty,
        );
        if !input.tool_name.is_empty() {
            span.record("gen_ai.tool.name", input.tool_name.as_str());
        }
        // A model hook's prompt can quote a hidden tool input.
        let hidden_ctx;
        let ctx = if input.tool_input_hidden {
            hidden_ctx = genai::without_content_capture(ctx);
            &hidden_ctx
        } else {
            ctx
        };
        let public_event = if *event == EventType::PRE_TOOL_USE_PRE_YOLO {
            EventType::PRE_TOOL_USE
        } else {
            event.clone()
        };
        input.hook_event_name = public_event;
        if input.cwd.is_empty() {
            input.cwd = self.working_dir.clone();
        }
        tracing::debug!(parent: &span, event = %event, session_id = %input.session_id, count = hooks.len(), "Executing hooks");

        let final_result = match input.to_json() {
            Err(e) => {
                let err = format!("failed to serialize hook input: {e}");
                let runs: Vec<HookRun> = hooks
                    .iter()
                    .map(|h| HookRun {
                        hook: h.clone(),
                        err: Some(err.clone()),
                        ..Default::default()
                    })
                    .collect();
                let mut r = aggregate(&runs, event);
                if contract.can_block {
                    r.allowed = false;
                    r.exit_code = -1;
                    r.message = err;
                }
                r
            }
            Ok(json) => {
                let hidden = input.tool_input_hidden;
                async {
                    if contract.sequential() {
                        self.run_pipeline(ctx, event, &hooks, input.clone(), json)
                            .await
                    } else {
                        let runs = futures::future::join_all(
                            hooks
                                .iter()
                                .map(|h| self.run_hook(ctx, event, h, &json, hidden)),
                        )
                        .await;
                        aggregate(&runs, event)
                    }
                }
                .instrument(span.clone())
                .await
            }
        };
        annotate_hook_span(&span, event, &final_result, input.tool_input_hidden);
        Ok(final_result)
    }

    /// Go `hooksFor`: first matching occurrence of each identical definition.
    pub(crate) fn hooks_for(&self, event: &EventType, tool_name: &str) -> Vec<Hook> {
        let mut hooks: Vec<Hook> = Vec::new();
        for m in self.events.get(event).into_iter().flatten() {
            if !m.matches(tool_name) {
                continue;
            }
            for h in &m.hooks {
                // Derived equality covers every field, including the
                // auto_injected marker (Go `sameHook`).
                if !hooks.contains(h) {
                    hooks.push(h.clone());
                }
            }
        }
        hooks
    }

    #[cfg(test)]
    pub(crate) fn matchers(&self, event: &EventType) -> Vec<CompiledMatcher> {
        self.events.get(event).cloned().unwrap_or_default()
    }

    /// Go `runPipeline`: each accepted rewrite feeds the next hook.
    async fn run_pipeline(
        &self,
        ctx: &Context,
        event: &EventType,
        hooks: &[Hook],
        mut input: Input,
        mut json: Vec<u8>,
    ) -> HookResult {
        let mut runs = Vec::with_capacity(hooks.len());
        for hook in hooks {
            let mut r = self
                .run_hook(ctx, event, hook, &json, input.tool_input_hidden)
                .await;
            let hso = match (&r.err, r.res.exit_code, &r.res.output) {
                (
                    None,
                    0,
                    Some(Output {
                        hook_specific_output: Some(hso),
                        ..
                    }),
                ) => hso,
                _ => {
                    runs.push(r);
                    continue;
                }
            };
            if let Some(next) = rewritten_input(&input, event, hso) {
                match next.to_json() {
                    Ok(next_json) => {
                        input = next;
                        json = next_json;
                    }
                    Err(e) => {
                        // Drop this hook's output, keep earlier verdicts and rewrites.
                        r.err = Some(format!(
                            "hook {:?}: serialize rewritten input: {e}",
                            hook.display_name()
                        ));
                        r.res.exit_code = -1;
                        r.res.output = None;
                    }
                }
            }
            runs.push(r);
        }
        let mut final_result = aggregate(&runs, event);
        if final_result.modified_input.is_some() {
            // The runtime replaces the tool arguments with this complete input.
            final_result.modified_input = Some(input.tool_input);
        }
        final_result
    }

    /// Go `runHook`: resolve the factory, apply the timeout, parse output.
    pub(crate) async fn run_hook(
        &self,
        ctx: &Context,
        event: &EventType,
        hook: &Hook,
        input: &[u8],
        input_hidden: bool,
    ) -> HookRun {
        let mut r = self.run_hook_inner(ctx, event, hook, input).await;
        if is_content_guard(event) {
            // A judge can echo the rejected body even in errors or explanations.
            r.res.stdout.clear();
            r.res.stderr.clear();
            if r.err.is_some() {
                r.err = Some("content check failed".into());
            }
            if let Some(out) = r.res.output.take() {
                r.res.output = Some(Output {
                    r#continue: out.r#continue,
                    decision: out.decision,
                    ..Default::default()
                });
            }
        }
        if input_hidden && r.err.is_some() {
            r.err = Some("error withheld: it may quote the hidden tool input".into());
        }
        r
    }

    async fn run_hook_inner(
        &self,
        ctx: &Context,
        event: &EventType,
        hook: &Hook,
        input: &[u8],
    ) -> HookRun {
        let content_guard = is_content_guard(event);
        // Control output selects the next agent, so it is never parsed permissively.
        let strict = hook.strict_output || event_contract(event).control;
        let failed = |err: String| HookRun {
            hook: hook.clone(),
            err: Some(err),
            ..Default::default()
        };
        let Some(factory) = self.registry.lookup(&hook.r#type) else {
            return failed(format!("unsupported hook type: {}", hook.r#type));
        };
        let env = HandlerEnv {
            working_dir: self.working_dir.clone(),
            env: self.env.clone(),
        };
        let handler = match factory(&env, hook) {
            Ok(h) => h,
            Err(e) => return failed(format!("{e:#}")),
        };

        let timeout = hook.get_timeout();
        let child = ctx.child();
        let outcome = tokio::select! {
            res = handler.run(&child, input) => Some(res),
            _ = tokio::time::sleep(timeout.to_std()) => None,
            _ = ctx.cancelled() => None,
        };
        let mut r = HookRun {
            hook: hook.clone(),
            ..Default::default()
        };
        // Go markFailed: keep diagnostics, drop partial output, pin -1.
        let mark_failed = |mut r: HookRun, err: String| {
            r.res.exit_code = -1;
            r.res.output = None;
            r.err = Some(err);
            r
        };
        let res = match outcome {
            // Like Go, a handler that returns after cancellation is normalised.
            _ if outcome.is_none() || ctx.is_cancelled() => {
                child.cancel.cancel();
                let reason = if ctx.is_cancelled() {
                    "cancelled: context canceled".to_string()
                } else {
                    format!("timed out after {timeout}: context deadline exceeded")
                };
                return mark_failed(r, format!("hook {:?} {reason}", hook.command));
            }
            Some(Err(e)) => return mark_failed(r, format!("{e:#}")),
            Some(Ok(res)) => res,
            None => unreachable!("handled by the guard above"),
        };
        r.res = res;

        // Legacy process protocol: parse JSON from stdout.
        if r.res.output.is_none() && r.res.exit_code == 0 {
            let parsed = if content_guard {
                parse_content_guard_output(&r.res.stdout)
            } else {
                parse_stdout_json(&r.res.stdout, strict)
            };
            match parsed {
                Ok(o) => r.res.output = o,
                Err(e) => return mark_failed(r, e),
            }
        }
        if r.res.exit_code != 0 && r.res.exit_code != 2 {
            let code = r.res.exit_code;
            return mark_failed(r, format!("exited with status {code}"));
        }
        if content_guard && r.res.exit_code == 0 {
            let explicit = r
                .res
                .output
                .as_ref()
                .is_some_and(|o| o.r#continue.is_some() || o.is_blocked());
            if !explicit {
                return mark_failed(r, "content guard requires an explicit verdict".into());
            }
        }
        if r.res.exit_code == 0 {
            if let Some(out) = &r.res.output {
                if let Err(e) = validate_output(event, out, strict || content_guard) {
                    return mark_failed(r, e);
                }
            }
        }
        r
    }
}

fn compile_events(config: Option<&Config>) -> HashMap<EventType, Vec<CompiledMatcher>> {
    let mut compiled = HashMap::new();
    for (event, matchers) in Config::events(config) {
        if event == EventType::PRE_TOOL_USE.as_str() {
            let (preempt, defaults): (Vec<_>, Vec<_>) = matchers
                .iter()
                .cloned()
                .partition(|m| m.preempt_yolo == Some(true));
            compiled.insert(EventType::PRE_TOOL_USE, compile_matchers(&defaults));
            compiled.insert(EventType::PRE_TOOL_USE_PRE_YOLO, compile_matchers(&preempt));
        } else {
            compiled.insert(EventType::new(event), compile_matchers(&matchers));
        }
    }
    compiled
}

fn compile_matchers(configs: &[MatcherConfig]) -> Vec<CompiledMatcher> {
    let mut out = Vec::with_capacity(configs.len());
    for mc in configs {
        let mut m = CompiledMatcher {
            pattern: None,
            hooks: mc.hooks.0.clone(),
        };
        if !mc.matcher.is_empty() && mc.matcher != "*" {
            match Regex::new(&format!("^(?:{})$", mc.matcher)) {
                Ok(p) => m.pattern = Some(p),
                Err(e) => {
                    tracing::warn!(pattern = %mc.matcher, error = %e, "Invalid hook matcher pattern");
                    continue;
                }
            }
        }
        out.push(m);
    }
    out
}

/// Go `rewrittenInput`: applies an accepted rewrite, `None` when unchanged.
pub(crate) fn rewritten_input(
    input: &Input,
    event: &EventType,
    out: &HookSpecificOutput,
) -> Option<Input> {
    let mut next = input.clone();
    match event_contract(event).rewrite {
        Rewrite::ToolInput => {
            let patch = out.updated_input.as_ref()?;
            for (k, v) in patch {
                next.tool_input.insert(k.clone(), v.clone());
            }
        }
        Rewrite::Messages => {
            let msgs = out.updated_messages.as_ref().filter(|m| !m.is_empty())?;
            next.messages = msgs.clone();
        }
        Rewrite::ToolResponse => {
            if out.updated_tool_response.is_none()
                && out.updated_tool_result_meta.is_none()
                && out.updated_tool_documents.is_none()
            {
                return None;
            }
            if let Some(r) = &out.updated_tool_response {
                next.tool_response = Some(Value::String(r.clone()));
            }
            if let Some(m) = &out.updated_tool_result_meta {
                // A JSON null clears the metadata, as Go's RawMessage("null") does on the wire.
                next.tool_result_meta = (!m.is_null()).then(|| m.clone());
            }
            if let Some(d) = &out.updated_tool_documents {
                next.tool_documents = d.clone();
            }
        }
        Rewrite::None => return None,
    }
    Some(next)
}

/// Go `aggregate`: combines per-hook results in config order.
pub(crate) fn aggregate(results: &[HookRun], event: &EventType) -> HookResult {
    let contract = event_contract(event);
    let mut fin = HookResult::allowed();
    let (mut messages, mut contexts, mut sys_msgs) = (Vec::new(), Vec::new(), Vec::new());

    for r in results {
        let mut err = r.err.clone();
        let code = r.res.exit_code;
        if err.is_none() && code != 0 && code != 2 {
            err = Some(format!("exited with status {code}"));
        }
        if err.is_some() || code != 0 {
            fin.failed_hooks.push(r.hook.clone());
        }
        let name = r.hook.display_name();
        if let Some(err) = err {
            let policy = if r.hook.on_error.is_empty() {
                "warn"
            } else {
                r.hook.on_error.as_str()
            };
            let msg = hook_failure_message(contract.name, &format!("hook {name:?}: {err}"));
            if contract.fail_closed || (contract.can_block && policy == ERROR_POLICY_BLOCK) {
                tracing::warn!(hook = name, error = %err, "Hook failed; blocking event");
                fin.allowed = false;
                fin.exit_code = -1;
                fin.stderr = r.res.stderr.clone();
                messages.push(msg);
            } else if policy != ERROR_POLICY_IGNORE {
                tracing::warn!(hook = name, error = %err, "Hook execution error");
                sys_msgs.push(msg);
            }
            continue;
        }
        if code == 2 {
            if !contract.can_block {
                sys_msgs.push(format!(
                    "{} hook {name:?} returned exit 2, but this event cannot block",
                    contract.name
                ));
                continue;
            }
            fin.allowed = false;
            fin.exit_code = 2;
            if !r.res.stderr.is_empty() {
                fin.stderr = r.res.stderr.clone();
                messages.push(r.res.stderr.trim().to_string());
            }
            continue;
        }
        let Some(out) = &r.res.output else {
            // Plain stdout is context only where the runtime consumes it.
            if !r.res.stdout.is_empty() && contract.context {
                contexts.push(r.res.stdout.trim().to_string());
            }
            continue;
        };

        if !contract.can_block && (!out.should_continue() || out.is_blocked()) {
            sys_msgs.push(format!(
                "{} hook {name:?} returned a block, but this event cannot block",
                contract.name
            ));
        }
        if contract.can_block && !out.should_continue() {
            fin.allowed = false;
            if !out.stop_reason.is_empty() {
                messages.push(out.stop_reason.clone());
            }
        }
        if contract.can_block && out.is_blocked() {
            fin.allowed = false;
            if !out.reason.is_empty() {
                messages.push(out.reason.clone());
            }
        }
        if !out.system_message.is_empty() {
            sys_msgs.push(out.system_message.clone());
        }
        let Some(hso) = &out.hook_specific_output else {
            continue;
        };
        let pd = &hso.permission_decision;
        if !contract.permission() && !pd.is_empty() {
            sys_msgs.push(format!(
                "{} hook {name:?} returned permission_decision, but this event does not support approval decisions",
                contract.name
            ));
        }
        if contract.decision
            && !pd.is_empty()
            && decision_weight(pd) > decision_weight(&fin.decision)
        {
            fin.decision = pd.clone();
            fin.decision_reason = hso.permission_decision_reason.clone();
        }
        if contract.decision || contract.permission_approval {
            if *pd == Decision::DENY {
                fin.allowed = false;
                if !hso.permission_decision_reason.is_empty() {
                    messages.push(hso.permission_decision_reason.clone());
                }
            } else if *pd == Decision::ALLOW && contract.permission_approval {
                fin.permission_allowed = true;
                if fin.decision_reason.is_empty() {
                    fin.decision_reason = hso.permission_decision_reason.clone();
                }
            }
        }
        if contract.control {
            if let Some(t) = &hso.transition {
                match &fin.transition {
                    None => fin.transition = Some(t.clone()),
                    Some(cur) if cur != t => {
                        fin.allowed = false;
                        messages.push(format!(
                            "{} hooks returned conflicting route transitions",
                            contract.name
                        ));
                    }
                    Some(_) => {}
                }
            }
        }
        if contract.rewrite == Rewrite::ToolInput {
            if let Some(patch) = &hso.updated_input {
                let m = fin.modified_input.get_or_insert_with(Map::new);
                for (k, v) in patch {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        if contract.summary && !hso.summary.is_empty() && fin.summary.is_empty() {
            // First non-empty summary in config order wins.
            fin.summary = hso.summary.clone();
        }
        if contract.rewrite == Rewrite::Messages {
            if let Some(m) = hso.updated_messages.as_ref().filter(|m| !m.is_empty()) {
                fin.updated_messages = Some(m.clone());
            }
        }
        if contract.rewrite == Rewrite::ToolResponse {
            if hso.updated_tool_response.is_some() {
                fin.updated_tool_response = hso.updated_tool_response.clone();
            }
            if hso.updated_tool_result_meta.is_some() {
                fin.updated_tool_result_meta = hso.updated_tool_result_meta.clone();
            }
            if hso.updated_tool_documents.is_some() {
                fin.updated_tool_documents = hso.updated_tool_documents.clone();
            }
        }
        if contract.metadata {
            if let Some(meta) = hso.metadata.as_ref().filter(|m| !m.is_empty()) {
                // Last hook in config order wins on a key clash.
                fin.metadata
                    .get_or_insert_with(HashMap::new)
                    .extend(meta.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
        if contract.context && !hso.additional_context.is_empty() {
            contexts.push(hso.additional_context.clone());
        }
        if contract.instructions {
            fin.instruction_context
                .extend(hso.instruction_context.iter().cloned());
        }
    }

    if !fin.allowed {
        fin.transition = None;
    }
    fin.message = messages.join("\n");
    fin.additional_context = contexts.join("\n");
    fin.system_message = sys_msgs.join("\n");
    fin
}

fn hook_failure_message(event: &str, err: &str) -> String {
    format!("{event} hook failed to execute: {err}")
}

/// Go `decisionWeight`: Deny > Ask > Allow > "".
/// Go `annotateHookSpan`: verdict fields are unconditional; free text that
/// may carry PII or LLM output needs the content-capture opt-in and is never
/// recorded for a hidden tool input, which it may quote.
fn annotate_hook_span(span: &tracing::Span, event: &EventType, r: &HookResult, input_hidden: bool) {
    span.record("cagent.hook.allowed", r.allowed);
    span.record("cagent.hook.exit_code", r.exit_code);
    if !r.decision.is_empty() {
        span.record("cagent.hook.decision", r.decision.as_str());
    }
    if !r.decision_reason.is_empty() && !input_hidden {
        span.record("cagent.hook.decision_reason", r.decision_reason.as_str());
    }
    if event_contract(event).permission_approval {
        span.record("cagent.hook.permission_allowed", r.permission_allowed);
    }
    if r.modified_input.is_some() {
        span.record("cagent.hook.modified_input", true);
    }
    if !r.summary.is_empty() {
        span.record("cagent.hook.summary_provided", true);
    }
    if let Some(t) = &r.transition {
        span.record("cagent.hook.transition_agent", t.agent.as_str());
    }
    if genai::is_content_capture_enabled() && !input_hidden {
        for (k, v) in [
            ("cagent.hook.message", &r.message),
            ("cagent.hook.additional_context", &r.additional_context),
            ("cagent.hook.system_message", &r.system_message),
            ("cagent.hook.summary", &r.summary),
        ] {
            if !v.is_empty() {
                span.record(k, v.as_str());
            }
        }
    }
}

fn decision_weight(d: &Decision) -> u8 {
    if *d == Decision::DENY {
        3
    } else if *d == Decision::ASK {
        2
    } else if *d == Decision::ALLOW {
        1
    } else {
        0
    }
}
