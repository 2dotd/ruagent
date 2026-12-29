//! Port of `lint/environment_variable_prefix.go`: new public environment
//! variables use `DOCKER_AGENT_`; a `CAGENT_` literal is only a legacy alias
//! when the same file also names the `DOCKER_AGENT_` equivalent. The askpass
//! variables are a private subprocess protocol and stay exempt.

use std::collections::BTreeSet;

use syn::visit::Visit;

use super::{line_of, Cop, Pass};

const LEGACY: &str = "CAGENT_";
const CURRENT: &str = "DOCKER_AGENT_";
const INTERNAL: [&str; 2] = ["CAGENT_ASKPASS_SOCKET", "CAGENT_ASKPASS_TOKEN"];

/// Go `isLegacyEnvVar`.
pub fn is_legacy_env_var(v: &str) -> bool {
    match v.strip_prefix(LEGACY) {
        Some(s) if !s.is_empty() => s
            .chars()
            .all(|c| c == '_' || c.is_ascii_uppercase() || c.is_ascii_digit()),
        _ => false,
    }
}

pub struct EnvironmentVariablePrefix;

impl Cop for EnvironmentVariablePrefix {
    fn name(&self) -> &'static str {
        "Lint/EnvironmentVariablePrefix"
    }
    fn run(&self, p: &mut Pass<'_>) {
        struct V(Vec<(String, usize)>);
        impl<'ast> Visit<'ast> for V {
            fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
                self.0.push((l.value(), line_of(l.span())));
            }
        }
        let mut v = V(Vec::new());
        v.visit_file(p.file);
        let values: BTreeSet<&str> = v.0.iter().map(|(s, _)| s.as_str()).collect();
        let mut offenses = Vec::new();
        for (value, line) in &v.0 {
            if !is_legacy_env_var(value) || INTERNAL.contains(&value.as_str()) {
                continue;
            }
            let current = format!("{CURRENT}{}", &value[LEGACY.len()..]);
            if values.contains(current.as_str()) {
                continue;
            }
            offenses.push((
                *line,
                format!("{value} uses the legacy CAGENT_ prefix without a {current} alias"),
            ));
        }
        for (line, msg) in offenses {
            p.report(line, msg);
        }
    }
}
