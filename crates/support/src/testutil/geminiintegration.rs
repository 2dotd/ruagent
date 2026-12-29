//! Port of `pkg/testutil/geminiintegration` (`gate.go`): gates
//! reviewer-only Gemini integration fixtures.
//!
//! Go's `Require(t)` calls `t.Skip`. libtest has no runtime skip, so
//! [`require`] reports the skip on stderr and returns `false`; callers write
//! `if !geminiintegration::require() { return; }` before fixture setup.

/// Go `OptInEnv`: enables local reviewer fixtures only when set to exactly
/// "1". Any nonempty `GITHUB_ACTIONS` value overrides the opt-in, including
/// "false".
pub const OPT_IN_ENV: &str = "DOCKER_AGENT_RUN_GEMINI_INTEGRATION_TESTS";

/// Go `Require`: whether the current test may set up its fixtures. Opting in
/// does not authorize live requests or cassette recording.
pub fn require() -> bool {
    let var = |name| std::env::var(name).unwrap_or_default();
    match skip_reason(&var("GITHUB_ACTIONS"), &var(OPT_IN_ENV)) {
        Some(reason) => {
            eprintln!("skipped: {reason}");
            false
        }
        None => true,
    }
}

/// Go `skipReason`; `None` is Go's empty reason.
pub fn skip_reason(github_actions: &str, opt_in: &str) -> Option<String> {
    if !github_actions.is_empty() {
        return Some(format!(
            "Gemini integration fixtures are disabled in GitHub Actions regardless of {OPT_IN_ENV}"
        ));
    }
    if opt_in != "1" {
        return Some(format!(
            "reviewer-only Gemini integration fixtures require {OPT_IN_ENV}=1"
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestSkipReason` (8 subtests).
    #[test]
    fn test_skip_reason() {
        let require_opt_in = format!("require {OPT_IN_ENV}=1");
        let in_actions = "disabled in GitHub Actions".to_string();
        for (name, github_actions, opt_in, want) in [
            ("default off", "", "", Some(&require_opt_in)),
            ("explicit reviewer opt-in", "", "1", None),
            ("zero is not opt-in", "", "0", Some(&require_opt_in)),
            ("true is not opt-in", "", "true", Some(&require_opt_in)),
            ("whitespace is not opt-in", "", " 1", Some(&require_opt_in)),
            ("actions without opt-in", "true", "", Some(&in_actions)),
            ("actions overrides opt-in", "true", "1", Some(&in_actions)),
            (
                "nonempty actions is fail closed",
                "false",
                "1",
                Some(&in_actions),
            ),
        ] {
            let reason = skip_reason(github_actions, opt_in);
            match want {
                None => assert_eq!(reason, None, "{name}"),
                Some(want) => {
                    let reason = reason.unwrap_or_else(|| panic!("{name}: want a reason"));
                    assert!(reason.contains(want.as_str()), "{name}: {reason}");
                }
            }
        }
    }
}
