//! config → model contract. Go shares one `latest.ModelConfig` between config and
//! the provider factory; `ruagent_model::config` must re-export the config crate's
//! type, and every `models:` entry of the docker-agent examples must survive JSON
//! and YAML roundtrips without losing or renaming a field.

use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use ruagent_config::latest::Config;
use ruagent_model::config::ModelConfig as ModelMirror;
use serde_json::Value;

fn examples() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/examples");
    let mut v: Vec<_> = fs::read_dir(dir)
        .expect("testdata/examples")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
        .collect();
    v.sort();
    v
}

fn parse(path: &Path) -> Result<Config, String> {
    let mut val: serde_yaml::Value =
        serde_yaml::from_str(&fs::read_to_string(path).unwrap()).map_err(|e| e.to_string())?;
    val.apply_merge().map_err(|e| e.to_string())?;
    serde_yaml::from_value(val).map_err(|e| e.to_string())
}

#[test]
fn fixtures_present() {
    assert!(
        examples().len() >= 100,
        "expected the copied docker-agent examples"
    );
}

#[test]
fn every_example_parses_as_latest_config() {
    let failures: Vec<_> = examples()
        .iter()
        .filter_map(|p| {
            parse(p)
                .err()
                .map(|e| format!("{}: {e}", p.file_name().unwrap().to_string_lossy()))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} examples failed to parse:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The model crate must use the config crate's type itself, not a drifting copy.
#[test]
fn model_config_is_the_config_crate_type() {
    fn same(m: ruagent_config::latest::ModelConfig) -> ModelMirror {
        m
    }
    let _ = same(Default::default());
}

/// JSON (API/session wire) and YAML (agent files) roundtrips must be lossless:
/// value → text → value is identity, and text → value → text is stable.
#[test]
fn model_configs_roundtrip_losslessly() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for p in examples() {
        let Ok(cfg) = parse(&p) else { continue };
        let file = p.file_name().unwrap().to_string_lossy().into_owned();
        for (name, m) in &cfg.models {
            checked += 1;
            let json = serde_json::to_value(m).unwrap();
            match serde_json::from_value::<ModelMirror>(json.clone()) {
                Err(e) => failures.push(format!("{file}#{name}: JSON rejected on read-back: {e}")),
                Ok(back) => {
                    let json2 = serde_json::to_value(&back).unwrap();
                    if json2 != json {
                        failures.push(format!("{file}#{name}: JSON {}", diff(&json, &json2)));
                    } else if &back != m {
                        failures.push(format!("{file}#{name}: JSON value differs after read-back"));
                    }
                }
            }
            let yaml = serde_yaml::to_string(m).unwrap();
            match serde_yaml::from_str::<ModelMirror>(&yaml) {
                Err(e) => failures.push(format!("{file}#{name}: YAML rejected on read-back: {e}")),
                Ok(back) if &back != m => {
                    failures.push(format!("{file}#{name}: YAML value differs after read-back"))
                }
                Ok(_) => {}
            }
        }
    }
    assert!(checked > 100, "only {checked} model entries checked");
    assert!(
        failures.is_empty(),
        "{} model entries differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Top-level keys that were dropped, added or changed by the mirror.
fn diff(a: &Value, b: &Value) -> String {
    let (Value::Object(a), Value::Object(b)) = (a, b) else {
        return format!("{a} != {b}");
    };
    let mut out = Vec::new();
    for (k, v) in a {
        match b.get(k) {
            None => out.push(format!("dropped `{k}`")),
            Some(w) if w != v => out.push(format!("changed `{k}`: {v} -> {w}")),
            _ => {}
        }
    }
    out.extend(
        b.keys()
            .filter(|k| !a.contains_key(*k))
            .map(|k| format!("added `{k}`")),
    );
    out.join(", ")
}

#[test]
fn empty_and_minimal_models_agree() {
    let cfg: Config =
        serde_yaml::from_str("models:\n  m:\n    provider: openai\n    model: gpt-5-mini\n")
            .unwrap();
    let mirror: ModelMirror =
        serde_json::from_value(serde_json::to_value(&cfg.models["m"]).unwrap()).unwrap();
    assert_eq!(
        (mirror.provider.as_str(), mirror.model.as_str()),
        ("openai", "gpt-5-mini")
    );
    // `name` is serde(skip) on both sides: populated from the map key by teamloader.
    assert_eq!(mirror.name, "");
}
