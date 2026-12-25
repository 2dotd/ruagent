//! Port of `pkg/hooks/aggregate_test.go`.

use std::collections::HashMap;

use crate::executor::{aggregate, HookRun};
use crate::types::{Decision, EventType, HookSpecificOutput, Output};

fn hso_run(hso: HookSpecificOutput) -> HookRun {
    HookRun::output(Output {
        hook_specific_output: Some(hso),
        ..Default::default()
    })
}

fn decision(d: Decision, reason: &str) -> HookRun {
    hso_run(HookSpecificOutput {
        hook_event_name: EventType::PRE_TOOL_USE,
        permission_decision: d,
        permission_decision_reason: reason.into(),
        ..Default::default()
    })
}

fn meta(pairs: &[(&str, &str)]) -> Option<HashMap<String, String>> {
    Some(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
}

#[test]
fn aggregate_tracks_most_restrictive_decision() {
    let cases: Vec<(&str, Vec<HookRun>, Decision, &str, bool)> = vec![
        (
            "no decision: Allowed=true, Decision empty",
            vec![HookRun::default()],
            Decision::default(),
            "",
            true,
        ),
        (
            "single allow",
            vec![decision(Decision::ALLOW, "safe")],
            Decision::ALLOW,
            "safe",
            true,
        ),
        (
            // Ask doesn't flip Allowed; the runtime handles the prompt.
            "single ask escalates over no decision",
            vec![HookRun::default(), decision(Decision::ASK, "unclear")],
            Decision::ASK,
            "unclear",
            true,
        ),
        (
            "deny beats ask beats allow",
            vec![
                decision(Decision::ALLOW, "looks fine"),
                decision(Decision::ASK, "second-guess"),
                decision(Decision::DENY, "destructive"),
            ],
            Decision::DENY,
            "destructive",
            false,
        ),
        (
            "first reason wins on ties",
            vec![
                decision(Decision::ASK, "first ask"),
                decision(Decision::ASK, "second ask"),
            ],
            Decision::ASK,
            "first ask",
            true,
        ),
    ];
    for (name, runs, want_verdict, want_reason, want_allowed) in cases {
        let r = aggregate(&runs, &EventType::PRE_TOOL_USE);
        assert_eq!(r.decision, want_verdict, "{name}");
        assert_eq!(r.decision_reason, want_reason, "{name}");
        assert_eq!(r.allowed, want_allowed, "{name}");
    }
}

#[test]
fn aggregate_decision_empty_for_non_pre_tool_use() {
    let runs = [hso_run(HookSpecificOutput {
        hook_event_name: EventType::TURN_START,
        // Misconfigured but possible.
        permission_decision: Decision::ALLOW,
        ..Default::default()
    })];
    let r = aggregate(&runs, &EventType::TURN_START);
    assert_eq!(r.decision, Decision::default());
    assert!(r.decision_reason.is_empty());
}

#[test]
fn aggregate_merges_permission_request_metadata() {
    let mk = |pairs: &[(&str, &str)]| {
        hso_run(HookSpecificOutput {
            hook_event_name: EventType::PERMISSION_REQUEST,
            metadata: meta(pairs),
            ..Default::default()
        })
    };
    let runs = [
        mk(&[("a", "1"), ("shared", "first")]),
        mk(&[("b", "2"), ("shared", "second")]),
    ];
    let r = aggregate(&runs, &EventType::PERMISSION_REQUEST);
    assert_eq!(r.metadata, meta(&[("a", "1"), ("b", "2"), ("shared", "second")]));
}

#[test]
fn aggregate_ignores_metadata_for_unrelated_event() {
    let runs = [hso_run(HookSpecificOutput {
        hook_event_name: EventType::TURN_START,
        metadata: meta(&[("a", "1")]),
        ..Default::default()
    })];
    assert_eq!(aggregate(&runs, &EventType::TURN_START).metadata, None);
}

#[test]
fn aggregate_pre_tool_use_pre_yolo_merges_metadata() {
    let mk = |pairs: &[(&str, &str)]| {
        hso_run(HookSpecificOutput {
            hook_event_name: EventType::PRE_TOOL_USE,
            permission_decision: Decision::ASK,
            metadata: meta(pairs),
            ..Default::default()
        })
    };
    let runs = [
        mk(&[("blast_radius", "medium"), ("category", "fs-modify")]),
        mk(&[("blast_radius", "high"), ("reason", "irreversible")]),
    ];
    let r = aggregate(&runs, &EventType::PRE_TOOL_USE_PRE_YOLO);
    assert_eq!(
        r.metadata,
        meta(&[
            ("blast_radius", "high"),
            ("category", "fs-modify"),
            ("reason", "irreversible"),
        ])
    );
}

#[test]
fn aggregate_pre_tool_use_default_ignores_metadata() {
    let runs = [hso_run(HookSpecificOutput {
        hook_event_name: EventType::PRE_TOOL_USE,
        permission_decision: Decision::ASK,
        metadata: meta(&[("blast_radius", "high")]),
        ..Default::default()
    })];
    assert_eq!(
        aggregate(&runs, &EventType::PRE_TOOL_USE).metadata,
        None,
        "default pre_tool_use lane must not collect Metadata; only the preempt_yolo lane does"
    );
}
