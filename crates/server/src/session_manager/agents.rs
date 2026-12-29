//! Port of docker-agent `pkg/server/session_manager.go`'s agent-source and
//! model-picker methods: `sourceLoadError` (:2143), `LoadAgentConfig`
//! (:2184), `GetAgentToolCount` (:2342), `AvailableSessionModels` (:2490)
//! and `SetSessionAgentModel` (:2532), plus server.go's `agentsAPIEntry`
//! (:241).

use std::sync::atomic::Ordering;

use anyhow::anyhow;
use ruagent_config::latest::Config;
use ruagent_configload::config::{load, LoadOptions};
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::modelcatalog::{decorate_model_choices, ModelChoice};

use super::{err_session_not_running, SessionError, SessionManager};
use crate::api::Agent;

fn sentinel(kind: SessionError, text: String) -> Error {
    Error::Other(anyhow::Error::new(kind).context(text))
}

/// Go `agentsAPIEntry` (server.go:241): the `/api/agents` listing entry —
/// the `root` agent when declared, else the first; `None` for agent-less
/// configs (checked before any agent access).
pub(crate) fn agents_api_entry(name: &str, cfg: &Config) -> Option<Agent> {
    let first = cfg.agents.0.first()?;
    let default_agent = cfg.agents.lookup("root").unwrap_or(first);
    let mut commands: Vec<String> = default_agent.commands.0.keys().cloned().collect();
    commands.sort();
    Some(Agent {
        name: name.to_string(),
        description: default_agent.description.clone(),
        multi: cfg.agents.0.len() > 1,
        commands,
    })
}

impl SessionManager {
    /// Go `sourceLoadError` (session_manager.go:2143): a remote fetch
    /// failure is `ErrAgentSourceUnavailable` (502); cancellation passes
    /// through; anything else is a plain load error.
    pub(crate) fn source_load_error(
        &self,
        agent_filename: &str,
        err: ruagent_configload::error::Error,
    ) -> Error {
        // The refreshing source loader re-renders cached errors as text
        // (`configload::Error` is not Clone), so the sentinel is also
        // matched by its message.
        if err.is_source_fetch_failed()
            || err
                .to_string()
                .contains(ruagent_configload::error::ERR_SOURCE_FETCH_FAILED)
        {
            return sentinel(
                SessionError::AgentSourceUnavailable,
                format!(
                    "{}: load {agent_filename:?}: {err}",
                    SessionError::AgentSourceUnavailable
                ),
            );
        }
        Error::Other(anyhow!("load {agent_filename:?}: {err}"))
    }

    /// Go `LoadAgentConfig` (session_manager.go:2184): loads through the
    /// same source-resolution boundary as agent execution, with the legacy
    /// config versions enabled.
    pub async fn load_agent_config(&self, ctx: &Context, agent_filename: &str) -> Result<Config> {
        let source = self.resolve_source(agent_filename)?;
        load(
            ctx,
            source.as_ref(),
            LoadOptions::new().with_versions(Some(ruagent_config::legacy::register)),
        )
        .await
        .map_err(|e| self.source_load_error(agent_filename, e))
    }

    /// Go `GetAgentToolCount` (session_manager.go:2342): loads the team,
    /// counts the selected agent's tools, then stops the toolsets.
    pub async fn get_agent_tool_count(
        &self,
        ctx: &Context,
        agent_filename: &str,
        agent_name: &str,
    ) -> Result<usize> {
        self.resolve_source(agent_filename)?;
        let loader = self.team_loader.as_ref().ok_or_else(|| {
            Error::Other(anyhow!(
                "load {agent_filename:?}: team loader not wired for this session manager"
            ))
        })?;
        let team = loader
            .load_with_config(ctx, agent_filename, &self.run_config, None)
            .await?
            .team;
        let counted = async {
            let agent = team.agent_or_default(agent_name)?;
            let tools = agent
                .tools(ctx)
                .await
                .map_err(|e| Error::Other(anyhow!("failed to get tools: {e}")))?;
            Ok(tools.len())
        }
        .await;
        if let Err(e) = team.stop_tool_sets(ctx).await {
            tracing::error!(error = %e, "Failed to stop tool sets");
        }
        counted
    }

    /// Go `AvailableSessionModels` (session_manager.go:2490): the picker
    /// choices for the session's current agent, decorated with the active
    /// override and the session's custom-model history.
    pub async fn available_session_models(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<(String, String, Vec<ModelChoice>)> {
        let rs = self
            .runtime_sessions
            .load(session_id)
            .ok_or_else(err_session_not_running)?;
        if !rs.runtime.supports_model_switching() {
            return Err(Error::Other(
                SessionError::ModelSwitchingNotSupported.into(),
            ));
        }
        let agent_name = rs.runtime.current_agent_name(ctx);
        if rs.deleting.load(Ordering::Acquire) {
            return Err(err_session_not_running());
        }
        let (current, custom_refs) = {
            let _model_switch = rs.model_switch.lock().await;
            match rs.session_handle() {
                Some(sess) => {
                    let (overrides, refs) = sess
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .model_state_snapshot();
                    (
                        overrides.get(&agent_name).cloned().unwrap_or_default(),
                        refs,
                    )
                }
                None => (String::new(), Vec::new()),
            }
        };
        let choices =
            decorate_model_choices(&rs.runtime.available_models(ctx), &current, &custom_refs);
        Ok((agent_name, current, choices))
    }

    /// Go `SetSessionAgentModel` (session_manager.go:2532): applies and
    /// persists a model override for the current agent ("" clears it); a
    /// failed persist or a session deleted mid-switch rolls the runtime
    /// back.
    pub async fn set_session_agent_model(
        &self,
        ctx: &Context,
        session_id: &str,
        model_ref: &str,
    ) -> Result<(String, String)> {
        let rs = self
            .runtime_sessions
            .load(session_id)
            .ok_or_else(err_session_not_running)?;
        if !rs.runtime.supports_model_switching() {
            return Err(Error::Other(
                SessionError::ModelSwitchingNotSupported.into(),
            ));
        }
        let _model_switch = rs.model_switch.lock().await;
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !self.runtime_active(session_id, &rs) {
            return Err(err_session_not_running());
        }
        let agent_name = rs.runtime.current_agent_name(ctx);
        let sess = rs.session_handle();
        let prev = sess.as_ref().and_then(|s| {
            s.read()
                .unwrap_or_else(|e| e.into_inner())
                .agent_model_override(&agent_name)
                .map(str::to_string)
        });
        rs.runtime.set_agent_model(ctx, &agent_name, model_ref)?;
        let Some(sess) = sess else {
            return Ok((agent_name, model_ref.to_string()));
        };
        let rollback = |ctx: &Context| {
            let target = prev.clone().unwrap_or_default();
            if let Err(e) = rs.runtime.set_agent_model(ctx, &agent_name, &target) {
                tracing::error!(session_id, agent = %agent_name, error = %e,
                    "Failed to roll back runtime model override");
            }
        };
        if ctx.is_cancelled() {
            rollback(&ctx.without_cancel());
            return Err(Error::Cancelled);
        }
        if !self.runtime_active(session_id, &rs) {
            rollback(&ctx.without_cancel());
            return Err(err_session_not_running());
        }
        // Persist a complete snapshot so the switch cannot drop messages
        // added since the runtime attached.
        let mut updated = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
        updated.set_agent_model_override(&agent_name, model_ref);
        if let Err(e) = self.session_store.update_session(&updated).await {
            rollback(ctx);
            return Err(Error::Other(anyhow!(
                "failed to persist model override: {e}"
            )));
        }
        sess.write()
            .unwrap_or_else(|e| e.into_inner())
            .set_agent_model_override(&agent_name, model_ref);
        Ok((agent_name, model_ref.to_string()))
    }
}
