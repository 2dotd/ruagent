//! Port of `pkg/hooks/evaluator_handler_test.go`.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_config::latest::EvaluatorPolicy;
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::context::Context;
use serde_json::{json, Map, Value};

use super::helpers::*;
use crate::config::{Config, Hook, HOOK_TYPE_EVALUATOR};
use crate::evaluator::{Evaluator, EvaluatorResult};
use crate::evaluator_handler::{evaluator_outcome, new_evaluator_factory, EvaluatorLookup, EvaluatorOptions};
use crate::executor::Executor;
use crate::handler::{Handler, HandlerEnv, Registry};
use crate::types::{Decision, EventType, Input};

type EvalFn = dyn Fn(&Context, Value) -> anyhow::Result<EvaluatorResult> + Send + Sync;

/// Go `evaluatorFunc`.
struct FnEvaluator(Box<EvalFn>);

#[async_trait]
impl Evaluator for FnEvaluator {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult> {
        (self.0)(ctx, state)
    }
}

fn eval_fn(
    f: impl Fn(&Context, Value) -> anyhow::Result<EvaluatorResult> + Send + Sync + 'static,
) -> Arc<dyn Evaluator> {
    Arc::new(FnEvaluator(Box::new(f)))
}

fn boolean(p: Option<f64>) -> EvaluatorResult {
    EvaluatorResult {
        r#type: "boolean".into(),
        probability: p,
        ..Default::default()
    }
}

fn choice(selected: &str, p: &[(&str, f64)]) -> EvaluatorResult {
    EvaluatorResult {
        r#type: "choice".into(),
        choice: selected.into(),
        probabilities: p.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        ..Default::default()
    }
}

fn evaluator_test_hook() -> Hook {
    Hook {
        r#type: HOOK_TYPE_EVALUATOR.into(),
        evaluator: "guard".into(),
        evaluator_policy: Some(EvaluatorPolicy {
            decisions: [("true", "allow"), ("false", "deny"), ("safe", "allow"), ("unsafe", "deny")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            min_probability: 0.8,
            fallback: "ask".into(),
        }),
        ..Default::default()
    }
}

fn lookup(f: impl Fn(&str, &str) -> Option<Arc<dyn Evaluator>> + Send + Sync + 'static) -> EvaluatorLookup {
    Arc::new(f)
}

fn build(lookup: Option<EvaluatorLookup>, hook: &Hook) -> anyhow::Result<Box<dyn Handler>> {
    new_evaluator_factory(lookup, EvaluatorOptions::default())(&HandlerEnv::default(), hook)
}

/// Go `evaluatorTestHandler`.
fn evaluator_test_handler(client: Arc<dyn Evaluator>, hook: &Hook) -> Box<dyn Handler> {
    let l = lookup(move |_, name| {
        assert_eq!(name, "guard");
        (name == "guard").then(|| client.clone())
    });
    match build(Some(l), hook) {
        Ok(h) => h,
        Err(e) => panic!("{e:#}"),
    }
}

fn policy(h: &mut Hook) -> &mut EvaluatorPolicy {
    h.evaluator_policy.as_mut().unwrap()
}

#[test]
fn new_evaluator_factory_rejects_invalid_config() {
    type Change = fn(&mut Hook);
    let cases: [(&str, Change, &str); 12] = [
        ("missing reference", |h| h.evaluator = String::new(), "non-empty evaluator reference"),
        ("blank reference", |h| h.evaluator = " \t".into(), "non-empty evaluator reference"),
        ("missing policy", |h| h.evaluator_policy = None, "evaluator_policy is required"),
        ("empty decisions", |h| policy(h).decisions = BTreeMap::new(), "decisions must not be empty"),
        (
            "invalid decision",
            |h| {
                policy(h).decisions.insert("true".into(), "block".into());
            },
            "decisions must be",
        ),
        ("zero threshold", |h| policy(h).min_probability = 0.0, "min_probability"),
        ("negative threshold", |h| policy(h).min_probability = -0.1, "min_probability"),
        ("threshold above one", |h| policy(h).min_probability = 1.1, "min_probability"),
        ("nan threshold", |h| policy(h).min_probability = f64::NAN, "min_probability"),
        ("infinite threshold", |h| policy(h).min_probability = f64::INFINITY, "min_probability"),
        ("missing fallback", |h| policy(h).fallback = String::new(), "fallback must be"),
        ("allow fallback", |h| policy(h).fallback = "allow".into(), "fallback must be"),
    ];
    for (name, change, want) in cases {
        let mut hook = evaluator_test_hook();
        change(&mut hook);
        let l = lookup(|_, _| panic!("invalid config must be rejected before lookup"));
        match build(Some(l), &hook) {
            Ok(_) => panic!("{name}: expected an error"),
            Err(e) => assert!(format!("{e:#}").contains(want), "{name}: {e:#}"),
        }
    }
}

#[test]
fn new_evaluator_factory_rejects_missing_lookup() {
    match build(None, &evaluator_test_hook()) {
        Ok(_) => panic!("expected an error"),
        Err(e) => assert!(format!("{e:#}").contains("no evaluator lookup configured"), "{e:#}"),
    }
}

#[tokio::test]
async fn evaluator_handler_rejects_missing_evaluator() {
    // Go loops over found=false/true with a nil evaluator; a Rust lookup
    // returns Option, so both collapse into `None`.
    let l = lookup(|agent, name| {
        assert_eq!(agent, "child");
        assert_eq!(name, "guard");
        None
    });
    let handler = build(Some(l), &evaluator_test_hook()).unwrap();
    let err = handler
        .run(&ctx(), br#"{"hook_event_name":"tool_guard","agent_name":"child"}"#)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains(r#"unknown evaluator "guard" for agent "child""#),
        "{err:#}"
    );
}

#[tokio::test]
async fn evaluator_factory_resolves_agent_scope_at_run() {
    let lookups = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = lookups.clone();
    let l = lookup(move |agent, name| {
        seen.lock().unwrap().push(agent.to_string());
        assert_eq!(name, "guard");
        let p = if agent == "root" { 1.0 } else { 0.0 };
        Some(eval_fn(move |_, _| Ok(boolean(Some(p)))))
    });
    for (agent, decision) in [("root", Decision::ALLOW), ("child", Decision::DENY)] {
        let before = lookups.lock().unwrap().len();
        let handler = build(Some(l.clone()), &evaluator_test_hook()).unwrap();
        assert_eq!(
            lookups.lock().unwrap().len(),
            before,
            "construction must not resolve an agent scope"
        );
        let input = Input {
            hook_event_name: EventType::TOOL_GUARD,
            agent_name: agent.into(),
            ..Default::default()
        }
        .to_json()
        .unwrap();
        let res = handler.run(&ctx(), &input).await.unwrap();
        assert_eq!(
            lookups.lock().unwrap().len(),
            before + 1,
            "lookup must happen during Run, not construction"
        );
        let hso = res.output.unwrap().hook_specific_output.unwrap();
        assert_eq!(hso.permission_decision, decision, "{agent}");
    }
    assert_eq!(*lookups.lock().unwrap(), vec!["root", "child"]);
}

#[tokio::test]
async fn evaluator_handler_policy() {
    // (name, result, threshold, fallback, decision, choice, probability, matched)
    type PolicyCase = (
        &'static str,
        EvaluatorResult,
        f64,
        &'static str,
        Decision,
        &'static str,
        &'static str,
        bool,
    );
    let cases: Vec<PolicyCase> = vec![
        ("boolean true at threshold", boolean(Some(0.8)), 0.0, "", Decision::ALLOW, "true", "0.8", true),
        (
            "boolean false complements probability",
            boolean(Some(0.2)),
            0.0,
            "",
            Decision::DENY,
            "false",
            "0.8",
            true,
        ),
        ("boolean zero is a valid answer", boolean(Some(0.0)), 1.0, "", Decision::DENY, "false", "1", true),
        ("boolean one", boolean(Some(1.0)), 1.0, "", Decision::ALLOW, "true", "1", true),
        ("boolean tie selects true", boolean(Some(0.5)), 0.5, "", Decision::ALLOW, "true", "0.5", true),
        ("boolean below threshold", boolean(Some(0.79)), 0.0, "", Decision::ASK, "true", "0.79", false),
        ("boolean deny fallback", boolean(Some(0.5)), 0.0, "deny", Decision::DENY, "true", "0.5", false),
        (
            "choice ignores low confidence",
            EvaluatorResult {
                confidence: Some(0.1),
                ..choice("safe", &[("safe", 0.8), ("unsafe", 0.2)])
            },
            0.0,
            "",
            Decision::ALLOW,
            "safe",
            "0.8",
            true,
        ),
        (
            "choice ignores high confidence",
            EvaluatorResult {
                confidence: Some(1.0),
                ..choice("safe", &[("safe", 0.79), ("unsafe", 0.21)])
            },
            0.0,
            "",
            Decision::ASK,
            "safe",
            "0.79",
            false,
        ),
        (
            "choice deny",
            choice("unsafe", &[("safe", 0.1), ("unsafe", 0.9)]),
            0.0,
            "",
            Decision::DENY,
            "unsafe",
            "0.9",
            true,
        ),
        (
            "unmapped outcome uses fallback",
            choice("unknown", &[("safe", 0.0), ("unknown", 1.0)]),
            0.0,
            "",
            Decision::ASK,
            "unknown",
            "1",
            false,
        ),
    ];
    for (name, mut result, threshold, fallback, decision, choice, probability, matched) in cases {
        let mut hook = evaluator_test_hook();
        if threshold != 0.0 {
            policy(&mut hook).min_probability = threshold;
        }
        if !fallback.is_empty() {
            policy(&mut hook).fallback = fallback.into();
        }
        result.model = "test-model".into();
        let kind = result.r#type.clone();
        let handler = evaluator_test_handler(eval_fn(move |_, _| Ok(result.clone())), &hook);
        let res = handler
            .run(
                &ctx(),
                br#"{"hook_event_name":"tool_guard","tool_input":{"secret":"do not echo"}}"#,
            )
            .await
            .unwrap();
        assert_eq!(res.exit_code, 0, "{name}");
        let out = res.output.expect(name).hook_specific_output.expect(name);
        assert_eq!(out.hook_event_name, EventType::TOOL_GUARD, "{name}");
        assert_eq!(out.permission_decision, decision, "{name}");
        let want: HashMap<String, String> = [
            ("evaluator", "guard"),
            ("evaluator_type", kind.as_str()),
            ("evaluator_choice", choice),
            ("evaluator_probability", probability),
            ("evaluator_model", "test-model"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(out.metadata, Some(want), "{name}");
        let reason = if matched {
            "Evaluator policy matched the selected outcome."
        } else {
            "Evaluator policy fallback applied."
        };
        assert_eq!(out.permission_decision_reason, reason, "{name}");
    }
}

#[tokio::test]
async fn evaluator_handler_rejects_invalid_results() {
    // "nil result": a Rust evaluator cannot succeed without a result; the
    // check lives in evaluator_outcome.
    let err = evaluator_outcome(None).unwrap_err();
    assert!(err.contains("missing evaluator result"), "{err}");

    let p = |v: f64| boolean(Some(v));
    let cases: Vec<(&str, EvaluatorResult, &str)> = vec![
        ("missing answer", EvaluatorResult::default(), "boolean or choice"),
        (
            "unknown type",
            EvaluatorResult {
                r#type: "other".into(),
                ..Default::default()
            },
            "boolean or choice",
        ),
        (
            "score rejected",
            EvaluatorResult {
                r#type: "score".into(),
                score: Some(1.0),
                ..Default::default()
            },
            "boolean or choice",
        ),
        ("boolean missing probability", boolean(None), "missing boolean probability"),
        ("boolean negative", p(-0.1), "invalid evaluator probability"),
        ("boolean above one", p(1.1), "invalid evaluator probability"),
        ("boolean nan", p(f64::NAN), "invalid evaluator probability"),
        ("boolean infinite", p(f64::INFINITY), "invalid evaluator probability"),
        ("boolean negative infinite", p(f64::NEG_INFINITY), "invalid evaluator probability"),
        ("missing choice", choice("", &[("", 1.0)]), "missing evaluator choice"),
        ("blank choice", choice(" ", &[(" ", 1.0)]), "missing evaluator choice"),
        ("missing probability map", choice("safe", &[]), "missing selected choice probability"),
        (
            "missing choice probability",
            choice("safe", &[("unsafe", 1.0)]),
            "missing selected choice probability",
        ),
        ("choice negative", choice("safe", &[("safe", -0.1)]), "invalid evaluator probability"),
        ("choice above one", choice("safe", &[("safe", 1.1)]), "invalid evaluator probability"),
        ("choice nan", choice("safe", &[("safe", f64::NAN)]), "invalid evaluator probability"),
        ("choice infinite", choice("safe", &[("safe", f64::INFINITY)]), "invalid evaluator probability"),
    ];
    for (name, result, want) in cases {
        let handler = evaluator_test_handler(eval_fn(move |_, _| Ok(result.clone())), &evaluator_test_hook());
        // A Rust handler error carries no result, so no policy fallback can leak.
        let err = handler
            .run(&ctx(), br#"{"hook_event_name":"tool_guard"}"#)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains(want), "{name}: {err:#}");
    }
}

#[derive(Debug, PartialEq)]
struct ContextKey(&'static str);

#[tokio::test]
async fn evaluator_handler_forwards_only_tool_state_and_context() {
    let c = ctx().with_value(ContextKey("context-value"));
    let tool_input: Map<String, Value> = match json!({"cmd": "ls", "nested": {"value": true}}) {
        Value::Object(m) => m,
        _ => unreachable!(),
    };
    let input = Input {
        hook_event_name: EventType::TOOL_GUARD,
        tool_name: "shell".into(),
        tool_category: "filesystem".into(),
        tool_input: tool_input.clone(),
        session_id: "private-session".into(),
        parent_session_id: "private-parent".into(),
        cwd: "private-cwd".into(),
        tool_use_id: "private-call".into(),
        agent_name: "private-agent".into(),
        last_user_message: "private-message".into(),
        prompt: "private-prompt".into(),
        messages: vec![Message::new(MessageRole::User, "private-history")],
        ..Default::default()
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let handler = evaluator_test_handler(
        eval_fn(move |got: &Context, state| {
            counter.fetch_add(1, Ordering::SeqCst);
            assert_eq!(got.value::<ContextKey>(), Some(&ContextKey("context-value")));
            assert_eq!(
                state,
                json!({"tool_name": "shell", "tool_category": "filesystem", "tool_input": tool_input})
            );
            Ok(boolean(Some(1.0)))
        }),
        &evaluator_test_hook(),
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0, "construction must not evaluate");
    let res = handler.run(&c, &input.to_json().unwrap()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let meta = res.output.unwrap().hook_specific_output.unwrap().metadata.unwrap();
    assert!(!meta.contains_key("evaluator_model"));
}

#[tokio::test]
async fn evaluator_handler_rejects_non_guard_input() {
    for input in [
        "{",
        "null",
        "{}",
        r#"{"hook_event_name":"pre_tool_use"}"#,
        r#"{"hook_event_name":"permission_request"}"#,
        r#"{"hook_event_name":"turn_start"}"#,
    ] {
        let handler = evaluator_test_handler(
            eval_fn(|_, _| panic!("invalid hook input must not reach the evaluator")),
            &evaluator_test_hook(),
        );
        assert!(handler.run(&ctx(), input.as_bytes()).await.is_err(), "{input}");
    }
}

#[tokio::test]
async fn evaluator_handler_propagates_cancellation() {
    let c = ctx();
    c.cancel.cancel();
    let handler = evaluator_test_handler(
        eval_fn(|ctx, _| {
            if ctx.is_cancelled() {
                anyhow::bail!("context canceled");
            }
            Ok(boolean(Some(1.0)))
        }),
        &evaluator_test_hook(),
    );
    // Go checks errors.Is(err, context.Canceled); Rust surfaces the text.
    let err = handler
        .run(&c, br#"{"hook_event_name":"tool_guard"}"#)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("context canceled"), "{err:#}");
}

#[tokio::test]
async fn evaluator_factory_snapshots_policy() {
    let mut hook = evaluator_test_hook();
    let handler = evaluator_test_handler(eval_fn(|_, _| Ok(boolean(Some(0.9)))), &hook);
    policy(&mut hook).decisions.insert("true".into(), "deny".into());
    policy(&mut hook).min_probability = 1.0;
    policy(&mut hook).fallback = "deny".into();
    let res = handler
        .run(&ctx(), br#"{"hook_event_name":"tool_guard"}"#)
        .await
        .unwrap();
    assert_eq!(
        res.output.unwrap().hook_specific_output.unwrap().permission_decision,
        Decision::ALLOW
    );
}

fn guard_executor(client: Arc<dyn Evaluator>, hook: Hook) -> Executor {
    let registry = Registry::new();
    registry.register(
        HOOK_TYPE_EVALUATOR,
        new_evaluator_factory(
            Some(lookup(move |_, _| Some(client.clone()))),
            EvaluatorOptions::default(),
        ),
    );
    let cfg: Config = config_with_hooks(&EventType::TOOL_GUARD, vec![hook]);
    Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(registry)))
}

#[tokio::test]
async fn evaluator_hook_executor_fails_closed() {
    // Go "partial answer and error" collapses to an error (Rust returns one or
    // the other); "nil result" is covered by evaluator_handler_rejects_invalid_results.
    let cases: Vec<(&str, anyhow::Result<EvaluatorResult>)> = vec![
        ("provider error", Err(anyhow::anyhow!("provider unavailable"))),
        ("partial answer and error", Err(anyhow::anyhow!("incomplete response"))),
        ("missing probability", Ok(boolean(None))),
        ("timeout", Err(anyhow::anyhow!("context deadline exceeded"))),
    ];
    for (name, outcome) in cases {
        let outcome = match outcome {
            Ok(r) => Ok(r),
            Err(e) => Err(e.to_string()),
        };
        let client = eval_fn(move |_, _| outcome.clone().map_err(|e| anyhow::anyhow!(e)));
        let mut hook = evaluator_test_hook();
        hook.on_error = "ignore".into();
        let mut input = Input {
            tool_name: "shell".into(),
            ..Default::default()
        };
        let r = guard_executor(client, hook)
            .dispatch(&ctx(), &EventType::TOOL_GUARD, &mut input)
            .await
            .unwrap();
        assert!(!r.allowed, "{name}");
        assert!(!r.permission_allowed, "{name}");
        assert_eq!(r.exit_code, -1, "{name}");
        assert!(r.decision.is_empty(), "{name}: provider failure must not become an ask fallback");
        assert!(
            r.message.contains("tool_guard hook failed to execute"),
            "{name}: {}",
            r.message
        );
    }
}

#[tokio::test]
async fn evaluator_hook_executor_allow_is_advisory() {
    let exec = guard_executor(eval_fn(|_, _| Ok(boolean(Some(1.0)))), evaluator_test_hook());
    let mut input = Input {
        tool_name: "shell".into(),
        ..Default::default()
    };
    let r = exec.dispatch(&ctx(), &EventType::TOOL_GUARD, &mut input).await.unwrap();
    assert!(r.allowed);
    assert_eq!(r.decision, Decision::ALLOW);
    assert!(!r.permission_allowed);
    assert!(r.modified_input.is_none());
    assert_eq!(
        r.metadata.as_ref().and_then(|m| m.get("evaluator")).map(String::as_str),
        Some("guard")
    );
}
