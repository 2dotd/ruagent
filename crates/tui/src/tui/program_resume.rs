//! Port of `docker-agent/pkg/tui/program_resume.go` plus the
//! `WithProgramResume` / `WithInstanceTabs` options and `restoreInstanceTabs`
//! (`tui.go`, `tabs.go`): the UI-side seam of terminal program resume.
//!

use std::sync::Arc;

use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::safety::PermissionsConfig;
use ruagent_runtime::session::store::Store as SessionStore;
use ruagent_runtime::session::{SafetyPolicy, SharedSession};
use tokio_util::sync::CancellationToken;

use crate::dialog::common::dialog::CloseDialogMsg;
use crate::messages::{
    BranchFromEditMsg, ChangeModelMsg, ClearSessionMsg, CloseTabMsg, DeleteSessionMsg,
    ExitSessionMsg, ForkSessionMsg, LoadSessionMsg, NewSessionMsg, ReorderTabMsg, RoutedMsg,
    SendMsg, SpawnSessionMsg, SwitchTabMsg, TabsUpdatedMsg, ToggleSessionStarMsg, ToggleYoloMsg,
};
use crate::service::supervisor::{CleanupFn, SessionInfo};
use crate::service::SessionState;
use crate::tea::{Msg, ResumeMsg};

use super::app::TuiApp;
use super::model::{AppModel, TuiOption};

/// Read-only UI snapshot of one open tab (`ProgramResumeTab`).
#[derive(Clone, Default)]
pub struct ProgramResumeTab {
    pub session_id: String,
    pub working_dir: String,
    pub safety: SafetyPolicy,
    pub permissions: Option<PermissionsConfig>,
    pub pending: bool,
    pub store: Option<Arc<dyn SessionStore>>,
}

/// Ordered tabs and the active tab index; `-1` when there is none.
#[derive(Clone, Default)]
pub struct ProgramResumeSnapshot {
    pub tabs: Vec<ProgramResumeTab>,
    pub active_index: isize,
}

/// An already-loaded persisted tab restored by `--resume-instance`.
pub struct InstanceTab {
    pub app: Arc<dyn TuiApp>,
    pub session: SharedSession,
    pub working_dir: String,
    pub cleanup: Option<CleanupFn>,
}

pub type ResumeUpdateFn = Arc<dyn Fn(ProgramResumeSnapshot) + Send + Sync>;
pub type ResumeHookFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(crate) struct ProgramResumeState {
    update: Option<ResumeUpdateFn>,
    clear: Option<ResumeHookFn>,
    continued: Option<ResumeHookFn>,
    instance_tabs: Vec<InstanceTab>,
    instance_active_id: String,
    /// Go `shutdownDone`: the (cancellable) context the TUI was started with.
    shutdown: Option<CancellationToken>,
}

/// Go `WithInstanceTabs`: restores an instance's ordered tabs and active tab.
pub fn with_instance_tabs(extra_tabs: Vec<InstanceTab>, active_session_id: String) -> TuiOption {
    Box::new(move |m| {
        m.program_resume.instance_tabs = extra_tabs;
        m.program_resume.instance_active_id = active_session_id;
        m.isolate_tab_state = true;
        m.explicit_session = true;
    })
}

/// Go `WithProgramResume`: wires terminal resume reporting to the tab lifecycle.
pub fn with_program_resume(
    update: Option<ResumeUpdateFn>,
    clear_report: Option<ResumeHookFn>,
    continued: Option<ResumeHookFn>,
) -> TuiOption {
    Box::new(move |m| {
        m.program_resume.update = update;
        m.program_resume.clear = clear_report;
        m.program_resume.continued = continued;
    })
}

/// Go `shouldUpdateProgramResume`: only messages that can change the tab
/// set, active tab, session identity, workspace, safety, permissions or
/// persistence trigger a snapshot.
pub(crate) fn should_update_program_resume(msg: &Msg) -> bool {
    if let Some(routed) = msg.downcast_ref::<RoutedMsg>() {
        return should_update_program_resume(&routed.inner);
    }
    if let Some(ev) = msg.downcast_ref::<Event>() {
        return matches!(
            ev,
            Event::UserMessage { .. }
                | Event::StreamStarted { .. }
                | Event::StreamStopped { .. }
                | Event::SessionTitle { .. }
                | Event::ToolCallResponse { .. }
                | Event::Error { .. }
                | Event::Paused { .. }
        );
    }
    msg.is::<ResumeMsg>()
        || msg.is::<CloseDialogMsg>()
        || msg.is::<TabsUpdatedMsg>()
        || msg.is::<SpawnSessionMsg>()
        || msg.is::<SwitchTabMsg>()
        || msg.is::<CloseTabMsg>()
        || msg.is::<ReorderTabMsg>()
        || msg.is::<NewSessionMsg>()
        || msg.is::<ClearSessionMsg>()
        || msg.is::<ExitSessionMsg>()
        || msg.is::<LoadSessionMsg>()
        || msg.is::<BranchFromEditMsg>()
        || msg.is::<ForkSessionMsg>()
        || msg.is::<DeleteSessionMsg>()
        || msg.is::<ToggleSessionStarMsg>()
        || msg.is::<ToggleYoloMsg>()
        || msg.is::<SendMsg>()
        || msg.is::<ChangeModelMsg>()
}

impl AppModel {
    /// Records the shutdown signal and mounts instance tabs; called by `new`
    /// once options are applied.
    pub(crate) fn init_program_resume(&mut self, shutdown: CancellationToken) {
        self.program_resume.shutdown = Some(shutdown);
        self.restore_instance_tabs();
    }

    fn shutting_down(&self) -> bool {
        self.program_resume
            .shutdown
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }

    /// Go `restoreInstanceTabs`: mounts the already-loaded tabs in saved
    /// order. The active tab is selected directly instead of through Go's
    /// `pendingActiveTab`, because `init` only initialises the active tab.
    fn restore_instance_tabs(&mut self) {
        let initial_tab_id = self.active_tab_id.clone();
        for tab in std::mem::take(&mut self.program_resume.instance_tabs) {
            let (info, ss) = {
                let sess = tab.session.read().unwrap();
                let ss = SessionState::new(Some(&sess));
                ss.set_current_agent_name(sess.agent_name.clone());
                (
                    SessionInfo {
                        id: sess.id.clone(),
                        title: sess.title.clone(),
                    },
                    Arc::new(ss),
                )
            };
            let handle = Arc::clone(&tab.app).as_app_handle();
            let id = self
                .supervisor
                .add_session(Some(handle), info, &tab.working_dir, tab.cleanup);
            let tm = self.build_tab(id.clone(), tab.app, ss, tab.working_dir, true);
            self.tabs.insert(id, tm);
        }
        let active = std::mem::take(&mut self.program_resume.instance_active_id);
        if active.is_empty() || active == initial_tab_id || !self.tabs.contains_key(&active) {
            return;
        }
        if let Some(initial) = self.tabs.get_mut(&initial_tab_id) {
            initial.needs_init = true;
        }
        let _ = self.supervisor.switch_to(&active);
        if let Some(tab) = self.tabs.get_mut(&active) {
            tab.needs_init = false;
            self.application = Arc::clone(&tab.app);
        }
        self.active_tab_id = active;
    }

    /// Go `programResumeSnapshot`.
    pub(crate) fn program_resume_snapshot(&self) -> ProgramResumeSnapshot {
        let (infos, active_idx) = self.supervisor.get_tabs();
        if infos.is_empty() || active_idx >= infos.len() {
            return ProgramResumeSnapshot {
                tabs: Vec::new(),
                active_index: -1,
            };
        }
        let tabs = infos
            .iter()
            .map(|info| {
                let Some(tm) = self.tabs.get(&info.session_id) else {
                    return ProgramResumeTab {
                        pending: true,
                        ..Default::default()
                    };
                };
                if let Some(pending) = &tm.pending_restore {
                    return ProgramResumeTab {
                        session_id: pending.clone(),
                        working_dir: self
                            .supervisor
                            .get_runner(&info.session_id)
                            .map(|r| r.lock().unwrap().working_dir.clone())
                            .unwrap_or_default(),
                        pending: true,
                        store: tm.app.session_store(),
                        ..Default::default()
                    };
                }
                match tm.app.session() {
                    Some(sess) => {
                        let s = sess.read().unwrap();
                        ProgramResumeTab {
                            session_id: s.id.clone(),
                            working_dir: s.working_dir.clone(),
                            safety: s.get_safety_policy(),
                            permissions: s.permissions.clone(),
                            pending: false,
                            store: tm.app.session_store(),
                        }
                    }
                    None => ProgramResumeTab {
                        pending: true,
                        ..Default::default()
                    },
                }
            })
            .collect();
        ProgramResumeSnapshot {
            tabs,
            active_index: active_idx as isize,
        }
    }

    /// Go `updateProgramResume`: hands the snapshot to the reporter, which
    /// does all I/O off the UI loop.
    pub(crate) fn update_program_resume(&self) {
        let Some(update) = self.program_resume.update.clone() else {
            return;
        };
        if self.shutting_down() {
            return;
        }
        update(self.program_resume_snapshot());
    }

    /// Go: `Update` reports `tea.ResumeMsg` to the reporter.
    pub(crate) fn program_resume_continued(&self) {
        if let Some(f) = &self.program_resume.continued {
            f();
        }
    }

    /// Go `clearProgramResume`: intentional exit; fires once.
    pub(crate) fn clear_program_resume(&mut self) {
        let Some(clear) = self.program_resume.clear.clone() else {
            return;
        };
        if self.shutting_down() {
            return;
        }
        clear();
        self.program_resume.update = None;
        self.program_resume.clear = None;
        self.program_resume.continued = None;
    }
}
