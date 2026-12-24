//! Port of `pkg/permissions/ask_shadow.go`: ask rules provably overridden by allow rules.

use super::{match_glob, parse_pattern, PermissionsConfig};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    pub ask: String,
    pub allow: String,
}

pub fn shadowed_ask_patterns(cfg: Option<&PermissionsConfig>) -> Vec<Shadow> {
    let Some(cfg) = cfg else { return Vec::new() };
    if cfg.ask.is_empty() || cfg.allow.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for ask in &cfg.ask {
        let (ask_tool, _) = parse_pattern(ask);
        let ask_is_glob = ask_tool.contains(['*', '?', '[', '\\']);
        for allow in &cfg.allow {
            let (allow_tool, allow_args) = parse_pattern(allow);
            if !allow_args.is_empty() {
                continue;
            }
            if allow_tool == "*" || (!ask_is_glob && match_glob(&allow_tool, &ask_tool)) {
                out.push(Shadow {
                    ask: ask.clone(),
                    allow: allow.clone(),
                });
                break;
            }
        }
    }
    out
}
