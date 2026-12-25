//! Port of `pkg/config/expansion_warnings.go`: flags shell-style `${VAR}` in
//! JS-template fields, where it is kept literal instead of expanded (#2615).
//! Path and env-value fields accept both syntaxes and are not checked.

use std::sync::OnceLock;

use regex::Regex;
use ruagent_config::latest;

use super::warning::Warning;

fn shell_env_var_ref() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").unwrap())
}

/// Unanchored at the end so `${env.X || 'fallback'}` matches too.
fn js_env_ref() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\$\{\s*env\.[A-Za-z_][A-Za-z0-9_]*").unwrap())
}

pub(crate) fn warn_expansion_mismatches(cfg: &latest::Config) {
    expansion_mismatches(cfg).iter().for_each(Warning::log);
}

/// Go `warnExpansionMismatches`.
pub fn expansion_mismatches(cfg: &latest::Config) -> Vec<Warning> {
    let mut out = Vec::new();
    for a in cfg.agents.iter() {
        let mut w = |loc: &str, field: &str, value: &str| warn_js_field(&mut out, loc, field, value);
        w(&a.name, "description", &a.description);
        w(&a.name, "welcome_message", &a.welcome_message);
        w(&a.name, "instruction", &a.instruction);
        for (name, cmd) in &a.commands.0 {
            w(&a.name, &format!("commands.{name}.instruction"), &cmd.instruction);
            w(&a.name, &format!("commands.{name}.description"), &cmd.description);
        }
        for (j, t) in a.toolsets.iter().enumerate() {
            let loc = agent_toolset_location(&a.name, t, j);
            w(&loc, "instruction", &t.instruction);
            for (k, v) in &t.headers {
                w(&loc, &format!("headers.{k}"), v);
            }
            for (k, v) in &t.remote.headers {
                w(&loc, &format!("remote.headers.{k}"), v);
            }
            // The api instruction is plain text, but the agent still sees it.
            w(&loc, "api_config.endpoint", &t.api_config.endpoint);
            w(&loc, "api_config.instruction", &t.api_config.instruction);
            for (k, v) in &t.api_config.headers {
                w(&loc, &format!("api_config.headers.{k}"), v);
            }
        }
    }
    out
}

fn agent_toolset_location(agent: &str, t: &latest::Toolset, idx: usize) -> String {
    let kind = if t.r#type.is_empty() { "?" } else { &t.r#type };
    format!("agent {agent} toolset[{idx}] ({kind})")
}

/// Go `warnJSField`: warns per `${IDENT}` unless a real `${env.X}` appears in
/// the same value (then other `${...}` are assumed to be intentional JS).
fn warn_js_field(out: &mut Vec<Warning>, loc: &str, field: &str, value: &str) {
    if value.is_empty() || !value.contains("${") || js_env_ref().is_match(value) {
        return;
    }
    for m in shell_env_var_ref().captures_iter(value) {
        out.push(Warning {
            message: "shell-style ${VAR} in JS-expanded field will not be substituted; use ${env.VAR}",
            attrs: vec![
                ("location", loc.to_string()),
                ("field", field.to_string()),
                ("variable", m[1].to_string()),
                ("see", "https://github.com/docker/docker-agent/issues/2615".to_string()),
            ],
        });
    }
}
