//! Port of `main.go` `parseConfigJS` / `listAgentsJS` and `bridge.go`
//! `configToMap`: config parsing (any version → latest) for the page.

use ruagent_config::latest::Config;
use ruagent_configload::config::source::new_bytes_source;
use ruagent_configload::config::{load, LoadOptions};
use ruagent_core::Context;
use serde_json::{json, Map, Value};

/// Go `configToMap`.
pub fn config_to_map(cfg: &Config) -> Value {
    let agents: Vec<Value> = cfg
        .agents
        .0
        .iter()
        .map(|a| {
            json!({
                "name": a.name,
                "description": a.description,
                "model": a.model,
                "instruction": a.instruction,
                "sub_agents": a.sub_agents,
                "handoffs": a.handoffs,
                "add_date": a.add_date,
                "add_env_info": a.add_environment_info,
            })
        })
        .collect();
    let models: Map<String, Value> = cfg
        .models
        .iter()
        .map(|(k, m)| {
            (
                k.clone(),
                json!({"provider": m.provider, "model": m.model, "base_url": m.base_url}),
            )
        })
        .collect();
    json!({"version": cfg.version, "agents": agents, "models": models})
}

/// Go `config.Load(..., NewBytesSource("config.yaml", yaml), WithVersions(configVersions))`.
async fn load_yaml(yaml: &str) -> Result<Config, String> {
    let source = new_bytes_source("config.yaml", yaml.as_bytes().to_vec());
    let opts = LoadOptions::new().with_versions(Some(ruagent_config::legacy::register));
    load(&Context::background(), source.as_ref(), opts)
        .await
        .map_err(|e| e.to_string())
}

/// Go `parseConfigJS`: `{version, agents, models}` or `parseConfig: <err>`.
pub async fn parse_config(yaml: &str) -> Result<Value, String> {
    load_yaml(yaml)
        .await
        .map(|c| config_to_map(&c))
        .map_err(|e| format!("parseConfig: {e}"))
}

/// Go `listAgentsJS`: `[{name, model, description, instruction}]`.
pub async fn list_agents(yaml: &str) -> Result<Value, String> {
    let cfg = load_yaml(yaml)
        .await
        .map_err(|e| format!("listAgents: {e}"))?;
    Ok(Value::Array(
        cfg.agents
            .0
            .iter()
            .map(|a| json!({"name": a.name, "model": a.model, "description": a.description, "instruction": a.instruction}))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const YAML: &str = "agents:\n  root:\n    model: openai/gpt-4o\n    description: d\n    instruction: i\n    sub_agents: [helper]\n    add_date: true\n  helper:\n    model: fast\n    instruction: h\nmodels:\n  fast:\n    provider: openai\n    model: gpt-4o-mini\n    base_url: http://x\n";

    #[tokio::test]
    async fn parse_config_maps_agents_and_models() {
        let v = parse_config(YAML).await.unwrap();
        assert_eq!(v["agents"][0]["name"], "root");
        assert_eq!(v["agents"][0]["sub_agents"], json!(["helper"]));
        assert_eq!(v["agents"][0]["add_date"], true);
        assert_eq!(v["agents"][0]["add_env_info"], false);
        assert_eq!(
            v["models"]["fast"],
            json!({"provider": "openai", "model": "gpt-4o-mini", "base_url": "http://x"})
        );
    }

    #[tokio::test]
    async fn list_agents_keeps_declaration_order() {
        let v = list_agents(YAML).await.unwrap();
        let names: Vec<&str> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["root", "helper"]);
        assert_eq!(
            v[1],
            json!({"name": "helper", "model": "fast", "description": "", "instruction": "h"})
        );
    }

    #[tokio::test]
    async fn errors_are_prefixed() {
        let bad = "agents: [";
        assert!(parse_config(bad)
            .await
            .unwrap_err()
            .starts_with("parseConfig: "));
        assert!(list_agents(bad)
            .await
            .unwrap_err()
            .starts_with("listAgents: "));
    }

    #[tokio::test]
    async fn legacy_versions_are_upgraded() {
        let v = parse_config(
            "version: \"2\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: hi\n",
        )
        .await
        .unwrap();
        assert_eq!(v["agents"][0]["model"], "openai/gpt-4o");
    }
}
