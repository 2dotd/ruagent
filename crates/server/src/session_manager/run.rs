//! Port of docker-agent `pkg/server/session_manager.go`'s run path and
//! control-plane methods: `RunSession`/`runSession` (:1267-1497),
//! `runtimeForSession` (:1966), `applyAuthorSafetyDefault` (:2116),
//! `resolveSource` (:2210), `ResumeSession` (:1517), `SteerSession`
//! (:1571), `FollowUpSession` (:1609), `ResumeElicitation` (:1744),
//! `SetSessionSafetyPolicy` (:1783), `WaitSessionAttached` (:686),
//! `GetSessionStatus` (:743), `sessionQueueStatus` (:773),
//! `GetSessionSnapshot` (:787), `AddMessage`/`UpdateMessage`/`AddSummary`
//! (:2380-2449) and the batch/recovery exports (:2620-2685).
//!
//! Deviations (docs/port/server.md §5): `runtimeForSession` loads the team
//! through the [`TeamLoader`] seam and builds the runtime through the
//! [`RuntimeFactory`] seam; Go's model-switcher/budget/tracer options and
//! the per-agent title generator are not carried by those seams (the
//! generator stays `None`, so API-owned sessions skip auto titles unless a
//! [`TitlePlanner`](crate::seams::TitlePlanner) supplies one).

use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::anyhow;
use ruagent_configload::config::{stable_source_key, DynSource};
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::{
    ElicitationAction, Event, QueueStatus, QueuedMessage, ResumeRequest, ResumeType,
};
use ruagent_runtime::session::{Item, Message, SafetyPolicy, Session, SharedSession, TitleSource};
use ruagent_runtime::sessiontitle::Generator;
use ruagent_runtime::team::Team;
use serde_json::{json, Map, Value};
use tokio::sync::oneshot;

use super::{
    apply_run_model_override, apply_stored_overrides, err_session_not_running, event_stream,
    send_stream_event, session_title_event, title_event_channel, ActiveRuntimes, SessionError,
    SessionManager, StreamRecv,
};
use crate::api::{
    Message as ApiMessage, SessionSnapshotResponse, SessionStatusResponse,
    TitleSource as ApiTitleSource,
};
use crate::idempotency::{IdempotencyCache, DEFAULT_IDEMPOTENCY_CAPACITY};
use crate::seams::{LoadedTeam, RuntimeOptions, ServerRuntime};

fn session_error(kind: SessionError) -> Error {
    Error::Other(kind.into())
}

/// Go `session.TitleSource` → the api mirror.
pub(crate) fn api_title_source(s: TitleSource) -> ApiTitleSource {
    match s {
        TitleSource::Unset => ApiTitleSource::Unset,
        TitleSource::Auto => ApiTitleSource::Auto,
        TitleSource::Manual => ApiTitleSource::Manual,
    }
}

fn read<T>(sess: &SharedSession, f: impl FnOnce(&Session) -> T) -> T {
    f(&sess.read().unwrap_or_else(|e| e.into_inner()))
}

fn write<T>(sess: &SharedSession, f: impl FnOnce(&mut Session) -> T) -> T {
    f(&mut sess.write().unwrap_or_else(|e| e.into_inner()))
}

/// Go `session.UserMessage(msg.Content, msg.MultiContent...)`.
fn user_message(msg: &ApiMessage) -> Message {
    let mut m = Message::user(msg.content.clone());
    m.message.multi_content = msg.multi_content.clone();
    m
}

fn queued(msg: &ApiMessage) -> QueuedMessage {
    QueuedMessage {
        content: msg.content.clone(),
        multi_content: msg.multi_content.clone(),
        ..QueuedMessage::default()
    }
}

/// What `runtimeForSession` hands back (Go returns runtime, title
/// generator and team).
struct BuiltRuntime {
    runtime: Arc<dyn ServerRuntime>,
    team: Option<Arc<Team>>,
    /// Go `runtimeForSession`'s `*sessiontitle.Generator`.
    title_gen: Option<Generator>,
}

impl SessionManager {
    /// Go `RunSession` (session_manager.go:1267).
    pub async fn run_session(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
        agent_filename: &str,
        current_agent: &str,
        messages: Vec<ApiMessage>,
        model_override: &str,
    ) -> Result<StreamRecv> {
        self.run_session_with_apps(
            ctx,
            session_id,
            agent_filename,
            current_agent,
            messages,
            model_override,
            false,
        )
        .await
    }

    /// Go `runSession` (session_manager.go:1271). `apps` is the MCP-apps
    /// opt-in of the first run (server.go:545).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_session_with_apps(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
        agent_filename: &str,
        current_agent: &str,
        mut messages: Vec<ApiMessage>,
        model_override: &str,
        apps: bool,
    ) -> Result<StreamRecv> {
        let mux = self.mux.lock().await;
        let existing = self.runtime_sessions.load(session_id);

        let stream_ctx = ctx.child();
        let cancel = stream_ctx.cancel.clone();
        let fail = |e: Error| {
            cancel.cancel();
            Err(e)
        };

        let rs = match existing {
            None => {
                let stored = match self.session_store.get_session(session_id).await {
                    Ok(s) => s,
                    Err(e) => {
                        drop(mux);
                        return fail(e);
                    }
                };
                let sess: SharedSession = Arc::new(RwLock::new(stored));
                let built = match self
                    .runtime_for_session(ctx, &sess, agent_filename, current_agent)
                    .await
                {
                    Ok(b) => b,
                    Err(e) => {
                        drop(mux);
                        return fail(e);
                    }
                };
                let mut rs = ActiveRuntimes::new(
                    built.runtime,
                    built.team,
                    None,
                    Some(cancel.clone()),
                    Some(sess),
                );
                {
                    let entry =
                        Arc::get_mut(&mut rs).expect("freshly built entry is uniquely owned");
                    entry.mcp_apps = apps;
                    entry.title_gen = built.title_gen;
                }
                self.runtime_sessions
                    .store(session_id.to_string(), Arc::clone(&rs));
                self.register_recall_handler(session_id, &rs.runtime);
                self.mark_ready();
                rs
            }
            Some(rs) => {
                if rs.closing.load(Ordering::Acquire) {
                    // The owning view closed; the entry only lives until its
                    // stream stops (RuntimeAttachment::detach).
                    drop(mux);
                    return fail(err_session_not_running());
                }
                rs
            }
        };

        // Reject concurrent requests: interleaving user messages mid tool
        // call would orphan a tool_use without its tool_result.
        if !rs.streaming.try_lock() {
            drop(mux);
            return fail(session_error(SessionError::SessionBusy));
        }
        // Only server-owned entries track the stream cancel: DELETE on an
        // attached runtime cancels the attach context instead.
        if rs.done.is_none() {
            rs.set_cancel(cancel.clone());
        }
        drop(mux);

        if let Some(hook) = &self.before_run_model_switch {
            hook();
        }
        let model_switch = rs.model_switch.lock().await;

        if !self.runtime_active(session_id, &rs) {
            self.unlock_stream(session_id, &rs).await;
            drop(model_switch);
            return fail(err_session_not_running());
        }
        let Some(sess) = rs.session_handle() else {
            self.unlock_stream(session_id, &rs).await;
            drop(model_switch);
            return fail(err_session_not_running());
        };

        // Validate the override before appending messages so a bad ref
        // cannot orphan a user message.
        let undo = match apply_run_model_override(ctx, &rs, model_override) {
            Ok(u) => u,
            Err(e) => {
                self.unlock_stream(session_id, &rs).await;
                drop(model_switch);
                return fail(e);
            }
        };
        if !model_override.is_empty() && ctx.is_cancelled() {
            undo.run(&ctx.without_cancel());
            self.unlock_stream(session_id, &rs).await;
            drop(model_switch);
            return fail(Error::Cancelled);
        }
        if let Err(e) =
            self.apply_agent_switch_commands(ctx, rs.runtime.as_ref(), Some(&sess), &mut messages)
        {
            undo.run(&ctx.without_cancel());
            self.unlock_stream(session_id, &rs).await;
            drop(model_switch);
            return fail(e);
        }

        // The streaming guard is held: mutating the session is safe.
        let snapshot = write(&sess, |s| {
            for msg in &messages {
                s.add_message(user_message(msg));
            }
            s.clone()
        });
        if let Err(e) = self.session_store.update_session(&snapshot).await {
            undo.run(&ctx.without_cancel());
            self.unlock_stream(session_id, &rs).await;
            drop(model_switch);
            return fail(e);
        }
        rs.set_session(Arc::clone(&sess));
        drop(model_switch);

        let (stream_tx, stream_rx) = event_stream();
        let start_state = read(&sess, |s| s.title_state());
        let (root_tx, root_rx) = oneshot::channel::<()>();
        let (title_tx, mut title_rx) = title_event_channel();
        let title_started =
            self.start_auto_title(ctx, &rs, &sess, Some(root_rx), Some(title_tx.clone()));

        let sm = Arc::clone(self);
        let session_id = session_id.to_string();
        let req_ctx = ctx.clone();
        tokio::spawn(async move {
            let mut root_tx = Some(root_tx);
            let release_title = |root_tx: &mut Option<oneshot::Sender<()>>| {
                if let Some(tx) = root_tx.take() {
                    let _ = tx.send(());
                }
            };

            'run: {
                if !start_state.title.is_empty() {
                    // Re-emit the existing title for late-joining consumers.
                    let ev = session_title_event(
                        &session_id,
                        &start_state.title,
                        start_state.version,
                        start_state.source.as_str(),
                    );
                    if !send_stream_event(&stream_ctx, &stream_tx, ev).await {
                        break 'run;
                    }
                }

                let mut stream = rs.runtime.run_stream(&stream_ctx, Arc::clone(&sess));
                let completed = loop {
                    tokio::select! {
                        Some(ev) = title_rx.recv() => {
                            if !send_stream_event(&stream_ctx, &stream_tx, ev).await {
                                break false;
                            }
                        }
                        ev = stream.recv() => {
                            let Some(ev) = ev else { break true };
                            if matches!(ev, Event::McpApp { .. }) && !apps {
                                continue;
                            }
                            let started = match &ev {
                                Event::StreamStarted { session_id: sid, .. } => {
                                    sid.is_empty() || *sid == session_id
                                }
                                _ => false,
                            };
                            if stream_ctx.is_cancelled()
                                || !send_stream_event(&stream_ctx, &stream_tx, ev).await
                            {
                                break false;
                            }
                            if started {
                                release_title(&mut root_tx);
                                if !title_started
                                    && (rs.done.is_none() || rs.title_gen.is_some())
                                    && !rs.has_initial_title_job()
                                    && read(&sess, |s| s.title_snapshot()).is_empty()
                                {
                                    let ev = session_title_event(&session_id, "", 0, "");
                                    sm.append_title_event(&rs, &session_id, ev.clone());
                                    if !send_stream_event(&stream_ctx, &stream_tx, ev).await {
                                        break false;
                                    }
                                }
                            }
                        }
                    }
                };
                // Teardown must finish before the streaming guard is released.
                stream_ctx.cancel.cancel();
                while stream.recv().await.is_some() {}
                if !completed {
                    break 'run;
                }

                // Later results remain available on the replay log.
                while let Ok(ev) = title_rx.try_recv() {
                    if !send_stream_event(&stream_ctx, &stream_tx, ev).await {
                        break 'run;
                    }
                }
                // Steer/follow-up messages can reach the refinement turn.
                if read(&sess, |s| s.title_state().source) == TitleSource::Auto {
                    let (fired_tx, fired_rx) = oneshot::channel();
                    let _ = fired_tx.send(());
                    sm.start_auto_title(&req_ctx, &rs, &sess, Some(fired_rx), Some(title_tx));
                }
                let _ = sm
                    .persist_active_session(&req_ctx, &session_id, &rs, &sess)
                    .await;
            }

            // Go defers run LIFO: releaseTitle, unlockStream, cancel, then
            // close(streamChan) last so a drained consumer never races the
            // guard release.
            release_title(&mut root_tx);
            sm.unlock_stream(&session_id, &rs).await;
            stream_ctx.cancel.cancel();
            drop(stream_tx);
        });

        Ok(stream_rx)
    }

    /// Go `runtimeForSession` (session_manager.go:1966): a pure constructor
    /// (the caller holds `mux` and publishes the entry).
    async fn runtime_for_session(
        self: &Arc<Self>,
        ctx: &Context,
        sess: &SharedSession,
        agent_filename: &str,
        current_agent: &str,
    ) -> Result<BuiltRuntime> {
        self.resolve_source(agent_filename)?;
        let loader = self.team_loader.as_ref().ok_or_else(|| {
            Error::Other(anyhow!(
                "load {agent_filename:?}: team loader not wired for this session manager"
            ))
        })?;
        let working_dir = read(sess, |s| s.working_dir.clone());
        let loaded = loader
            .load_with_config(
                ctx,
                agent_filename,
                &self.run_config,
                (!working_dir.is_empty()).then_some(working_dir.as_str()),
            )
            .await?;
        let LoadedTeam {
            team,
            model_switcher,
            budget,
            budgets,
            agent_budgets,
        } = loaded;

        let agt = team.agent_or_default(current_agent)?;
        let current_agent = agt.name().to_string();
        write(sess, |s| {
            s.max_iterations = agt.max_iterations();
            s.max_consecutive_tool_calls = agt.max_consecutive_tool_calls();
            s.max_old_tool_call_tokens = agt.max_old_tool_call_tokens();
            s.max_tool_result_tokens = agt.max_tool_result_tokens();
        });
        // Selected (not committed) author default: the agent's safety
        // first, then the config-wide runtime.safety.
        let mut author_default = agt.safety().0;
        if author_default.is_empty() {
            author_default = team.runtime_safety().0.clone();
        }

        let factory = self
            .new_runtime
            .clone()
            .unwrap_or_else(|| Arc::new(crate::seams::UnwiredRuntimeFactory));
        let model_switcher = model_switcher.map(|mut cfg| {
            cfg.models_gateway = self.run_config.models_gateway.clone();
            cfg.env_provider = self.run_config.env_provider();
            cfg
        });
        // Reuse the models.dev store the team loader already warmed.
        let models_dev_store = match self.run_config.models_dev_store() {
            Ok(store) => Some(store),
            Err(e) => {
                tracing::warn!(error = %e, "Failed to obtain shared models.dev store; runtime will use its own");
                None
            }
        };
        let opts = RuntimeOptions {
            current_agent,
            managed_oauth: false,
            unmanaged_oauth_redirect_uri: self.run_config.mcp_oauth_redirect_uri.clone(),
            session_store: Arc::clone(&self.session_store),
            model_switcher,
            models_dev_store,
            budget,
            budgets,
            agent_budgets,
        };
        let run = factory.new_runtime_with(ctx, team.clone(), opts)?;

        let sink_id = read(sess, |s| s.id.clone());
        run.on_elicitation_request(Some(self.session_elicitation_sink(&sink_id)));
        run.on_background_event(Some(self.session_elicitation_sink(&sink_id)));

        let (overrides, _) = read(sess, |s| s.model_state_snapshot());
        apply_stored_overrides(ctx, &sink_id, run.as_ref(), &overrides);

        // `None` when the agent has no title candidate: no title generation.
        let title_gen = Generator::new(agt.title_models());

        self.apply_author_safety_default(ctx, sess, &author_default)
            .await;
        Ok(BuiltRuntime {
            runtime: run,
            team: Some(Arc::new(team)),
            title_gen,
        })
    }

    /// Go `applyAuthorSafetyDefault` (session_manager.go:2116): seeds an
    /// API-created session that carries no user safety choice, once, after
    /// its first runtime was built.
    pub(crate) async fn apply_author_safety_default(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        policy: &str,
    ) {
        let id = read(sess, |s| s.id.clone());
        if self.pending_safety_defaults.load(&id).is_none() {
            return;
        }
        self.pending_safety_defaults.delete(&id);
        // A user choice made before the first run always wins.
        if !read(sess, |s| s.safety_policy.is_legacy()) || policy.is_empty() {
            return;
        }
        let snapshot = write(sess, |s| {
            s.set_safety_policy(SafetyPolicy::parse(policy));
            s.clone()
        });
        if let Err(e) = self.session_store.update_session(&snapshot).await {
            tracing::warn!(session_id = %id, safety_policy = policy, err = %e,
                "failed to persist author-declared safety default");
        }
    }

    /// Go `resolveSource` (session_manager.go:2210): exact key first, then
    /// an unambiguous stable-identity match.
    pub(crate) fn resolve_source(&self, agent_filename: &str) -> Result<DynSource> {
        if let Some(src) = self.sources.get(agent_filename) {
            return Ok(src.clone());
        }
        let want = stable_source_key(agent_filename);
        let mut matches = self
            .sources
            .iter()
            .filter(|(key, _)| stable_source_key(key) == want)
            .map(|(_, src)| src.clone());
        if let (Some(only), None) = (matches.next(), matches.next()) {
            return Ok(only);
        }
        // Display renders Go's wrapped text; downcast still finds the
        // sentinel (errors.Is).
        Err(Error::Other(
            anyhow::Error::new(SessionError::AgentNotFound).context(format!(
                "{}: agent not found: {agent_filename}",
                SessionError::AgentNotFound
            )),
        ))
    }

    /// Go `ResumeSession` (session_manager.go:1517): mirrors + persists the
    /// approval's session mutation synchronously, then resumes the runtime.
    pub async fn resume_session(
        &self,
        ctx: &Context,
        session_id: &str,
        confirmation: &str,
        reason: &str,
        tool_name: &str,
    ) -> Result<()> {
        let rs = self
            .runtime_sessions
            .load(session_id)
            .ok_or_else(|| Error::Other(anyhow!("session not found")))?;
        let _model_switch = rs.model_switch.lock().await;
        if !self.runtime_active(session_id, &rs) {
            return Err(err_session_not_running());
        }
        // Legacy verbs normalize through the wire aliases. Deviation: Go
        // forwards an unknown verb verbatim; ruagent's ResumeType is closed,
        // so it is rejected here.
        let kind = ResumeType::parse(confirmation)
            .ok_or_else(|| Error::Other(anyhow!("invalid confirmation: {confirmation:?}")))?;
        if let Some(sess) = rs.session_handle() {
            let mutated = write(&sess, |s| match kind {
                ResumeType::ApproveBalanced => {
                    s.set_safety_policy(SafetyPolicy::Balanced);
                    true
                }
                ResumeType::ApproveAutonomous => {
                    s.set_safety_policy(SafetyPolicy::Autonomous);
                    true
                }
                ResumeType::ApproveTool if !tool_name.is_empty() => {
                    s.append_permission_allow(tool_name);
                    true
                }
                _ => false,
            });
            if mutated {
                let snapshot = read(&sess, Session::clone);
                if let Err(e) = self.session_store.update_session(&snapshot).await {
                    tracing::warn!(session_id, confirmation, err = %e,
                        "failed to persist mid-turn session state");
                }
            }
        }
        rs.runtime.resume(
            ctx,
            ResumeRequest {
                kind,
                reason: reason.to_string(),
                tool_name: tool_name.to_string(),
            },
        );
        Ok(())
    }

    /// Go `SteerSession` (session_manager.go:1571).
    pub fn steer_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[ApiMessage],
    ) -> Result<()> {
        let rs = match self.runtime_sessions.load(session_id) {
            Some(rs) if !rs.closing.load(Ordering::Acquire) => rs,
            _ => return Err(err_session_not_running()),
        };
        for msg in messages {
            rs.runtime.steer(ctx, queued(msg))?;
        }
        Ok(())
    }

    /// Go `FollowUpSession` (session_manager.go:1609): returns
    /// `(streaming, duplicate)`. A failed delivery rolls the idempotency
    /// reservation back so the caller can retry with the same key.
    pub async fn follow_up_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[ApiMessage],
        idempotency_key: &str,
    ) -> Result<(bool, bool)> {
        let rs = match self.runtime_sessions.load(session_id) {
            Some(rs) if !rs.closing.load(Ordering::Acquire) => rs,
            _ => return Err(err_session_not_running()),
        };
        let cache = if idempotency_key.is_empty() {
            None
        } else {
            let (cache, _) = self.follow_up_keys.load_or_store(
                session_id.to_string(),
                Arc::new(IdempotencyCache::new(DEFAULT_IDEMPOTENCY_CAPACITY)),
            );
            if cache.reserve(idempotency_key) {
                return Ok((false, true));
            }
            Some(cache)
        };
        let result = self.deliver_follow_up(ctx, session_id, &rs, messages).await;
        if result.is_err() {
            if let Some(cache) = cache {
                cache.release(idempotency_key);
            }
        }
        result.map(|streaming| (streaming, false))
    }

    async fn deliver_follow_up(
        &self,
        ctx: &Context,
        session_id: &str,
        rs: &Arc<ActiveRuntimes>,
        messages: &[ApiMessage],
    ) -> Result<bool> {
        // Attached session: its owner starts a real turn.
        if let Some(inject) = self.follow_up_injectors.load(session_id) {
            for msg in messages {
                inject(ctx.clone(), msg.content.clone());
            }
            return Ok(true);
        }
        for msg in messages {
            rs.runtime.follow_up(ctx, queued(msg))?;
        }
        // Probe through unlock_stream so a detach that landed meanwhile is
        // finished (finish_detach).
        let streaming = !rs.streaming.try_lock();
        if !streaming {
            self.unlock_stream(session_id, rs).await;
        }
        Ok(streaming)
    }

    /// Go `ResumeElicitation` (session_manager.go:1744).
    pub async fn resume_elicitation(
        &self,
        ctx: &Context,
        session_id: &str,
        action: &str,
        content: Map<String, Value>,
        elicitation_id: &str,
    ) -> Result<()> {
        let _mux = self.mux.lock().await;
        let rs = self
            .runtime_sessions
            .load(session_id)
            .ok_or_else(|| Error::Other(anyhow!("session not found")))?;
        // Deviation: Go forwards any action string; ruagent's action type is
        // closed, so an unknown action fails here.
        let action: ElicitationAction = serde_json::from_value(Value::String(action.into()))
            .map_err(|_| Error::Other(anyhow!("invalid elicitation action: {action:?}")))?;
        let id = (!elicitation_id.is_empty()).then_some(elicitation_id);
        rs.runtime.resume_elicitation(ctx, action, content, id)
    }

    /// Go `SetSessionSafetyPolicy` (session_manager.go:1783). Takes the raw
    /// wire string: Go's `SafetyPolicy` is a string type validated with
    /// `IsValid` before normalization.
    pub async fn set_session_safety_policy(
        &self,
        ctx: &Context,
        session_id: &str,
        policy: &str,
    ) -> Result<()> {
        if !SafetyPolicy::is_valid(policy) {
            return Err(Error::Other(anyhow!("invalid safety_policy: {policy:?}")));
        }
        let policy = SafetyPolicy::parse(policy);
        let active = {
            let _mux = self.mux.lock().await;
            self.runtime_sessions
                .load(session_id)
                .and_then(|rs| rs.session_handle().map(|sess| (rs, sess)))
        };
        if let Some((rs, sess)) = active {
            let target = Arc::clone(&sess);
            let update = Some(Box::new(move || {
                write(&target, |s| s.set_safety_policy(policy));
            }) as Box<dyn FnOnce() + Send>);
            return self
                .update_active_session(ctx, session_id, &rs, &sess, update, None)
                .await;
        }
        let _mux = self.mux.lock().await;
        let mut stored = self.session_store.get_session(session_id).await?;
        stored.set_safety_policy(policy);
        self.session_store.update_session(&stored).await
    }

    /// Go `WaitSessionAttached` (session_manager.go:686): polls every 20ms
    /// until a runtime is registered or the timeout expires.
    pub async fn wait_session_attached(
        &self,
        ctx: &Context,
        session_id: &str,
        timeout: Duration,
    ) -> bool {
        if self.runtime_sessions.load(session_id).is_some() {
            return true;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let mut ticker = tokio::time::interval(Duration::from_millis(20));
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = ctx.cancel.cancelled() => break,
                _ = tokio::time::sleep_until(deadline) => break,
                _ = ticker.tick() => {
                    if self.runtime_sessions.load(session_id).is_some() {
                        return true;
                    }
                }
            }
        }
        self.runtime_sessions.load(session_id).is_some()
    }

    /// Go `GetSessionStatus` (session_manager.go:743).
    pub async fn get_session_status(
        &self,
        ctx: &Context,
        id: &str,
    ) -> Result<SessionStatusResponse> {
        let rs = self
            .runtime_sessions
            .load(id)
            .ok_or_else(|| Error::Other(anyhow!("session {id} not found")))?;
        let sess = rs
            .session_handle()
            .ok_or_else(|| Error::Other(anyhow!("session {id} not found")))?;
        let streaming = !rs.streaming.try_lock();
        if !streaming {
            self.unlock_stream(id, &rs).await;
        }
        let (title, (input_tokens, output_tokens), sid, num) = read(&sess, |s| {
            (
                s.title_snapshot(),
                s.usage(),
                s.id.clone(),
                s.all_message_count(),
            )
        });
        Ok(SessionStatusResponse {
            id: sid,
            title,
            streaming,
            agent: rs.runtime.current_agent_name(ctx),
            input_tokens,
            output_tokens,
            num_messages: num as i64,
        })
    }

    /// Go `sessionQueueStatus` (session_manager.go:773).
    pub fn session_queue_status(&self, id: &str) -> Option<QueueStatus> {
        self.runtime_sessions
            .load(id)
            .map(|rs| rs.runtime.queue_status())
    }

    /// Go `GetSessionSnapshot` (session_manager.go:787): the resync
    /// primitive — stored fields plus live runtime state and the last
    /// `/events` sequence number.
    pub async fn get_session_snapshot(
        &self,
        ctx: &Context,
        id: &str,
    ) -> Result<SessionSnapshotResponse> {
        let mut streaming = false;
        let mut agent = String::new();
        let mut live: Option<Session> = None;
        let mut release: Option<Arc<ActiveRuntimes>> = None;

        if let Some(rs) = self.runtime_sessions.load(id) {
            // Go holds snapshotBoundary + modelSwitch while copying; the
            // std boundary guard is not Send, so the model-switch lock is
            // the boundary held across the copy (same exclusion vs. model
            // changes and manager persistence).
            if rs.streaming.try_lock() {
                release = Some(Arc::clone(&rs));
            } else {
                streaming = true;
            }
            {
                let _model_switch = rs.model_switch.lock().await;
                if let Some(sess) = rs.session_handle() {
                    live = Some(read(&sess, Session::clone));
                }
                agent = rs.runtime.current_agent_name(ctx);
            }
        }
        let result = async {
            let sess = match live {
                Some(s) => s,
                None => self.session_store.get_session(id).await?,
            };
            let (last_seq, _) = self.last_event_seq(id);
            // Detached background events can advance the log between turns.
            if self.last_event_seq(id).0 != last_seq {
                streaming = true;
            }
            let title_state = sess.title_state();
            let (input_tokens, output_tokens) = sess.usage();
            Ok(SessionSnapshotResponse {
                id: sess.id.clone(),
                title: title_state.title,
                title_version: title_state.version,
                title_source: api_title_source(title_state.source),
                created_at: sess.created_at,
                working_dir: sess.working_dir.clone(),
                messages: Some(sess.get_all_messages()),
                tools_approved: sess.tools_approved,
                safety_policy: sess.safety_policy,
                permissions: sess.permissions.clone(),
                input_tokens,
                output_tokens,
                streaming,
                agent: agent.clone(),
                last_event_seq: last_seq,
                cost: sess.total_cost(),
                // Go's snapshot does not report unpriced usage.
                unpriced: false,
            })
        }
        .await;
        if let Some(rs) = release {
            // Not a stream: this release is the only chance to finish a
            // detach that landed while the snapshot held the guard.
            self.unlock_stream(id, &rs).await;
        }
        result
    }

    /// Go `AddMessage` (session_manager.go:2380): rejected with
    /// `ErrSessionBusy` while a RunStream holds the session; the guard is
    /// held across the whole mutation.
    pub async fn add_message(&self, _ctx: &Context, session_id: &str, msg: &Message) -> Result<()> {
        let mux = self.mux.lock().await;
        let rs = self.runtime_sessions.load(session_id);
        if let Some(rs) = &rs {
            if !rs.streaming.try_lock() {
                return Err(session_error(SessionError::SessionBusy));
            }
        }
        let result = async {
            let row_id = self.session_store.add_message(session_id, msg).await?;
            if let Some(sess) = rs.as_ref().and_then(|rs| rs.session_handle()) {
                // A prompt without a client ID is identified by its row.
                let mut live = msg.clone();
                live.id = row_id;
                write(&sess, |s| s.add_message(live));
            }
            Ok(())
        }
        .await;
        drop(mux);
        if let Some(rs) = &rs {
            self.unlock_stream(session_id, rs).await;
        }
        result
    }

    /// Go `UpdateMessage` (session_manager.go:2418).
    pub async fn update_message(
        &self,
        _ctx: &Context,
        session_id: &str,
        msg_id: &str,
        msg: &Message,
    ) -> Result<()> {
        let mux = self.mux.lock().await;
        let rs = self.runtime_sessions.load(session_id);
        if let Some(rs) = &rs {
            if !rs.streaming.try_lock() {
                return Err(session_error(SessionError::SessionBusy));
            }
        }
        let result = async {
            let pos: i64 = msg_id.parse().map_err(|e: std::num::ParseIntError| {
                Error::Other(anyhow!(
                    "invalid message ID {msg_id:?}: strconv.ParseInt: parsing {msg_id:?}: {}",
                    go_parse_int_reason(&e)
                ))
            })?;
            self.session_store
                .update_message(session_id, pos, msg)
                .await
        }
        .await;
        drop(mux);
        if let Some(rs) = &rs {
            self.unlock_stream(session_id, rs).await;
        }
        result
    }

    /// Go `AddSummary` (session_manager.go:2443).
    pub async fn add_summary(&self, _ctx: &Context, session_id: &str, item: Item) -> Result<()> {
        let _mux = self.mux.lock().await;
        self.session_store.add_summary(session_id, &item).await
    }

    /// Go `BatchExportSessions` (session_manager.go:2620): sessions that
    /// cannot be read are skipped.
    pub async fn batch_export_sessions(
        &self,
        _ctx: &Context,
        session_ids: &[String],
    ) -> Result<Map<String, Value>> {
        let _mux = self.mux.lock().await;
        let mut exported = Vec::with_capacity(session_ids.len());
        for id in session_ids {
            let Ok(sess) = self.session_store.get_session(id).await else {
                continue;
            };
            exported.push(Value::Object(export_base(&sess)));
        }
        let mut export = Map::new();
        export.insert("export_format".into(), json!("json"));
        export.insert(
            "timestamp".into(),
            json!(chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        );
        export.insert("session_count".into(), json!(exported.len()));
        export.insert("sessions".into(), Value::Array(exported));
        Ok(export)
    }

    /// Go `ExportSessionForRecovery` (session_manager.go:2656). Recorded
    /// errors are session items, not messages, so they export separately
    /// (only when present).
    pub async fn export_session_for_recovery(
        &self,
        _ctx: &Context,
        session_id: &str,
    ) -> Result<Map<String, Value>> {
        let _mux = self.mux.lock().await;
        let sess = self.session_store.get_session(session_id).await?;
        let mut export = export_base(&sess);
        export.insert("permissions".into(), json!(sess.permissions));
        let errors = sess.get_all_errors();
        if !errors.is_empty() {
            export.insert("errors".into(), json!(errors));
        }
        Ok(export)
    }
}

/// The fields Go's two export maps share.
fn export_base(sess: &Session) -> Map<String, Value> {
    let (input_tokens, output_tokens) = sess.usage();
    let mut m = Map::new();
    m.insert("id".into(), json!(sess.id));
    m.insert("title".into(), json!(sess.title_snapshot()));
    m.insert("created_at".into(), json!(sess.created_at));
    m.insert("messages".into(), json!(sess.get_all_messages()));
    m.insert("input_tokens".into(), json!(input_tokens));
    m.insert("output_tokens".into(), json!(output_tokens));
    m.insert("working_dir".into(), json!(sess.working_dir));
    m.insert("tools_approved".into(), json!(sess.tools_approved));
    m
}

/// Go `strconv.ParseInt`'s `*NumError` reason text.
fn go_parse_int_reason(e: &std::num::ParseIntError) -> &'static str {
    match e.kind() {
        std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow => {
            "value out of range"
        }
        _ => "invalid syntax",
    }
}
