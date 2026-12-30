//! Port of docker-agent `pkg/runtime/startup_info.go`: the AgentInfo /
//! TeamInfo / ToolsetInfo the runtime emits before (or without) a run, with
//! toolsets reported progressively as they start.
//!
//! Deviation: `AgentInfo` carries no execution capabilities, compaction model
//! or primary limit yet; the capped context limit is reported.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::provider::ModelId;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::start_coordinator::StartOutcomeKind;

use super::event::{Event, EventSink};
use super::local::{DEFAULT_TOOL_LIST_TIMEOUT, LocalRuntime};
use crate::agent::Agent;

/// Go `listToolsWithTimeout`: a blocked `tools()` is abandoned.
pub async fn list_tools_with_timeout(
    ctx: &Context,
    ts: &Arc<dyn ToolSet>,
    timeout: Duration,
) -> Result<Vec<Tool>> {
    let timeout = if timeout.is_zero() {
        DEFAULT_TOOL_LIST_TIMEOUT
    } else {
        timeout
    };
    let tool_ctx = ctx.child();
    match tokio::time::timeout(timeout, ts.tools(&tool_ctx)).await {
        Ok(r) => r,
        Err(_) => {
            tool_ctx.cancel.cancel();
            Err(Error::Other(anyhow::anyhow!("context deadline exceeded")))
        }
    }
}

impl LocalRuntime {
    /// Go `contextLimitForAgentModel`.
    pub async fn context_limit_for_agent_model(
        &self,
        ctx: &Context,
        a: &Agent,
        model_id: Option<&ModelId>,
    ) -> i64 {
        let Some(id) = model_id else { return 0 };
        let primary = self.context_limit(ctx, id).await;
        self.effective_context_limit(ctx, a, primary).await
    }

    /// Go `emitAgentAndTeamInfo`: false when the context ended; returns the
    /// harnesses whose effort discovery is pending.
    pub(crate) async fn emit_agent_and_team_info(
        &self,
        ctx: &Context,
        a: &Agent,
        events: &EventSink,
    ) -> Option<Vec<ruagent_config::latest::HarnessConfig>> {
        let model_id = self.effective_model_id(a);
        let (label, limit) = if a.has_harness() {
            (self.agent_model_label(a), 0)
        } else {
            (
                model_id.as_ref().map(|m| m.to_string()).unwrap_or_default(),
                self.context_limit_for_agent_model(ctx, a, model_id.as_ref())
                    .await,
            )
        };
        if ctx.is_cancelled() {
            return None;
        }
        events.emit(Event::agent_info(
            a.name(),
            &label,
            a.description(),
            a.welcome_message(),
            limit,
        ));
        let (details, pending) = self.agent_details_from_team_with_pending(ctx).await;
        if ctx.is_cancelled() {
            return None;
        }
        events.emit(Event::team_info(details, &self.current_name()));
        Some(pending)
    }

    /// Go `refreshPendingHarnesses`: re-sends TeamInfo once background
    /// harness discovery resolves (bounded attempts).
    pub(crate) async fn refresh_pending_harnesses(
        &self,
        ctx: &Context,
        mut pending: Vec<ruagent_config::latest::HarnessConfig>,
        events: &EventSink,
    ) {
        if pending.is_empty() || ctx.is_cancelled() {
            return;
        }
        let lookup = super::harness::with_blocking_discovery(ctx);
        const MAX_REFRESH_ATTEMPTS: usize = 3;
        for attempt in 0..MAX_REFRESH_ATTEMPTS {
            let mut resolved = false;
            for cfg in &pending {
                if ctx.is_cancelled() {
                    return;
                }
                if self
                    .harness_thinking_levels(&lookup, Some(cfg))
                    .await
                    .is_ok_and(|c| !c.levels.is_empty())
                {
                    resolved = true;
                }
            }
            if !resolved || ctx.is_cancelled() {
                if attempt > 0 && !ctx.is_cancelled() {
                    let (details, _) = self.agent_details_from_team_with_pending(ctx).await;
                    events.emit(Event::team_info(details, ""));
                }
                return;
            }
            let (details, next) = self.agent_details_from_team_with_pending(ctx).await;
            if next.is_empty() || attempt == MAX_REFRESH_ATTEMPTS - 1 {
                events.emit(Event::team_info(details, ""));
                return;
            }
            pending = next;
        }
    }

    /// Go `emitToolsProgressively`: toolsets start concurrently and are
    /// counted in configuration order; slow or failing ones are skipped with
    /// a warning the next run surfaces.
    pub(crate) async fn emit_tools_progressively(
        &self,
        ctx: &Context,
        a: &Agent,
        events: &EventSink,
    ) {
        let toolsets = a.tool_sets();
        let name = self.current_name();
        if toolsets.is_empty() {
            events.emit(Event::toolset_info(0, false, &name));
            return;
        }
        if ctx.is_cancelled() {
            return;
        }
        events.emit(Event::toolset_info(0, true, &name));
        let timeout = self.tool_start_timeout();
        let starts = a.start_tool_sets(ctx, timeout);
        let total_toolsets = toolsets.len();
        let mut total = 0usize;
        for (i, (ts, rx)) in toolsets.iter().zip(starts).enumerate() {
            if ctx.is_cancelled() {
                return;
            }
            let Ok(outcome) = rx.await else { continue };
            let desc = ruagent_tools::named::describe_toolset(ts);
            match outcome.kind {
                StartOutcomeKind::Canceled => {
                    if ctx.is_cancelled() {
                        return;
                    }
                    tracing::debug!(agent = a.name(), toolset = %desc, "Toolset start canceled; skipping");
                    continue;
                }
                StartOutcomeKind::TimedOut => {
                    tracing::warn!(agent = a.name(), toolset = %desc, ?timeout, "Toolset start timed out; skipping");
                    a.add_tool_warning(format!(
                        "{desc} is taking too long to start (>{timeout:?}) — it keeps starting in the background and its tools appear once it is ready"
                    ));
                    continue;
                }
                StartOutcomeKind::AuthorizationRequired => {
                    if outcome.report_recovery {
                        a.add_tool_warning(format!(
                            "{desc} needs re-authentication — it will prompt on your next message, or use /toolset-restart"
                        ));
                    }
                    continue;
                }
                StartOutcomeKind::Failed => {
                    if outcome.report_failure {
                        let e = outcome.err.map(|e| e.to_string()).unwrap_or_default();
                        tracing::warn!(agent = a.name(), toolset = %desc, error = %e, "Toolset start failed; skipping");
                        a.add_tool_warning(format!("{desc} start failed: {e}"));
                    }
                    continue;
                }
                StartOutcomeKind::Partial => {
                    if outcome.report_failure {
                        let e = outcome.err.map(|e| e.to_string()).unwrap_or_default();
                        a.add_tool_warning(format!("{desc} start failed: {e}"));
                    }
                }
                StartOutcomeKind::InFlight => {
                    tracing::debug!(agent = a.name(), toolset = %desc, "Toolset start already in flight; skipping");
                    continue;
                }
                StartOutcomeKind::Ready => {}
            }
            match list_tools_with_timeout(ctx, ts, self.tool_list_timeout()).await {
                Ok(t) => total += t.len(),
                Err(e) => {
                    tracing::warn!(agent = a.name(), toolset = %desc, error = %e, "Failed to list tools from toolset; skipping");
                    continue;
                }
            }
            if ctx.is_cancelled() {
                return;
            }
            events.emit(Event::toolset_info(total, i + 1 != total_toolsets, &name));
        }
        events.emit(Event::toolset_info(total, false, &name));
    }
}
