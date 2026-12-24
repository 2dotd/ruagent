//! Port of docker-agent `pkg/config/legacy` and the frozen `pkg/config/v0..v15`
//! parsers/upgraders: opt-in loading of historical config versions.
//!
//! Deviation (see docs/port/configload.md): Go keeps a full typed schema per
//! version and migrates by JSON-cloning `vN.Config` into `vN+1.Config`. Here a
//! frozen version stays a YAML document ([`Parsed::Legacy`]):
//! - parsing checks the keys of the main structs (Config, agents, models,
//!   providers, toolsets) against that version's schema ([`keys`], generated
//!   from the Go struct tags), so unknown/removed fields still fail and the
//!   loader's version hints keep working;
//! - each upgrader rewrites the document exactly where Go's `upgradeIfNeeded`
//!   has explicit migration code (v1, v2, v7); the other bumps are pure
//!   clones;
//! - the last step decodes the document leniently into `latest::Config`,
//!   which, like the JSON clone, drops fields the newer schema no longer has.

mod keys;

use serde_yaml::{Mapping, Value};

use crate::error::{Error, Result};
use crate::latest;
use crate::strict;
use crate::versions::{Parsed, Parsers, Upgraders};

/// Struct kinds whose keys are checked on parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ty {
    Config,
    AgentConfig,
    ModelConfig,
    ProviderConfig,
    Toolset,
}

/// Newest frozen version.
const LAST: u32 = 15;

macro_rules! parsers {
    ($($n:literal => $f:ident),* $(,)?) => {
        $(fn $f(d: &[u8]) -> Result<Parsed> { parse_version($n, d) })*
        const PARSERS: &[(u32, crate::versions::ParseFn)] = &[$(($n, $f)),*];
    };
}

parsers!(
    0 => parse_v0, 1 => parse_v1, 2 => parse_v2, 3 => parse_v3, 4 => parse_v4,
    5 => parse_v5, 6 => parse_v6, 7 => parse_v7, 8 => parse_v8, 9 => parse_v9,
    10 => parse_v10, 11 => parse_v11, 12 => parse_v12, 13 => parse_v13,
    14 => parse_v14, 15 => parse_v15,
);

macro_rules! upgraders {
    ($($n:literal => $f:ident),* $(,)?) => {
        $(fn $f(c: Parsed, raw: &[u8]) -> Result<Parsed> { upgrade_to($n, c, raw) })*
        const UPGRADERS: &[crate::versions::UpgradeFn] = &[$($f),*];
    };
}

upgraders!(
    0 => upgrade_v0, 1 => upgrade_v1, 2 => upgrade_v2, 3 => upgrade_v3, 4 => upgrade_v4,
    5 => upgrade_v5, 6 => upgrade_v6, 7 => upgrade_v7, 8 => upgrade_v8, 9 => upgrade_v9,
    10 => upgrade_v10, 11 => upgrade_v11, 12 => upgrade_v12, 13 => upgrade_v13,
    14 => upgrade_v14, 15 => upgrade_v15,
);

/// Go `legacy.Register`: the frozen parsers and their ordered migrations.
/// Pass it to `LoadOptions::with_versions`.
pub fn register(parsers: &mut Parsers, upgraders: &mut Upgraders) {
    for (n, f) in PARSERS {
        parsers.insert(n.to_string(), *f);
    }
    upgraders.extend_from_slice(UPGRADERS);
    upgraders.push(upgrade_to_latest);
}

/// Go `vN.parse`: strict decode of version `n`.
fn parse_version(n: u32, data: &[u8]) -> Result<Parsed> {
    let doc = if strict::is_null_document(data) {
        Value::Mapping(Mapping::new())
    } else {
        strict::parse_document(data).map_err(|e| Error::msg(e.to_string()))?
    };
    check_document(n, &doc)?;
    check_toolset_rules(n, &doc)?;
    Ok(Parsed::Legacy { version: n, doc })
}

fn unknown(path: &str) -> Error {
    Error::msg(strict::unknown_field_message(path))
}

fn check_keys(n: u32, ty: Ty, m: &Mapping, path: &str) -> Result<()> {
    let Some(allowed) = keys::keys(n, ty) else {
        return Ok(());
    };
    for k in m.keys() {
        let Some(k) = k.as_str() else { continue };
        if !allowed.contains(&k) {
            let p = if path.is_empty() { k.to_string() } else { format!("{path}.{k}") };
            return Err(unknown(&p));
        }
    }
    Ok(())
}

fn check_toolsets(n: u32, v: Option<&Value>, path: &str) -> Result<()> {
    if let Some(Value::Sequence(items)) = v {
        for (i, ts) in items.iter().enumerate() {
            if let Value::Mapping(m) = ts {
                check_keys(n, Ty::Toolset, m, &format!("{path}[{i}]"))?;
            }
        }
    }
    Ok(())
}

/// Checks the keys of the main structs. Values whose shape does not match
/// (e.g. a flexible scalar form) are left to the final decode.
fn check_document(n: u32, doc: &Value) -> Result<()> {
    let Value::Mapping(root) = doc else {
        return Err(Error::msg(format!(
            "cannot unmarshal {} into Go value of type v{n}.Config",
            kind(doc)
        )));
    };
    check_keys(n, Ty::Config, root, "")?;
    if let Some(Value::Mapping(agents)) = root.get("agents") {
        for (name, a) in agents {
            if let (Some(name), Value::Mapping(a)) = (name.as_str(), a) {
                let path = format!("agents.{name}");
                check_keys(n, Ty::AgentConfig, a, &path)?;
                check_toolsets(n, a.get("toolsets"), &format!("{path}.toolsets"))?;
            }
        }
    }
    for (section, ty) in [("models", Ty::ModelConfig), ("providers", Ty::ProviderConfig)] {
        if let Some(Value::Mapping(entries)) = root.get(section) {
            for (name, e) in entries {
                if let (Some(name), Value::Mapping(e)) = (name.as_str(), e) {
                    check_keys(n, ty, e, &format!("{section}.{name}"))?;
                }
            }
        }
    }
    if let Some(Value::Mapping(entries)) = root.get("toolsets") {
        for (name, e) in entries {
            if let (Some(name), Value::Mapping(e)) = (name.as_str(), e) {
                check_keys(n, Ty::Toolset, e, &format!("toolsets.{name}"))?;
            }
        }
    }
    Ok(())
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Sequence(_) => "sequence",
        Value::Mapping(_) => "mapping",
        _ => "scalar",
    }
}

/// Version-specific toolset rules from `vN/validate.go` that the latest
/// toolset validation (run after migration) no longer enforces.
fn check_toolset_rules(n: u32, doc: &Value) -> Result<()> {
    if !(2..=5).contains(&n) {
        return Ok(());
    }
    let Some(Value::Mapping(agents)) = doc.get("agents") else {
        return Ok(());
    };
    for a in agents.values() {
        if let Some(Value::Sequence(ts)) = a.get("toolsets") {
            for t in ts {
                let path_empty = t.get("path").and_then(Value::as_str).unwrap_or("").is_empty();
                if t.get("type").and_then(Value::as_str) == Some("memory") && path_empty {
                    return Err(Error::msg("memory toolset requires a path to be set"));
                }
            }
        }
    }
    Ok(())
}

/// Go `vN.upgradeIfNeeded`: upgrades a `v(n-1)` document to `vn`; any other
/// value passes through.
fn upgrade_to(n: u32, c: Parsed, _raw: &[u8]) -> Result<Parsed> {
    let Parsed::Legacy { version, mut doc } = c else {
        return Ok(c);
    };
    if n == 0 || version != n - 1 {
        return Ok(Parsed::Legacy { version, doc });
    }
    if let Value::Mapping(root) = &mut doc {
        match n {
            1 => upgrade_v0_to_v1(root),
            2 => upgrade_v1_to_v2(root)?,
            7 => upgrade_v6_to_v7(root),
            _ => {}
        }
    }
    Ok(Parsed::Legacy { version: n, doc })
}

fn agents_mut(root: &mut Mapping) -> impl Iterator<Item = &mut Mapping> {
    root.get_mut("agents")
        .and_then(Value::as_mapping_mut)
        .into_iter()
        .flat_map(|a| a.values_mut())
        .filter_map(Value::as_mapping_mut)
}

fn toolset(pairs: &[(&str, Value)]) -> Value {
    Value::Mapping(pairs.iter().map(|(k, v)| (Value::from(*k), v.clone())).collect())
}

fn truthy(v: Option<&Value>) -> bool {
    v.and_then(Value::as_bool).unwrap_or(false)
}

/// v1 `upgradeIfNeeded`: `model.type` → `provider`; `todo`/`think`/`memory`
/// agent flags → leading toolsets.
fn upgrade_v0_to_v1(root: &mut Mapping) {
    if let Some(Value::Mapping(models)) = root.get_mut("models") {
        for m in models.values_mut().filter_map(Value::as_mapping_mut) {
            match m.remove("type") {
                Some(t) => {
                    m.insert("provider".into(), t);
                }
                None => {
                    m.remove("provider");
                }
            }
        }
    }
    for agent in agents_mut(root) {
        let mut toolsets = Vec::new();
        // v0 TodoConfig: `todo: true` or `todo: {shared: ...}` (enabled).
        match agent.remove("todo") {
            Some(Value::Bool(true)) => toolsets.push(toolset(&[("type", "todo".into())])),
            Some(Value::Mapping(t)) => {
                let mut pairs = vec![("type", Value::from("todo"))];
                if truthy(t.get("shared")) {
                    pairs.push(("shared", Value::Bool(true)));
                }
                toolsets.push(toolset(&pairs));
            }
            _ => {}
        }
        if truthy(agent.remove("think").as_ref()) {
            toolsets.push(toolset(&[("type", "think".into())]));
        }
        if let Some(Value::Mapping(mem)) = agent.remove("memory") {
            if let Some(path) = mem.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
                toolsets.push(toolset(&[("type", "memory".into()), ("path", path.into())]));
            }
        }
        if toolsets.is_empty() {
            continue;
        }
        if let Some(Value::Sequence(existing)) = agent.remove("toolsets") {
            toolsets.extend(existing);
        }
        agent.insert("toolsets".into(), Value::Sequence(toolsets));
    }
}

fn non_empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Mapping(m)) => !m.is_empty(),
        Some(Value::Sequence(s)) => !s.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// v2 `upgradeIfNeeded`: env settings were removed.
fn upgrade_v1_to_v2(root: &mut Mapping) -> Result<()> {
    if non_empty(root.get("env")) {
        return Err(Error::msg("top-level Env is not supported anymore"));
    }
    if let Some(Value::Mapping(models)) = root.get("models") {
        if models.values().any(|m| non_empty(m.get("env"))) {
            return Err(Error::msg("model Env is not supported anymore"));
        }
    }
    for agent in agents_mut(root) {
        if let Some(Value::Sequence(ts)) = agent.get("toolsets") {
            if ts.iter().any(|t| non_empty(t.get("env_file"))) {
                return Err(Error::msg("toolset Envfiles is not supported anymore"));
            }
        }
    }
    Ok(())
}

/// v7 `upgradeIfNeeded`: agent `rag: [names]` → `{type: rag, ref: name}`
/// toolsets. The top-level `rag` map keeps its flattened YAML form.
fn upgrade_v6_to_v7(root: &mut Mapping) {
    for agent in agents_mut(root) {
        let Some(Value::Sequence(names)) = agent.remove("rag") else {
            continue;
        };
        let mut toolsets = match agent.remove("toolsets") {
            Some(Value::Sequence(s)) => s,
            _ => Vec::new(),
        };
        for name in names {
            toolsets.push(toolset(&[("type", "rag".into()), ("ref", name)]));
        }
        agent.insert("toolsets".into(), Value::Sequence(toolsets));
    }
}

/// Go `upgradeToLatest`: a v15 document becomes `latest::Config`, dropping
/// fields the latest schema no longer has. Like Go's JSON clone, this skips
/// the decode-time validation the latest YAML parser runs.
fn upgrade_to_latest(c: Parsed, _raw: &[u8]) -> Result<Parsed> {
    let Parsed::Legacy { version, doc } = c else {
        return Ok(c);
    };
    if version != LAST {
        return Ok(Parsed::Legacy { version, doc });
    }
    let mut doc = doc;
    if let Value::Mapping(root) = &mut doc {
        // The latest decoder accepts only its own version string.
        root.remove("version");
    }
    let cfg: latest::Config = strict::lenient(|| strict::from_value(doc))
        .map_err(|e| Error::msg(e.to_string()))?;
    // Each frozen version validated its toolsets while decoding; the latest
    // rules carry those forward.
    cfg.validate_decoded()?;
    Ok(Parsed::Latest(Box::new(cfg)))
}

#[cfg(test)]
mod tests;
