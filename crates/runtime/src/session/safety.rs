//! Port of docker-agent `pkg/session/session.go` safety-policy and
//! session-permission parts (`SafetyPolicy`, `PermissionsConfig`,
//! `GetSafetyPolicy`, `SetSafetyPolicy`, `AppendPermissionAllow`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Session;

/// Go `session.SafetyPolicy`. `Legacy` is Go's empty string: no mode was
/// ever chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SafetyPolicy {
    #[default]
    Legacy,
    Strict,
    Balanced,
    Restricted,
    Autonomous,
}

impl SafetyPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            SafetyPolicy::Legacy => "",
            SafetyPolicy::Strict => "strict",
            SafetyPolicy::Balanced => "balanced",
            SafetyPolicy::Restricted => "restricted",
            SafetyPolicy::Autonomous => "autonomous",
        }
    }

    /// Go `SafetyPolicy.Normalize`: legacy aliases map to current values and
    /// unknown values collapse to strict so they can never widen approval.
    pub fn parse(s: &str) -> Self {
        match s {
            "" => SafetyPolicy::Legacy,
            "strict" => SafetyPolicy::Strict,
            "balanced" | "safer" | "safe-auto" => SafetyPolicy::Balanced,
            "restricted" => SafetyPolicy::Restricted,
            "autonomous" | "unsafe" => SafetyPolicy::Autonomous,
            _ => SafetyPolicy::Strict,
        }
    }

    /// Go `IsValid`: current values, legacy aliases and empty.
    pub fn is_valid(s: &str) -> bool {
        matches!(
            s,
            "" | "strict"
                | "balanced"
                | "restricted"
                | "autonomous"
                | "unsafe"
                | "safer"
                | "safe-auto"
        )
    }

    pub fn is_legacy(&self) -> bool {
        *self == SafetyPolicy::Legacy
    }

    /// Go `safetyPolicyRank`.
    fn rank(self) -> u8 {
        match self {
            SafetyPolicy::Balanced => 1,
            SafetyPolicy::Restricted => 2,
            SafetyPolicy::Autonomous => 3,
            _ => 0,
        }
    }
}

/// Go `MinSafetyPolicy`: the more restrictive mode; legacy wins outright.
pub fn min_safety_policy(a: SafetyPolicy, b: SafetyPolicy) -> SafetyPolicy {
    if a.is_legacy() || b.is_legacy() {
        return SafetyPolicy::Legacy;
    }
    if a.rank() <= b.rank() {
        a
    } else {
        b
    }
}

impl Serialize for SafetyPolicy {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SafetyPolicy {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(SafetyPolicy::parse(&String::deserialize(d)?))
    }
}

/// Go `session.PermissionsConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PermissionsConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

impl Session {
    /// Go `GetSafetyPolicy`: the explicit policy, else autonomous when the
    /// legacy ToolsApproved flag is set.
    pub fn get_safety_policy(&self) -> SafetyPolicy {
        if self.safety_policy.is_legacy() && self.tools_approved {
            return SafetyPolicy::Autonomous;
        }
        self.safety_policy
    }

    /// Go `SetSafetyPolicy`: keeps ToolsApproved in sync both ways.
    pub fn set_safety_policy(&mut self, p: SafetyPolicy) {
        self.safety_policy = p;
        self.tools_approved = p == SafetyPolicy::Autonomous;
        self.prior_safety_policy = SafetyPolicy::Legacy;
    }

    /// Go `SetToolsApproved`.
    pub fn set_tools_approved(&mut self, approved: bool) {
        self.tools_approved = approved;
        if approved && self.safety_policy.is_legacy() {
            self.safety_policy = SafetyPolicy::Autonomous;
        }
    }

    /// Go `ToggleYolo`: flips the session between Autonomous and the mode
    /// that was active before the escalation, so an explicit
    /// Balanced/Strict choice survives a toggle round-trip. A session that
    /// was never escalated from a named mode drops back to the legacy
    /// default. The method is its own inverse, which callers use to roll
    /// back a toggle whose persistence failed.
    pub fn toggle_yolo(&mut self) {
        let mut current = self.get_safety_policy();
        if current.is_legacy() && self.tools_approved {
            current = SafetyPolicy::Autonomous;
        }
        if current == SafetyPolicy::Autonomous {
            self.safety_policy = self.prior_safety_policy;
            self.prior_safety_policy = SafetyPolicy::Legacy;
        } else {
            self.prior_safety_policy = current;
            self.safety_policy = SafetyPolicy::Autonomous;
        }
        self.tools_approved = self.safety_policy == SafetyPolicy::Autonomous;
    }

    pub fn is_tools_approved(&self) -> bool {
        self.get_safety_policy() == SafetyPolicy::Autonomous
    }

    /// Go `WithSafetyPolicy`. Empty (Legacy) means "no explicit choice"
    /// and is a no-op, so the option composes with `WithToolsApproved`
    /// regardless of order (--yolo callers pass ToolsApproved=true and an
    /// empty policy).
    pub fn with_safety_policy(mut self, p: SafetyPolicy) -> Self {
        if p.is_legacy() {
            return self;
        }
        self.safety_policy = p;
        self.tools_approved = p == SafetyPolicy::Autonomous;
        self
    }

    pub fn with_permissions(mut self, p: PermissionsConfig) -> Self {
        self.permissions = Some(p);
        self
    }

    /// Go `AppendPermissionAllow`: the "always allow this tool" grant.
    pub fn append_permission_allow(&mut self, tool_name: &str) {
        let p = self.permissions.get_or_insert_with(Default::default);
        if !p.allow.iter().any(|t| t == tool_name) {
            p.allow.push(tool_name.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go TestSafetyPolicy_IsValid: current values, legacy aliases and empty
    // stay accepted on input; "yolo" and case variants are not.
    #[test]
    fn safety_policy_is_valid() {
        let cases = [
            ("", true),
            ("strict", true),
            ("balanced", true),
            ("restricted", true),
            ("autonomous", true),
            // Legacy aliases stay accepted on input.
            ("unsafe", true),
            ("safer", true),
            ("safe-auto", true),
            ("yolo", false),
            ("Safer", false), // case-sensitive on purpose
        ];
        for (input, want) in cases {
            assert_eq!(
                SafetyPolicy::is_valid(input),
                want,
                "SafetyPolicy({input:?}).is_valid()"
            );
        }
    }

    // Go TestSafetyPolicy_Normalize: legacy aliases map onto the current
    // vocabulary; unrecognised values collapse to strict — an invalid input
    // must never widen approval.
    #[test]
    fn safety_policy_normalize() {
        let cases = [
            ("", SafetyPolicy::Legacy),
            ("strict", SafetyPolicy::Strict),
            ("balanced", SafetyPolicy::Balanced),
            ("restricted", SafetyPolicy::Restricted),
            ("autonomous", SafetyPolicy::Autonomous),
            ("unsafe", SafetyPolicy::Autonomous),
            ("safer", SafetyPolicy::Balanced),
            ("safe-auto", SafetyPolicy::Balanced),
            ("bogus", SafetyPolicy::Strict),
        ];
        for (input, want) in cases {
            assert_eq!(
                SafetyPolicy::parse(input),
                want,
                "SafetyPolicy({input:?}).normalize()"
            );
        }
    }

    // Go TestMinSafetyPolicy: the more restrictive mode wins; legacy ("")
    // wins outright; Go normalizes raw inputs inside the function, so the
    // Rust table parses at the call site (the enum cannot hold an
    // un-normalized string).
    #[test]
    fn min_safety_policy() {
        let cases: [(&str, &str, &str, SafetyPolicy); 20] = [
            (
                "strict and strict",
                "strict",
                "strict",
                SafetyPolicy::Strict,
            ),
            (
                "strict and balanced",
                "strict",
                "balanced",
                SafetyPolicy::Strict,
            ),
            (
                "strict and restricted",
                "strict",
                "restricted",
                SafetyPolicy::Strict,
            ),
            (
                "strict and autonomous",
                "strict",
                "autonomous",
                SafetyPolicy::Strict,
            ),
            (
                "balanced and strict",
                "balanced",
                "strict",
                SafetyPolicy::Strict,
            ),
            (
                "balanced and balanced",
                "balanced",
                "balanced",
                SafetyPolicy::Balanced,
            ),
            (
                "balanced and restricted",
                "balanced",
                "restricted",
                SafetyPolicy::Balanced,
            ),
            (
                "balanced and autonomous",
                "balanced",
                "autonomous",
                SafetyPolicy::Balanced,
            ),
            (
                "restricted and strict",
                "restricted",
                "strict",
                SafetyPolicy::Strict,
            ),
            (
                "restricted and balanced",
                "restricted",
                "balanced",
                SafetyPolicy::Balanced,
            ),
            (
                "restricted and restricted",
                "restricted",
                "restricted",
                SafetyPolicy::Restricted,
            ),
            (
                "restricted and autonomous",
                "restricted",
                "autonomous",
                SafetyPolicy::Restricted,
            ),
            (
                "autonomous and strict",
                "autonomous",
                "strict",
                SafetyPolicy::Strict,
            ),
            (
                "autonomous and balanced",
                "autonomous",
                "balanced",
                SafetyPolicy::Balanced,
            ),
            (
                "autonomous and restricted",
                "autonomous",
                "restricted",
                SafetyPolicy::Restricted,
            ),
            (
                "autonomous and autonomous",
                "autonomous",
                "autonomous",
                SafetyPolicy::Autonomous,
            ),
            (
                "legacy alias",
                "unsafe",
                "restricted",
                SafetyPolicy::Restricted,
            ),
            (
                "unknown policy",
                "unknown",
                "autonomous",
                SafetyPolicy::Strict,
            ),
            ("unset left", "", "restricted", SafetyPolicy::Legacy),
            ("unset right", "restricted", "", SafetyPolicy::Legacy),
        ];
        for (name, a, b, want) in cases {
            assert_eq!(
                super::min_safety_policy(SafetyPolicy::parse(a), SafetyPolicy::parse(b)),
                want,
                "{name}"
            );
        }
    }

    // Go TestWithSafetyPolicy_SyncsToolsApproved: WithSafetyPolicy keeps
    // ToolsApproved in sync both ways so legacy readers of the flag always
    // agree with the mode.
    #[test]
    fn with_safety_policy_syncs_tools_approved() {
        let s = Session::new().with_safety_policy(SafetyPolicy::Autonomous);
        assert_eq!(s.safety_policy, SafetyPolicy::Autonomous);
        assert!(s.tools_approved);

        let s = Session::new().with_safety_policy(SafetyPolicy::Balanced);
        assert_eq!(s.safety_policy, SafetyPolicy::Balanced);
        assert!(!s.tools_approved);

        let s = Session::new().with_safety_policy(SafetyPolicy::Restricted);
        assert_eq!(s.safety_policy, SafetyPolicy::Restricted);
        assert!(
            !s.tools_approved,
            "restricted must not grant blanket approval"
        );

        // Legacy alias normalizes at the boundary.
        let s = Session::new().with_safety_policy(SafetyPolicy::parse("unsafe"));
        assert_eq!(s.safety_policy, SafetyPolicy::Autonomous);
        assert!(s.tools_approved);
    }

    // Go TestWithToolsApproved_BackfillsSafetyPolicy: WithToolsApproved(true)
    // must backfill SafetyPolicy=autonomous so hooks reading the policy see
    // the correct value for legacy --yolo callers that haven't migrated.
    #[test]
    fn with_tools_approved_backfills_safety_policy() {
        let s = Session::new().with_tools_approved(true);
        assert!(s.tools_approved);
        assert_eq!(s.safety_policy, SafetyPolicy::Autonomous);

        let s = Session::new().with_tools_approved(false);
        assert!(!s.tools_approved);
        assert!(s.safety_policy.is_legacy());
    }

    // Go TestGetSafetyPolicy: the single source of truth — it normalizes
    // legacy values and upgrades a bare ToolsApproved flag to Autonomous.
    // (Rust's enum field cannot hold an un-normalized string, so the
    // "legacy persisted session" raw write stores the parsed value;
    // normalization itself is covered by safety_policy_normalize and
    // serde_uses_go_strings.)
    #[test]
    fn get_safety_policy() {
        let s = Session::new();
        assert!(s.get_safety_policy().is_legacy());

        // Simulate a legacy persisted session: raw field writes.
        let mut s = Session::new();
        s.tools_approved = true;
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Autonomous);
        assert!(s.is_tools_approved());

        let mut s = Session::new();
        s.safety_policy = SafetyPolicy::parse("safe-auto");
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Balanced);
        assert!(!s.is_tools_approved());
    }

    // Go TestSetSafetyPolicy_MidSession: SetSafetyPolicy syncs ToolsApproved
    // both ways so a mode downgrade genuinely revokes the blanket approval.
    // Used by the dispatcher's approve-balanced / approve-autonomous resume
    // handlers and the safety-policy API endpoint.
    #[test]
    fn set_safety_policy_mid_session() {
        let mut s = Session::new();
        assert!(s.safety_policy.is_legacy());
        assert!(!s.tools_approved);

        s.set_safety_policy(SafetyPolicy::Balanced);
        assert_eq!(s.safety_policy, SafetyPolicy::Balanced);
        assert!(
            !s.tools_approved,
            "balanced must not backfill ToolsApproved"
        );

        s.set_safety_policy(SafetyPolicy::Autonomous);
        assert_eq!(s.safety_policy, SafetyPolicy::Autonomous);
        assert!(
            s.tools_approved,
            "autonomous must backfill ToolsApproved for legacy readers"
        );

        s.set_safety_policy(SafetyPolicy::Strict);
        assert_eq!(s.safety_policy, SafetyPolicy::Strict);
        assert!(
            !s.tools_approved,
            "downgrading from autonomous must revoke the blanket approval"
        );
        assert!(!s.is_tools_approved());
    }

    // Go TestSetSafetyPolicy_EmptyResetsToLegacyDefault: setting the empty
    // policy is a full reset to the legacy default — the blanket approval
    // must be revoked in the same step, or a concurrent GetSafetyPolicy
    // could still observe autonomous.
    #[test]
    fn set_safety_policy_empty_resets_to_legacy_default() {
        let mut s = Session::new().with_safety_policy(SafetyPolicy::Autonomous);
        assert!(s.tools_approved);

        s.set_safety_policy(SafetyPolicy::Legacy);
        assert!(s.safety_policy.is_legacy());
        assert!(!s.tools_approved, "reset must revoke the blanket approval");
        assert!(s.get_safety_policy().is_legacy());
        assert!(!s.is_tools_approved());
    }

    // Go TestWithSafetyPolicy_EmptyIsNoOp: the option form treats empty as
    // "no explicit choice" so it composes with WithToolsApproved regardless
    // of order (--yolo callers pass ToolsApproved=true and an empty policy).
    #[test]
    fn with_safety_policy_empty_is_no_op() {
        let s = Session::new()
            .with_tools_approved(true)
            .with_safety_policy(SafetyPolicy::Legacy);
        assert_eq!(
            s.safety_policy,
            SafetyPolicy::Autonomous,
            "the --yolo backfill must survive an empty WithSafetyPolicy"
        );
        assert!(s.tools_approved);
    }

    // Extra (no direct Go unit test; AppendPermissionAllow is exercised via
    // the dispatcher in Go): the "always allow this tool" grant dedupes.
    #[test]
    fn append_permission_allow_dedupes() {
        let mut s = Session::new();
        s.append_permission_allow("shell");
        s.append_permission_allow("shell");
        assert_eq!(s.permissions.unwrap().allow, vec!["shell"]);
    }

    // Go TestToggleYolo_RestoresPriorMode: an explicit balanced choice
    // survives a toggle round-trip instead of resetting to the legacy
    // default.
    #[test]
    fn toggle_yolo_restores_prior_mode() {
        let mut s = Session::new().with_safety_policy(SafetyPolicy::Balanced);

        s.toggle_yolo();
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Autonomous);
        assert!(s.is_tools_approved());

        s.toggle_yolo();
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Balanced);
        assert!(!s.is_tools_approved());
        assert_eq!(
            s.prior_safety_policy,
            SafetyPolicy::Legacy,
            "toggle memory must be consumed"
        );
    }

    // Go TestToggleYolo_RestoresRestricted.
    #[test]
    fn toggle_yolo_restores_restricted() {
        let mut s = Session::new().with_safety_policy(SafetyPolicy::Restricted);

        s.toggle_yolo();
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Autonomous);
        assert!(s.is_tools_approved());

        s.toggle_yolo();
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Restricted);
        assert!(!s.is_tools_approved());
    }

    // Go TestToggleYolo_LegacyRoundTrip: a session that never chose a named
    // mode keeps the historical contract — toggle-off lands on the legacy
    // default, not strict.
    #[test]
    fn toggle_yolo_legacy_round_trip() {
        let mut s = Session::new();

        s.toggle_yolo();
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Autonomous);

        s.toggle_yolo();
        assert!(s.safety_policy.is_legacy());
        assert!(!s.tools_approved);
    }

    // Go TestToggleYolo_LegacyToolsApprovedSession: a legacy --yolo session
    // (raw flag, no explicit policy) toggles off to the legacy default.
    #[test]
    fn toggle_yolo_legacy_tools_approved_session() {
        let mut s = Session::new().with_tools_approved(true);
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Autonomous);

        s.toggle_yolo();
        assert!(s.safety_policy.is_legacy());
        assert!(!s.tools_approved);
    }

    // Go TestToggleYolo_ExplicitSetClearsMemory.
    #[test]
    fn toggle_yolo_explicit_set_clears_memory() {
        let mut s = Session::new().with_safety_policy(SafetyPolicy::Balanced);
        s.toggle_yolo();
        assert_eq!(s.prior_safety_policy, SafetyPolicy::Balanced);

        s.set_safety_policy(SafetyPolicy::Strict);
        assert_eq!(s.prior_safety_policy, SafetyPolicy::Legacy);

        s.toggle_yolo();
        s.toggle_yolo();
        assert_eq!(
            s.get_safety_policy(),
            SafetyPolicy::Strict,
            "round-trip must land on the replacing mode, not the stale one"
        );
    }

    // Go TestToggleYolo_Involution: ToggleYolo is its own inverse — the
    // server relies on this to roll back a toggle whose persistence failed.
    #[test]
    fn toggle_yolo_involution() {
        let mut s = Session::new().with_safety_policy(SafetyPolicy::Balanced);
        s.toggle_yolo(); // escalate: autonomous, remembering balanced

        // A failed off-toggle rolled back by toggling again must restore
        // the exact pre-rollback state, memory included.
        s.toggle_yolo();
        s.toggle_yolo();
        assert_eq!(s.get_safety_policy(), SafetyPolicy::Autonomous);
        assert_eq!(s.prior_safety_policy, SafetyPolicy::Balanced);
    }

    #[test]
    fn serde_uses_go_strings() {
        assert_eq!(
            serde_json::to_string(&SafetyPolicy::Balanced).unwrap(),
            "\"balanced\""
        );
        let p: SafetyPolicy = serde_json::from_str("\"unsafe\"").unwrap();
        assert_eq!(p, SafetyPolicy::Autonomous);
    }
}
