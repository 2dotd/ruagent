//! Port of `pkg/config/config.go` (`Load` and its parse/migrate/instruction
//! file steps) and `pkg/config/versions.go`.

use std::path::{Component, Path};

use ruagent_config::latest;
use ruagent_config::versions::{self, Parsed, Parsers, Upgraders, VersionRegistrar};
use ruagent_core::Context;

use super::flavors::apply_flavors;
use super::removed_field_hint::removed_field_hint;
use super::source::Source;
use super::validate::validate_config;
use super::{expansion_warnings, max_tokens_warning};
use crate::error::{Error, Result};

/// Go `loadOptions` built from `LoadOption`s (`WithFlavors`, `WithVersions`).
#[derive(Clone, Default)]
pub struct LoadOptions {
    flavors: Vec<String>,
    versions: Option<VersionRegistrar>,
}

impl LoadOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `WithFlavors`: enables the named flavor patches, applied in order.
    /// Names the config does not define are ignored.
    pub fn with_flavors<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.flavors.extend(names.into_iter().map(Into::into));
        self
    }

    /// Go `WithVersions`: enables additional config versions (e.g.
    /// `ruagent_config::legacy::register`). The last call wins; `None`
    /// restores latest-only loading.
    pub fn with_versions(mut self, register: Option<VersionRegistrar>) -> Self {
        self.versions = register;
        self
    }
}

/// Go `config.Load`: read, patch flavors, detect version, parse, upgrade to
/// latest, inline instruction files and validate.
pub async fn load(ctx: &Context, source: &dyn Source, opts: LoadOptions) -> Result<latest::Config> {
    let data = source.read(ctx).await?;
    // Editors and PowerShell 5 save UTF-8 with a BOM the YAML parser would
    // otherwise read as part of the first key.
    let data = trim_utf8_bom(&data);

    // Flavor patches rewrite the raw document, so they run before anything
    // (including the version sniff) reads it.
    let data = apply_flavors(data, &opts.flavors)?;

    let version = sniff_version(&data)
        .map_err(|e| Error::msg(format!("looking for version in config file\n{e}")))?;
    let version = if version.is_empty() {
        latest::VERSION.to_string()
    } else {
        version
    };

    let (parsers, upgraders) = versions::versions(opts.versions);
    let old = parse_current_version(&data, &version, &parsers).map_err(|err| {
        let mut msg = err.to_string();
        if let Some(hint) = newer_version_hint(&data, &version, &msg, &parsers) {
            msg = format!("{msg}\n{hint}");
        } else if let Some(hint) = removed_field_hint(&version, &msg, &parsers) {
            msg = format!("{msg}\n{hint}");
        }
        Error::msg(format!("parsing config file\n{msg}"))
    })?;

    let mut config = migrate_to_latest_config(old, &data, &upgraders)
        .map_err(|e| Error::msg(format!("migrating config: {e}")))?;
    config.version = version;

    resolve_instruction_files(&mut config, source)?;
    validate_config(&mut config)?;

    expansion_warnings::warn_expansion_mismatches(&config);
    max_tokens_warning::warn_max_tokens_vs_context_window(&config);

    Ok(config)
}

/// Go `trimUTF8BOM`.
pub(crate) fn trim_utf8_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data)
}

/// The top-level `version` as a string ("" when absent). goccy decodes a
/// numeric scalar into the string field, so numbers are accepted too.
pub(crate) fn sniff_version(data: &[u8]) -> std::result::Result<String, String> {
    let doc: serde_yaml::Value = serde_yaml::from_slice(data).map_err(|e| e.to_string())?;
    let v = match &doc {
        serde_yaml::Value::Null => return Ok(String::new()),
        serde_yaml::Value::Mapping(m) => m.get("version"),
        other => {
            return Err(format!(
                "cannot unmarshal {} into Go value of type struct {{ Version string }}",
                yaml_kind(other)
            ))
        }
    };
    Ok(match v {
        None | Some(serde_yaml::Value::Null) => String::new(),
        Some(serde_yaml::Value::String(s)) => s.clone(),
        Some(serde_yaml::Value::Number(n)) => n.to_string(),
        Some(serde_yaml::Value::Bool(b)) => b.to_string(),
        Some(other) => {
            return Err(format!(
                "cannot unmarshal {} into Go struct field .version of type string",
                yaml_kind(other)
            ))
        }
    })
}

fn yaml_kind(v: &serde_yaml::Value) -> &'static str {
    match v {
        serde_yaml::Value::Sequence(_) => "sequence",
        serde_yaml::Value::Mapping(_) => "mapping",
        _ => "scalar",
    }
}

/// Go `parseCurrentVersion`.
fn parse_current_version(data: &[u8], version: &str, parsers: &Parsers) -> Result<Parsed> {
    let Some(parser) = parsers.get(version) else {
        // BTreeMap keys are already sorted like Go's slices.Sorted.
        let valid: Vec<&str> = parsers.keys().map(String::as_str).collect();
        return Err(Error::msg(format!(
            "unsupported config version: {version} (valid versions: {})",
            valid.join(", ")
        )));
    };
    Ok(parser(data)?)
}

/// Go `newerVersionHint`: when a newer registered version parses the document,
/// point the user at the `version` bump. Only reacts to unknown-field and
/// type-mismatch errors.
pub(crate) fn newer_version_hint(
    data: &[u8],
    version: &str,
    parse_err: &str,
    parsers: &Parsers,
) -> Option<String> {
    if !is_unknown_field_error(parse_err) && !is_type_error(parse_err) {
        return None;
    }
    let current: i64 = version.parse().ok()?;
    let mut newer: Vec<i64> = parsers
        .keys()
        .filter_map(|v| v.parse::<i64>().ok())
        .filter(|n| *n > current)
        .collect();
    newer.sort_unstable();
    newer.into_iter().find_map(|n| {
        let v = n.to_string();
        parsers[&v](data).ok().map(|_| {
            format!(
                "hint: this syntax is supported by config version {v}; update the top-level 'version' field (currently {version})"
            )
        })
    })
}

pub(crate) fn is_unknown_field_error(msg: &str) -> bool {
    msg.contains("unknown field \"")
}

fn is_type_error(msg: &str) -> bool {
    msg.contains("invalid type:") || msg.contains("cannot unmarshal")
}

/// Go `migrateToLatestConfig`.
fn migrate_to_latest_config(
    mut c: Parsed,
    raw: &[u8],
    upgraders: &Upgraders,
) -> Result<latest::Config> {
    for upgrade in upgraders {
        c = upgrade(c, raw)?;
    }
    match c {
        Parsed::Latest(cfg) => Ok(*cfg),
        Parsed::Legacy { version, .. } => Err(Error::msg(format!(
            "migration did not produce latest.Config (got v{version}.Config)"
        ))),
    }
}

/// Go `resolveInstructionFiles`: inlines each agent's `instruction_file`
/// contents (read relative to, and confined to, the config directory).
fn resolve_instruction_files(cfg: &mut latest::Config, source: &dyn Source) -> Result<()> {
    let parent_dir = source.parent_dir();
    for agent in cfg.agents.iter_mut() {
        if agent.instruction_file.is_empty() {
            continue;
        }
        if !agent.instruction.is_empty() {
            return Err(Error::msg(format!(
                "agent {:?}: 'instruction' and 'instruction_file' are mutually exclusive, set only one",
                agent.name
            )));
        }
        if parent_dir.is_empty() {
            return Err(Error::msg(format!(
                "agent {:?}: 'instruction_file' is only supported for local file-based configs, not OCI/URL sources",
                agent.name
            )));
        }
        agent.instruction = read_instruction_files(&parent_dir, &agent.instruction_file.0)
            .map_err(|e| Error::msg(format!("agent {:?}: {e}", agent.name)))?;
        agent.instruction_file = Default::default();
    }
    Ok(())
}

/// Go `readInstructionFiles`; cap-std plays the role of `os.OpenRoot`.
fn read_instruction_files(parent_dir: &str, paths: &[String]) -> std::result::Result<String, String> {
    let root = cap_std::fs::Dir::open_ambient_dir(parent_dir, cap_std::ambient_authority())
        .map_err(|e| format!("opening config directory {parent_dir:?}: {e}"))?;
    let mut parts = Vec::with_capacity(paths.len());
    for path in paths {
        if !is_local(path) {
            return Err(format!(
                "instruction_file {path:?} must be a local relative path inside the config directory"
            ));
        }
        let data = root
            .read(path.replace('\\', "/"))
            .map_err(|e| format!("reading instruction_file {path:?}: {e}"))?;
        parts.push(String::from_utf8_lossy(&data).into_owned());
    }
    Ok(parts.join("\n\n"))
}

/// Go `filepath.IsLocal`: relative, non-empty, no `..` escape, not reserved.
pub(crate) fn is_local(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let p = Path::new(path);
    if p.is_absolute() || p.has_root() || path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    let mut depth: i32 = 0;
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => return false,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
        }
    }
    true
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;
