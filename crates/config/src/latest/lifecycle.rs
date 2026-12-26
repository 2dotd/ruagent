//! Port of `pkg/config/latest/lifecycle.go` (behaviour; structs in types.rs).

use super::types::LifecycleConfig;
use crate::godur::GoDuration;

pub const LIFECYCLE_PROFILE_RESILIENT: &str = "resilient";
pub const LIFECYCLE_PROFILE_STRICT: &str = "strict";
pub const LIFECYCLE_PROFILE_BEST_EFFORT: &str = "best-effort";

fn profile_required(profile: &str) -> bool {
    profile == LIFECYCLE_PROFILE_STRICT
}

fn profile_startup_timeout(profile: &str) -> GoDuration {
    if profile == LIFECYCLE_PROFILE_STRICT {
        GoDuration::from_secs(30)
    } else {
        GoDuration::ZERO
    }
}

impl LifecycleConfig {
    pub(crate) fn validate(this: Option<&Self>) -> Result<(), String> {
        let Some(l) = this else { return Ok(()) };
        match l.profile.as_str() {
            "" | LIFECYCLE_PROFILE_RESILIENT | LIFECYCLE_PROFILE_STRICT | LIFECYCLE_PROFILE_BEST_EFFORT => {}
            p => {
                return Err(format!(
                    "lifecycle.profile {p:?} is not supported (want one of: \"resilient\", \"strict\", \"best-effort\")"
                ))
            }
        }
        match l.restart.as_str() {
            "" | "never" | "on_failure" | "always" => {}
            r => {
                return Err(format!(
                "lifecycle.restart {r:?} is not supported (want one of: never, on_failure, always)"
            ))
            }
        }
        if l.max_restarts < -1 {
            return Err(format!(
                "lifecycle.max_restarts {} must be >= -1 (use -1 for unlimited)",
                l.max_restarts
            ));
        }
        if let Some(b) = &l.backoff {
            if b.initial.nanos() < 0 {
                return Err("lifecycle.backoff.initial must be non-negative".into());
            }
            if b.max.nanos() < 0 {
                return Err("lifecycle.backoff.max must be non-negative".into());
            }
            if b.multiplier < 0.0 {
                return Err("lifecycle.backoff.multiplier must be non-negative".into());
            }
            if !(0.0..=1.0).contains(&b.jitter) {
                return Err("lifecycle.backoff.jitter must be between 0 and 1".into());
            }
        }
        if l.startup_timeout.nanos() < 0 {
            return Err("lifecycle.startup_timeout must be non-negative".into());
        }
        if l.call_timeout.nanos() < 0 {
            return Err("lifecycle.call_timeout must be non-negative".into());
        }
        Ok(())
    }

    /// Explicit `required` wins; otherwise only the strict profile is required.
    pub fn is_required(this: Option<&Self>) -> bool {
        match this {
            None => profile_required(""),
            Some(l) => l.required.unwrap_or_else(|| profile_required(&l.profile)),
        }
    }

    pub fn effective_startup_timeout(this: Option<&Self>) -> GoDuration {
        match this {
            None => profile_startup_timeout(""),
            Some(l) if l.startup_timeout.nanos() > 0 => l.startup_timeout.0,
            Some(l) => profile_startup_timeout(&l.profile),
        }
    }

    pub fn effective_call_timeout(this: Option<&Self>) -> GoDuration {
        this.map(|l| l.call_timeout.0).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::types::LifecycleConfig;
    use crate::latest::Duration;
    use crate::latest::Toolset;

    /// Port of Go TestEffectiveCallTimeout (all 4 assertions). The "nil
    /// config" row maps to `None` (Rust has no nil receivers).
    #[test]
    fn effective_call_timeout() {
        assert_eq!(
            LifecycleConfig::effective_call_timeout(None),
            GoDuration::ZERO,
            "nil config means no timeout"
        );
        assert_eq!(
            LifecycleConfig::effective_call_timeout(Some(&LifecycleConfig::default())),
            GoDuration::ZERO,
            "zero value means no timeout"
        );
        assert_eq!(
            LifecycleConfig::effective_call_timeout(Some(&LifecycleConfig {
                profile: super::LIFECYCLE_PROFILE_STRICT.into(),
                ..Default::default()
            })),
            GoDuration::ZERO,
            "call_timeout has no profile default, even under strict"
        );
        assert_eq!(
            LifecycleConfig::effective_call_timeout(Some(&LifecycleConfig {
                call_timeout: Duration(GoDuration::from_secs(45)),
                ..Default::default()
            })),
            GoDuration::from_secs(45),
            "an explicit value is returned as-is"
        );
    }

    /// Go `parseToolset` (lifecycle_test.go): YAML through the validating
    /// Toolset path. A: Go validates inside `yaml.Unmarshal`; Rust validates
    /// after parse, so the helper merges both steps.
    fn parse_toolset(input: &str) -> Result<Toolset, String> {
        let ts: Toolset = serde_yaml::from_str(input).map_err(|e| e.to_string())?;
        ts.validate()?;
        Ok(ts)
    }

    /// Port of Go `TestLifecycleConfig_DefaultsAreNil` (lifecycle_test.go).
    #[test]
    fn lifecycle_config_defaults_are_nil() {
        let ts = parse_toolset("type: mcp\ncommand: gopls\n").unwrap();
        assert!(ts.lifecycle.is_none());
    }

    /// Port of Go `TestLifecycleConfig_RoundTrips` (lifecycle_test.go).
    #[test]
    fn lifecycle_config_round_trips() {
        let input = "
type: mcp
command: gopls
lifecycle:
  profile: resilient
  required: true
  startup_timeout: 30s
  call_timeout: 60s
  restart: on_failure
  max_restarts: 5
  backoff:
    initial: 1s
    max: 32s
    multiplier: 2
    jitter: 0.2
";
        let ts = parse_toolset(input).unwrap();
        let l = ts.lifecycle.as_ref().unwrap();
        assert_eq!(l.profile, LIFECYCLE_PROFILE_RESILIENT);
        assert!(LifecycleConfig::is_required(ts.lifecycle.as_ref()));
        assert_eq!(l.startup_timeout.nanos(), GoDuration::from_secs(30).nanos());
        assert_eq!(l.call_timeout.nanos(), GoDuration::from_secs(60).nanos());
        assert_eq!(l.restart, "on_failure");
        assert_eq!(l.max_restarts, 5);
        let b = l.backoff.as_ref().unwrap();
        assert_eq!(b.initial.nanos(), GoDuration::from_secs(1).nanos());
        assert_eq!(b.max.nanos(), GoDuration::from_secs(32).nanos());
        assert!((b.multiplier - 2.0).abs() < 1e-9, "{}", b.multiplier);
        assert!((b.jitter - 0.2).abs() < 1e-9, "{}", b.jitter);
    }

    /// Port of Go `TestLifecycleConfig_ProfileDefaults` (lifecycle_test.go).
    /// The Go `""` row is a nil receiver; Rust maps it to `None`.
    #[test]
    fn lifecycle_config_profile_defaults() {
        for (profile, want) in [
            (LIFECYCLE_PROFILE_STRICT, true),
            (LIFECYCLE_PROFILE_RESILIENT, false),
            (LIFECYCLE_PROFILE_BEST_EFFORT, false),
            ("", false), // empty profile defaults to resilient
        ] {
            let l = LifecycleConfig { profile: profile.into(), ..Default::default() };
            assert_eq!(LifecycleConfig::is_required(Some(&l)), want, "profile={profile:?}");
        }
        assert!(!LifecycleConfig::is_required(None), "nil config is not required");
    }

    /// Port of Go `TestLifecycleConfig_ExplicitRequiredOverridesProfile`
    /// (lifecycle_test.go).
    #[test]
    fn lifecycle_config_explicit_required_overrides_profile() {
        let l = LifecycleConfig { profile: LIFECYCLE_PROFILE_STRICT.into(), required: Some(false), ..Default::default() };
        assert!(!LifecycleConfig::is_required(Some(&l)));
    }

    /// Port of Go `TestLifecycleConfig_RejectsBadProfile` (lifecycle_test.go).
    #[test]
    fn lifecycle_config_rejects_bad_profile() {
        let err = parse_toolset("type: mcp\ncommand: gopls\nlifecycle:\n  profile: nope\n").unwrap_err();
        assert!(err.contains("profile"), "{err}");
    }

    /// Port of Go `TestLifecycleConfig_RejectsBadRestart` (lifecycle_test.go).
    #[test]
    fn lifecycle_config_rejects_bad_restart() {
        let err = parse_toolset("type: mcp\ncommand: gopls\nlifecycle:\n  restart: maybe\n").unwrap_err();
        assert!(err.contains("restart"), "{err}");
    }

    /// Port of Go `TestLifecycleConfig_RejectsBadJitter` (lifecycle_test.go).
    #[test]
    fn lifecycle_config_rejects_bad_jitter() {
        let err = parse_toolset("type: mcp\ncommand: gopls\nlifecycle:\n  backoff:\n    jitter: 2\n").unwrap_err();
        assert!(err.contains("jitter"), "{err}");
    }

    /// Port of Go `TestLifecycleConfig_RejectsOnNonMcpLsp` (lifecycle_test.go).
    #[test]
    fn lifecycle_config_rejects_on_non_mcp_lsp() {
        let err = parse_toolset("type: shell\nlifecycle:\n  profile: strict\n").unwrap_err();
        assert!(err.contains("lifecycle"), "{err}");
    }
}
