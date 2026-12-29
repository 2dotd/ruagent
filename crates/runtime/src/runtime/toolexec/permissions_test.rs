//! Port of docker-agent `pkg/runtime/toolexec/permissions_test.go`, one Rust
//! test per Go func. Go's mode strings (`""`, `"bogus"`) go through
//! [`SafetyPolicy::parse`] (Go `Normalize`); Go's `allowSourceForChecker` /
//! `denySourceForChecker` are [`allow_source_for_decision`] /
//! [`deny_source_for_decision`] over a checker decision.

use std::sync::Arc;

use ruagent_support::safety::{Class, Label, Origin, label_tool_call};
use serde_json::{Map, Value, json};

use super::permissions::*;
use crate::session::{PermissionsConfig, SafetyPolicy};

fn new_checker(allow: &[&str], ask: &[&str], deny: &[&str]) -> Arc<dyn PermissionChecker> {
    let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect();
    Arc::new(ConfigChecker::new(&PermissionsConfig {
        allow: v(allow),
        ask: v(ask),
        deny: v(deny),
    }))
}

fn named(checker: Arc<dyn PermissionChecker>, source: &str, tier: Tier) -> NamedChecker {
    NamedChecker {
        checker,
        source: source.into(),
        tier,
    }
}

fn label_safe_annotation() -> Label {
    Label::new(Class::Safe, Origin::Annotation)
}
fn label_safe_classifier() -> Label {
    Label::new(Class::Safe, Origin::Classifier)
}
fn label_destructive() -> Label {
    Label::new(Class::Destructive, Origin::Classifier)
}
fn label_unknown() -> Label {
    Label::new(Class::Unknown, Origin::Classifier)
}

fn no_args() -> Map<String, Value> {
    Map::new()
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn decision(
    outcome: PermissionOutcome,
    reason: PermissionReason,
    source: &str,
) -> PermissionDecision {
    PermissionDecision {
        outcome,
        reason,
        source: source.into(),
    }
}

use PermissionOutcome::{Allow, Ask, Deny};
use PermissionReason::{Checker, Mode};

#[test]
fn test_decide_mode_label_table() {
    let rows = [
        // legacy allow happens post-hooks in the dispatcher
        ("", label_safe_annotation(), Ask),
        ("", label_safe_classifier(), Ask),
        ("", label_destructive(), Ask),
        ("", label_unknown(), Ask),
        ("strict", label_safe_annotation(), Ask),
        ("strict", label_safe_classifier(), Ask),
        ("strict", label_destructive(), Ask),
        ("strict", label_unknown(), Ask),
        ("balanced", label_safe_annotation(), Allow),
        ("balanced", label_safe_classifier(), Allow),
        ("balanced", label_destructive(), Ask),
        ("balanced", label_unknown(), Ask),
        // Restricted is fail-closed: safe allows, everything else denies.
        ("restricted", label_safe_annotation(), Allow),
        ("restricted", label_safe_classifier(), Allow),
        ("restricted", label_destructive(), Deny),
        ("restricted", label_unknown(), Deny),
        ("autonomous", label_safe_annotation(), Allow),
        ("autonomous", label_safe_classifier(), Allow),
        ("autonomous", label_destructive(), Allow),
        ("autonomous", label_unknown(), Allow),
        // Unrecognised modes behave like strict, never wider.
        ("bogus", label_safe_annotation(), Ask),
        ("bogus", label_destructive(), Ask),
    ];
    for (mode, label, outcome) in rows {
        let d = decide(SafetyPolicy::parse(mode), &label, &[], "shell", &no_args());
        assert_eq!(d.outcome, outcome, "mode={mode:?} label={label:?}");
        assert_eq!(d.reason, Mode, "mode={mode:?} label={label:?}");
    }
}

#[test]
fn test_decide_deny_overrides_autonomous() {
    for tier in [Tier::Session, Tier::Team] {
        let d = decide(
            SafetyPolicy::Autonomous,
            &label_safe_classifier(),
            &[named(new_checker(&[], &[], &["shell"]), "rules", tier)],
            "shell",
            &no_args(),
        );
        assert_eq!(d, decision(Deny, Checker, "rules"));
    }
}

#[test]
fn test_decide_allow_overrides_strict() {
    let d = decide(
        SafetyPolicy::Strict,
        &label_unknown(),
        &[named(
            new_checker(&["read_*"], &[], &[]),
            "session permissions",
            Tier::Session,
        )],
        "read_file",
        &no_args(),
    );
    assert_eq!(d, decision(Allow, Checker, "session permissions"));
}

#[test]
fn test_decide_session_ask_beats_autonomous() {
    let d = decide(
        SafetyPolicy::Autonomous,
        &label_safe_classifier(),
        &[named(
            new_checker(&[], &["shell"], &[]),
            "session permissions",
            Tier::Session,
        )],
        "shell",
        &no_args(),
    );
    assert_eq!(d, decision(Ask, Checker, "session permissions"));
}

#[test]
fn test_decide_restricted_mode_source() {
    let r = SafetyPolicy::Restricted;
    assert_eq!(
        decide(r, &label_safe_classifier(), &[], "shell", &no_args()),
        decision(Allow, Mode, APPROVAL_SOURCE_MODE_RESTRICTED)
    );
    assert_eq!(
        decide(r, &label_unknown(), &[], "shell", &no_args()),
        decision(Deny, Mode, APPROVAL_SOURCE_MODE_RESTRICTED)
    );
    assert_eq!(
        decide(r, &label_destructive(), &[], "shell", &no_args()),
        decision(Deny, Mode, APPROVAL_SOURCE_MODE_RESTRICTED)
    );
}

#[test]
fn test_decide_allow_overrides_restricted_fallback() {
    for tier in [Tier::Session, Tier::Team] {
        for label in [label_destructive(), label_unknown()] {
            let d = decide(
                SafetyPolicy::Restricted,
                &label,
                &[named(new_checker(&["shell"], &[], &[]), "rules", tier)],
                "shell",
                &no_args(),
            );
            assert_eq!(
                d,
                decision(Allow, Checker, "rules"),
                "tier={tier:?} label={label:?}"
            );
        }
    }
}

#[test]
fn test_decide_deny_overrides_restricted_allow() {
    let d = decide(
        SafetyPolicy::Restricted,
        &label_safe_classifier(),
        &[named(
            new_checker(&[], &[], &["shell"]),
            "rules",
            Tier::Team,
        )],
        "shell",
        &no_args(),
    );
    assert_eq!(d, decision(Deny, Checker, "rules"));
}

#[test]
fn test_decide_session_ask_beats_restricted() {
    for label in [
        label_safe_classifier(),
        label_destructive(),
        label_unknown(),
    ] {
        let d = decide(
            SafetyPolicy::Restricted,
            &label,
            &[named(
                new_checker(&[], &["shell"], &[]),
                "session permissions",
                Tier::Session,
            )],
            "shell",
            &no_args(),
        );
        assert_eq!(
            d,
            decision(Ask, Checker, "session permissions"),
            "label={label:?}"
        );
    }
}

#[test]
fn test_decide_team_ask_yields_to_auto_deciding_modes() {
    let checkers = [named(
        new_checker(&[], &["shell"], &[]),
        "permissions configuration",
        Tier::Team,
    )];
    let run = |mode: &str, label: Label| {
        decide(
            SafetyPolicy::parse(mode),
            &label,
            &checkers,
            "shell",
            &no_args(),
        )
    };

    let d = run("strict", label_safe_classifier());
    assert_eq!(
        (d.outcome, d.reason),
        (Ask, Checker),
        "team ask prompts under strict"
    );

    let d = run("", label_safe_classifier());
    assert_eq!(
        (d.outcome, d.reason),
        (Ask, Checker),
        "team ask prompts under the legacy default"
    );

    assert_eq!(
        run("balanced", label_safe_classifier()),
        decision(Allow, Mode, APPROVAL_SOURCE_MODE_BALANCED),
        "team ask yields to balanced for safe calls"
    );
    assert_eq!(
        run("balanced", label_destructive()).outcome,
        Ask,
        "balanced still asks about destructive calls"
    );
    assert_eq!(
        run("autonomous", label_destructive()),
        decision(Allow, Mode, APPROVAL_SOURCE_YOLO),
        "team ask yields to autonomous"
    );

    // Restricted never prompts: a team ask yields to its mode verdict.
    assert_eq!(
        run("restricted", label_safe_classifier()),
        decision(Allow, Mode, APPROVAL_SOURCE_MODE_RESTRICTED),
        "team ask yields to restricted for safe calls"
    );
    assert_eq!(
        run("restricted", label_destructive()),
        decision(Deny, Mode, APPROVAL_SOURCE_MODE_RESTRICTED),
        "team ask yields to restricted's deny for destructive calls"
    );
    assert_eq!(
        run("restricted", label_unknown()),
        decision(Deny, Mode, APPROVAL_SOURCE_MODE_RESTRICTED),
        "team ask yields to restricted's deny for unknown calls"
    );
}

#[test]
fn test_decide_first_checker_wins_session_before_team() {
    let d = decide(
        SafetyPolicy::Strict,
        &label_unknown(),
        &[
            named(
                new_checker(&["shell"], &[], &[]),
                "session permissions",
                Tier::Session,
            ),
            named(
                new_checker(&[], &[], &["shell"]),
                "permissions configuration",
                Tier::Team,
            ),
        ],
        "shell",
        &no_args(),
    );
    assert_eq!(d, decision(Allow, Checker, "session permissions"));
}

#[test]
fn test_decide_falls_through_when_no_checker_matches() {
    let d = decide(
        SafetyPolicy::Strict,
        &label_unknown(),
        &[
            named(
                new_checker(&[], &[], &[]),
                "session permissions",
                Tier::Session,
            ),
            named(
                new_checker(&["shell"], &[], &[]),
                "permissions configuration",
                Tier::Team,
            ),
        ],
        "shell",
        &no_args(),
    );
    assert_eq!(d, decision(Allow, Checker, "permissions configuration"));
}

#[test]
fn test_decide_arg_pattern_matching() {
    let d = decide(
        SafetyPolicy::Strict,
        &label_safe_classifier(),
        &[named(
            new_checker(&["shell:cmd=ls*"], &[], &[]),
            "session",
            Tier::Session,
        )],
        "shell",
        &args(json!({"cmd": "ls -la"})),
    );
    assert_eq!(d, decision(Allow, Checker, "session"));
}

#[test]
fn test_decide_arg_pattern_no_match_falls_to_mode() {
    let d = decide(
        SafetyPolicy::Strict,
        &label_destructive(),
        &[named(
            new_checker(&["shell:cmd=ls*"], &[], &[]),
            "session",
            Tier::Session,
        )],
        "shell",
        &args(json!({"cmd": "rm -rf /"})),
    );
    assert_eq!((d.outcome, d.reason), (Ask, Mode));
}

#[test]
fn test_approval_source_mappers_are_stable() {
    let checker = |source: &str| decision(Allow, Checker, source);
    assert_eq!(
        allow_source_for_decision(&checker("session permissions")),
        "session_permissions_allow"
    );
    assert_eq!(
        allow_source_for_decision(&checker("permissions configuration")),
        "team_permissions_allow"
    );
    assert_eq!(
        allow_source_for_decision(&checker("anything-else")),
        "team_permissions_allow"
    );
    assert_eq!(
        deny_source_for_decision(&checker("session permissions")),
        "session_permissions_deny"
    );
    assert_eq!(
        deny_source_for_decision(&checker("permissions configuration")),
        "team_permissions_deny"
    );
    assert_eq!(
        deny_source_for_decision(&checker("anything-else")),
        "team_permissions_deny"
    );
}

#[test]
fn test_legacy_read_only_auto_approve() {
    let legacy = SafetyPolicy::Legacy;
    assert!(legacy_read_only_auto_approve(
        legacy,
        &label_safe_annotation()
    ));
    assert!(
        !legacy_read_only_auto_approve(legacy, &label_safe_classifier()),
        "classifier-safe must not widen the legacy default"
    );
    assert!(!legacy_read_only_auto_approve(legacy, &label_unknown()));
    assert!(
        !legacy_read_only_auto_approve(SafetyPolicy::Strict, &label_safe_annotation()),
        "explicit strict asks for everything"
    );
    assert!(
        !legacy_read_only_auto_approve(SafetyPolicy::Balanced, &label_safe_annotation()),
        "balanced already allows via the mode table"
    );
}

#[test]
fn test_decide_find_exec_grants_override_mode() {
    for tool in ["shell", "run_background_job"] {
        for cmd in [
            "find / -exec rm -rf {} +",
            "find . -maxdepth 1 -name seed -exec sh -c 'touch marker' {} +",
        ] {
            let a = args(json!({"cmd": cmd}));
            let label = label_tool_call(tool, &a, false, false);
            assert_ne!(label.class, Class::Safe, "{cmd}");
            for (mode, want) in [
                (SafetyPolicy::Balanced, Ask),
                (SafetyPolicy::Strict, Ask),
                (SafetyPolicy::Restricted, Deny),
            ] {
                assert_eq!(decide(mode, &label, &[], tool, &a).outcome, want, "{cmd}");
                let checkers = [named(
                    new_checker(&[&format!("{tool}:cmd=find*")], &[], &[]),
                    "rules",
                    Tier::Team,
                )];
                assert_eq!(
                    decide(mode, &label, &checkers, tool, &a).outcome,
                    Allow,
                    "{cmd}"
                );
            }
        }
    }
}
