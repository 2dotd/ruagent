//! Port of docker-agent `pkg/runtime/toolexec/permissions.go` (`Decide`,
//! `applyMode`, `legacyReadOnlyAutoApprove`) and the approval-source
//! constants from `dispatcher.go`.
//!
//! Go's `NamedChecker` holds a concrete `*permissions.Checker`;
//! [`PermissionChecker`] is the part of it `Decide` reads, and
//! [`ConfigChecker`] adapts the ported `ruagent_tools::permissions::Checker`
//! onto it.

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_support::safety::{Class, Label, Origin};
use ruagent_tools::permissions::Checker as RulesChecker;
use serde_json::{Map, Value};

use crate::session::{PermissionsConfig, SafetyPolicy};

pub const APPROVAL_SOURCE_YOLO: &str = "yolo";
pub const APPROVAL_SOURCE_SESSION_PERMISSIONS_ALLOW: &str = "session_permissions_allow";
pub const APPROVAL_SOURCE_SESSION_PERMISSIONS_DENY: &str = "session_permissions_deny";
pub const APPROVAL_SOURCE_TEAM_PERMISSIONS_ALLOW: &str = "team_permissions_allow";
pub const APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY: &str = "team_permissions_deny";
pub const APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_ALLOW: &str = "pre_tool_use_hook_allow";
pub const APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY: &str = "pre_tool_use_hook_deny";
pub const APPROVAL_SOURCE_TOOL_INPUT_TRANSFORM_DENY: &str = "tool_input_transform_deny";
pub const APPROVAL_SOURCE_TOOL_GUARD_DENY: &str = "tool_guard_deny";
pub const APPROVAL_SOURCE_PERMISSION_REQUEST_HOOK_ALLOW: &str = "permission_request_hook_allow";
pub const APPROVAL_SOURCE_PERMISSION_REQUEST_HOOK_DENY: &str = "permission_request_hook_deny";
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

/// Go `permissions.NewChecker(&PermissionsConfig{...})`: the ported
/// rule matcher (name, `tool:arg=value` argument patterns, trailing `*`),
/// including the shell command reading. The session tier and the "always
/// allow this tool" grants use it, like Go.
#[derive(Debug, Clone, Default)]
pub struct ConfigChecker(pub RulesChecker);

impl ConfigChecker {
    pub fn new(cfg: &PermissionsConfig) -> Self {
        Self(RulesChecker::from_rules(
            cfg.allow.clone(),
            cfg.ask.clone(),
            cfg.deny.clone(),
        ))
    }
}

impl PermissionChecker for ConfigChecker {
    fn check_with_args(&self, tool: &str, args: &Map<String, Value>) -> CheckDecision {
        let owned: HashMap<String, Value> =
            args.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        match self.0.check_with_args(tool, Some(&owned)) {
            ruagent_tools::permissions::Decision::Ask => CheckDecision::Ask,
            ruagent_tools::permissions::Decision::Allow => CheckDecision::Allow,
            ruagent_tools::permissions::Decision::Deny => CheckDecision::Deny,
            ruagent_tools::permissions::Decision::ForceAsk => CheckDecision::ForceAsk,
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
                return d(PermissionOutcome::Ask);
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
        SafetyPolicy::Balanced => m(
            if safe { Allow } else { Ask },
            APPROVAL_SOURCE_MODE_BALANCED,
        ),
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
        return format!(
            "Tool '{tool_name}' is denied by the restricted safety mode: the call is not classified safe, and the mode's fallback denies instead of asking for confirmation."
        );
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
    use serde_json::json;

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
            checker: Arc::new(ConfigChecker::new(&PermissionsConfig {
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
        assert_eq!(
            d.outcome,
            PermissionOutcome::Deny,
            "deny blocks even autonomous"
        );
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
        assert_eq!(
            d.outcome,
            PermissionOutcome::Allow,
            "team ask yields to balanced"
        );
        let d = decide(
            SafetyPolicy::Legacy,
            &safe(),
            &[team_ask],
            "read_file",
            &args,
        );
        assert_eq!(d.outcome, PermissionOutcome::Ask);
        assert_eq!(d.reason, PermissionReason::Checker);

        let sess_ask = checker(Tier::Session, &[], &["read_file"], &[]);
        let d = decide(
            SafetyPolicy::Autonomous,
            &safe(),
            &[sess_ask],
            "read_file",
            &args,
        );
        assert_eq!(
            d.outcome,
            PermissionOutcome::Ask,
            "session ask always prompts"
        );
    }

    #[test]
    fn legacy_read_only_and_sources() {
        assert!(legacy_read_only_auto_approve(SafetyPolicy::Legacy, &safe()));
        assert!(!legacy_read_only_auto_approve(
            SafetyPolicy::Strict,
            &safe()
        ));
        assert!(!legacy_read_only_auto_approve(
            SafetyPolicy::Legacy,
            &unknown()
        ));

        let d = PermissionDecision::new(
            PermissionOutcome::Allow,
            PermissionReason::Checker,
            SESSION_PERMISSIONS_SOURCE,
        );
        assert_eq!(
            allow_source_for_decision(&d),
            APPROVAL_SOURCE_SESSION_PERMISSIONS_ALLOW
        );
        assert_eq!(
            deny_source_for_decision(&d),
            APPROVAL_SOURCE_SESSION_PERMISSIONS_DENY
        );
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

    // hooks_input_test.go. Go tells a nil map (no input) apart from an
    // empty one; the Rust Map cannot, so both cases assert emptiness and
    // the nil/empty distinction lives in `Call::hooks_input_for`.
    #[test]
    fn parse_tool_input_empty_string() {
        assert!(parse_tool_input("").is_empty());
    }

    #[test]
    fn parse_tool_input_invalid_json() {
        assert!(parse_tool_input("{not json").is_empty());
    }

    #[test]
    fn parse_tool_input_valid_json() {
        let got = parse_tool_input(r#"{"path":"a.txt","mode":"r"}"#);
        assert_eq!(
            got,
            json!({"path": "a.txt", "mode": "r"})
                .as_object()
                .unwrap()
                .clone()
        );
    }

    #[test]
    fn parse_tool_input_empty_object() {
        assert!(parse_tool_input("{}").is_empty());
    }

    // Edge cases Go does not list: every other JSON kind, and trailing
    // garbage after a valid object, read as "no input".
    #[test]
    fn parse_tool_input_non_object_json_kinds_are_empty() {
        for raw in [
            "null",
            "\"path\"",
            "42",
            "1.5",
            "true",
            "[{\"path\":\"a.txt\"}]",
            r#"{}} "#,
            r#"{} {"a":1}"#,
        ] {
            assert!(parse_tool_input(raw).is_empty(), "{raw:?}");
        }
        // Whitespace around the object is still a valid object.
        assert_eq!(parse_tool_input("  {\"a\":1}\n")["a"], 1);
        // Nested values are kept as they are.
        let got = parse_tool_input(r#"{"path":"a.txt","opts":{"mode":"r","n":[1,2]}}"#);
        assert_eq!(got["opts"]["mode"], "r");
        assert_eq!(got["opts"]["n"][1], 2);
    }
}
