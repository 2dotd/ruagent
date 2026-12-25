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
}
