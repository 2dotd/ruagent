//! Port of `docker-agent/pkg/tui/plans_sidebar.go`.

use crate::messages::{EditPlanMsg, EditSidebarPlanMsg, PlanSidebarDataMsg};
use crate::tea::{self, Cmd};

use super::model::AppModel;

impl AppModel {
    /// Go `planSidebarEnabled`.
    pub(crate) fn plan_sidebar_enabled(&self) -> bool {
        self.layout_settings.show_plans && !self.lean_mode && !self.hide_sidebar
    }

    /// Go `planDataVisible`.
    pub(crate) fn plan_data_visible(&mut self) -> bool {
        self.plan_sidebar_enabled() || self.plan_dialog_open()
    }

    /// Go `refreshPlanSidebarCmd`.
    pub(crate) fn refresh_plan_sidebar_cmd(&mut self) -> Cmd {
        if !self.plan_sidebar_enabled() {
            return Cmd::none();
        }
        self.plan_refresh_cmd(false)
    }

    /// Go `updatePlanSidebar`: shares the app-owned snapshot with every page.
    pub(crate) fn update_plan_sidebar(&mut self, data: PlanSidebarDataMsg) -> Cmd {
        self.plan_sidebar_data = data.clone();
        let data_fn = move || tea::msg(data.clone());
        self.update_all_chats_cmd(data_fn)
    }

    /// Go `cancelSidebarPlanEdit`.
    pub(crate) fn cancel_sidebar_plan_edit(&mut self) {
        self.sidebar_plan_edit_generation += 1;
        self.sidebar_plan_edit_in_flight = false;
    }

    /// Go `handleEditSidebarPlan`.
    pub(crate) fn handle_edit_sidebar_plan(&mut self, msg: &EditSidebarPlanMsg) -> Cmd {
        if !msg.tab_id.is_empty() && self.supervisor.active_id() != msg.tab_id {
            return Cmd::none();
        }
        if !self.plan_sidebar_enabled()
            || self.dialog_mgr.open()
            || self.sidebar_plan_edit_in_flight
        {
            return Cmd::none();
        }
        self.sidebar_plan_edit_generation += 1;
        self.sidebar_plan_edit_in_flight = true;
        self.prepare_plan_edit(
            EditPlanMsg {
                plan_ref: msg.plan_ref.clone(),
                expected_version: msg.expected_version,
            },
            self.sidebar_plan_edit_generation,
        )
    }
}
