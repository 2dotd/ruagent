//! Port of `pkg/config/hooks.go` and `hooks_dropin.go`: hooks from CLI flags,
//! user-level drop-in files (`<config dir>/hooks.d/*.yaml`) and merging.

use std::path::{Path, PathBuf};

use ruagent_config::latest::{self, HookDefinition, HookDefinitions, HookMatcherConfig, HookMatcherConfigs, HooksConfig};
use ruagent_config::strict;
use serde_yaml::Value;
use tracing::warn;

use super::load::trim_utf8_bom;
use super::runtime::RuntimeConfig;
use crate::error::{Error, Result};

fn is_empty(h: Option<&HooksConfig>) -> bool {
    HooksConfig::is_empty(h)
}

fn defs_from_commands(cmds: &[String]) -> Vec<HookDefinition> {
    cmds.iter()
        .filter(|c| !c.trim().is_empty())
        .map(|c| HookDefinition {
            r#type: "command".into(),
            command: c.clone(),
            ..Default::default()
        })
        .collect()
}

fn matcher_from_commands(cmds: &[String]) -> HookMatcherConfigs {
    let defs = defs_from_commands(cmds);
    if defs.is_empty() {
        return HookMatcherConfigs::default();
    }
    HookMatcherConfigs(vec![HookMatcherConfig {
        hooks: HookDefinitions(defs),
        ..Default::default()
    }])
}

/// Go `HooksFromCLI`: `None` when every list is empty.
pub fn hooks_from_cli(
    pre_tool_use: &[String],
    post_tool_use: &[String],
    session_start: &[String],
    session_end: &[String],
    on_user_input: &[String],
    stop: &[String],
) -> Option<HooksConfig> {
    let hooks = HooksConfig {
        pre_tool_use: matcher_from_commands(pre_tool_use),
        post_tool_use: matcher_from_commands(post_tool_use),
        session_start: HookDefinitions(defs_from_commands(session_start)),
        session_end: HookDefinitions(defs_from_commands(session_end)),
        on_user_input: HookDefinitions(defs_from_commands(on_user_input)),
        stop: HookDefinitions(defs_from_commands(stop)),
        ..Default::default()
    };
    (!is_empty(Some(&hooks))).then_some(hooks)
}

/// Go `MergeHooks`: every event list of `cli` is appended to `base`'s.
/// Merging goes through the serialized form so new hook events are covered
/// without listing each field.
pub fn merge_hooks(base: Option<&HooksConfig>, cli: Option<&HooksConfig>) -> Option<HooksConfig> {
    if is_empty(cli) {
        return base.cloned();
    }
    if is_empty(base) {
        return cli.cloned();
    }
    let to_map = |h: &HooksConfig| match serde_yaml::to_value(h) {
        Ok(Value::Mapping(m)) => m,
        _ => Default::default(),
    };
    let mut merged = to_map(base.unwrap());
    for (k, v) in to_map(cli.unwrap()) {
        match (merged.get_mut(&k), v) {
            (Some(Value::Sequence(dst)), Value::Sequence(src)) => dst.extend(src),
            (Some(_), _) => {}
            (None, v) => {
                merged.insert(k, v);
            }
        }
    }
    serde_yaml::from_value(Value::Mapping(merged)).ok()
}

impl RuntimeConfig {
    /// Go `RuntimeConfig.CLIHooks`.
    pub fn cli_hooks(&self) -> Option<HooksConfig> {
        hooks_from_cli(
            &self.hook_pre_tool_use,
            &self.hook_post_tool_use,
            &self.hook_session_start,
            &self.hook_session_end,
            &self.hook_on_user_input,
            &self.hook_stop,
        )
    }
}

/// Go `MergeAgentHooks`: appends inherited hooks to every agent's.
pub fn merge_agent_hooks(cfg: &mut latest::Config, inherited: Option<&HooksConfig>) {
    for a in cfg.agents.iter_mut() {
        a.hooks = merge_hooks(a.hooks.as_ref(), inherited);
    }
}

fn drop_in_dir() -> PathBuf {
    ruagent_support::paths::get_config_dir().join("hooks.d")
}

/// Go `LoadHookDropIns`: merged drop-ins; invalid files are skipped with a
/// warning.
pub fn load_hook_drop_ins() -> Option<HooksConfig> {
    load_hook_drop_ins_from_dir(&drop_in_dir(), false).ok().flatten()
}

/// Go `LoadHookDropInsStrict`: any unreadable or invalid file is an error.
pub fn load_hook_drop_ins_strict() -> Result<Option<HooksConfig>> {
    load_hook_drop_ins_from_dir(&drop_in_dir(), true)
}

pub(crate) fn load_hook_drop_ins_from_dir(dir: &Path, strict_mode: bool) -> Result<Option<HooksConfig>> {
    let wrap = |e: std::io::Error| Error::msg(format!("reading hook drop-ins: {e}"));
    if strict_mode {
        match std::fs::symlink_metadata(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(wrap(e)),
            Ok(_) => {}
        }
        let info = std::fs::metadata(dir).map_err(wrap)?;
        if !info.is_dir() {
            return Err(Error::msg(format!(
                "reading hook drop-ins: {} is not a directory",
                dir.display()
            )));
        }
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if strict_mode => return Err(wrap(e)),
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!(dir = %dir.display(), error = %e, "Failed to read hooks drop-in directory");
            }
            return Ok(None);
        }
    };
    // Go's os.ReadDir returns entries sorted by name.
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| !e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("yaml" | "yml")))
        .collect();
    files.sort();

    let mut merged: Option<HooksConfig> = None;
    for path in files {
        match read_hook_drop_in(&path) {
            Ok(h) => merged = merge_hooks(merged.as_ref(), Some(&h)),
            Err(e) if strict_mode => {
                return Err(Error::msg(format!("invalid hook drop-in {}: {e}", path.display())))
            }
            Err(e) => warn!(path = %path.display(), error = %e, "Skipping invalid hooks drop-in file"),
        }
    }
    Ok(merged)
}

/// Go `readHookDropIn`: strict decode (BOM tolerated) plus validation.
pub(crate) fn read_hook_drop_in(path: &Path) -> std::result::Result<HooksConfig, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let data = trim_utf8_bom(&data);
    let hooks: HooksConfig = if strict::is_null_document(data) {
        HooksConfig::default()
    } else {
        strict::from_slice(data).map_err(|e| e.to_string())?
    };
    hooks.validate()?;
    Ok(hooks)
}

#[cfg(test)]
#[path = "hooks_tests.rs"]
mod tests;
