//! Port of `pkg/servesafety`: the safety policy a server runs sessions with,
//! resolved without consulting local user settings.

use ruagent_runtime::session::safety::min_safety_policy;
use ruagent_runtime::session::SafetyPolicy;

/// Go `servesafety.Source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Cli,
    AgentYaml,
    RuntimeYaml,
    Default,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Cli => "command line",
            Source::AgentYaml => "agent configuration",
            Source::RuntimeYaml => "runtime configuration",
            Source::Default => "serve default",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    pub policy: SafetyPolicy,
    pub source: Source,
}

/// Go `Resolve`: CLI flag, then agent YAML, then runtime YAML, else
/// restricted. YAML may not select autonomous.
pub fn resolve(cli: &str, agent_yaml: &str, runtime_yaml: &str) -> Result<Resolved, String> {
    if !cli.is_empty() {
        // Normalize maps unknown values to strict, so this always succeeds (as in Go).
        let policy = SafetyPolicy::parse(cli);
        return Ok(Resolved {
            policy,
            source: Source::Cli,
        });
    }
    if !agent_yaml.is_empty() {
        let policy = yaml_policy(agent_yaml).map_err(|e| format!("agent safety: {e}"))?;
        return Ok(Resolved {
            policy,
            source: Source::AgentYaml,
        });
    }
    if !runtime_yaml.is_empty() {
        let policy = yaml_policy(runtime_yaml).map_err(|e| format!("runtime safety: {e}"))?;
        return Ok(Resolved {
            policy,
            source: Source::RuntimeYaml,
        });
    }
    Ok(Resolved {
        policy: SafetyPolicy::Restricted,
        source: Source::Default,
    })
}

fn yaml_policy(value: &str) -> Result<SafetyPolicy, String> {
    match value {
        "strict" => Ok(SafetyPolicy::Strict),
        "balanced" => Ok(SafetyPolicy::Balanced),
        "restricted" => Ok(SafetyPolicy::Restricted),
        "autonomous" => Err("autonomous safety in configuration is not supported; use --safety autonomous to opt in".into()),
        _ => Err(format!("invalid safety value {value:?} (valid: strict, balanced, restricted)")),
    }
}

/// Go `ResumeCeiling`: caps a persisted policy at the server's; a legacy
/// unset policy adopts the server policy.
pub fn resume_ceiling(persisted: SafetyPolicy, serve: SafetyPolicy) -> SafetyPolicy {
    if persisted.is_legacy() {
        return serve;
    }
    min_safety_policy(persisted, serve)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestResolve
    #[test]
    fn resolve_cases() {
        for (name, cli, agent, runtime, policy, source) in [
            ("default", "", "", "", SafetyPolicy::Restricted, Source::Default),
            ("runtime", "", "", "balanced", SafetyPolicy::Balanced, Source::RuntimeYaml),
            ("agent over runtime", "", "strict", "balanced", SafetyPolicy::Strict, Source::AgentYaml),
            ("CLI over YAML", "autonomous", "strict", "balanced", SafetyPolicy::Autonomous, Source::Cli),
            ("CLI aliases normalize", "unsafe", "strict", "balanced", SafetyPolicy::Autonomous, Source::Cli),
        ] {
            assert_eq!(resolve(cli, agent, runtime).unwrap(), Resolved { policy, source }, "{name}");
        }
    }

    // TestResolveRejectsInvalidYAML
    #[test]
    fn resolve_rejects_invalid_yaml() {
        for (name, agent, runtime, msg) in [
            ("agent autonomous", "autonomous", "", "--safety autonomous"),
            ("runtime autonomous", "", "autonomous", "--safety autonomous"),
            ("invalid agent", "unknown", "", "invalid safety value \"unknown\""),
            ("invalid runtime", "", "unknown", "invalid safety value \"unknown\""),
        ] {
            let e = resolve("", agent, runtime).unwrap_err();
            assert!(e.contains(msg), "{name}: {e}");
        }
    }

    // TestResumeCeiling
    #[test]
    fn resume_ceiling_cases() {
        let all = [SafetyPolicy::Strict, SafetyPolicy::Balanced, SafetyPolicy::Restricted, SafetyPolicy::Autonomous];
        for p in all {
            for s in all {
                assert_eq!(resume_ceiling(p, s), min_safety_policy(p, s), "{p:?}/{s:?}");
            }
        }
        assert_eq!(resume_ceiling(SafetyPolicy::Legacy, SafetyPolicy::Restricted), SafetyPolicy::Restricted);
        assert_eq!(resume_ceiling(SafetyPolicy::parse("unsafe"), SafetyPolicy::Autonomous), SafetyPolicy::Autonomous);
        assert_eq!(Source::Default.as_str(), "serve default");
    }
}
