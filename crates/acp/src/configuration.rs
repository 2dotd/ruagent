//! Port of docker-agent `pkg/acp/configuration.go`: the session
//! configuration surface (`session/set_config_option`, `session/set_mode`,
//! `config_option_update` / `current_mode_update` notifications).
//!
//! Deviations:
//! - Only the tool-safety `mode` selector is exposed. Go adds the `model`
//!   and `thought_level` selectors when the runtime supports model
//!   switching; the Rust `LocalRuntime` does not (`supports_model_switching`
//!   is false, and it has no `SetAgentThinkingLevel` /
//!   `AgentThinkingConfiguration`), so those selectors and their mutation
//!   branches are not ported (docs/port/acp.md, blocked on runtime).
//! - Go refuses mutation when the runtime does not implement
//!   `configurationRuntime` or reports `HasActiveWork`. No Rust runtime
//!   exposes background work, so only the turn reservation guards
//!   busy sessions.
//! - The Rust store takes no ctx: a close that cancels a configuration
//!   while `UpdateSession` runs is observed after the store call returns,
//!   and the in-memory session is then left unchanged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ruagent_core::Context;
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
}

impl SessionConfigState {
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

fn invalid_params(msg: &str) -> RequestError {
    RequestError::invalid_params(Some(json!(msg)))
}

impl Session {
    /// Go `(*Session).configuration` (configuration.go:62-136): local
    /// state only — the tool-safety mode (module docs for the model
    /// selectors).
    pub fn configuration(&self, _ctx: &Context) -> SessionConfiguration {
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
        SessionConfiguration {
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
        }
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
                _ => return Err(internal_error("unsupported configuration")),
            }
        }
        let state = s.configuration(ctx);
        self.emit_configuration(ctx, &s, state.clone()).await?;
        Ok(state)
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
