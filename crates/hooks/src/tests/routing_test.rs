//! Port of `pkg/hooks/routing_test.go` and `routing_gemini_test.go`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_config::latest::{EvaluatorPolicy, RoutingPolicy};
use ruagent_core::context::Context;
use serde_json::{json, Value};

use super::helpers::*;
use crate::config::{event_contract, Hook, HOOK_TYPE_EVALUATOR};
use crate::evaluator::{probability_sum_within, Evaluator, EvaluatorResult, TerminalError};
use crate::evaluator_handler::{
    decide, new_evaluator_factory, routing_metadata, EvaluatorLookup, EvaluatorOptions,
    FALLBACK_BELOW_THRESHOLD, FALLBACK_EVALUATOR_FAILED, FALLBACK_INVALID_RESULT, FALLBACK_TIE,
    FALLBACK_UNKNOWN_CHOICE,
};
use crate::executor::{aggregate, Executor, HookRun};
use crate::handler::{Handler, HandlerEnv, HandlerResult};
use crate::protocol::{parse_stdout_json, validate_output};
use crate::types::{
    ConversationMessage, EventType, HookSpecificOutput, Input, Output, Transition,
    DECISION_BLOCK_VALUE, TRANSITION_ACTION_ROUTE,
};

fn route_output(agent: &str) -> Output {
    Output {
        hook_specific_output: Some(HookSpecificOutput {
            transition: Some(route(agent)),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn route(agent: &str) -> Transition {
    Transition {
        action: TRANSITION_ACTION_ROUTE.into(),
        agent: agent.into(),
    }
}

/// Go `controlExecutor`: one builtin `select` hook on `event`.
fn control_executor(
    event: &EventType,
    f: impl Fn() -> anyhow::Result<Option<Output>> + Send + Sync + 'static,
) -> Executor {
    let registry = registry_with("select", move |_, _, _| f());
    let cfg = config_with_flat_hook(event, builtin("select", &[]));
    Executor::with_registry(Some(&cfg), "", None, Some(registry))
}

#[tokio::test(start_paused = true)]
async fn control_event_protocol() {
    let transition = |action: &str, agent: &str| Output {
        hook_specific_output: Some(HookSpecificOutput {
            transition: Some(Transition {
                action: action.into(),
                agent: agent.into(),
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    for event in [EventType::BEFORE_AGENT_RUN, EventType::AFTER_AGENT_COMPLETE] {
        // (name, output, builtin error, allowed, transition, failed)
        type ControlCase = (
            &'static str,
            Option<Output>,
            Option<&'static str>,
            bool,
            Option<Transition>,
            bool,
        );
        let cases: Vec<ControlCase> = vec![
            ("empty result is a no-op", None, None, true, None, false),
            ("valid route", Some(route_output("reviewer")), None, true, Some(route("reviewer")), false),
            ("unknown action", Some(transition("retry", "x")), None, false, None, true),
            ("missing target", Some(transition("route", "")), None, false, None, true),
            (
                "event name mismatch",
                Some(Output {
                    hook_specific_output: Some(HookSpecificOutput {
                        hook_event_name: EventType::STOP,
                        transition: Some(route("x")),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                None,
                false,
                None,
                true,
            ),
            ("crash fails closed", None, Some("boom"), false, None, true),
            (
                "block beats route",
                Some(Output {
                    decision: DECISION_BLOCK_VALUE.into(),
                    reason: "no".into(),
                    ..route_output("x")
                }),
                None,
                false,
                None,
                false,
            ),
            (
                "continue true is not a request for another turn",
                Some(Output {
                    r#continue: Some(true),
                    ..Default::default()
                }),
                None,
                true,
                None,
                false,
            ),
        ];
        for (name, out, err, allowed, want_transition, failed) in cases {
            let exec = control_executor(&event, move || match err {
                Some(e) => Err(anyhow::anyhow!("{e}")),
                None => Ok(out.clone()),
            });
            let r = exec.dispatch(&ctx(), &event, &mut Input::default()).await.unwrap();
            let label = format!("{event}/{name}");
            assert_eq!(r.allowed, allowed, "{label}: {r:?}");
            assert_eq!(r.transition, want_transition, "{label}");
            assert_eq!(!r.failed_hooks.is_empty(), failed, "{label}");
        }
    }
}

#[test]
fn control_output_is_strict_even_when_hook_is_permissive() {
    for stdout in [
        "not json",
        r#"{"hook_specific_output":{"transition":{"action":"route","agent":"x"}},"surprise":1}"#,
        r#"{"hook_specific_output":{"transition":{"action":"route","agent":"x"}}} trailing"#,
    ] {
        let strict = event_contract(&EventType::BEFORE_AGENT_RUN).control;
        assert!(parse_stdout_json(stdout, strict).is_err(), "{stdout}");
    }
    let out = parse_stdout_json(
        r#"{"hook_specific_output":{"transition":{"action":"route","agent":"x"}}}"#,
        true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(out.hook_specific_output.unwrap().transition, Some(route("x")));
}

#[test]
fn transition_rejected_on_observational_events() {
    for event in [
        EventType::STOP,
        EventType::ON_AGENT_SWITCH,
        EventType::SUBAGENT_STOP,
        EventType::BEFORE_LLM_CALL,
        EventType::TOOL_GUARD,
    ] {
        for strict in [false, true] {
            assert!(
                validate_output(&event, &route_output("x"), strict).is_err(),
                "{event} strict={strict}"
            );
        }
    }
}

fn run_of(out: Output, command: &str) -> HookRun {
    HookRun {
        res: HandlerResult {
            output: Some(out),
            ..Default::default()
        },
        hook: Hook {
            command: command.into(),
            ..Default::default()
        },
        err: None,
    }
}

#[test]
fn conflicting_transitions_block() {
    let results = [run_of(route_output("a"), "one"), run_of(route_output("b"), "two")];
    let r = aggregate(&results, &EventType::BEFORE_AGENT_RUN);
    assert!(!r.allowed);
    assert!(r.transition.is_none());
    assert!(r.message.contains("conflicting route transitions"), "{}", r.message);
}

#[test]
fn routing_metadata_survives_aggregation() {
    let mut out = route_output("a");
    out.hook_specific_output.as_mut().unwrap().metadata =
        Some(HashMap::from([("evaluator".to_string(), "judge".to_string())]));
    let r = aggregate(&[run_of(out, "one")], &EventType::AFTER_AGENT_COMPLETE);
    assert_eq!(
        r.metadata,
        Some(HashMap::from([("evaluator".to_string(), "judge".to_string())]))
    );
}

/// Go `fixedEvaluator`. Rust evaluators cannot return a nil result without
/// an error, so the "nil result" rows go through [`decide`] directly.
struct FixedEvaluator {
    result: Option<EvaluatorResult>,
    err: Option<FixedErr>,
    state: Mutex<Option<Value>>,
}

#[derive(Clone, Copy)]
enum FixedErr {
    Plain(&'static str),
    Terminal(&'static str),
}

impl FixedEvaluator {
    fn ok(result: EvaluatorResult) -> Arc<Self> {
        Arc::new(FixedEvaluator {
            result: Some(result),
            err: None,
            state: Mutex::new(None),
        })
    }
    fn failing(err: FixedErr) -> Arc<Self> {
        Arc::new(FixedEvaluator {
            result: None,
            err: Some(err),
            state: Mutex::new(None),
        })
    }
}

#[async_trait]
impl Evaluator for FixedEvaluator {
    async fn evaluate(&self, _: &Context, state: Value) -> anyhow::Result<EvaluatorResult> {
        *self.state.lock().unwrap() = Some(state);
        match self.err {
            Some(FixedErr::Plain(e)) => Err(anyhow::anyhow!("{e}")),
            Some(FixedErr::Terminal(e)) => Err(TerminalError(anyhow::anyhow!(e)).into()),
            None => Ok(self.result.clone().expect("result")),
        }
    }
}

fn routes() -> BTreeMap<String, String> {
    [("a", "agent_a"), ("b", "agent_b"), ("c", "agent_c")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn routing_policy() -> RoutingPolicy {
    RoutingPolicy {
        routes: routes(),
        min_probability: 0.5,
    }
}

fn fallback_defaults() -> EvaluatorOptions {
    EvaluatorOptions::default().with_routing_defaults(Arc::new(|_: &str| "fallback".to_string()))
}

/// Go `routingHandler`.
fn routing_handler(client: Option<Arc<dyn Evaluator>>) -> Box<dyn Handler> {
    let lookup: EvaluatorLookup = Arc::new(move |_: &str, _: &str| client.clone());
    let factory = new_evaluator_factory(Some(lookup), fallback_defaults());
    let hook = Hook {
        r#type: HOOK_TYPE_EVALUATOR.into(),
        evaluator: "judge".into(),
        routing_policy: Some(routing_policy()),
        ..Default::default()
    };
    match factory(&HandlerEnv::default(), &hook) {
        Ok(h) => h,
        Err(e) => panic!("{e:#}"),
    }
}

/// Go `runRouting`.
async fn run_routing(handler: &dyn Handler, mut input: Input) -> anyhow::Result<Option<Output>> {
    input.hook_event_name = EventType::BEFORE_AGENT_RUN;
    let raw = input.to_json().unwrap();
    Ok(handler.run(&ctx(), &raw).await?.output)
}

fn choice(selected: &str, p: &[(&str, f64)]) -> EvaluatorResult {
    EvaluatorResult {
        r#type: "choice".into(),
        model: "judge-1".into(),
        choice: selected.into(),
        probabilities: p.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        ..Default::default()
    }
}

fn root_input() -> Input {
    Input {
        agent_name: "root".into(),
        task_input: "hello".into(),
        ..Default::default()
    }
}

fn meta<'a>(hso: &'a HookSpecificOutput, key: &str) -> &'a str {
    hso.metadata
        .as_ref()
        .and_then(|m| m.get(key))
        .map(String::as_str)
        .unwrap_or_default()
}

#[tokio::test]
async fn routing_evaluator_decision() {
    let (nan, inf) = (f64::NAN, f64::INFINITY);
    let ok = |r: EvaluatorResult| (Some(r), None);
    // (name, evaluator outcome, expected agent, expected fallback reason)
    type DecisionCase = (
        &'static str,
        (Option<EvaluatorResult>, Option<FixedErr>),
        &'static str,
        &'static str,
    );
    let cases: Vec<DecisionCase> = vec![
        ("above threshold", ok(choice("a", &[("a", 0.9), ("b", 0.05), ("c", 0.05)])), "agent_a", ""),
        ("exactly at threshold", ok(choice("b", &[("a", 0.25), ("b", 0.5), ("c", 0.25)])), "agent_b", ""),
        (
            "just below threshold",
            ok(choice("b", &[("a", 0.26), ("b", 0.49), ("c", 0.25)])),
            "fallback",
            FALLBACK_BELOW_THRESHOLD,
        ),
        ("tie for highest", ok(choice("a", &[("a", 0.5), ("b", 0.5), ("c", 0.0)])), "fallback", FALLBACK_TIE),
        (
            "unknown choice",
            ok(choice("z", &[("a", 0.1), ("b", 0.1), ("c", 0.8)])),
            "fallback",
            FALLBACK_UNKNOWN_CHOICE,
        ),
        ("missing probability", ok(choice("a", &[("a", 0.9), ("b", 0.1)])), "fallback", FALLBACK_INVALID_RESULT),
        (
            "extra probability",
            ok(choice("a", &[("a", 0.9), ("b", 0.05), ("c", 0.03), ("d", 0.02)])),
            "fallback",
            FALLBACK_INVALID_RESULT,
        ),
        (
            "renamed probability",
            ok(choice("a", &[("a", 0.9), ("b", 0.05), ("x", 0.05)])),
            "fallback",
            FALLBACK_INVALID_RESULT,
        ),
        ("NaN", ok(choice("a", &[("a", nan), ("b", 0.5), ("c", 0.5)])), "fallback", FALLBACK_INVALID_RESULT),
        ("Inf", ok(choice("a", &[("a", inf), ("b", 0.0), ("c", 0.0)])), "fallback", FALLBACK_INVALID_RESULT),
        ("negative", ok(choice("a", &[("a", 1.1), ("b", -0.1), ("c", 0.0)])), "fallback", FALLBACK_INVALID_RESULT),
        ("sum too small", ok(choice("a", &[("a", 0.5), ("b", 0.1), ("c", 0.1)])), "fallback", FALLBACK_INVALID_RESULT),
        ("sum too large", ok(choice("a", &[("a", 0.9), ("b", 0.5), ("c", 0.5)])), "fallback", FALLBACK_INVALID_RESULT),
        (
            "boolean result",
            ok(EvaluatorResult {
                r#type: "boolean".into(),
                ..Default::default()
            }),
            "fallback",
            FALLBACK_INVALID_RESULT,
        ),
        ("provider error", (None, Some(FixedErr::Plain("503"))), "fallback", FALLBACK_EVALUATOR_FAILED),
    ];
    for (name, (result, err), agent, fallback) in cases {
        let client: Arc<dyn Evaluator> = match err {
            Some(e) => FixedEvaluator::failing(e),
            None => FixedEvaluator::ok(result.unwrap()),
        };
        let out = run_routing(routing_handler(Some(client)).as_ref(), root_input())
            .await
            .unwrap()
            .expect(name);
        let hso = out.hook_specific_output.as_ref().unwrap();
        assert_eq!(hso.transition, Some(route(agent)), "{name}");
        assert_eq!(hso.hook_event_name, EventType::BEFORE_AGENT_RUN, "{name}");
        assert_eq!(meta(hso, "fallback_reason"), fallback, "{name}");
        assert_eq!(meta(hso, "evaluator"), "judge", "{name}");
        assert!(
            validate_output(&EventType::BEFORE_AGENT_RUN, &out, true).is_ok(),
            "{name}: the handler must satisfy strict control validation"
        );
    }

    // "nil result": a Rust evaluator cannot succeed without a result, so the
    // decision is checked on the seam the handler uses.
    let d = decide(&routing_policy(), None, false);
    assert_eq!(d.fallback, FALLBACK_INVALID_RESULT);
    let m = routing_metadata("judge", &d, None);
    assert_eq!(m.get("fallback_reason").map(String::as_str), Some(FALLBACK_INVALID_RESULT));
    assert_eq!(m.get("evaluator").map(String::as_str), Some("judge"));
}

#[tokio::test]
async fn routing_evaluator_honours_provider_probability_tolerance() {
    let tolerant = |p: &[(&str, f64)]| EvaluatorResult {
        probability_tolerance: 0.02,
        ..choice("a", p)
    };
    for (name, result, agent, reason) in [
        (
            "gemini sum within tolerance",
            tolerant(&[("a", 0.99), ("b", 0.004), ("c", 0.0)]),
            "agent_a",
            "",
        ),
        (
            "gemini sum at the boundary",
            tolerant(&[("a", 0.96), ("b", 0.02), ("c", 0.0)]),
            "agent_a",
            "",
        ),
        (
            "gemini sum outside tolerance",
            tolerant(&[("a", 0.9), ("b", 0.05), ("c", 0.0)]),
            "fallback",
            FALLBACK_INVALID_RESULT,
        ),
        (
            "strict provider keeps 1e-3",
            choice("a", &[("a", 0.99), ("b", 0.004), ("c", 0.0)]),
            "fallback",
            FALLBACK_INVALID_RESULT,
        ),
        (
            "strict provider within 1e-3",
            choice("a", &[("a", 0.9995), ("b", 0.0), ("c", 0.0)]),
            "agent_a",
            "",
        ),
    ] {
        let out = run_routing(routing_handler(Some(FixedEvaluator::ok(result))).as_ref(), root_input())
            .await
            .unwrap()
            .unwrap();
        let hso = out.hook_specific_output.as_ref().unwrap();
        assert_eq!(hso.transition.as_ref().unwrap().agent, agent, "{name}");
        assert_eq!(meta(hso, "fallback_reason"), reason, "{name}");
    }
}

#[tokio::test]
async fn routing_evaluator_terminal_errors_do_not_fall_back() {
    let handler = routing_handler(Some(FixedEvaluator::failing(FixedErr::Terminal("budget exceeded"))));
    let input = Input {
        agent_name: "root".into(),
        ..Default::default()
    };
    let err = run_routing(handler.as_ref(), input).await.unwrap_err();
    assert!(format!("{err:#}").contains("budget exceeded"), "{err:#}");

    let c = ctx();
    c.cancel.cancel();
    let raw = Input {
        hook_event_name: EventType::AFTER_AGENT_COMPLETE,
        agent_name: "root".into(),
        ..Default::default()
    }
    .to_json()
    .unwrap();
    let handler = routing_handler(Some(FixedEvaluator::failing(FixedErr::Plain("context canceled"))));
    assert!(
        handler.run(&c, &raw).await.is_err(),
        "a cancelled run must not route to the default"
    );
}

#[tokio::test]
async fn routing_evaluator_projection_and_metadata() {
    let client = FixedEvaluator::ok(choice("a", &[("a", 0.9), ("b", 0.05), ("c", 0.05)]));
    let input = Input {
        session_id: "session-1".into(),
        invocation_id: "inv-1".into(),
        step_id: "step-2".into(),
        agent_name: "root".into(),
        cwd: "/secret".into(),
        task_input: "request".into(),
        previous_output: "previous".into(),
        output: "current".into(),
        conversation: vec![ConversationMessage {
            role: "user".into(),
            content: "earlier".into(),
        }],
        ..Default::default()
    };
    let out = run_routing(routing_handler(Some(client.clone())).as_ref(), input)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        client.state.lock().unwrap().clone(),
        Some(json!({
            "input": "request", "previous_output": "previous", "output": "current",
            "conversation": [{"role": "user", "content": "earlier"}],
        })),
        "only task data reaches the evaluator: no IDs, cwd, or agent names"
    );
    let hso = out.hook_specific_output.as_ref().unwrap();
    assert_eq!(meta(hso, "evaluator_choice"), "a");
    assert_eq!(meta(hso, "evaluator_probability"), "0.9");
    assert_eq!(meta(hso, "evaluator_model"), "judge-1");
    assert_eq!(meta(hso, "evaluator_type"), "choice");
}

#[tokio::test]
async fn routing_evaluator_handler_configuration() {
    let lookup: EvaluatorLookup = Arc::new(|_: &str, _: &str| None);
    let factory = new_evaluator_factory(Some(lookup), fallback_defaults());
    let policy = RoutingPolicy {
        routes: BTreeMap::from([("a".to_string(), "x".to_string())]),
        min_probability: 0.5,
    };
    let hook = |routing: RoutingPolicy, evaluator_policy: Option<EvaluatorPolicy>| Hook {
        r#type: HOOK_TYPE_EVALUATOR.into(),
        evaluator: "judge".into(),
        routing_policy: Some(routing),
        evaluator_policy,
        ..Default::default()
    };
    let env = HandlerEnv::default();

    assert!(
        factory(&env, &hook(policy.clone(), Some(EvaluatorPolicy::default()))).is_err(),
        "policies are mutually exclusive"
    );
    let bad = RoutingPolicy {
        min_probability: 2.0,
        ..policy.clone()
    };
    assert!(factory(&env, &hook(bad, None)).is_err());

    let handler = match factory(&env, &hook(policy, None)) {
        Ok(h) => h,
        Err(e) => panic!("{e:#}"),
    };
    let input = Input {
        agent_name: "root".into(),
        ..Default::default()
    };
    let err = run_routing(handler.as_ref(), input).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("unknown evaluator"),
        "an unknown evaluator is a configuration failure, not a fallback: {err:#}"
    );

    let raw = Input {
        hook_event_name: EventType::TOOL_GUARD,
        ..Default::default()
    }
    .to_json()
    .unwrap();
    assert!(
        handler.run(&ctx(), &raw).await.is_err(),
        "routing policies only run on control events"
    );
}

#[tokio::test]
async fn tool_guard_evaluator_behavior_unchanged_by_routing_support() {
    let client: Arc<dyn Evaluator> = FixedEvaluator::failing(FixedErr::Plain("provider down"));
    let lookup: EvaluatorLookup = Arc::new(move |_: &str, _: &str| Some(client.clone()));
    let factory = new_evaluator_factory(Some(lookup), EvaluatorOptions::default());
    let hook = Hook {
        r#type: HOOK_TYPE_EVALUATOR.into(),
        evaluator: "safety".into(),
        evaluator_policy: Some(EvaluatorPolicy {
            decisions: BTreeMap::from([
                ("true".to_string(), "allow".to_string()),
                ("false".to_string(), "deny".to_string()),
            ]),
            min_probability: 0.9,
            fallback: "ask".into(),
        }),
        ..Default::default()
    };
    let handler = match factory(&HandlerEnv::default(), &hook) {
        Ok(h) => h,
        Err(e) => panic!("{e:#}"),
    };
    let raw = Input {
        hook_event_name: EventType::TOOL_GUARD,
        tool_name: "shell".into(),
        ..Default::default()
    }
    .to_json()
    .unwrap();
    // Go also checks ExitCode == -1; a Rust handler error carries no result.
    assert!(
        handler.run(&ctx(), &raw).await.is_err(),
        "tool guards must keep failing closed on evaluator failures"
    );
}

#[test]
fn identical_routing_hooks_deduplicate() {
    let policy = |p: f64| {
        Some(RoutingPolicy {
            routes: BTreeMap::from([("a".to_string(), "x".to_string())]),
            min_probability: p,
        })
    };
    let hook = |routing_policy: Option<RoutingPolicy>| Hook {
        r#type: "evaluator".into(),
        routing_policy,
        ..Default::default()
    };
    // Go sameHook is derived PartialEq on the Rust config type.
    assert_eq!(hook(policy(0.5)), hook(policy(0.5)));
    assert_ne!(hook(policy(0.5)), hook(policy(0.6)));
    assert_ne!(hook(policy(0.5)), hook(None));
}

/// Stand-in for the Gemini provider (pkg/evaluator/provider is not ported):
/// rejects sums outside its 0.02 tolerance and reports that tolerance.
struct GeminiLike(BTreeMap<String, f64>);

#[async_trait]
impl Evaluator for GeminiLike {
    async fn evaluate(&self, _: &Context, _: Value) -> anyhow::Result<EvaluatorResult> {
        let sum: f64 = self.0.values().sum();
        if !probability_sum_within(sum, 0.02) {
            anyhow::bail!("probabilities sum to {sum}, want 1");
        }
        Ok(EvaluatorResult {
            r#type: "choice".into(),
            model: "gemini-decision-1".into(),
            choice: "a".into(),
            probabilities: self.0.clone(),
            probability_tolerance: 0.02,
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn routing_with_gemini_evaluator_accepts_rounded_probabilities() {
    for (name, probabilities, agent) in [
        ("sum 0.994", r#"{"a":0.99,"b":0.004,"c":0}"#, "agent_a"),
        ("sum at the bound", r#"{"a":0.96,"b":0.02,"c":0}"#, "agent_a"),
        ("sum 1.01", r#"{"a":0.9,"b":0.06,"c":0.05}"#, "agent_a"),
        (
            "provider rejects a sum outside the tolerance",
            r#"{"a":0.9,"b":0.04,"c":0.02}"#,
            "fallback",
        ),
    ] {
        let p: BTreeMap<String, f64> = serde_json::from_str(probabilities).unwrap();
        let out = run_routing(routing_handler(Some(Arc::new(GeminiLike(p)))).as_ref(), root_input())
            .await
            .unwrap()
            .unwrap();
        let hso = out.hook_specific_output.unwrap();
        assert_eq!(hso.transition.unwrap().agent, agent, "{name}");
    }
}
