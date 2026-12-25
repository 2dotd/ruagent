//! Port of `pkg/evaluation/judge_container.go`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ruagent_config::latest::ProviderConfig;
use serde::Serialize;

use super::error::{Error, Result};
use super::eval::Runner;
use super::judge_factory::JUDGE_TYPE_EVALUATOR;

#[derive(Serialize)]
struct StagedConfig {
    providers: BTreeMap<String, ProviderConfig>,
}

impl Runner {
    /// Go `stageJudgeProvider`: writes only the connection defaults (provider,
    /// base URL, token key name) a host-side named judge needs to load in the
    /// container. Returns the staged config directory, if any.
    pub(crate) fn stage_judge_provider(&self) -> Result<Option<PathBuf>> {
        if self.config.judge_type != JUDGE_TYPE_EVALUATOR {
            return Ok(None);
        }
        let Some(agent) = &self.agent_config else {
            return Ok(None);
        };
        let Some(def) = agent.evaluators.get(&self.config.judge_model) else {
            return Ok(None);
        };
        if agent.providers.contains_key(&def.provider) {
            return Ok(None);
        }
        let Some(global) = self.run_config.providers.get(&def.provider) else {
            return Ok(None);
        };
        let resolved = def
            .resolve(&BTreeMap::from([(def.provider.clone(), global.clone())]))
            .map_err(|e| Error::msg(e).wrap("resolving container judge provider"))?;
        let staged = StagedConfig {
            providers: BTreeMap::from([(
                def.provider.clone(),
                ProviderConfig {
                    provider: resolved.provider,
                    base_url: resolved.base_url,
                    token_key: resolved.token_key,
                    ..Default::default()
                },
            )]),
        };
        let data = serde_yaml::to_string(&staged)
            .map_err(|e| Error::msg(e.to_string()).wrap("encoding container judge provider"))?;
        let dir = tempfile::Builder::new()
            .prefix("docker-agent-eval-judge-")
            .tempdir()
            .map_err(|e| Error::from(e).wrap("creating container judge config directory"))?
            .keep();
        if let Err(e) =
            ruagent_support::atomicfile::write(dir.join("config.yaml"), data.as_bytes(), 0o600)
        {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(Error::from(e).wrap("writing container judge provider"));
        }
        Ok(Some(dir))
    }
}
