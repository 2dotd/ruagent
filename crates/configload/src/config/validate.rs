//! Port of the validation half of `pkg/config/config.go` (`validateConfig`,
//! force-handoff checks, provider and skill validation, `MergeGlobalProviders`).

use std::collections::{BTreeMap, HashMap, HashSet};

use ruagent_config::latest::{self, SkillsConfig, SKILL_SOURCE_LOCAL};
use tracing::warn;

use super::overrides::ensure_models_exist;
use super::references::{is_external_reference, parse_external_agent_ref};
use super::{commands, mcps, rags, skills, toolsets};
use crate::error::{Error, Result};

/// Go `validateConfig`: resolves shared definitions and cross-references.
pub(crate) fn validate_config(cfg: &mut latest::Config) -> Result<()> {
    cfg.validate_evaluators().map_err(Error::msg)?;
    if cfg.agents.is_empty() {
        return Err(Error::msg(
            "at least one agent must be configured (add an entry under 'agents')",
        ));
    }
    validate_providers(cfg)?;
    ensure_models_exist(cfg)?;
    toolsets::resolve_toolset_definitions(cfg)?;
    mcps::resolve_mcp_definitions(cfg)?;
    rags::resolve_rag_definitions(cfg)?;
    commands::resolve_command_definitions(cfg)?;
    skills::resolve_skill_definitions(cfg)?;
    validate_skill_toolset_refs(cfg)?;

    let all_names: HashSet<String> = cfg.agents.iter().map(|a| a.name.clone()).collect();
    for agent in cfg.agents.iter() {
        check_agent_refs(&agent.name, &agent.sub_agents, "sub-agent", "external sub-agent", &all_names)?;
        check_agent_refs(&agent.name, &agent.handoffs, "handoff agent", "external handoff", &all_names)?;
        validate_skills(&format!("agent '{}'", agent.name), &agent.skills)?;
    }
    validate_force_handoffs(cfg, &all_names)
}

fn check_agent_refs(
    agent: &str,
    refs: &[String],
    kind: &str,
    external_kind: &str,
    all_names: &HashSet<String>,
) -> Result<()> {
    for r in refs {
        let external = is_external_reference(r);
        if !all_names.contains(r) && !external {
            return Err(Error::msg(format!(
                "agent '{agent}' references non-existent {kind} '{r}'"
            )));
        }
        if external {
            let (name, _) = parse_external_agent_ref(r);
            if all_names.contains(&name) {
                return Err(Error::msg(format!(
                    "agent '{agent}': {external_kind} '{r}' resolves to name '{name}' which conflicts with a locally-defined agent"
                )));
            }
        }
    }
    Ok(())
}

/// Go `validateForceHandoffs`: the target must exist (or be external), not be
/// the agent itself, and local chains must not cycle.
fn validate_force_handoffs(cfg: &latest::Config, all_names: &HashSet<String>) -> Result<()> {
    for agent in cfg.agents.iter() {
        let r = &agent.force_handoff;
        if r.is_empty() {
            continue;
        }
        if *r == agent.name {
            return Err(Error::msg(format!(
                "agent '{}' cannot force_handoff to itself",
                agent.name
            )));
        }
        let external = is_external_reference(r);
        if !all_names.contains(r) && !external {
            return Err(Error::msg(format!(
                "agent '{}' references non-existent force_handoff agent '{r}'",
                agent.name
            )));
        }
        if external {
            let (name, _) = parse_external_agent_ref(r);
            if all_names.contains(&name) {
                return Err(Error::msg(format!(
                    "agent '{}': external force_handoff '{r}' resolves to name '{name}' which conflicts with a locally-defined agent",
                    agent.name
                )));
            }
        }
    }

    // Each agent has at most one edge, so walking every chain is linear.
    // External references are leaves.
    let edges: HashMap<&str, &str> = cfg
        .agents
        .iter()
        .filter(|a| !a.force_handoff.is_empty() && !is_external_reference(&a.force_handoff))
        .map(|a| (a.name.as_str(), a.force_handoff.as_str()))
        .collect();
    // Sorted starts keep the reported agent deterministic (Go map order is random).
    let mut starts: Vec<&str> = edges.keys().copied().collect();
    starts.sort_unstable();
    for start in starts {
        let mut visited: HashSet<&str> = HashSet::from([start]);
        let mut cur = edges.get(start).copied();
        while let Some(c) = cur {
            if !visited.insert(c) {
                return Err(Error::msg(format!(
                    "force_handoff cycle detected involving agent '{c}'"
                )));
            }
            cur = edges.get(c).copied();
        }
    }
    Ok(())
}

/// Go `providerAPITypes`.
const PROVIDER_API_TYPES: [&str; 3] = ["", "openai_chatcompletions", "openai_responses"];

fn validate_providers(cfg: &latest::Config) -> Result<()> {
    for (name, p) in &cfg.providers {
        validate_provider_config(name, p)?;
    }
    Ok(())
}

/// Go `ValidateProviderConfig`: one named provider from an agent file's
/// `providers` section or the user config.
pub fn validate_provider_config(name: &str, p: &latest::ProviderConfig) -> Result<()> {
    validate_provider_name(name).map_err(|e| Error::msg(format!("provider '{name}': {e}")))?;
    if !PROVIDER_API_TYPES.contains(&p.api_type.as_str()) {
        return Err(Error::msg(format!(
            "provider '{name}': invalid api_type '{}' (must be one of: openai_chatcompletions, openai_responses)",
            p.api_type
        )));
    }
    if !p.base_url.is_empty() {
        if let Err(e) = go_url_parse(&p.base_url) {
            return Err(Error::msg(format!(
                "provider '{name}': invalid base_url '{}': {e}",
                p.base_url
            )));
        }
    } else if is_openai_custom_provider(p) {
        return Err(Error::msg(format!(
            "provider '{name}': base_url is required for OpenAI-compatible providers"
        )));
    }
    Ok(())
}

/// Approximates Go `url.Parse`, which accepts relative references and only
/// rejects a few malformed inputs (control characters, bad `%` escapes,
/// unbracketed colons in the host).
pub(crate) fn go_url_parse(raw: &str) -> std::result::Result<(), String> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(format!("parse {raw:?}: net/url: invalid control character in URL"));
    }
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let ok = b.len() > i + 2 && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit();
            if !ok {
                let end = (i + 3).min(b.len());
                return Err(format!(
                    "parse {raw:?}: invalid URL escape {:?}",
                    String::from_utf8_lossy(&b[i..end])
                ));
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    if raw.starts_with(':') {
        return Err(format!("parse {raw:?}: missing protocol scheme"));
    }
    Ok(())
}

/// Go `MergeGlobalProviders`: user-config providers fill names the agent file
/// does not define; invalid ones are skipped with a warning.
pub fn merge_global_providers(
    cfg: &mut latest::Config,
    global: &BTreeMap<String, latest::ProviderConfig>,
) {
    for (name, p) in global {
        if cfg.providers.contains_key(name) {
            continue;
        }
        if let Err(e) = validate_provider_config(name, p) {
            warn!(provider = %name, error = %e, "Ignoring invalid provider from user config");
            continue;
        }
        cfg.providers.insert(name.clone(), p.clone());
    }
}

/// Go `isOpenAICustomProvider`: these have no built-in base URL.
fn is_openai_custom_provider(p: &latest::ProviderConfig) -> bool {
    !p.api_type.is_empty() || p.provider.is_empty() || p.provider == "openai"
}

fn validate_provider_name(name: &str) -> std::result::Result<(), &'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("name cannot be empty");
    }
    if trimmed != name {
        return Err("name cannot have leading or trailing whitespace");
    }
    if name.contains('/') {
        return Err("name cannot contain '/'");
    }
    Ok(())
}

/// Go `validateSkillToolsetRefs`: inline fork skills may only name toolsets
/// from the top-level `toolsets` section.
fn validate_skill_toolset_refs(cfg: &latest::Config) -> Result<()> {
    for agent in cfg.agents.iter() {
        for inline in &agent.skills.inline {
            for r in &inline.toolsets {
                if !cfg.toolsets.contains_key(r) {
                    return Err(Error::msg(format!(
                        "agent '{}' inline skill '{}' references non-existent toolset '{r}'",
                        agent.name, inline.name
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Go `validateSkills`; `label` names the owner in messages.
pub(crate) fn validate_skills(label: &str, sc: &SkillsConfig) -> Result<()> {
    for source in &sc.sources {
        if source == SKILL_SOURCE_LOCAL {
            continue;
        }
        if source.starts_with("http://") || source.starts_with("https://") {
            if let Err(e) = go_url_parse(source) {
                return Err(Error::msg(format!(
                    "{label} has invalid skills source URL '{source}': {e}"
                )));
            }
            continue;
        }
        return Err(Error::msg(format!(
            "{label} has unknown skills source '{source}' (must be 'local' or an HTTP/HTTPS URL)"
        )));
    }
    if sc.include.iter().any(|n| n.trim().is_empty()) {
        return Err(Error::msg(format!("{label} has an empty skills entry")));
    }
    let mut seen = HashSet::new();
    for inline in &sc.inline {
        let n = &inline.name;
        if n.trim().is_empty() {
            return Err(Error::msg(format!("{label} has an inline skill with no name")));
        }
        // The name doubles as the `/<name>` command, split on the first space.
        if n.chars().any(char::is_whitespace) {
            return Err(Error::msg(format!(
                "{label} inline skill '{n}' must not have whitespace in its name: it doubles as the /{n} command"
            )));
        }
        if inline.description.trim().is_empty() {
            return Err(Error::msg(format!("{label} inline skill '{n}' is missing a description")));
        }
        if inline.instructions.trim().is_empty() {
            return Err(Error::msg(format!("{label} inline skill '{n}' is missing instructions")));
        }
        if !inline.context.is_empty() && inline.context != "fork" {
            return Err(Error::msg(format!(
                "{label} inline skill '{n}' has invalid context '{}' (only 'fork' is supported)",
                inline.context
            )));
        }
        if inline.context != "fork" {
            if !inline.toolsets.is_empty() {
                return Err(Error::msg(format!(
                    "{label} inline skill '{n}' declares toolsets but is not a fork skill (set context: fork)"
                )));
            }
            if !inline.allowed_tools.is_empty() {
                return Err(Error::msg(format!(
                    "{label} inline skill '{n}' declares allowed_tools but is not a fork skill (set context: fork)"
                )));
            }
        }
        if !seen.insert(n.as_str()) {
            return Err(Error::msg(format!("{label} has duplicate inline skill '{n}'")));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "validate_tests.rs"]
mod tests;
