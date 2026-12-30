//! Port of `docker-agent/pkg/tui/service/supervisor/supervisor.go`:
//! manages multi-tab agent sessions, routing scopes, and lifecycle.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::messages::{RouteScope, RoutedMsg, TabInfo, TabsUpdatedMsg};
use crate::tea::{self, Msg, ProgramHandle};

use super::tabstate;

/// Minimal session metadata needed when registering a session (`session.Session`).
#[derive(Debug, Clone, Default)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
}

/// Abstract handle over `*app.App` (avoiding a circular dependency on `ruagent-app`).
pub trait AppHandle: Send + Sync {
    fn start(&self, cancel: CancellationToken);
    fn subscribe_reliable(
        &self,
        cancel: CancellationToken,
        send: Arc<dyn Fn(Msg) + Send + Sync>,
        map: Arc<dyn Fn(Msg, u64) -> Option<Msg> + Send + Sync>,
        on_ready: Box<dyn FnOnce() + Send>,
    );
    fn is_event_generation(&self, generation: u64) -> bool;
    fn retire_events(&self);

    /// The full TUI surface behind this handle, when it has one (spawned
    /// tabs then get their own application, as Go's `*app.App`).
    fn as_tui_app(self: Arc<Self>) -> Option<Arc<dyn crate::tui::app::TuiApp>> {
        None
    }
}

pub type CleanupFn = Box<dyn FnOnce() + Send>;

pub type SessionSpawner = Arc<
    dyn Fn(&str) -> Result<(Arc<dyn AppHandle>, SessionInfo, Option<CleanupFn>), String>
        + Send
        + Sync,
>;

pub struct SessionRunner {
    pub id: String,
    pub app: Option<Arc<dyn AppHandle>>,
    pub working_dir: String,
    pub state: Arc<tabstate::State>,
    pub scope: Arc<RouteScope>,
    cancel: Option<CancellationToken>,
    cleanup: Option<CleanupFn>,
}

struct Inner {
    runners: HashMap<String, Arc<Mutex<SessionRunner>>>,
    order: Vec<String>,
    active_id: String,
    program: Option<ProgramHandle>,
    program_ready_set: bool,
}

/// Manages agent sessions across tabs (`supervisor.Supervisor`).
pub struct Supervisor {
    inner: Arc<RwLock<Inner>>,
    spawner: Option<SessionSpawner>,
    program_ready: Arc<Notify>,
}

impl Supervisor {
    /// A second handle onto the same sessions (Go shares the pointer).
    pub fn clone_handle(&self) -> Supervisor {
        Supervisor {
            inner: Arc::clone(&self.inner),
            spawner: self.spawner.clone(),
            program_ready: Arc::clone(&self.program_ready),
        }
    }

    pub fn new(spawner: Option<SessionSpawner>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Inner {
                runners: HashMap::new(),
                order: Vec::new(),
                active_id: String::new(),
                program: None,
                program_ready_set: false,
            })),
            spawner,
            program_ready: Arc::new(Notify::new()),
        }
    }

    pub fn set_program(&self, program: ProgramHandle) {
        let mut inner = self.inner.write().unwrap();
        inner.program = Some(program);
        if !inner.program_ready_set {
            inner.program_ready_set = true;
            self.program_ready.notify_waiters();
        }
    }

    pub fn add_session(
        &self,
        app: Option<Arc<dyn AppHandle>>,
        sess: SessionInfo,
        working_dir: impl Into<String>,
        cleanup: Option<CleanupFn>,
    ) -> String {
        let working_dir = working_dir.into();
        let cancel = CancellationToken::new();
        let runner = Arc::new(Mutex::new(SessionRunner {
            id: sess.id.clone(),
            app: app.clone(),
            working_dir,
            state: Arc::new(tabstate::State::new(&sess.id, &sess.title)),
            scope: Arc::new(RouteScope::default()),
            cancel: Some(cancel.clone()),
            cleanup,
        }));

        {
            let mut inner = self.inner.write().unwrap();
            inner.runners.insert(sess.id.clone(), runner);
            inner.order.push(sess.id.clone());
            if inner.active_id.is_empty() {
                inner.active_id = sess.id.clone();
            }
        }

        if let Some(app_handle) = app {
            self.subscribe_with_routing(cancel, app_handle, &sess.id);
        }

        sess.id
    }

    pub fn spawn_session(&self, working_dir: &str) -> Result<String, String> {
        let Some(spawner) = &self.spawner else {
            return Err("session spawning is not available".to_string());
        };
        let (app, sess, cleanup) = spawner(working_dir)?;
        Ok(self.add_session(Some(app), sess, working_dir, cleanup))
    }

    fn subscribe_with_routing(
        &self,
        cancel: CancellationToken,
        app_handle: Arc<dyn AppHandle>,
        session_id: &str,
    ) {
        let inner_for_map = Arc::clone(&self.inner);
        let app_for_map = Arc::clone(&app_handle);
        let sid = session_id.to_string();
        let cancel_for_map = cancel.clone();

        let map: Arc<dyn Fn(Msg, u64) -> Option<Msg> + Send + Sync> =
            Arc::new(move |msg, generation| {
                if cancel_for_map.is_cancelled() {
                    return None;
                }
                let inner = inner_for_map.read().unwrap();
                let runner = inner.runners.get(&sid)?;
                let guard = runner.lock().unwrap();
                let matches_app = guard
                    .app
                    .as_ref()
                    .is_some_and(|a| Arc::ptr_eq(a, &app_for_map));
                if !matches_app {
                    return None;
                }
                let scope = Arc::clone(&guard.scope);
                let app_valid = Arc::clone(&app_for_map);
                Some(tea::msg(RoutedMsg {
                    session_id: sid.clone(),
                    inner: msg,
                    valid: Some(Arc::new(move || app_valid.is_event_generation(generation))),
                    scope: Some(scope),
                }))
            });

        let inner_for_send = Arc::clone(&self.inner);
        let ready_notify = Arc::clone(&self.program_ready);
        let cancel_for_send = cancel.clone();

        let send: Arc<dyn Fn(Msg) + Send + Sync> = Arc::new(move |msg| {
            if cancel_for_send.is_cancelled() {
                return;
            }
            let _ = &ready_notify;
            let p = inner_for_send.read().unwrap().program.clone();
            if let Some(p) = p {
                if !cancel_for_send.is_cancelled() {
                    p.send(msg);
                }
            }
        });

        let app_for_start = Arc::clone(&app_handle);
        let cancel_for_start = cancel.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        app_handle.subscribe_reliable(
            cancel,
            send,
            map,
            Box::new(move || {
                let _ = tx.send(());
            }),
        );
        let _ = rx.recv();
        app_for_start.start(cancel_for_start);
    }

    pub fn retire_page(&self, tab_id: &str) {
        let inner = self.inner.read().unwrap();
        if let Some(runner) = inner.runners.get(tab_id) {
            let mut guard = runner.lock().unwrap();
            if let Some(app) = &guard.app {
                app.retire_events();
            }
            guard.scope = Arc::new(RouteScope::default());
        }
    }

    fn notify_tabs_updated_locked(&self, inner: &Inner) {
        let Some(p) = inner.program.clone() else {
            return;
        };
        let tabs = build_tab_info_locked(inner);
        let active_idx = active_index_locked(inner);
        std::thread::spawn(move || {
            p.send(tea::msg(TabsUpdatedMsg { tabs, active_idx }));
        });
    }

    pub fn switch_to(&self, session_id: &str) -> Option<Arc<Mutex<SessionRunner>>> {
        let mut inner = self.inner.write().unwrap();
        let runner = inner.runners.get(session_id).cloned()?;
        inner.active_id = session_id.to_string();
        runner.lock().unwrap().state.acknowledge();
        self.notify_tabs_updated_locked(&inner);
        Some(runner)
    }

    pub fn active_runner(&self) -> Option<Arc<Mutex<SessionRunner>>> {
        let inner = self.inner.read().unwrap();
        inner.runners.get(&inner.active_id).cloned()
    }

    pub fn get_runner(&self, session_id: &str) -> Option<Arc<Mutex<SessionRunner>>> {
        let inner = self.inner.read().unwrap();
        inner.runners.get(session_id).cloned()
    }

    pub fn set_runner_title(&self, session_id: &str, title: &str) {
        let inner = self.inner.read().unwrap();
        if let Some(runner) = inner.runners.get(session_id) {
            runner.lock().unwrap().state.set_title(title);
            self.notify_tabs_updated_locked(&inner);
        }
    }

    pub fn replace_runner_app(
        &self,
        session_id: &str,
        new_app: Arc<dyn AppHandle>,
        working_dir: impl Into<String>,
        cleanup: Option<CleanupFn>,
    ) {
        let new_cancel = CancellationToken::new();
        let old_cleanup = {
            let inner = self.inner.write().unwrap();
            let Some(runner) = inner.runners.get(session_id).cloned() else {
                return;
            };
            let mut guard = runner.lock().unwrap();
            if let Some(prev) = guard.cancel.take() {
                prev.cancel();
            }
            let old_cleanup = guard.cleanup.take();
            guard.scope = Arc::new(RouteScope::default());
            guard.app = Some(Arc::clone(&new_app));
            guard.working_dir = working_dir.into();
            guard.cleanup = cleanup;
            guard.cancel = Some(new_cancel.clone());
            self.notify_tabs_updated_locked(&inner);
            old_cleanup
        };

        if let Some(c) = old_cleanup {
            std::thread::spawn(c);
        }
        self.subscribe_with_routing(new_cancel, new_app, session_id);
    }

    pub fn active_id(&self) -> String {
        self.inner.read().unwrap().active_id.clone()
    }

    pub fn spawner(&self) -> Option<&SessionSpawner> {
        self.spawner.as_ref()
    }

    pub fn close_session(&self, session_id: &str) -> String {
        let (cleanup, active_id) = {
            let mut inner = self.inner.write().unwrap();
            let Some(runner) = inner.runners.remove(session_id) else {
                return inner.active_id.clone();
            };

            let cleanup = {
                let mut guard = runner.lock().unwrap();
                if let Some(c) = guard.cancel.take() {
                    c.cancel();
                }
                guard.cleanup.take()
            };

            let mut closed_idx = 0usize;
            if let Some(pos) = inner.order.iter().position(|id| id == session_id) {
                closed_idx = pos;
                inner.order.remove(pos);
            }

            if inner.active_id == session_id {
                if inner.order.is_empty() {
                    inner.active_id.clear();
                } else {
                    let next_idx = closed_idx.saturating_sub(1);
                    inner.active_id = inner.order[next_idx].clone();
                }
            }

            self.notify_tabs_updated_locked(&inner);
            (cleanup, inner.active_id.clone())
        };

        if let Some(c) = cleanup {
            std::thread::spawn(c);
        }
        active_id
    }

    pub fn count(&self) -> usize {
        self.inner.read().unwrap().runners.len()
    }

    pub fn get_tabs(&self) -> (Vec<TabInfo>, usize) {
        let inner = self.inner.read().unwrap();
        (build_tab_info_locked(&inner), active_index_locked(&inner))
    }

    pub fn reorder_tab(&self, from_idx: usize, to_idx: usize) {
        let mut inner = self.inner.write().unwrap();
        let len = inner.order.len();
        if from_idx >= len || to_idx >= len || from_idx == to_idx {
            return;
        }
        let id = inner.order.remove(from_idx);
        inner.order.insert(to_idx, id);
        self.notify_tabs_updated_locked(&inner);
    }

    pub fn shutdown(&self) {
        let cleanups = {
            let mut inner = self.inner.write().unwrap();
            let mut cleanups = Vec::new();
            for runner in inner.runners.values() {
                let mut guard = runner.lock().unwrap();
                if let Some(c) = guard.cancel.take() {
                    c.cancel();
                }
                if let Some(c) = guard.cleanup.take() {
                    cleanups.push(c);
                }
            }
            let count = inner.runners.len();
            inner.runners.clear();
            inner.order.clear();
            inner.active_id.clear();
            tracing::debug!(sessions = count, "Supervisor shutdown complete");
            cleanups
        };

        for cleanup in cleanups {
            cleanup();
        }
    }
}

fn build_tab_info_locked(inner: &Inner) -> Vec<TabInfo> {
    let mut tabs = Vec::with_capacity(inner.order.len());
    for id in &inner.order {
        let Some(runner) = inner.runners.get(id) else {
            continue;
        };
        let guard = runner.lock().unwrap();
        let (mut title, is_running, needs_attention) = guard.state.snapshot();
        if title.is_empty() {
            title = Path::new(&guard.working_dir)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_string());
        }
        tabs.push(TabInfo {
            session_id: id.clone(),
            title,
            is_active: id == &inner.active_id,
            is_running,
            needs_attention,
        });
    }
    tabs
}

fn active_index_locked(inner: &Inner) -> usize {
    inner
        .order
        .iter()
        .position(|id| id == &inner.active_id)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_runtime::runtime::event::Event;

    fn new_test_supervisor(ids: &[&str], active_id: &str) -> Supervisor {
        let s = Supervisor::new(None);
        {
            let mut inner = s.inner.write().unwrap();
            for &id in ids {
                inner.runners.insert(
                    id.to_string(),
                    Arc::new(Mutex::new(SessionRunner {
                        id: id.to_string(),
                        app: None,
                        working_dir: String::new(),
                        state: Arc::new(tabstate::State::new(id, "")),
                        scope: Arc::new(RouteScope::default()),
                        cancel: None,
                        cleanup: None,
                    })),
                );
                inner.order.push(id.to_string());
            }
            inner.active_id = active_id.to_string();
        }
        s
    }

    #[test]
    fn close_session_focuses_previous_tab() {
        let s = new_test_supervisor(&["A", "B", "C"], "C");
        let next = s.close_session("C");
        assert_eq!(next, "B");
        assert_eq!(s.active_id(), "B");
        assert_eq!(s.inner.read().unwrap().order, vec!["A", "B"]);
    }

    #[test]
    fn close_session_focuses_previous_tab_middle() {
        let s = new_test_supervisor(&["A", "B", "C"], "B");
        let next = s.close_session("B");
        assert_eq!(next, "A");
        assert_eq!(s.active_id(), "A");
        assert_eq!(s.inner.read().unwrap().order, vec!["A", "C"]);
    }

    #[test]
    fn close_session_first_tab_focuses_new_first() {
        let s = new_test_supervisor(&["A", "B", "C"], "A");
        let next = s.close_session("A");
        assert_eq!(next, "B");
        assert_eq!(s.active_id(), "B");
        assert_eq!(s.inner.read().unwrap().order, vec!["B", "C"]);
    }

    #[test]
    fn close_session_last_remaining() {
        let s = new_test_supervisor(&["A"], "A");
        let next = s.close_session("A");
        assert!(next.is_empty());
        assert!(s.active_id().is_empty());
        assert!(s.inner.read().unwrap().order.is_empty());
    }

    #[test]
    fn close_session_inactive_tab() {
        let s = new_test_supervisor(&["A", "B", "C"], "A");
        let next = s.close_session("C");
        assert_eq!(next, "A");
        assert_eq!(s.active_id(), "A");
        assert_eq!(s.inner.read().unwrap().order, vec!["A", "B"]);
    }

    #[test]
    fn close_session_non_existent() {
        let s = new_test_supervisor(&["A", "B"], "A");
        let next = s.close_session("Z");
        assert_eq!(next, "A");
        assert_eq!(s.inner.read().unwrap().order, vec!["A", "B"]);
    }

    #[test]
    fn close_session_two_tabs_close_second() {
        let s = new_test_supervisor(&["A", "B"], "B");
        let next = s.close_session("B");
        assert_eq!(next, "A");
        assert_eq!(s.active_id(), "A");
        assert_eq!(s.inner.read().unwrap().order, vec!["A"]);
    }

    #[test]
    fn retire_page_changes_delivery_scope() {
        let s = new_test_supervisor(&["A", "B"], "A");
        s.retire_page("A");
        let before = Arc::clone(&s.get_runner("A").unwrap().lock().unwrap().scope);
        s.retire_page("A");
        let after = Arc::clone(&s.get_runner("A").unwrap().lock().unwrap().scope);
        assert!(!Arc::ptr_eq(&before, &after));
        s.retire_page("gone");
    }

    #[test]
    fn restored_conversation_keeps_tab_routing_identity() {
        let s = new_test_supervisor(&["tab"], "tab");
        let runner = s.get_runner("tab").unwrap();
        runner.lock().unwrap().state.replace_session("restored");
        runner
            .lock()
            .unwrap()
            .state
            .apply(&tea::msg(Event::stream_started("restored", "agent")), true);
        let (tabs, _) = s.get_tabs();
        assert_eq!(tabs[0].session_id, "tab");
        assert!(tabs[0].is_running);

        runner.lock().unwrap().state.apply(
            &tea::msg(Event::stream_stopped("tab", "agent", "", None)),
            true,
        );
        let (tabs, _) = s.get_tabs();
        assert!(tabs[0].is_running);

        runner.lock().unwrap().state.apply(
            &tea::msg(Event::stream_stopped("restored", "agent", "", None)),
            true,
        );
        let (tabs, _) = s.get_tabs();
        assert!(!tabs[0].is_running);
    }
}
