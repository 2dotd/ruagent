//! Port of `cmd/root/run_listen.go`: the `run --listen` control plane.
//!
//! Go wires the in-process runtime into a [`SessionManager`] — privately for
//! idle-recall routing, or publicly (HTTP) when `--listen` is set — and hands
//! the run an `app.Opt` that registers the App as the attached session owner
//! (stream guard, event source, follow-up injector).
//!
//! Deviations (staged — the TUI/App are not on the `ruagent run` path yet;
//! see `docs/port/cli.md`):
//!
//! - The App-side half of `withCoordinator` (stream guard,
//!   `registerAppEventSource`, `RegisterFollowUpInjector(a.InjectUserMessage)`)
//!   has no counterpart while `run` drives [`ruagent_cli::runner`] directly:
//!   `app::App::inject_user_message` is pending (app ledger PENDING #6) and
//!   the runner has no UI to inject into. The recall routing that does not
//!   need an App — runtime → SessionManager — is ported in full: the manager
//!   installs its recall handler on attach, and a follow-up injector can be
//!   registered on the manager until App injection lands.
//! - `server.Serve` has not landed in `ruagent-server` yet, so the router
//!   from [`ruagent_server::routes::Server::router`] is served here with
//!   `axum::serve` + graceful shutdown on the run context (Go closes the
//!   listener immediately on ctx cancel; axum stops accepting on the same
//!   signal and drains in-flight connections first).
//! - Go's `srv.Serve` runs in a goroutine keyed off the run context; the
//!   runner's run is finite, so `run_exec` tears the coordinator down when
//!   the run ends instead of keeping the control plane alive for an idle UI.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_configload::config::{RuntimeConfig, Sources};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, LocalRuntime, PermissionsInfo,
    QueueStatus, QueuedMessage, ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::{Message, SharedSession};
use ruagent_server::listen::{self, Listener};
use ruagent_server::routes::Server;
use ruagent_server::seams::{RecallHandler, ServerRuntime};
use ruagent_server::session_manager::{
    new_session_manager, with_session_working_dir_root, RuntimeAttachment, SessionManager,
};
use ruagent_support::httpsec::{validate_listener_auth, ListenerAddr};
use ruagent_support::runregistry::{Record, Registry};
use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::error::{CliError, Result as CliResult};
use crate::runner::printer::Printer;

/// Go `runExecFlags` fields `startSessionCoordinator` reads, gathered into
/// one value (the flags struct itself lives in `run.rs` and carries no
/// `listenSM`/`runRegistry` yet).
#[derive(Default)]
pub struct CoordinatorWiring {
    /// Go `runExecFlags.listenAddr`; empty disables the control plane.
    pub listen_addr: String,
    /// Go `runExecFlags.runConfig` (owned: the manager takes the config by
    /// value; Go passes `&f.runConfig`).
    pub run_config: RuntimeConfig,
    /// Go `runExecFlags.sessionWorkingDirRoot` (empty = unrestricted).
    pub working_dir_root: String,
    /// Go `runExecFlags.agentName` — recorded in the discovery record.
    pub agent_name: String,
    /// Go `runExecFlags.runRegistry` (pointer semantics): `None` falls back
    /// to [`Registry::default`], the process-wide registry. Tests inject a
    /// temp-dir registry so they never advertise a fake live run.
    pub run_registry: Option<Arc<Registry>>,
}

/// The handle `startSessionCoordinator` returns: Go's
/// `(app.Opt, func())` pair minus the App opt (deviation above), plus the
/// serving/registry teardown the runner path owns.
pub struct Coordinator {
    sm: Arc<SessionManager>,
    attachment: Arc<RuntimeAttachment>,
    exposed: bool,
    /// Cancelled by [`Coordinator::stop_serving`]; the serve task watches it.
    serve_ctx: Option<Context>,
    /// Go's run-registry cleanup closure (also scheduled on ctx cancel).
    /// Send-safe rebuild of `Registry::write`'s `!Send` closure — see the
    /// construction site in [`start_session_coordinator`].
    registry_cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        // Safety net for callers that skip cleanup_registry(): the record
        // must not outlive the handle (Go's deferred cleanup closure).
        self.cleanup_registry();
    }
}

impl std::fmt::Debug for Coordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Coordinator")
            .field("exposed", &self.exposed)
            .finish_non_exhaustive()
    }
}

impl Coordinator {
    /// Go `f.listenSM` / the private manager of `recallCoordinatorOpt`: the
    /// session manager the run's sessions are attached to.
    pub fn session_manager(&self) -> Arc<SessionManager> {
        Arc::clone(&self.sm)
    }

    /// Go `exposed`: true when `--listen` put the manager on HTTP.
    pub fn exposed(&self) -> bool {
        self.exposed
    }

    /// Go `attachment.Detach` (idempotent in the server crate).
    pub async fn detach(&self) {
        self.attachment.detach().await;
    }

    /// Stops the control-plane server (Go's ctx cancel closing `ln` and
    /// returning from `srv.Serve`).
    pub fn stop_serving(&self) {
        if let Some(ctx) = &self.serve_ctx {
            ctx.cancel.cancel();
        }
    }

    /// Removes the run-registry discovery record. Idempotent: removal
    /// ignores an already-gone file (the cancel watcher may have run it).
    pub fn cleanup_registry(&self) {
        if let Some(cleanup) = &self.registry_cleanup {
            cleanup();
        }
    }
}

/// Go `(f *runExecFlags) recallCoordinatorOpt` + `withCoordinator` +
/// `registerAppEventSource`: wires the session manager's recall handler to
/// the in-process runtime even when the HTTP control plane is disabled, so a
/// background tool can wake an idle local run through the same injector used
/// by control-plane follow-ups.
///
/// Deviation: the App-side wiring (`app.WithStreamGuard`, the per-session
/// event source and the follow-up injector) is deferred with the App — see
/// the module doc. What lands here is the manager + attachment; attaching
/// installs the manager's recall handler on the runtime.
async fn recall_coordinator(
    ctx: &Context,
    rt: Arc<dyn ServerRuntime>,
    sess: SharedSession,
    wiring: &CoordinatorWiring,
) -> CliResult<Coordinator> {
    let sm = new_session_manager(
        ctx,
        Sources::new(),
        rt.session_store(),
        Duration::from_secs(0),
        wiring.run_config.clone_config(),
        vec![with_session_working_dir_root(
            wiring.working_dir_root.clone(),
        )],
    )
    .await;
    let sess_id = sess.read().unwrap().id.clone();
    let attachment = sm.attach_runtime(ctx, &sess_id, rt, sess).await;
    Ok(Coordinator {
        sm,
        attachment,
        exposed: false,
        serve_ctx: None,
        registry_cleanup: None,
    })
}

/// Go `(f *runExecFlags) startSessionCoordinator`: wires local recall
/// delivery for the in-process runtime and, when `--listen` is set, exposes
/// that runtime over HTTP so external processes can drive the running agent
/// (steer, followup, resume, ...).
pub async fn start_session_coordinator(
    ctx: &Context,
    printer: Option<&mut Printer<'_>>,
    rt: Arc<dyn ServerRuntime>,
    sess: SharedSession,
    wiring: CoordinatorWiring,
) -> CliResult<Coordinator> {
    if wiring.listen_addr.is_empty() {
        return recall_coordinator(ctx, rt, sess, &wiring).await;
    }

    let sm = new_session_manager(
        ctx,
        Sources::new(),
        rt.session_store(),
        Duration::from_secs(0),
        wiring.run_config.clone_config(),
        vec![with_session_working_dir_root(
            wiring.working_dir_root.clone(),
        )],
    )
    .await;
    let sess_id = sess.read().unwrap().id.clone();
    let attachment = sm.attach_runtime(ctx, &sess_id, rt, sess).await;
    // Publish the serving manager so sessions spawned later attach to it too
    // (see recall_coordinator). The coordinator is returned before the run
    // starts, so no spawn can race it.

    let ln = listen::listen(ctx, &wiring.listen_addr)
        .await
        .map_err(|e| CliError::Runtime(format!("listen {}: {e}", wiring.listen_addr)))?;

    // Go validates the *bound* address (covering inherited fd listeners).
    let (bound_addr, listener_addr) = listener_addrs(&ln)?;
    if let Err(e) = validate_listener_auth(&listener_addr, "") {
        // Go: `_ = ln.Close()` — dropping the listener closes it.
        return Err(CliError::Runtime(e));
    }

    // Go: context.AfterFunc(ctx, func() { _ = ln.Close() }) — the graceful
    // shutdown below stops accepting on the same signal (module doc).
    let serve_ctx = ctx.child();

    let registry = wiring
        .run_registry
        .clone()
        .unwrap_or_else(|| Arc::new(Registry::default()));
    let pid = std::process::id() as i64;
    let registry_cleanup = match registry.write(Record {
        pid,
        addr: format!("http://{bound_addr}"),
        session_id: sess_id.clone(),
        agent: wiring.agent_name.clone(),
        started_at: OffsetDateTime::now_utc(),
    }) {
        Ok(_official_cleanup) => {
            // Go: context.AfterFunc(ctx, cleanup). Registry::write hands
            // back `Box<dyn Fn()>`, which is !Send and cannot be moved
            // into a spawned task, so the cleanup is rebuilt from the
            // public registry layout: the record is `{dir}/{pid}.json`
            // and removal is best-effort (NotFound is fine). Deviation
            // documented in docs/port/cli.md; the official closure is
            // idempotent-equivalent (remove_record ignores NotFound).
            let record_path = registry.dir().join(format!("{pid}.json"));
            let cleanup: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Err(e) = std::fs::remove_file(&record_path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(error = %e, "Could not remove run registry record");
                    }
                }
            });
            let watch_ctx = ctx.clone();
            let watcher_cleanup = Arc::clone(&cleanup);
            tokio::spawn(async move {
                watch_ctx.cancelled().await;
                watcher_cleanup();
            });
            Some(cleanup)
        }
        Err(e) => {
            tracing::warn!(error = %e, "Could not write run registry record");
            None
        }
    };

    if let Some(out) = printer {
        out.println(&format!("Control plane listening on {bound_addr}"));
    }

    // Go: srv := server.NewWithManager(sm, ""); go srv.Serve(ctx, ln).
    let srv = Server::new_with_manager(Arc::clone(&sm), String::new());
    let router = srv.router();
    let shutdown_ctx = serve_ctx.clone();
    tokio::spawn(async move {
        // Both arms yield the same io::Result; awaiting inside the match
        // keeps the axum serve types (TCP vs Unix) apart.
        let result = match ln {
            Listener::Tcp(l) => {
                axum::serve(l, router)
                    .with_graceful_shutdown(async move { shutdown_ctx.cancelled().await })
                    .await
            }
            #[cfg(unix)]
            Listener::Unix(l) => {
                axum::serve(l, router)
                    .with_graceful_shutdown(async move { shutdown_ctx.cancelled().await })
                    .await
            }
        };
        if let Err(e) = result {
            tracing::error!(error = %e, "Control plane server stopped");
        }
    });

    Ok(Coordinator {
        sm,
        attachment,
        exposed: true,
        serve_ctx: Some(serve_ctx),
        registry_cleanup,
    })
}

/// Go `detachOnClose`: runs detach before cleanup, once, so a closed tab
/// stops being an attached control-plane session before its runtime is torn
/// down. Both the initial tab and the tabs the spawner creates use it.
///
/// The runner path's teardown is [`Coordinator::detach`] +
/// [`Coordinator::cleanup_registry`] (the attachment detach is async in
/// ruagent, so the composed sync closure cannot await it); this function is
/// the port for the sync half and the shape the TUI-era wiring uses.
pub fn detach_on_close(
    cleanup: impl Fn() + Send + Sync + 'static,
    detach: impl Fn() + Send + Sync + 'static,
) -> impl Fn() + Send + Sync + 'static {
    let once = std::sync::Once::new();
    let cleanup = Arc::new(cleanup);
    let detach = Arc::new(detach);
    move || {
        once.call_once(|| {
            detach();
            cleanup();
        });
    }
}

/// The bound address as Go's `ln.Addr()` renders it, plus the
/// [`ListenerAddr`] shape [`validate_listener_auth`] consumes.
fn listener_addrs(ln: &Listener) -> CliResult<(String, ListenerAddr)> {
    match ln {
        Listener::Tcp(l) => {
            let addr = l.local_addr().map_err(CliError::Io)?;
            Ok((addr.to_string(), ListenerAddr::Tcp(addr)))
        }
        #[cfg(unix)]
        Listener::Unix(l) => {
            let addr = l.local_addr().map_err(CliError::Io)?;
            let path = addr
                .as_pathname()
                .ok_or_else(|| CliError::Runtime("unix listener has no path".into()))?
                .to_path_buf();
            Ok((path.display().to_string(), ListenerAddr::Unix(path)))
        }
    }
}

/// Wraps a [`LocalRuntime`] as the server's [`ServerRuntime`] seam: Go's
/// `AttachRuntime` takes `runtime.Runtime` and resolves
/// `recallHandlerSetter` by type assertion; ruagent carries the capability
/// as a trait, so the runtime is wrapped instead.
///
/// Every [`Runtime`] method delegates to the inner runtime; the wrapper only
/// adds the recall bridge.
pub struct LocalRuntimeServer {
    inner: Arc<LocalRuntime>,
}

impl LocalRuntimeServer {
    pub fn new(inner: Arc<LocalRuntime>) -> Self {
        Self { inner }
    }

    /// Go's `runtime.RecallHandler` is synchronous; the server seam's is
    /// future-returning (recall delivery persists through the async session
    /// store before the run starts — docs/port/server.md §5). The bridge
    /// blocks the calling worker thread on the future: the recall call site
    /// (tool execution inside a run) lives on a multi-thread runtime worker.
    fn bridge_recall_handler(
        handler: RecallHandler,
    ) -> ruagent_runtime::runtime::message_queue::RecallHandler {
        Arc::new(move |ctx: Context, msg: QueuedMessage| -> bool {
            let fut = handler(ctx, msg);
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))
        })
    }
}

impl ServerRuntime for LocalRuntimeServer {
    fn set_recall_handler(&self, handler: Option<RecallHandler>) {
        self.inner
            .set_recall_handler(handler.map(Self::bridge_recall_handler));
    }
}

#[async_trait]
impl Runtime for LocalRuntimeServer {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo {
        self.inner.current_agent_info(ctx)
    }
    fn current_agent_name(&self, ctx: &Context) -> String {
        self.inner.current_agent_name(ctx)
    }
    fn set_current_agent(&self, ctx: &Context, agent_name: &str) -> Result<()> {
        self.inner.set_current_agent(ctx, agent_name)
    }
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.inner.current_agent_tools(ctx).await
    }
    async fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<()> {
        self.inner.restart_toolset(ctx, name).await
    }
    async fn emit_startup_info(&self, ctx: &Context, sess: &SharedSession, events: &EventSink) {
        self.inner.emit_startup_info(ctx, sess, events).await
    }
    fn emit_agent_info(&self, ctx: &Context, events: &EventSink) {
        self.inner.emit_agent_info(ctx, events)
    }
    fn reset_startup_info(&self) {
        self.inner.reset_startup_info()
    }
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        self.inner.run_stream(ctx, sess)
    }
    async fn run(&self, ctx: &Context, sess: SharedSession) -> Result<Vec<Message>> {
        self.inner.run(ctx, sess).await
    }
    fn resume(&self, ctx: &Context, req: ResumeRequest) {
        self.inner.resume(ctx, req)
    }
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        self.inner
            .resume_elicitation(ctx, action, content, elicitation_id)
    }
    fn session_store(&self) -> Arc<dyn Store> {
        self.inner.session_store()
    }
    async fn summarize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        additional_prompt: &str,
        events: &EventSink,
    ) {
        self.inner
            .summarize(ctx, sess, additional_prompt, events)
            .await
    }
    async fn update_session_title(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        title: &str,
    ) -> Result<()> {
        self.inner.update_session_title(ctx, sess, title).await
    }
    fn permissions_info(&self) -> Option<PermissionsInfo> {
        self.inner.permissions_info()
    }
    fn steer(&self, ctx: &Context, msg: QueuedMessage) -> Result<()> {
        self.inner.steer(ctx, msg)
    }
    fn follow_up(&self, ctx: &Context, msg: QueuedMessage) -> Result<()> {
        self.inner.follow_up(ctx, msg)
    }
    fn cancel_steer(&self, id: &str) -> bool {
        self.inner.cancel_steer(id)
    }
    fn cancel_follow_up(&self, id: &str) -> bool {
        self.inner.cancel_follow_up(id)
    }
    fn mirrors_elicitation_on_run_stream(&self) -> bool {
        self.inner.mirrors_elicitation_on_run_stream()
    }
    fn queue_status(&self) -> QueueStatus {
        self.inner.queue_status()
    }
    fn toggle_pause(&self, ctx: &Context) -> Result<bool> {
        self.inner.toggle_pause(ctx)
    }
    fn set_agent_model(&self, ctx: &Context, agent_name: &str, model_ref: &str) -> Result<()> {
        self.inner.set_agent_model(ctx, agent_name, model_ref)
    }
}

#[cfg(test)]
#[path = "run_listen_tests.rs"]
mod tests;
