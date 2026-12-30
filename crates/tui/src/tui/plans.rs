//! Port of `docker-agent/pkg/tui/plans.go`: the `/plans` browser, detail,
//! export, status, delete and editor-driven create/update flows. Every
//! read and write runs off the update loop under a bounded timeout.

use std::future::Future;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ruagent_runtime::plans::{
    self, shared_ref, CreateRequest, DeleteRequest, ExportRequest, ExportResult, ListResult, Plan,
    PlansError, Ref, SetStatusRequest, UpdateRequest,
};
use ruagent_tools::builtin::plan as planstore;

use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{
    is_plan_browser, is_plan_dialog, new_plan_browser_dialog, new_plan_detail_dialog,
    ClosePlanDetailMsg, PlanBrowserDataMsg, PlanDetailDataMsg,
};
use crate::internal::editorname;
use crate::messages::{
    CreatePlanMsg, DeletePlanMsg, EditPlanMsg, ExportPlanMsg, OpenPlanDetailMsg, SetPlanStatusMsg,
};
use crate::tea::{self, Cmd, Msg};

use super::model::AppModel;

/// Go `defaultPlanMutationTimeout`.
pub(crate) const DEFAULT_PLAN_MUTATION_TIMEOUT: Duration = Duration::from_secs(5);
/// Go `defaultPlanReadTimeout`.
pub(crate) const DEFAULT_PLAN_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// A failed plan operation: a hit deadline (Go `context.DeadlineExceeded`)
/// or a typed service error.
#[derive(Debug)]
pub(crate) enum PlanOpError {
    Timeout,
    Plans(PlansError),
}

impl std::fmt::Display for PlanOpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanOpError::Timeout => f.write_str("context deadline exceeded"),
            PlanOpError::Plans(e) => write!(f, "{e}"),
        }
    }
}

impl PlanOpError {
    fn is_not_found(&self) -> bool {
        matches!(self, PlanOpError::Plans(PlansError::NotFound { .. }))
    }
}

async fn bounded<T, F>(timeout: Duration, fut: F) -> Result<T, PlanOpError>
where
    F: Future<Output = plans::Result<T>>,
{
    match tokio::time::timeout(timeout, fut).await {
        Ok(r) => r.map_err(PlanOpError::Plans),
        Err(_) => Err(PlanOpError::Timeout),
    }
}

/// Go `planDetailFetch`.
pub(crate) struct PlanDetailFetch {
    plan_ref: Ref,
    result: Result<Plan, PlanOpError>,
}

/// Go `planBrowserLoadedMsg`.
pub(crate) struct PlanBrowserLoadedMsg {
    result: Result<ListResult, PlanOpError>,
}

/// Go `planRefreshedMsg`.
pub(crate) struct PlanRefreshedMsg {
    list: Result<ListResult, PlanOpError>,
    details: Vec<PlanDetailFetch>,
    notify_warnings: bool,
}

/// Go `planDetailLoadedMsg`.
pub(crate) struct PlanDetailLoadedMsg {
    plan_ref: Ref,
    result: Result<Plan, PlanOpError>,
}

/// Go `planExportResultMsg`.
pub(crate) struct PlanExportResultMsg {
    path: String,
    exists: bool,
    stat_err: Option<String>,
    result: Option<Result<ExportResult, PlanOpError>>,
}

/// Go `planStatusResultMsg`.
pub(crate) struct PlanStatusResultMsg {
    result: Result<Plan, PlanOpError>,
}

/// Go `planDeleteResultMsg`.
pub(crate) struct PlanDeleteResultMsg {
    plan_ref: Ref,
    expected_version: i64,
    result: Result<(), PlanOpError>,
}

/// Go `planWriteResultMsg`: the draft is only removed once the write was
/// confirmed, so no edit is ever lost.
pub(crate) struct PlanWriteResultMsg {
    plan_ref: Ref,
    create: bool,
    draft_path: String,
    empty_draft: bool,
    read_err: Option<String>,
    result: Option<Result<Plan, PlanOpError>>,
}

/// Go `planEditReadyMsg`.
pub(crate) struct PlanEditReadyMsg {
    sidebar_request: u64,
    plan_ref: Ref,
    expected_version: i64,
    current_version: i64,
    draft_path: String,
    draft_err: Option<String>,
    err: Option<PlanOpError>,
}

/// Go `planEditorClosedMsg`.
#[derive(Clone)]
pub(crate) struct PlanEditorClosedMsg {
    sidebar_request: u64,
    plan_ref: Ref,
    expected_version: i64,
    create: bool,
    path: String,
    err: Option<String>,
}

/// Go `planVersionOf`.
fn plan_version_of(p: &Plan) -> i64 {
    p.version.unwrap_or(0)
}

/// Go `planExportFilename`.
fn plan_export_filename(r: &Ref) -> String {
    format!("{}.md", r.name)
}

/// Go `planDraftPattern`.
fn plan_draft_pattern(r: &Ref) -> String {
    format!("cagent-plan-{}-*.md", r.name)
}

/// Go `planDraftFile` (`os.CreateTemp`): `*` becomes a random suffix.
pub(crate) fn plan_draft_file(pattern: &str, content: &str) -> std::io::Result<String> {
    let dir = std::env::temp_dir();
    for _ in 0..16 {
        let suffix: u32 = rand::random();
        let name = pattern.replacen('*', &suffix.to_string(), 1);
        let path = dir.join(name);
        let mut f = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let path_str = path.to_string_lossy().to_string();
        if let Err(e) = f.write_all(content.as_bytes()).and_then(|()| f.flush()) {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path_str);
    }
    Err(std::io::Error::other("could not create a unique temp file"))
}

/// Go `readPlanDraft`: bounded and hang-safe; only a regular file is
/// accepted, checked on the opened descriptor.
fn read_plan_draft(path: &str) -> Result<String, String> {
    let f = planstore::open_content_file(Path::new(path)).map_err(|e| e.to_string())?;
    let info = f.metadata().map_err(|e| e.to_string())?;
    if !info.is_file() {
        return Err(format!("draft {path} is not a regular file"));
    }
    let max = planstore::MAX_PLAN_CONTENT_SIZE;
    if info.len() as usize > max {
        return Err(format!(
            "draft exceeds the maximum plan size ({} bytes; max {max})",
            info.len()
        ));
    }
    let mut data = Vec::new();
    f.take(max as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > max {
        return Err(format!(
            "draft exceeds the maximum plan size (max {max} bytes)"
        ));
    }
    String::from_utf8(data).map_err(|e| e.to_string())
}

/// Go `planErrorCmd`: typed errors map onto distinguishable notifications.
fn plan_error_cmd(err: &PlanOpError) -> Cmd {
    match err {
        PlanOpError::Plans(PlansError::Conflict {
            name,
            expected,
            current,
        }) => notification::error_cmd(format!(
            "Version conflict on plan {name:?}: expected v{expected} but it is at v{current}. Refresh (r) and retry."
        )),
        PlanOpError::Plans(PlansError::NotFound { scope, name }) => notification::warning_cmd(
            format!("No {scope} plan {name:?} — it may have been deleted; refresh (r)."),
        ),
        PlanOpError::Plans(PlansError::Validation(message)) => {
            notification::error_cmd(format!("Invalid input: {message}"))
        }
        PlanOpError::Plans(PlansError::Corrupt { name, err, .. }) => notification::error_cmd(
            format!("Plan {name:?} is corrupt and cannot be read ({err}). Delete it to recover."),
        ),
        other => notification::error_cmd(format!("Plan storage failure: {other}")),
    }
}

/// Go `planWarningsCmds`.
fn plan_warnings_cmds(warnings: &[String]) -> Vec<Cmd> {
    if warnings.is_empty() {
        return Vec::new();
    }
    vec![notification::warning_cmd(format!(
        "{} plan(s) could not be read: {}",
        warnings.len(),
        warnings.join("; ")
    ))]
}

impl AppModel {
    fn plan_mutation_timeout_or_default(&self) -> Duration {
        if self.plan_mutation_timeout.is_zero() {
            DEFAULT_PLAN_MUTATION_TIMEOUT
        } else {
            self.plan_mutation_timeout
        }
    }

    fn plan_read_timeout_or_default(&self) -> Duration {
        if self.plan_read_timeout.is_zero() {
            DEFAULT_PLAN_READ_TIMEOUT
        } else {
            self.plan_read_timeout
        }
    }

    /// Go `plansService`: built lazily so the plans directory resolves after
    /// path configuration.
    pub(crate) fn plans_service(&mut self) -> Arc<dyn plans::Service> {
        if self.plans_svc.is_none() {
            self.plans_svc = Some(plans::new_service(planstore::shared_storage()));
        }
        Arc::clone(self.plans_svc.as_ref().expect("set above"))
    }

    /// Go `planDialogOpen`.
    pub(crate) fn plan_dialog_open(&mut self) -> bool {
        self.dialog_mgr.has_dialog_mut(&mut |d| is_plan_dialog(d))
    }

    /// Go `planBrowserOpen`.
    fn plan_browser_open(&mut self) -> bool {
        self.dialog_mgr.has_dialog_mut(&mut |d| is_plan_browser(d))
    }

    /// Go `planDetailOpen`.
    fn plan_detail_open(&self, r: &Ref) -> bool {
        self.dialog_mgr
            .has_dialog(&|d| d.plan_ref() == Some(r.name.as_str()))
    }

    fn top_plan_detail_is(&mut self, r: &Ref) -> bool {
        self.dialog_mgr
            .top_dialog()
            .is_some_and(|d| d.plan_ref() == Some(r.name.as_str()))
    }

    /// Go `handleShowPlanBrowser`: one browser only.
    pub(crate) fn handle_show_plan_browser(&mut self) -> Cmd {
        if self.plan_browser_open() || self.plan_browser_load_in_flight {
            return Cmd::none();
        }
        self.plan_browser_load_in_flight = true;
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_read_timeout_or_default(),
        );
        Cmd::new(async move {
            let result = bounded(timeout, svc.list(&ctx)).await;
            Some(tea::msg(PlanBrowserLoadedMsg { result }))
        })
    }

    /// Go `handlePlanBrowserLoaded`.
    fn handle_plan_browser_loaded(&mut self, msg: PlanBrowserLoadedMsg) -> Cmd {
        // Clear the guard first so a failed open never wedges /plans.
        self.plan_browser_load_in_flight = false;
        let result = match msg.result {
            Err(err) => return self.plan_read_failure_cmd(&err),
            Ok(r) => r,
        };
        if self.plan_browser_open() {
            return Cmd::none();
        }
        let warnings = result.warnings.clone();
        let mut cmds = vec![cmd_handler(OpenDialogMsg {
            model: new_plan_browser_dialog(result),
            originating_event: None,
        })];
        cmds.extend(plan_warnings_cmds(&warnings));
        tea::sequence(cmds)
    }

    /// Go `planRefreshCmd`: at most one reload runs at a time; requests
    /// arriving meanwhile are coalesced into a single follow-up.
    pub(crate) fn plan_refresh_cmd(&mut self, notify_warnings: bool) -> Cmd {
        if self.plan_refresh_in_flight {
            self.plan_refresh_queued = true;
            self.plan_refresh_queued_warnings |= notify_warnings;
            return Cmd::none();
        }
        self.plan_refresh_in_flight = true;
        let mut sidebar_cmd = Cmd::none();
        if self.plan_sidebar_enabled() {
            let mut data = self.plan_sidebar_data.clone();
            data.loading = true;
            sidebar_cmd = self.update_plan_sidebar(data);
        }
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_read_timeout_or_default(),
        );
        let refs = self.open_plan_detail_refs();
        let read = Cmd::new(async move {
            // One shared deadline for the whole reload.
            let deadline = tokio::time::Instant::now() + timeout;
            let left = || deadline.saturating_duration_since(tokio::time::Instant::now());
            let list = bounded(left(), svc.list(&ctx)).await;
            let mut details = Vec::new();
            for plan_ref in refs {
                let result = bounded(left(), svc.get(&ctx, &plan_ref)).await;
                details.push(PlanDetailFetch { plan_ref, result });
            }
            Some(tea::msg(PlanRefreshedMsg {
                list,
                details,
                notify_warnings,
            }))
        });
        tea::batch(vec![sidebar_cmd, read])
    }

    /// Go `appendPlanRefreshCmd`.
    fn append_plan_refresh_cmd(&mut self, mut cmds: Vec<Cmd>) -> Vec<Cmd> {
        let cmd = self.plan_refresh_cmd(false);
        if !cmd.is_none() {
            cmds.push(cmd);
        }
        cmds
    }

    /// Go `handlePlanRefreshed`.
    fn handle_plan_refreshed(&mut self, msg: PlanRefreshedMsg) -> Cmd {
        self.plan_refresh_in_flight = false;
        if !self.plan_data_visible() {
            self.plan_refresh_queued = false;
            self.plan_refresh_queued_warnings = false;
            self.plan_sidebar_data.loading = false;
            return Cmd::none();
        }
        let mut cmds = Vec::new();
        let mut data = self.plan_sidebar_data.clone();
        data.loading = false;
        match &msg.list {
            Ok(list) => {
                data.err = None;
                data.result = list.clone();
            }
            Err(err) => data.err = Some(err.to_string()),
        }
        cmds.push(self.update_plan_sidebar(data));
        match msg.list {
            Err(err) => {
                if self.plan_dialog_open() || msg.notify_warnings {
                    cmds.push(self.plan_read_failure_cmd(&err));
                }
            }
            Ok(list) => {
                let warnings = list.warnings.clone();
                cmds.push(cmd_handler(PlanBrowserDataMsg { result: list }));
                if msg.notify_warnings {
                    cmds.extend(plan_warnings_cmds(&warnings));
                }
            }
        }
        for fetch in msg.details {
            match fetch.result {
                Err(err) => {
                    // Only a topmost detail can be closed or notified safely.
                    if !self.top_plan_detail_is(&fetch.plan_ref) {
                        continue;
                    }
                    if err.is_not_found() {
                        cmds.push(cmd_handler(ClosePlanDetailMsg {
                            plan_ref: fetch.plan_ref.name.clone(),
                        }));
                    }
                    cmds.push(self.plan_read_failure_cmd(&err));
                }
                Ok(plan) => cmds.push(cmd_handler(PlanDetailDataMsg { plan })),
            }
        }
        if self.plan_refresh_queued {
            self.plan_refresh_queued = false;
            let notify = self.plan_refresh_queued_warnings;
            self.plan_refresh_queued_warnings = false;
            let cmd = self.plan_refresh_cmd(notify);
            if !cmd.is_none() {
                cmds.push(cmd);
            }
        }
        tea::sequence(cmds)
    }

    /// Go `openPlanDetailRefs`: every open detail, buried ones included.
    fn open_plan_detail_refs(&mut self) -> Vec<Ref> {
        let mut refs = Vec::new();
        self.dialog_mgr.has_dialog_mut(&mut |d| {
            if let Some(name) = d.plan_ref() {
                refs.push(shared_ref(name));
            }
            false
        });
        refs
    }

    /// Go `handleOpenPlanDetail`: one detail per plan.
    fn handle_open_plan_detail(&mut self, plan_ref: Ref) -> Cmd {
        if self.plan_detail_open(&plan_ref)
            || self.plan_detail_loads_in_flight.contains(&plan_ref.name)
        {
            return Cmd::none();
        }
        self.plan_detail_loads_in_flight
            .insert(plan_ref.name.clone());
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_read_timeout_or_default(),
        );
        Cmd::new(async move {
            let result = bounded(timeout, svc.get(&ctx, &plan_ref)).await;
            Some(tea::msg(PlanDetailLoadedMsg { plan_ref, result }))
        })
    }

    /// Go `handlePlanDetailLoaded`: dropped when no plan dialog is open.
    fn handle_plan_detail_loaded(&mut self, msg: PlanDetailLoadedMsg) -> Cmd {
        self.plan_detail_loads_in_flight.remove(&msg.plan_ref.name);
        if !self.plan_dialog_open() {
            return Cmd::none();
        }
        let plan = match msg.result {
            Err(err) => return self.plan_read_failure_cmd(&err),
            Ok(p) => p,
        };
        if self.plan_detail_open(&msg.plan_ref) {
            return Cmd::none();
        }
        cmd_handler(OpenDialogMsg {
            model: new_plan_detail_dialog(plan),
            originating_event: None,
        })
    }

    /// Go `handleExportPlan`: at most one export per destination.
    fn handle_export_plan(&mut self, plan_ref: Ref) -> Cmd {
        let path = Path::new(&self.active_working_dir())
            .join(plan_export_filename(&plan_ref))
            .to_string_lossy()
            .to_string();
        if self.plan_exports_in_flight.contains(&path) {
            return notification::info_cmd(format!(
                "An export to {path} is already running — wait for its result."
            ));
        }
        self.plan_exports_in_flight.insert(path.clone());
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_read_timeout_or_default(),
        );
        Cmd::new(async move {
            let mut msg = PlanExportResultMsg {
                path: path.clone(),
                exists: false,
                stat_err: None,
                result: None,
            };
            // Refuse to overwrite: the default path is deterministic.
            match std::fs::symlink_metadata(&path) {
                Ok(_) => {
                    msg.exists = true;
                    return Some(tea::msg(msg));
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    msg.stat_err = Some(e.to_string());
                    return Some(tea::msg(msg));
                }
                Err(_) => {}
            }
            let req = ExportRequest {
                r#ref: plan_ref,
                path,
                force: false,
            };
            msg.result = Some(bounded(timeout, svc.export(&ctx, req)).await);
            Some(tea::msg(msg))
        })
    }

    /// Go `handlePlanExportResult`.
    fn handle_plan_export_result(&mut self, msg: PlanExportResultMsg) -> Cmd {
        self.plan_exports_in_flight.remove(&msg.path);
        if msg.exists {
            return notification::error_cmd(format!(
                "{} already exists — move it away, or export to a custom path with 'docker agent plans export'.",
                msg.path
            ));
        }
        if let Some(err) = msg.stat_err {
            return notification::error_cmd(format!("Cannot export to {}: {err}", msg.path));
        }
        match msg.result {
            Some(Ok(r)) => notification::success_cmd(format!(
                "Exported {} plan to {} ({} bytes)",
                r.scope, r.path, r.bytes_written
            )),
            Some(Err(err)) => self.plan_read_failure_cmd(&err),
            None => Cmd::none(),
        }
    }

    /// Go `activeWorkingDir`.
    pub(crate) fn active_working_dir(&self) -> String {
        if let Some(r) = self.supervisor.get_runner(&self.supervisor.active_id()) {
            let wd = r.lock().unwrap().working_dir.clone();
            if !wd.is_empty() {
                return wd;
            }
        }
        std::env::current_dir()
            .ok()
            .map(|d| d.to_string_lossy().to_string())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| ".".to_string())
    }

    /// Go `handleSetPlanStatus`.
    fn handle_set_plan_status(&mut self, msg: SetPlanStatusMsg) -> Cmd {
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_mutation_timeout_or_default(),
        );
        Cmd::new(async move {
            let req = SetStatusRequest {
                r#ref: msg.plan_ref,
                status: msg.status,
                expected_version: Some(msg.expected_version),
            };
            let result = bounded(timeout, svc.set_status(&ctx, req)).await;
            Some(tea::msg(PlanStatusResultMsg { result }))
        })
    }

    /// Go `handlePlanStatusResult`.
    fn handle_plan_status_result(&mut self, msg: PlanStatusResultMsg) -> Cmd {
        let plan = match msg.result {
            Err(err) => return self.plan_write_failure_cmd(&err),
            Ok(p) => p,
        };
        let cmds = vec![notification::success_cmd(format!(
            "Status of {:?} set to {:?} (now v{})",
            plan.name,
            plan.status,
            plan_version_of(&plan)
        ))];
        let cmds = self.append_plan_refresh_cmd(cmds);
        tea::sequence(cmds)
    }

    /// Go `handleDeletePlan`.
    fn handle_delete_plan(&mut self, msg: DeletePlanMsg) -> Cmd {
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_mutation_timeout_or_default(),
        );
        Cmd::new(async move {
            let req = DeleteRequest {
                r#ref: msg.plan_ref.clone(),
                expected_version: Some(msg.expected_version),
            };
            let result = bounded(timeout, svc.delete(&ctx, req)).await;
            Some(tea::msg(PlanDeleteResultMsg {
                plan_ref: msg.plan_ref,
                expected_version: msg.expected_version,
                result,
            }))
        })
    }

    /// Go `handlePlanDeleteResult`: the browser row is only removed by the
    /// refresh, never before the service confirmed the delete.
    fn handle_plan_delete_result(&mut self, msg: PlanDeleteResultMsg) -> Cmd {
        if let Err(err) = &msg.result {
            return self.plan_write_failure_cmd(err);
        }
        let mut cmds = vec![notification::success_cmd(format!(
            "Deleted shared plan {:?} (was v{})",
            msg.plan_ref.name, msg.expected_version
        ))];
        if self.top_plan_detail_is(&msg.plan_ref) {
            cmds.push(cmd_handler(ClosePlanDetailMsg {
                plan_ref: msg.plan_ref.name.clone(),
            }));
        }
        let cmds = self.append_plan_refresh_cmd(cmds);
        tea::sequence(cmds)
    }

    /// Go `handleCreatePlan`: validates before opening the editor.
    fn handle_create_plan(&mut self, name: &str) -> Cmd {
        let name = name.trim();
        if let Err(err) = planstore::validate_name(name) {
            return notification::error_cmd(err.to_string());
        }
        let tmp_path = match plan_draft_file("cagent-plan-new-*.md", "") {
            Ok(p) => p,
            Err(err) => {
                return notification::error_cmd(format!("Failed to create draft file: {err}"))
            }
        };
        self.exec_plan_editor(PlanEditorClosedMsg {
            sidebar_request: 0,
            plan_ref: shared_ref(name),
            expected_version: 0,
            create: true,
            path: tmp_path,
            err: None,
        })
    }

    /// Go `handleEditPlan`.
    fn handle_edit_plan(&mut self, msg: EditPlanMsg) -> Cmd {
        self.prepare_plan_edit(msg, 0)
    }

    /// Go `preparePlanEdit`: reads the plan and seeds the draft off the loop.
    pub(crate) fn prepare_plan_edit(&mut self, msg: EditPlanMsg, sidebar_request: u64) -> Cmd {
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_read_timeout_or_default(),
        );
        Cmd::new(async move {
            let mut ready = PlanEditReadyMsg {
                sidebar_request,
                plan_ref: msg.plan_ref.clone(),
                expected_version: msg.expected_version,
                current_version: 0,
                draft_path: String::new(),
                draft_err: None,
                err: None,
            };
            let plan = match bounded(timeout, svc.get(&ctx, &msg.plan_ref)).await {
                Ok(p) => p,
                Err(err) => {
                    ready.err = Some(err);
                    return Some(tea::msg(ready));
                }
            };
            ready.current_version = plan_version_of(&plan);
            if ready.current_version != msg.expected_version {
                // No draft for a drifted base.
                return Some(tea::msg(ready));
            }
            match plan_draft_file(&plan_draft_pattern(&msg.plan_ref), &plan.content) {
                Ok(p) => ready.draft_path = p,
                Err(e) => ready.draft_err = Some(e.to_string()),
            }
            Some(tea::msg(ready))
        })
    }

    /// Go `handlePlanEditReady`.
    fn handle_plan_edit_ready(&mut self, msg: PlanEditReadyMsg) -> Cmd {
        let from_sidebar = msg.sidebar_request != 0;
        if from_sidebar {
            if msg.sidebar_request != self.sidebar_plan_edit_generation
                || !self.sidebar_plan_edit_in_flight
                || !self.plan_sidebar_enabled()
                || self.dialog_mgr.open()
            {
                if !msg.draft_path.is_empty() {
                    let _ = std::fs::remove_file(&msg.draft_path);
                }
                return Cmd::none();
            }
            if msg.err.is_some()
                || msg.draft_err.is_some()
                || msg.current_version != msg.expected_version
            {
                self.sidebar_plan_edit_in_flight = false;
            }
        }
        if let Some(err) = &msg.err {
            let mut cmd = self.plan_read_failure_cmd(err);
            if from_sidebar && err.is_not_found() {
                cmd = tea::batch(vec![cmd, self.refresh_plan_sidebar_cmd()]);
            }
            return cmd;
        }
        if msg.current_version != msg.expected_version {
            let retry = if from_sidebar {
                "click the plan again"
            } else {
                "press e again"
            };
            let cmds = vec![notification::warning_cmd(format!(
                "Plan {:?} is at v{} now (you read v{}). Data refreshed — review and {retry}.",
                msg.plan_ref.name, msg.current_version, msg.expected_version
            ))];
            let cmds = self.append_plan_refresh_cmd(cmds);
            return tea::sequence(cmds);
        }
        if let Some(err) = msg.draft_err {
            return notification::error_cmd(format!("Failed to create draft file: {err}"));
        }
        // The user closed the plan dialogs while the edit was prepared.
        if !from_sidebar && !self.plan_dialog_open() {
            let _ = std::fs::remove_file(&msg.draft_path);
            return Cmd::none();
        }
        self.exec_plan_editor(PlanEditorClosedMsg {
            sidebar_request: msg.sidebar_request,
            plan_ref: msg.plan_ref,
            expected_version: msg.expected_version,
            create: false,
            path: msg.draft_path,
            err: None,
        })
    }

    /// Go `execPlanEditor`: opens the draft in `$VISUAL`/`$EDITOR`.
    fn exec_plan_editor(&self, result: PlanEditorClosedMsg) -> Cmd {
        let cmd = editorname::command(&result.path);
        super::lifecycle::exec_terminal_process(cmd, move |err| {
            let mut result = result;
            result.err = err;
            Some(tea::msg(result))
        })
    }

    /// Go `handlePlanEditorClosed`: the draft read and the guarded write both
    /// run off the loop.
    fn handle_plan_editor_closed(&mut self, msg: PlanEditorClosedMsg) -> Cmd {
        if msg.sidebar_request != 0 && msg.sidebar_request == self.sidebar_plan_edit_generation {
            self.sidebar_plan_edit_in_flight = false;
        }
        if let Some(err) = &msg.err {
            // The draft is kept so no edit is ever lost.
            return tea::sequence(vec![
                notification::error_cmd(format!("Editor error: {err}")),
                notification::info_cmd(format!("Your draft is kept at {}", msg.path)),
            ]);
        }
        let (svc, ctx, timeout) = (
            self.plans_service(),
            self.ctx(),
            self.plan_mutation_timeout_or_default(),
        );
        Cmd::new(async move {
            let mut result = PlanWriteResultMsg {
                plan_ref: msg.plan_ref.clone(),
                create: msg.create,
                draft_path: msg.path.clone(),
                empty_draft: false,
                read_err: None,
                result: None,
            };
            let path = msg.path.clone();
            let content = match tokio::task::spawn_blocking(move || read_plan_draft(&path)).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => {
                    result.read_err = Some(e);
                    return Some(tea::msg(result));
                }
                Err(e) => {
                    result.read_err = Some(e.to_string());
                    return Some(tea::msg(result));
                }
            };
            if content.trim().is_empty() {
                let _ = std::fs::remove_file(&msg.path);
                result.empty_draft = true;
                return Some(tea::msg(result));
            }
            result.result = Some(if msg.create {
                bounded(
                    timeout,
                    svc.create(
                        &ctx,
                        CreateRequest {
                            r#ref: msg.plan_ref,
                            content,
                            title: String::new(),
                            author: String::new(),
                            status: String::new(),
                        },
                    ),
                )
                .await
            } else {
                bounded(
                    timeout,
                    svc.update(
                        &ctx,
                        UpdateRequest {
                            r#ref: msg.plan_ref,
                            content,
                            title: None,
                            author: None,
                            status: None,
                            expected_version: Some(msg.expected_version),
                        },
                    ),
                )
                .await
            });
            Some(tea::msg(result))
        })
    }

    /// Go `handlePlanWriteResult`.
    fn handle_plan_write_result(&mut self, msg: PlanWriteResultMsg) -> Cmd {
        if let Some(err) = msg.read_err {
            return tea::sequence(vec![
                notification::error_cmd(format!("Failed to read edited plan: {err}")),
                notification::info_cmd(format!("Your draft is kept at {}", msg.draft_path)),
            ]);
        }
        if msg.empty_draft {
            if msg.create {
                return notification::info_cmd(format!(
                    "Plan {:?} not created: the draft was empty.",
                    msg.plan_ref.name
                ));
            }
            return notification::info_cmd(format!(
                "Plan {:?} left unchanged: an empty draft is never committed.",
                msg.plan_ref.name
            ));
        }
        let plan = match msg.result {
            Some(Ok(p)) => p,
            Some(Err(err)) => return self.plan_editor_failure_cmd(&err, &msg.draft_path),
            None => return Cmd::none(),
        };
        let _ = std::fs::remove_file(&msg.draft_path);
        let verb = if msg.create { "Created" } else { "Updated" };
        let cmds = vec![notification::success_cmd(format!(
            "{verb} shared plan {:?} (now v{})",
            plan.name,
            plan_version_of(&plan)
        ))];
        let cmds = self.append_plan_refresh_cmd(cmds);
        tea::sequence(cmds)
    }

    /// Go `planEditorFailureCmd`: the draft is kept on every failure.
    fn plan_editor_failure_cmd(&mut self, err: &PlanOpError, draft_path: &str) -> Cmd {
        let kept = || notification::info_cmd(format!("Your draft is kept at {draft_path}"));
        if let Some(timeout) = self.plan_timeout_cmd(err) {
            return tea::sequence(vec![timeout, kept()]);
        }
        if let PlanOpError::Plans(PlansError::Conflict {
            name,
            expected,
            current,
        }) = err
        {
            let text = if *expected == 0 {
                format!(
                    "Plan {name:?} already exists (v{current}). Your draft is kept at {draft_path} — pick another name or edit the existing plan."
                )
            } else {
                format!(
                    "Version conflict on {name:?}: it is at v{current}, you edited v{expected}. Your draft is kept at {draft_path} — refresh and retry from it."
                )
            };
            let cmds = self.append_plan_refresh_cmd(vec![notification::error_cmd(text)]);
            return tea::sequence(cmds);
        }
        tea::sequence(vec![plan_error_cmd(err), kept()])
    }

    /// Go `planWriteFailureCmd`: conflicts refresh the open dialogs.
    fn plan_write_failure_cmd(&mut self, err: &PlanOpError) -> Cmd {
        if let Some(timeout) = self.plan_timeout_cmd(err) {
            return timeout;
        }
        if let PlanOpError::Plans(PlansError::Conflict {
            name,
            expected,
            current,
        }) = err
        {
            let cmds = self.append_plan_refresh_cmd(vec![notification::error_cmd(format!(
                "Version conflict on {name:?}: it changed to v{current} since you read v{expected}. Data refreshed — review and retry."
            ))]);
            return tea::sequence(cmds);
        }
        plan_error_cmd(err)
    }

    /// Go `planTimeoutCmd`.
    fn plan_timeout_cmd(&self, err: &PlanOpError) -> Option<Cmd> {
        if !matches!(err, PlanOpError::Timeout) {
            return None;
        }
        Some(notification::error_cmd(format!(
            "Plan write timed out after {:?} — the plan store may be locked by another process. Retry shortly.",
            self.plan_mutation_timeout_or_default()
        )))
    }

    /// Go `planReadFailureCmd`.
    fn plan_read_failure_cmd(&self, err: &PlanOpError) -> Cmd {
        if !matches!(err, PlanOpError::Timeout) {
            return plan_error_cmd(err);
        }
        notification::error_cmd(format!(
            "Plan read timed out after {:?} — plan storage may be unavailable. Retry shortly.",
            self.plan_read_timeout_or_default()
        ))
    }

    /// Go `handlePlanChangedEvent`: live-refreshes open plan views after an
    /// agent mutated a shared plan.
    pub(crate) fn handle_plan_changed_event(&mut self, msg: Msg) -> Cmd {
        if let Some(name) = msg
            .downcast_ref::<ruagent_runtime::runtime::event::Event>()
            .map(|e| e.agent_name().to_string())
            .filter(|n| !n.is_empty())
        {
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                tab.session_state.set_current_agent_name(name);
            }
        }
        let chat_cmd = self.update_active_tab(msg);
        let refresh = if self.plan_data_visible() {
            self.plan_refresh_cmd(false)
        } else {
            Cmd::none()
        };
        tea::batch(vec![chat_cmd, refresh])
    }

    /// Routes the `/plans` messages and their async results; gives other
    /// messages back.
    pub(crate) fn handle_plans_msg(&mut self, msg: Msg) -> Result<Cmd, Msg> {
        if msg.is::<crate::messages::ShowPlanBrowserMsg>() {
            return Ok(self.handle_show_plan_browser());
        }
        if msg.is::<crate::messages::RefreshPlansMsg>() {
            return Ok(self.plan_refresh_cmd(true));
        }
        macro_rules! route {
            ($msg:ident, $t:ty, $h:expr) => {
                let $msg = match $msg.downcast::<$t>() {
                    Ok(m) => return Ok($h(self, *m)),
                    Err(m) => m,
                };
            };
        }
        route!(
            msg,
            OpenPlanDetailMsg,
            |m: &mut Self, v: OpenPlanDetailMsg| m.handle_open_plan_detail(v.plan_ref)
        );
        route!(msg, ExportPlanMsg, |m: &mut Self, v: ExportPlanMsg| m
            .handle_export_plan(v.plan_ref));
        route!(msg, SetPlanStatusMsg, Self::handle_set_plan_status);
        route!(msg, DeletePlanMsg, Self::handle_delete_plan);
        route!(msg, CreatePlanMsg, |m: &mut Self, v: CreatePlanMsg| m
            .handle_create_plan(&v.name));
        route!(msg, EditPlanMsg, Self::handle_edit_plan);
        route!(
            msg,
            crate::messages::EditSidebarPlanMsg,
            |m: &mut Self, v: crate::messages::EditSidebarPlanMsg| m.handle_edit_sidebar_plan(&v)
        );
        route!(msg, PlanEditorClosedMsg, Self::handle_plan_editor_closed);
        route!(msg, PlanStatusResultMsg, Self::handle_plan_status_result);
        route!(msg, PlanDeleteResultMsg, Self::handle_plan_delete_result);
        route!(msg, PlanWriteResultMsg, Self::handle_plan_write_result);
        route!(msg, PlanBrowserLoadedMsg, Self::handle_plan_browser_loaded);
        route!(msg, PlanRefreshedMsg, Self::handle_plan_refreshed);
        route!(msg, PlanDetailLoadedMsg, Self::handle_plan_detail_loaded);
        route!(msg, PlanEditReadyMsg, Self::handle_plan_edit_ready);
        route!(msg, PlanExportResultMsg, Self::handle_plan_export_result);
        if msg.is::<PlanBrowserDataMsg>() || msg.is::<PlanDetailDataMsg>() {
            return Ok(self.dialog_mgr.update(msg));
        }
        Err(msg)
    }
}
