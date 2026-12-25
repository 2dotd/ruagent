//! Port of `pkg/config/skills.go`.

use ruagent_config::latest::{self, SkillsConfig};

use super::validate::validate_skills;
use crate::error::{Error, Result};

/// Go `resolveSkillDefinitions`: validates every top-level skill group, then
/// merges each agent's `use_skills` groups into its skills.
pub(crate) fn resolve_skill_definitions(cfg: &mut latest::Config) -> Result<()> {
    for (name, group) in &cfg.skills {
        validate_skills(&format!("skill group '{name}'"), group)?;
    }
    for agent in cfg.agents.iter_mut() {
        for r in agent.use_skills.clone() {
            let group = cfg.skills.get(&r).ok_or_else(|| {
                Error::msg(format!(
                    "agent '{}' references non-existent skill group '{r}'",
                    agent.name
                ))
            })?;
            merge_skills(&mut agent.skills, group);
        }
    }
    Ok(())
}

/// Go `mergeSkills`: sources and include are unioned in order; inline skills
/// are appended unless the agent already defines one with that name.
pub(crate) fn merge_skills(dst: &mut SkillsConfig, src: &SkillsConfig) {
    for s in &src.sources {
        if !dst.sources.contains(s) {
            dst.sources.push(s.clone());
        }
    }
    for inc in &src.include {
        if !dst.include.contains(inc) {
            dst.include.push(inc.clone());
        }
    }
    for inline in &src.inline {
        if !dst.inline.iter().any(|i| i.name == inline.name) {
            dst.inline.push(inline.clone());
        }
    }
}
