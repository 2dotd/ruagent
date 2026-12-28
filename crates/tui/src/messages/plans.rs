//! Port of `docker-agent/pkg/tui/messages/plans.go`.

use ruagent_runtime::plans::{ListResult, Ref};

/// Shares the app-owned metadata snapshot with chat pages (`PlanSidebarDataMsg`).
#[derive(Debug, Clone)]
pub struct PlanSidebarDataMsg {
    pub result: ListResult,
    pub loading: bool,
    pub err: Option<String>,
}

/// Preserves the revision displayed by the clicked row (`EditSidebarPlanMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSidebarPlanMsg {
    pub tab_id: String,
    pub plan_ref: Ref,
    pub expected_version: i64,
}

/// Opens the `/plans` browser dialog (`ShowPlanBrowserMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowPlanBrowserMsg;

/// Reloads plan data into the open plan dialogs (`RefreshPlansMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RefreshPlansMsg;

/// Opens the detail dialog for one plan (`OpenPlanDetailMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPlanDetailMsg {
    pub plan_ref: Ref,
}

/// Exports a plan's content to the default file in the active working directory (`ExportPlanMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPlanMsg {
    pub plan_ref: Ref,
}

/// Sets a shared plan's free-form status (`SetPlanStatusMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetPlanStatusMsg {
    pub plan_ref: Ref,
    pub status: String,
    pub expected_version: i64,
}

/// Deletes a shared plan after confirmation (`DeletePlanMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePlanMsg {
    pub plan_ref: Ref,
    pub expected_version: i64,
}

/// Creates a new shared plan by drafting its content in `$VISUAL/$EDITOR` (`CreatePlanMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatePlanMsg {
    pub name: String,
}

/// Edits a plan's content in `$VISUAL/$EDITOR` (`EditPlanMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPlanMsg {
    pub plan_ref: Ref,
    pub expected_version: i64,
}
