//! Port of docker-agent `pkg/acp/configuration.go`: the session
//! configuration surface (`session/set_config_option`, `session/set_mode`,
//! `config_option_update` / `current_mode_update` notifications).
//!
//! Deviations:
//! - The `model` / `thought_level` selectors run on the session's
//!   `ruagent_runtime::runtime::model_switcher::ModelSwitcher` (built from
//!   the team load, Go's `modelcatalog.Config`) instead of runtime trait
//!   methods; `modelAuthenticationError` is not ported, so a failed switch
//!   is reported as invalid params.
//! - Go refuses mutation when the runtime does not implement
//!   `configurationRuntime` or reports `HasActiveWork`. No Rust runtime
//!   exposes background work, so only the turn reservation guards
//!   busy sessions.
//! - The Rust store takes no ctx: a close that cancels a configuration
//!   while `UpdateSession` runs is observed after the store call returns,
//!   and the in-memory session is then left unchanged.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ruagent_config::latest::ModelConfig;
use ruagent_core::Context;
use ruagent_runtime::agent::ModelOverrideSnapshot;
use ruagent_runtime::runtime::model_switcher::ModelSwitcher;
use ruagent_runtime::session::SafetyPolicy;
use serde_json::json;

use crate::agent::{internal_error, Agent, Session};
use crate::sdk::errors::RequestError;
use crate::sdk::types_gen::*;

/// Go `sessionConfiguration` (configuration.go:21-24).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionConfiguration {
    pub options: Vec<SessionConfigOption>,
    pub modes: Option<SessionModeState>,
}

/// The configuration fields of Go's `Session` (agent.go:83-86):
/// `configEnabled` and `lastConfig` (guarded by `commandMu` in Go; the
/// emission holds `command_lock` around it here too).
#[derive(Default)]
pub struct SessionConfigState {
    enabled: AtomicBool,
    last: Mutex<Option<SessionConfiguration>>,
    /// Go `s.rt`'s model switcher + `s.configModels`.
    switcher: Option<Arc<ModelSwitcher>>,
    /// Go `s.modelSelections` (configuration.go:26-39).
    selections: Mutex<HashMap<String, ModelSelection>>,
}

/// Go `modelSelection` (configuration.go:26).
#[derive(Clone)]
struct ModelSelection {
    value: String,
    thinking: String,
    snapshot: ModelOverrideSnapshot,
}

impl SessionConfigState {
    /// An enabled state whose model selectors use `switcher`.
    pub fn with_switcher(switcher: Arc<ModelSwitcher>) -> Self {
        let state = Self::enabled();
        Self {
            switcher: Some(switcher),
            ..state
        }
    }

    /// Go `rememberModelSelection` (configuration.go:32).
    fn remember(&self, name: &str, value: &str, thinking: &str, snapshot: ModelOverrideSnapshot) {
        self.selections.lock().unwrap().insert(
            name.to_string(),
            ModelSelection {
                value: value.to_string(),
                thinking: thinking.to_string(),
                snapshot,
            },
        );
    }

    fn selection(&self, name: &str) -> Option<ModelSelection> {
        self.selections.lock().unwrap().get(name).cloned()
    }

    pub(crate) fn switcher(&self) -> Option<&Arc<ModelSwitcher>> {
        self.switcher.as_ref()
    }

    /// Go agent.go:705-709: a restored override is remembered as the
    /// configured choice when it names one.
    pub(crate) fn remember_restored(
        &self,
        name: &str,
        model_ref: &str,
        snapshot: ModelOverrideSnapshot,
    ) {
        let configured = self
            .switcher
            .as_ref()
            .is_some_and(|s| s.config().models.contains_key(model_ref));
        let value = if configured {
            format!("model:{model_ref}")
        } else {
            "current".to_string()
        };
        self.remember(name, &value, "", snapshot);
    }

    /// Go `acpSess.configEnabled = true` (agent.go:456): sessions built by
    /// `newRuntime` advertise configuration; test literals do not.
    pub fn enabled() -> Self {
        let state = Self::default();
        state.enabled.store(true, Ordering::Release);
        state
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Go resume.go:95-97 `s.lastConfig = nil`: the reconnected client gets
    /// a fresh snapshot, so the next emission is unconditional.
    pub(crate) fn reset_last(&self) {
        *self.last.lock().unwrap() = None;
    }
}

/// Go `safetyModes` (configuration.go:46-54).
pub fn safety_modes() -> Vec<SessionMode> {
    let mode = |id: &str, name: &str, description: &str| SessionMode {
        meta: None,
        description: Some(description.to_string()),
        id: id.to_string(),
        name: name.to_string(),
    };
    vec![
        mode(
            "default",
            "Default",
            "Read-only annotated tools auto-approve; other calls ask.",
        ),
        mode(
            "strict",
            "Strict",
            "Ask for every tool call unless an explicit rule permits it.",
        ),
        mode(
            "balanced",
            "Balanced",
            "Auto-approve classifier-safe calls; ask otherwise.",
        ),
        mode(
            "restricted",
            "Restricted",
            "Auto-approve classifier-safe calls; deny otherwise unless rules override.",
        ),
        mode(
            "autonomous",
            "Autonomous",
            "Auto-approve tools except deny/session-ask rules, tool guards, and preempt_yolo hooks.",
        ),
    ]
}

/// Go `selectOption` (configuration.go:56-59).
pub fn select_option(
    id: &str,
    name: &str,
    category: SessionConfigOptionCategory,
    current: &str,
    values: Vec<SessionConfigSelectOption>,
) -> SessionConfigOption {
    SessionConfigOption::Select(SessionConfigOptionSelect {
        meta: None,
        category: Some(category),
        current_value: current.to_string(),
        description: None,
        id: id.to_string(),
        name: name.to_string(),
        options: SessionConfigSelectOptions::Ungrouped(values),
        r#type: "select".to_string(),
    })
}

/// Go `selectableConfiguredModel` (configuration.go:345): runtime switching
/// supports a flat alloy, not nested alloy references.
pub fn selectable_configured_model(
    cfg: &ModelConfig,
    models: &BTreeMap<String, ModelConfig>,
) -> bool {
    if !cfg.provider.is_empty() || !cfg.model.contains(',') {
        return true;
    }
    !cfg.model.split(',').any(|r| {
        models
            .get(r.trim())
            .is_some_and(|nested| nested.provider.is_empty() && nested.model.contains(','))
    })
}

fn select_choice(value: &str, name: &str) -> SessionConfigSelectOption {
    SessionConfigSelectOption {
        meta: None,
        description: None,
        name: name.to_string(),
        value: value.to_string(),
    }
}

fn invalid_params(msg: &str) -> RequestError {
    RequestError::invalid_params(Some(json!(msg)))
}

impl Session {
    /// Go `(*Session).configuration` (configuration.go:62-136): local
    /// state only — the tool-safety mode (module docs for the model
    /// selectors).
    pub fn configuration(&self, ctx: &Context) -> SessionConfiguration {
        if !self.config.is_enabled() {
            return SessionConfiguration::default();
        }
        let modes = safety_modes();
        let mut current = self
            .shared_session
            .read()
            .unwrap()
            .get_safety_policy()
            .as_str()
            .to_string();
        if current.is_empty() {
            current = "default".to_string();
        }
        let values = modes
            .iter()
            .map(|mode| SessionConfigSelectOption {
                meta: None,
                description: mode.description.clone(),
                name: mode.name.clone(),
                value: mode.id.clone(),
            })
            .collect();
        let mut state = SessionConfiguration {
            options: vec![select_option(
                "mode",
                "Docker Agent tool safety",
                SessionConfigOptionCategory::mode(),
                &current,
                values,
            )],
            modes: Some(SessionModeState {
                meta: None,
                available_modes: modes,
                current_mode_id: current,
            }),
        };
        self.model_selectors(ctx, &mut state);
        state
    }

    /// The `model` and `thought_level` selectors (configuration.go:79-135).
    fn model_selectors(&self, ctx: &Context, state: &mut SessionConfiguration) {
        let (Some(switcher), Some(rt), Some(team)) = (
            self.config.switcher(),
            self.runtime.as_ref(),
            self.team.as_ref(),
        ) else {
            return;
        };
        let name = rt.current_agent_name(ctx);
        let Ok(selected) = team.agent(&name) else {
            return;
        };
        if selected.has_harness() {
            return;
        }
        let models = &switcher.config().models;
        let mut model_value = "default".to_string();
        if selected.has_model_override() {
            model_value = "current".to_string();
            if let Some(configs) = switcher.effective_configs(&name) {
                if let [cfg] = configs.as_slice() {
                    if !cfg.name.is_empty() && models.contains_key(&cfg.name) {
                        model_value = format!("model:{}", cfg.name);
                    }
                }
            }
        }
        let current_snapshot = selected.snapshot_model_override();
        let tracked = self
            .config
            .selection(&name)
            .filter(|sel| sel.snapshot.ptr_eq(&current_snapshot));
        if let Some(sel) = &tracked {
            model_value = sel.value.clone();
        }
        let mut choices = vec![select_choice("default", "Agent default")];
        for (key, cfg) in models {
            if selectable_configured_model(cfg, models) {
                choices.push(select_choice(&format!("model:{key}"), key));
            }
        }
        if !choices.iter().any(|c| c.value == model_value) {
            model_value = "current".to_string();
        }
        if model_value == "current" {
            choices.push(select_choice(
                "current",
                "Current runtime model (not a configured choice)",
            ));
        }
        state.options.push(select_option(
            "model",
            &format!("Model · {name}"),
            SessionConfigOptionCategory::model(),
            &model_value,
            choices,
        ));
        if model_value == "current" {
            return;
        }
        let (levels, mut level) = switcher.agent_thinking_configuration(&name);
        if levels.is_empty() {
            return;
        }
        let mut choices = vec![select_choice("default", "Configured/default budget")];
        for l in &levels {
            choices.push(select_choice(l.as_str(), l.as_str()));
        }
        if let Some(sel) = tracked.filter(|sel| !sel.thinking.is_empty()) {
            level = ruagent_support::effort::parse(&sel.thinking);
        }
        let current = match level {
            Some(l) if levels.contains(&l) => l.as_str().to_string(),
            _ => "default".to_string(),
        };
        state.options.push(select_option(
            "thought_level",
            &format!("Reasoning · {name}"),
            SessionConfigOptionCategory::thought_level(),
            &current,
            choices,
        ));
    }
}

impl Agent {
    /// Go `(*Agent).refreshConfiguration` (configuration.go:138-147).
    pub(crate) async fn refresh_configuration(&self, ctx: &Context, s: &Session) {
        if !s.config.is_enabled() || self.connection_opt().is_none() {
            return;
        }
        if let Err(err) = self.emit_configuration(ctx, s, s.configuration(ctx)).await {
            tracing::debug!(%err, "Failed to emit session configuration");
        }
    }

    /// Go `(*Agent).emitConfiguration` (configuration.go:149-167): send the
    /// options (and the mode when it changed) unless nothing changed since
    /// the last emission.
    pub(crate) async fn emit_configuration(
        &self,
        ctx: &Context,
        s: &Session,
        state: SessionConfiguration,
    ) -> Result<(), RequestError> {
        let _guard = s.command_lock.lock().await;
        let last = s.config.last.lock().unwrap().clone();
        if last.as_ref() == Some(&state) {
            return Ok(());
        }
        if self.connection_opt().is_some() {
            self.send_update(
                ctx,
                &s.id,
                SessionUpdate::ConfigOptionUpdate(SessionConfigOptionUpdate {
                    meta: None,
                    config_options: state.options.clone(),
                    session_update: "config_option_update".to_string(),
                }),
            )
            .await?;
            let mode =
                |c: &SessionConfiguration| c.modes.as_ref().map(|m| m.current_mode_id.clone());
            if last.as_ref().is_none_or(|last| mode(last) != mode(&state)) {
                self.send_update(
                    ctx,
                    &s.id,
                    SessionUpdate::CurrentModeUpdate(SessionCurrentModeUpdate {
                        meta: None,
                        current_mode_id: mode(&state).unwrap_or_default(),
                        session_update: "current_mode_update".to_string(),
                    }),
                )
                .await?;
            }
        }
        *s.config.last.lock().unwrap() = Some(state);
        Ok(())
    }

    /// Go `(*Agent).SetSessionConfigOption` (configuration.go:170-184):
    /// select values only.
    pub(crate) async fn set_session_config_option_rpc(
        &self,
        ctx: Context,
        params: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        let SetSessionConfigOptionRequest::ValueId(p) = params else {
            return Err(invalid_params("a select value is required"));
        };
        let state = self
            .set_configuration(&ctx, &p.session_id, &p.config_id, &p.value)
            .await?;
        Ok(SetSessionConfigOptionResponse {
            meta: None,
            config_options: state.options,
        })
    }

    /// Go `(*Agent).SetSessionMode` (configuration.go:186-191).
    pub(crate) async fn set_session_mode_rpc(
        &self,
        ctx: Context,
        params: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        self.set_configuration(&ctx, &params.session_id, "mode", &params.mode_id)
            .await?;
        Ok(SetSessionModeResponse { meta: None })
    }

    /// Go `(*Agent).setConfiguration` (configuration.go:193-342).
    async fn set_configuration(
        &self,
        ctx: &Context,
        sid: &str,
        id: &str,
        value: &str,
    ) -> Result<SessionConfiguration, RequestError> {
        if sid.is_empty() || id.is_empty() || value.is_empty() {
            return Err(invalid_params("sessionId, configId and value are required"));
        }
        let (ctx, _op) = self.start_operation(ctx, sid);
        let ctx = &ctx;
        self.begin_session_construction(ctx, sid)?;
        let Some(s) = self.get_session(sid) else {
            return Err(crate::outcome::session_not_found(sid));
        };
        let _reservation = self.reserve_configuration(ctx, &s)?;

        let state = s.configuration(ctx);
        let option = state.options.iter().find_map(|candidate| match candidate {
            SessionConfigOption::Select(select) if select.id == id => Some(select),
            _ => None,
        });
        let known = option.is_some_and(|option| match &option.options {
            SessionConfigSelectOptions::Ungrouped(values) => {
                values.iter().any(|choice| choice.value == value)
            }
            SessionConfigSelectOptions::Grouped(_) => false,
        });
        let Some(option) = option.filter(|_| known) else {
            return Err(invalid_params("unknown configuration option or value"));
        };
        if ctx.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        if option.current_value != value || value == "default" || id == "model" {
            match id {
                "mode" => {
                    let policy = if value == "default" {
                        SafetyPolicy::Legacy
                    } else {
                        SafetyPolicy::parse(value)
                    };
                    let mut staged = s.shared_session.read().unwrap().clone();
                    staged.set_safety_policy(policy);
                    self.session_store
                        .update_session(&staged)
                        .await
                        .map_err(|e| internal_error(&format!("persisting safety mode: {e}")))?;
                    if ctx.is_cancelled() {
                        return Err(crate::prompt::cancel_error());
                    }
                    s.shared_session.write().unwrap().set_safety_policy(policy);
                }
                "model" | "thought_level" => {
                    if !(id == "model" && value == "current") {
                        self.apply_model_choice(ctx, &s, &state, option, id, value)
                            .await?;
                    }
                }
                _ => return Err(internal_error("unsupported configuration")),
            }
        }
        let state = s.configuration(ctx);
        self.emit_configuration(ctx, &s, state.clone()).await?;
        Ok(state)
    }
}

impl Agent {
    /// The `model` / `thought_level` branch of Go `setConfiguration`
    /// (configuration.go:262-334): switch, roll back on cancellation or
    /// persistence failure, persist model choices, remember the selection.
    async fn apply_model_choice(
        &self,
        ctx: &Context,
        s: &Session,
        state: &SessionConfiguration,
        option: &SessionConfigOptionSelect,
        id: &str,
        value: &str,
    ) -> Result<(), RequestError> {
        let (Some(switcher), Some(rt), Some(team)) =
            (s.config.switcher(), s.runtime.as_ref(), s.team.as_ref())
        else {
            return Err(internal_error("unsupported configuration"));
        };
        let name = rt.current_agent_name(ctx);
        let selected = team
            .agent(&name)
            .map_err(|e| internal_error(&e.to_string()))?;
        let previous = selected.snapshot_model_override();
        let current_model = |state: &SessionConfiguration| {
            state.options.iter().find_map(|o| match o {
                SessionConfigOption::Select(sel) if sel.id == "model" => {
                    Some(sel.current_value.clone())
                }
                _ => None,
            })
        };
        let mut model_ref = String::new();
        let mut model_changed = false;
        let result = if id == "model" {
            model_ref = value.strip_prefix("model:").unwrap_or(value).to_string();
            if value == "default" {
                model_ref.clear();
            }
            if option.current_value != value || value == "default" {
                model_changed = true;
                switcher
                    .set_agent_model(ctx, &name, &model_ref)
                    .await
                    .map(|_| ())
            } else {
                Ok(())
            }
        } else if value == "default" {
            if let Some(current) = current_model(state) {
                if let Some(r) = current.strip_prefix("model:") {
                    model_ref = r.to_string();
                }
            }
            switcher
                .set_agent_model(ctx, &name, &model_ref)
                .await
                .map(|_| ())
        } else {
            match ruagent_support::effort::parse(value) {
                Some(level) => switcher
                    .set_agent_thinking_level(ctx, &name, level)
                    .await
                    .map(|_| ()),
                None => Err(ruagent_core::Error::Other(anyhow::anyhow!(
                    "unknown thinking level {value:?}"
                ))),
            }
        };
        if let Err(err) = result {
            if !model_ref.is_empty() {
                if let Some(auth_err) = self
                    .model_authentication_error(ctx, switcher, &model_ref)
                    .await
                {
                    return Err(auth_err);
                }
            }
            return Err(invalid_params(&err.to_string()));
        }
        let applied = selected.snapshot_model_override();
        let rollback = || selected.restore_model_override(&previous, &applied);
        if ctx.is_cancelled() {
            rollback();
            return Err(crate::prompt::cancel_error());
        }
        if id == "model" {
            let mut staged = s.shared_session.read().unwrap().clone();
            staged.set_agent_model_override(&name, &model_ref);
            if let Err(err) = self.session_store.update_session(&staged).await {
                rollback();
                return Err(internal_error(&format!(
                    "persisting model selection: {err}"
                )));
            }
            s.shared_session
                .write()
                .unwrap()
                .set_agent_model_override(&name, &model_ref);
        }
        let selected_value = if id == "thought_level" {
            current_model(state).unwrap_or_else(|| value.to_string())
        } else {
            value.to_string()
        };
        let mut thinking = if id == "thought_level" && value != "default" {
            value.to_string()
        } else {
            String::new()
        };
        if id == "model" && !model_changed {
            if let Some(prev) = s.config.selection(&name) {
                if prev.snapshot.ptr_eq(&applied) {
                    thinking = prev.thinking;
                }
            }
        }
        s.config
            .remember(&name, &selected_value, &thinking, applied);
        Ok(())
    }
}

/// Go's `reserveReconnect(ctx, s, true)` + `defer s.finishLoading()`
/// (configuration.go:213-216): the turn permit and the loading flag held
/// for the mutation, so prompts and reconnects refuse meanwhile.
pub(crate) struct ConfigurationReservation {
    session: Arc<Session>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl ConfigurationReservation {
    pub(crate) fn new(session: Arc<Session>, permit: tokio::sync::OwnedSemaphorePermit) -> Self {
        Self {
            session,
            _permit: permit,
        }
    }
}

impl Drop for ConfigurationReservation {
    fn drop(&mut self) {
        self.session.loading.store(false, Ordering::Release);
    }
}
