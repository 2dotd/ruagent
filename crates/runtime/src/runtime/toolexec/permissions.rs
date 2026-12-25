//! Port of docker-agent `pkg/runtime/toolexec/permissions.go` (`Decide`,
//! `applyMode`, `legacyReadOnlyAutoApprove`) and the approval-source
//! constants from `dispatcher.go`.
//!
//! Deviation: the Go `NamedChecker` holds a concrete `*permissions.Checker`.
//! `ruagent_tools::permissions::Checker` is not reachable from this crate
//! yet (see docs/port/runtime.md), so checkers are the small
//! [`PermissionChecker`] trait; the tools checker implements it via an
//! adapter once wired.

use std::sync::Arc;

use ruagent_support::safety::{Class, Label, Origin};
use serde_json::{Map, Value};

use crate::session::{PermissionsConfig, SafetyPolicy};

pub const APPROVAL_SOURCE_YOLO: &str = "yolo";
pub const APPROVAL_SOURCE_SESSION_PERMISSIONS_ALLOW: &str = "session_permissions_allow";
pub const APPROVAL_SOURCE_SESSION_PERMISSIONS_DENY: &str = "session_permissions_deny";
pub const APPROVAL_SOURCE_TEAM_PERMISSIONS_ALLOW: &str = "team_permissions_allow";
pub const APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY: &str = "team_permissions_deny";
pub const APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_ALLOW: &str = "pre_tool_use_hook_allow";
pub const APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY: &str = "pre_tool_use_hook_deny";
pub const APPROVAL_SOURCE_READ_ONLY_HINT: &str = "readonly_hint";
pub const APPROVAL_SOURCE_MODE_BALANCED: &str = "mode_balanced";
pub const APPROVAL_SOURCE_MODE_RESTRICTED: &str = "mode_restricted";
pub const APPROVAL_SOURCE_MODE_STRICT: &str = "mode_strict";
pub const APPROVAL_SOURCE_MODE_LEGACY: &str = "mode_legacy";
pub const APPROVAL_SOURCE_USER_APPROVED: &str = "user_approved";
pub const APPROVAL_SOURCE_USER_APPROVED_BALANCED: &str = "user_approved_balanced";
pub const APPROVAL_SOURCE_USER_APPROVED_AUTONOMOUS: &str = "user_approved_autonomous";
pub const APPROVAL_SOURCE_USER_APPROVED_TOOL: &str = "user_approved_tool";
pub const APPROVAL_SOURCE_USER_REJECTED: &str = "user_rejected";
pub const APPROVAL_SOURCE_CONTEXT_CANCELED: &str = "context_canceled";
pub const APPROVAL_SOURCE_NON_INTERACTIVE_DENY: &str = "non_interactive_deny";

/// Go `sessionPermissionsSource`.
pub const SESSION_PERMISSIONS_SOURCE: &str = "session permissions";
/// Go label for the team/config layer.
pub const TEAM_PERMISSIONS_SOURCE: &str = "permissions configuration";

/// Go `permissions.Decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckDecision {
    /// No explicit match at this level.
    Ask,
    Allow,
    Deny,
    /// An explicit `ask:` pattern matched.
    ForceAsk,
}

/// The part of Go `*permissions.Checker` that `Decide` uses.
pub trait PermissionChecker: Send + Sync {
    fn check_with_args(&self, tool_name: &str, args: &Map<String, Value>) -> CheckDecision;
}

/// Checker over a session's grants. Matches exact names and trailing-`*`
/// prefixes only; argument-scoped patterns (`shell:cmd=ls*`) need the full
/// `ruagent_tools::permissions` matcher and never match here, so they
/// fall back to asking (fail-safe).
#[derive(Debug, Clone, Default)]
pub struct SimpleChecker(pub PermissionsConfig);

fn matches(pattern: &str, tool: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) if !pattern.contains(':') => tool.starts_with(prefix),
        _ => pattern == tool,
    }
}

impl PermissionChecker for SimpleChecker {
    fn check_with_args(&self, tool: &str, _args: &Map<String, Value>) -> CheckDecision {
        let any = |v: &[String]| v.iter().any(|p| matches(p, tool));
        if any(&self.0.deny) {
            CheckDecision::Deny
        } else if any(&self.0.allow) {
            CheckDecision::Allow
        } else if any(&self.0.ask) {
            CheckDecision::ForceAsk
        } else {
            CheckDecision::Ask
        }
    }
}

/// Go `PermissionOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionOutcome {
    Allow,
    Deny,
    Ask,
}

/// Go `PermissionReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionReason {
    Checker,
    Mode,
    Approver,
}

/// Go `Tier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Session,
    Team,
}

/// Go `NamedChecker`.
#[derive(Clone)]
pub struct NamedChecker {
    pub checker: Arc<dyn PermissionChecker>,
    pub source: String,
    pub tier: Tier,
}

/// Go `PermissionDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecision {
    pub outcome: PermissionOutcome,
    pub reason: PermissionReason,
    pub source: String,
}

impl PermissionDecision {
    fn new(outcome: PermissionOutcome, reason: PermissionReason, source: &str) -> Self {
        Self {
            outcome,
            reason,
            source: source.into(),
        }
    }
}

/// Go `Decide`: custom rules (session tier first), then the mode table.
pub fn decide(
    mode: SafetyPolicy,
    label: &Label,
    checkers: &[NamedChecker],
    tool_name: &str,
    args: &Map<String, Value>,
) -> PermissionDecision {
    let auto_deciding = matches!(
        mode,
        SafetyPolicy::Balanced | SafetyPolicy::Restricted | SafetyPolicy::Autonomous
    );
    for pc in checkers {
        let d = |o| PermissionDecision::new(o, PermissionReason::Checker, &pc.source);
        match pc.checker.check_with_args(tool_name, args) {
            CheckDecision::Deny => return d(PermissionOutcome::Deny),
            CheckDecision::Allow => return d(PermissionOutcome::Allow),
            CheckDecision::ForceAsk if pc.tier == Tier::Session || !auto_deciding => {
                return d(PermissionOutcome::Ask)
            }
            _ => {}
        }
    }
    apply_mode(mode, label)
}

/// Go `applyMode`: the (mode × label) verdict table.
pub fn apply_mode(mode: SafetyPolicy, label: &Label) -> PermissionDecision {
    use PermissionOutcome::*;
    let m = |o, s| PermissionDecision::new(o, PermissionReason::Mode, s);
    let safe = label.class == Class::Safe;
    match mode {
        SafetyPolicy::Autonomous => m(Allow, APPROVAL_SOURCE_YOLO),
        SafetyPolicy::Balanced => m(if safe { Allow } else { Ask }, APPROVAL_SOURCE_MODE_BALANCED),
        SafetyPolicy::Restricted => m(
            if safe { Allow } else { Deny },
            APPROVAL_SOURCE_MODE_RESTRICTED,
        ),
        SafetyPolicy::Strict => m(Ask, APPROVAL_SOURCE_MODE_STRICT),
        SafetyPolicy::Legacy => m(Ask, APPROVAL_SOURCE_MODE_LEGACY),
    }
}

/// Go `legacyReadOnlyAutoApprove`.
pub fn legacy_read_only_auto_approve(mode: SafetyPolicy, label: &Label) -> bool {
    mode == SafetyPolicy::Legacy && label.class == Class::Safe && label.origin == Origin::Annotation
}

/// Go `allowSourceForDecision`.
pub fn allow_source_for_decision(d: &PermissionDecision) -> String {
    match d.reason {
        PermissionReason::Mode | PermissionReason::Approver => d.source.clone(),
        PermissionReason::Checker if d.source == SESSION_PERMISSIONS_SOURCE => {
            APPROVAL_SOURCE_SESSION_PERMISSIONS_ALLOW.into()
        }
        PermissionReason::Checker => APPROVAL_SOURCE_TEAM_PERMISSIONS_ALLOW.into(),
    }
}

/// Go `denySourceForDecision`.
pub fn deny_source_for_decision(d: &PermissionDecision) -> String {
    match d.reason {
        PermissionReason::Mode | PermissionReason::Approver => d.source.clone(),
        PermissionReason::Checker if d.source == SESSION_PERMISSIONS_SOURCE => {
            APPROVAL_SOURCE_SESSION_PERMISSIONS_DENY.into()
        }
        PermissionReason::Checker => APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY.into(),
    }
}

/// Go `denyErrorMessage`.
pub fn deny_error_message(d: &PermissionDecision, tool_name: &str) -> String {
    if d.reason == PermissionReason::Mode {
        return format!("Tool '{tool_name}' is denied by the restricted safety mode: the call is not classified safe, and the mode's fallback denies instead of asking for confirmation.");
    }
    format!("Tool '{tool_name}' is denied by {}.", d.source)
}

/// Go `ParseToolInput`: arguments as an object; anything else is empty.
pub fn parse_tool_input(args: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(args) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_support::safety::label_for_hints;

    fn safe() -> Label {
        label_for_hints(true, false)
    }
    fn unknown() -> Label {
        label_for_hints(false, false)
    }
    fn destructive() -> Label {
        label_for_hints(false, true)
    }

    fn checker(tier: Tier, allow: &[&str], ask: &[&str], deny: &[&str]) -> NamedChecker {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect();
        NamedChecker {
            checker: Arc::new(SimpleChecker(PermissionsConfig {
                allow: v(allow),
                ask: v(ask),
                deny: v(deny),
            })),
            source: match tier {
                Tier::Session => SESSION_PERMISSIONS_SOURCE.into(),
                Tier::Team => TEAM_PERMISSIONS_SOURCE.into(),
            },
            tier,
        }
    }

    // Go TestApplyMode table (permissions_test.go).
    #[test]
    fn mode_table() {
        use PermissionOutcome::*;
        use SafetyPolicy::*;
        for (mode, label, want) in [
            (Strict, safe(), Ask),
            (Strict, destructive(), Ask),
            (Balanced, safe(), Allow),
            (Balanced, destructive(), Ask),
            (Balanced, unknown(), Ask),
            (Restricted, safe(), Allow),
            (Restricted, destructive(), Deny),
            (Restricted, unknown(), Deny),
            (Autonomous, destructive(), Allow),
            (Legacy, safe(), Ask),
        ] {
            let d = apply_mode(mode, &label);
            assert_eq!(d.outcome, want, "{mode:?} {:?}", label.class);
            assert_eq!(d.reason, PermissionReason::Mode);
        }
    }

    #[test]
    fn checkers_win_over_mode_and_team_ask_yields() {
        let args = Map::new();
        let deny = checker(Tier::Team, &[], &[], &["shell"]);
        let d = decide(SafetyPolicy::Autonomous, &safe(), &[deny], "shell", &args);
        assert_eq!(d.outcome, PermissionOutcome::Deny, "deny blocks even autonomous");
        assert_eq!(d.source, TEAM_PERMISSIONS_SOURCE);

        let allow = checker(Tier::Team, &["shell"], &[], &[]);
        let d = decide(SafetyPolicy::Strict, &unknown(), &[allow], "shell", &args);
        assert_eq!(d.outcome, PermissionOutcome::Allow, "allow silences strict");

        let team_ask = checker(Tier::Team, &[], &["read_*"], &[]);
        let d = decide(
            SafetyPolicy::Balanced,
            &safe(),
            std::slice::from_ref(&team_ask),
            "read_file",
            &args,
        );
        assert_eq!(d.outcome, PermissionOutcome::Allow, "team ask yields to balanced");
        let d = decide(SafetyPolicy::Legacy, &safe(), &[team_ask], "read_file", &args);
        assert_eq!(d.outcome, PermissionOutcome::Ask);
        assert_eq!(d.reason, PermissionReason::Checker);

        let sess_ask = checker(Tier::Session, &[], &["read_file"], &[]);
        let d = decide(SafetyPolicy::Autonomous, &safe(), &[sess_ask], "read_file", &args);
        assert_eq!(d.outcome, PermissionOutcome::Ask, "session ask always prompts");
    }

    #[test]
    fn legacy_read_only_and_sources() {
        assert!(legacy_read_only_auto_approve(SafetyPolicy::Legacy, &safe()));
        assert!(!legacy_read_only_auto_approve(SafetyPolicy::Strict, &safe()));
        assert!(!legacy_read_only_auto_approve(SafetyPolicy::Legacy, &unknown()));

        let d = PermissionDecision::new(
            PermissionOutcome::Allow,
            PermissionReason::Checker,
            SESSION_PERMISSIONS_SOURCE,
        );
        assert_eq!(allow_source_for_decision(&d), APPROVAL_SOURCE_SESSION_PERMISSIONS_ALLOW);
        assert_eq!(deny_source_for_decision(&d), APPROVAL_SOURCE_SESSION_PERMISSIONS_DENY);
        let d = apply_mode(SafetyPolicy::Restricted, &unknown());
        assert!(deny_error_message(&d, "x").contains("restricted safety mode"));
        assert_eq!(
            deny_error_message(
                &PermissionDecision::new(PermissionOutcome::Deny, PermissionReason::Checker, "cfg"),
                "x"
            ),
            "Tool 'x' is denied by cfg."
        );
    }

    #[test]
    fn parse_tool_input_non_object_is_empty() {
        assert!(parse_tool_input("[1]").is_empty());
        assert!(parse_tool_input("{bad").is_empty());
        assert_eq!(parse_tool_input(r#"{"a":1}"#)["a"], 1);
    }
}
