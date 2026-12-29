//! Port of `docker-agent/pkg/tui/dialog/plan_browser.go`.

use std::any::Any;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_runtime::plans::{shared_ref, ListResult, Plan, Ref};

use crate::bubbles::key::{self, Binding};
use crate::components::notification;
use crate::components::scrollview;
use crate::components::toolcommon::truncate_text;
use crate::core::cmd_handler;
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, default_confirm_key_map, handle_confirm_keys, handle_quit,
    new_content, BaseDialog, ConfirmKeyMap,
};
use crate::dialog::common::dialog::{Broadcastable, Dialog, OpenDialogMsg};
use crate::dialog::plan_detail::PlanDetailDialog;
use crate::dialog::session_browser::browser_empty_lines;
use crate::lipgloss;
use crate::messages::{
    CreatePlanMsg, DeletePlanMsg, EditPlanMsg, ExportPlanMsg, OpenPlanDetailMsg, RefreshPlansMsg,
    SetPlanStatusMsg,
};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg,
};

/// Broadcastable listing update for the plan browser (`PlanBrowserDataMsg`).
#[derive(Debug, Clone)]
pub struct PlanBrowserDataMsg {
    pub result: ListResult,
}

impl Broadcastable for PlanBrowserDataMsg {
    fn broadcast_to_dialogs(&self) {}
}

/// Broadcastable plan update for an open plan detail dialog (`PlanDetailDataMsg`).
#[derive(Debug, Clone)]
pub struct PlanDetailDataMsg {
    pub plan: Plan,
}

impl Broadcastable for PlanDetailDataMsg {
    fn broadcast_to_dialogs(&self) {}
}

/// Returns `true` if `d` is any dialog of the `/plans` flow (`PlanDialog`).
pub fn is_plan_dialog(d: &mut dyn Dialog) -> bool {
    let any = d.as_any_mut();
    any.is::<PlanBrowserDialog>()
        || any.is::<PlanDetailDialog>()
        || any.is::<PlanStatusDialog>()
        || any.is::<PlanDeleteConfirmDialog>()
        || any.is::<PlanNameDialog>()
}

/// Returns `true` if `d` is the `/plans` browser dialog (`PlanBrowserViewer`).
pub fn is_plan_browser(d: &mut dyn Dialog) -> bool {
    d.as_any_mut().is::<PlanBrowserDialog>()
}

#[derive(Debug, Clone)]
struct PlanBrowserKeyMap {
    up: Binding,
    down: Binding,
    enter: Binding,
    escape: Binding,
    filter: Binding,
    refresh: Binding,
    export: Binding,
    status: Binding,
    delete: Binding,
    new: Binding,
    edit: Binding,
}

fn default_plan_browser_key_map() -> PlanBrowserKeyMap {
    PlanBrowserKeyMap {
        up: Binding::new().with_keys(&["up", "ctrl+k"]),
        down: Binding::new().with_keys(&["down", "ctrl+j"]),
        enter: Binding::new().with_keys(&["enter"]),
        escape: Binding::new().with_keys(&["esc"]),
        filter: Binding::new().with_keys(&["/"]),
        refresh: Binding::new().with_keys(&["r"]),
        export: Binding::new().with_keys(&["x"]),
        status: Binding::new().with_keys(&["s"]),
        delete: Binding::new().with_keys(&["d"]),
        new: Binding::new().with_keys(&["n"]),
        edit: Binding::new().with_keys(&["e"]),
    }
}

const PLAN_BROWSER_LIST_OVERHEAD: i32 = 12;
const PLAN_BROWSER_LIST_START_Y: i32 = 6;

const PLAN_COL_SCOPE: usize = 7;
const PLAN_COL_NAME: usize = 22;
const PLAN_COL_STATUS: usize = 12;
const PLAN_COL_VERSION: usize = 4;
const PLAN_COL_UPDATED: usize = 8;
const PLAN_COL_GAP: usize = 2;

/// Plan browser dialog (`planBrowserDialog`).
pub(crate) struct PlanBrowserDialog {
    base: BaseDialog,
    pub(crate) filter_input: Text,
    pub(crate) filtering: bool,

    all: Vec<Plan>,
    warnings: Vec<String>,
    pub(crate) filtered: Vec<Plan>,
    pub(crate) selected: usize,

    pub(crate) scrollview: scrollview::Model,
    key_map: PlanBrowserKeyMap,
    pub(crate) now: Box<dyn Fn() -> SystemTime + Send>,

    last_click_time: Option<std::time::Instant>,
    last_click_index: Option<usize>,
}

/// Creates the `/plans` browser (`NewPlanBrowserDialog`).
pub fn new_plan_browser_dialog(result: ListResult) -> Box<dyn Dialog> {
    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = "Filter plans…".to_string();
    ti.char_limit = 100;
    ti.set_width(50);

    let mut d = PlanBrowserDialog {
        base: BaseDialog::new(),
        filter_input: ti,
        filtering: false,
        all: Vec::new(),
        warnings: Vec::new(),
        filtered: Vec::new(),
        selected: 0,
        scrollview: scrollview::Model::new().with_reserve_scrollbar_space(true),
        key_map: default_plan_browser_key_map(),
        now: Box::new(SystemTime::now),
        last_click_time: None,
        last_click_index: None,
    };
    d.set_data(result);
    Box::new(d)
}

impl PlanBrowserDialog {
    pub(crate) fn set_data(&mut self, result: ListResult) {
        let selected_ref = self.selected_plan().map(plan_ref);
        let offset = self.scrollview.scroll_offset();

        self.all = result.plans;
        self.warnings = result.warnings;
        self.apply_filter();

        if let Some(ref sel_ref) = selected_ref {
            if let Some(idx) = self.filtered.iter().position(|p| &plan_ref(p) == sel_ref) {
                self.selected = idx;
                self.scrollview.set_scroll_offset(offset);
            }
        }
        self.ensure_selected_visible();
    }

    pub(crate) fn selected_plan(&self) -> Option<&Plan> {
        self.filtered.get(self.selected)
    }

    fn apply_filter(&mut self) {
        let query = self.filter_input.value().trim().to_lowercase();
        self.filtered.clear();
        for p in &self.all {
            if query.is_empty()
                || p.name.to_lowercase().contains(&query)
                || p.title.to_lowercase().contains(&query)
                || p.status.to_lowercase().contains(&query)
                || p.scope.0.as_str().to_lowercase().contains(&query)
            {
                self.filtered.push(p.clone());
            }
        }
        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len().saturating_sub(1);
        }
        self.scrollview.set_content(Vec::new(), self.filtered.len());
        self.scrollview.set_scroll_offset(0);
    }

    pub(crate) fn ensure_selected_visible(&mut self) {
        if self.selected < self.filtered.len() {
            self.scrollview.ensure_line_visible(self.selected);
        }
    }

    fn stop_filtering(&mut self) {
        self.filtering = false;
        self.filter_input.blur();
    }

    fn open_detail_cmd(&self) -> Cmd {
        let Some(p) = self.selected_plan() else {
            return Cmd::none();
        };
        cmd_handler(OpenPlanDetailMsg {
            plan_ref: plan_ref(p),
        })
    }

    fn guarded_plan(&self, action: &str) -> Result<&Plan, Cmd> {
        let Some(p) = self.selected_plan() else {
            return Err(Cmd::none());
        };
        if let Some(cmd) = plan_mutation_guard(p, action) {
            return Err(cmd);
        }
        Ok(p)
    }

    fn status_cmd(&self) -> Cmd {
        match self.guarded_plan("status") {
            Ok(p) => cmd_handler(OpenDialogMsg {
                model: new_plan_status_dialog(&p.name, &p.status, p.version.unwrap_or(0)),
                originating_event: None,
            }),
            Err(cmd) => cmd,
        }
    }

    fn delete_cmd(&self) -> Cmd {
        match self.guarded_plan("delete") {
            Ok(p) => cmd_handler(OpenDialogMsg {
                model: new_plan_delete_confirm_dialog(&p.name, p.version.unwrap_or(0)),
                originating_event: None,
            }),
            Err(cmd) => cmd,
        }
    }

    fn edit_cmd(&self) -> Cmd {
        match self.guarded_plan("edit") {
            Ok(p) => cmd_handler(EditPlanMsg {
                plan_ref: plan_ref(p),
                expected_version: plan_version_or_zero(p),
            }),
            Err(cmd) => cmd,
        }
    }

    fn mouse_y_to_plan_index(&mut self, y: i32) -> Option<usize> {
        let (dialog_row, _) = self.position();
        let vis_lines = self.scrollview.visible_height() as i32;
        let list_start_y = dialog_row + PLAN_BROWSER_LIST_START_Y;
        if y < list_start_y || y >= list_start_y + vis_lines {
            return None;
        }
        let idx = self.scrollview.scroll_offset() + (y - list_start_y) as usize;
        if idx < self.filtered.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn dialog_size(&self) -> (i32, i32, i32) {
        let dialog_width = self.base.compute_dialog_width(85, 60, 120);
        let max_height = (self.base.height() * 70 / 100).min(30);
        let content_width = dialog_width - 6 - self.scrollview.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    fn footer_line(&self, content_width: i32) -> String {
        let st = styles::current();
        if !self.warnings.is_empty() {
            let text = format!(
                "⚠ {} plan(s) could not be read: {}",
                self.warnings.len(),
                self.warnings[0]
            );
            return st
                .warning_style
                .render(&truncate_text(&text, content_width as isize));
        }
        let Some(p) = self.selected_plan() else {
            return String::new();
        };
        let label = format!("{} plan: ", p.scope.0.as_str());
        let avail = (content_width - lipgloss::width(&label) as i32).max(1);
        format!(
            "{}{}",
            st.muted_style.render(&label),
            st.secondary_style
                .render(&truncate_text(&p.name, avail as isize))
        )
    }

    pub(crate) fn render_plan(&self, p: &Plan, selected: bool, max_width: i32) -> String {
        let st = styles::current();
        let (main_style, meta_style, scope_style) = if selected {
            (
                &st.palette_selected_action_style,
                &st.palette_selected_desc_style,
                &st.palette_selected_desc_style,
            )
        } else {
            (
                &st.palette_unselected_action_style,
                &st.palette_unselected_desc_style,
                &st.muted_style,
            )
        };

        let gap = " ".repeat(PLAN_COL_GAP);
        let fixed = PLAN_COL_SCOPE
            + PLAN_COL_NAME
            + PLAN_COL_STATUS
            + PLAN_COL_VERSION
            + PLAN_COL_UPDATED
            + 5 * PLAN_COL_GAP;
        let title_width = (max_width - fixed as i32).max(0) as isize;

        let updated_ts = p
            .updated_at
            .map(|dt| (dt.timestamp(), dt.format("%b %-d").to_string()));
        let updated = match updated_ts {
            Some((ts, fallback)) => plan_time_ago((self.now)(), ts, &fallback),
            None => "-".to_string(),
        };

        let row = format!(
            "{}{gap}{}{gap}{}{gap}{}{gap}{}{gap}{}",
            scope_style.render(&plan_cell(p.scope.0.as_str(), PLAN_COL_SCOPE)),
            main_style.render(&plan_cell(&p.name, PLAN_COL_NAME)),
            meta_style.render(&plan_cell(plan_label(&p.status), PLAN_COL_STATUS)),
            meta_style.render(&plan_cell(&plan_version_label(p.version), PLAN_COL_VERSION)),
            meta_style.render(&plan_cell(&updated, PLAN_COL_UPDATED)),
            meta_style.render(&truncate_text(plan_label(&p.title), title_width))
        );

        crate::lipgloss::Style::default()
            .max_width(max_width.max(0) as usize)
            .render(&row)
    }
}

pub(crate) fn plan_ref(p: &Plan) -> Ref {
    shared_ref(&p.name)
}

pub(crate) fn plan_mutation_guard(p: &Plan, action: &str) -> Option<Cmd> {
    if p.version.is_none() {
        return Some(notification::error_cmd(format!(
            "Cannot {action} {:?}: no version is known; refresh (r) and retry.",
            p.name
        )));
    }
    None
}

pub(crate) fn plan_cell(s: &str, width: usize) -> String {
    let t = truncate_text(s, width as isize);
    let w = lipgloss::width(&t);
    format!("{t}{}", " ".repeat(width.saturating_sub(w)))
}

pub(crate) fn plan_label(s: &str) -> &str {
    if s.trim().is_empty() {
        "-"
    } else {
        s
    }
}

pub(crate) fn plan_version_label(version: Option<i64>) -> String {
    match version {
        Some(v) => format!("v{v}"),
        None => "-".to_string(),
    }
}

pub(crate) fn plan_version_or_zero(p: &Plan) -> i64 {
    p.version.unwrap_or(0)
}

pub(crate) fn plan_time_ago(now: SystemTime, ts_secs: i64, fallback_date: &str) -> String {
    let now_secs = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64;
    let elapsed = (now_secs - ts_secs).max(0);
    if elapsed < 60 {
        format!("{elapsed}s ago")
    } else if elapsed < 3600 {
        format!("{}m ago", elapsed / 60)
    } else if elapsed < 24 * 3600 {
        format!("{}h ago", elapsed / 3600)
    } else if elapsed < 7 * 24 * 3600 {
        format!("{}d ago", elapsed / (24 * 3600))
    } else {
        fallback_date.to_string()
    }
}

impl Sizeable for PlanBrowserDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        let cmd = self.base.set_size(width as i32, height as i32);
        let (_, max_height, content_width) = self.dialog_size();
        let region_width = (content_width + self.scrollview.reserved_cols() as i32).max(0) as usize;
        let visible_lines = (max_height - PLAN_BROWSER_LIST_OVERHEAD).max(1) as usize;
        self.scrollview.set_size(region_width, visible_lines);
        cmd
    }
}

impl Model for PlanBrowserDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if let Some(data) = msg.downcast_ref::<PlanBrowserDataMsg>() {
            self.set_data(data.result.clone());
            return Cmd::none();
        }
        if msg.is::<PasteMsg>() {
            if self.filtering {
                let cmd = self.filter_input.update(&msg);
                self.apply_filter();
                return cmd;
            }
            return Cmd::none();
        }
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            if mc.0.button == MouseButton::Left {
                if let Some(idx) = self.mouse_y_to_plan_index(mc.0.y) {
                    let now = std::time::Instant::now();
                    if self.last_click_index == Some(idx) {
                        if let Some(last) = self.last_click_time {
                            if now.duration_since(last) < styles::DOUBLE_CLICK_THRESHOLD {
                                self.selected = idx;
                                self.last_click_time = None;
                                return self.open_detail_cmd();
                            }
                        }
                    }
                    self.selected = idx;
                    self.last_click_time = Some(now);
                    self.last_click_index = Some(idx);
                }
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&self.key_map.up]) {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_selected_visible();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.down]) {
                if self.selected + 1 < self.filtered.len() {
                    self.selected += 1;
                    self.ensure_selected_visible();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.enter]) {
                self.stop_filtering();
                return self.open_detail_cmd();
            }
            if key::matches(k, &[&self.key_map.escape]) {
                if self.filtering {
                    self.stop_filtering();
                    return Cmd::none();
                }
                return close_dialog_cmd();
            }
            if self.filtering {
                let cmd = self.filter_input.update(&msg);
                self.apply_filter();
                return cmd;
            }
            if key::matches(k, &[&self.key_map.filter]) {
                self.filtering = true;
                return self.filter_input.focus();
            }
            if key::matches(k, &[&self.key_map.refresh]) {
                return cmd_handler(RefreshPlansMsg);
            }
            if key::matches(k, &[&self.key_map.export]) {
                if let Some(p) = self.selected_plan() {
                    return cmd_handler(ExportPlanMsg {
                        plan_ref: plan_ref(p),
                    });
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.status]) {
                return self.status_cmd();
            }
            if key::matches(k, &[&self.key_map.delete]) {
                return self.delete_cmd();
            }
            if key::matches(k, &[&self.key_map.new]) {
                return cmd_handler(OpenDialogMsg {
                    model: new_plan_name_dialog(),
                    originating_event: None,
                });
            }
            if key::matches(k, &[&self.key_map.edit]) {
                return self.edit_cmd();
            }
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.dialog_size();
        self.filter_input.set_width(content_width.max(0) as usize);

        let region_width = content_width + self.scrollview.reserved_cols() as i32;
        let visible_lines = self.scrollview.visible_height();

        let (dialog_row, dialog_col) = self.position();
        self.scrollview
            .set_position(dialog_col + 3, dialog_row + PLAN_BROWSER_LIST_START_Y);

        let total = self.filtered.len();
        self.scrollview.set_content(Vec::new(), total);
        self.scrollview
            .set_scroll_offset(self.scrollview.scroll_offset());

        let scrollable_content = if total == 0 {
            let message = if !self.filter_input.value().trim().is_empty() {
                "No plans match the filter"
            } else {
                "No plans yet — press n to create a shared plan"
            };
            let empty = browser_empty_lines(message, content_width, visible_lines);
            self.scrollview.view_with_lines(&empty)
        } else {
            let offset = self.scrollview.scroll_offset();
            let end = (offset + visible_lines).min(total);
            let mut window_lines = Vec::with_capacity(end - offset);
            for i in offset..end {
                let p = self.filtered[i].clone();
                window_lines.push(self.render_plan(&p, i == self.selected, content_width));
            }
            self.scrollview.view_with_lines(&window_lines)
        };

        let count_label = if self.filtered.len() == self.all.len() {
            self.all.len().to_string()
        } else {
            format!("{}/{}", self.filtered.len(), self.all.len())
        };
        let title = format!("Plans ({count_label})");

        let st = styles::current();
        let filter_view = if !self.filtering && self.filter_input.value().trim().is_empty() {
            st.muted_style.render("Press / to filter")
        } else {
            self.filter_input.view()
        };

        let footer = self.footer_line(content_width);
        let row1: Vec<String> = [
            "↑/↓", "navigate", "enter", "detail", "/", "filter", "r", "refresh", "esc", "close",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let row2: Vec<String> = [
            "n", "new", "e", "edit", "s", "status", "x", "export", "d", "delete",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let mut content = new_content(region_width);
        content
            .add_title(&title)
            .add_space()
            .add_content(&filter_view)
            .add_separator()
            .add_content(&scrollable_content)
            .add_separator()
            .add_content(&footer)
            .add_space()
            .add_help_keys(&row1)
            .add_help_keys(&row2);

        st.dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for PlanBrowserDialog {
    fn position(&mut self) -> (i32, i32) {
        let (dialog_width, max_height, _) = self.dialog_size();
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }
}

// --- Status input dialog ---

pub(crate) struct PlanStatusDialog {
    base: BaseDialog,
    pub(crate) input: Text,
    name: String,
    pub(crate) version: i64,
}

pub(crate) fn new_plan_status_dialog(
    name: &str,
    current_status: &str,
    version: i64,
) -> Box<dyn Dialog> {
    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = "e.g. in-progress, blocked, done".to_string();
    ti.char_limit = 100;
    ti.set_width(50);
    ti.set_value(current_status);
    let _ = ti.focus();

    Box::new(PlanStatusDialog {
        base: BaseDialog::new(),
        input: ti,
        name: name.to_string(),
        version,
    })
}

impl Sizeable for PlanStatusDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for PlanStatusDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<PasteMsg>() {
            return self.input.update(&msg);
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&Binding::new().with_keys(&["esc"])]) {
                return close_dialog_cmd();
            }
            if key::matches(k, &[&Binding::new().with_keys(&["enter"])]) {
                let status = self.input.value().trim().to_string();
                if status.is_empty() {
                    return notification::error_cmd("Status must not be empty.");
                }
                return tea::sequence(vec![
                    close_dialog_cmd(),
                    cmd_handler(SetPlanStatusMsg {
                        plan_ref: shared_ref(&self.name),
                        status,
                        expected_version: self.version,
                    }),
                ]);
            }
            return self.input.update(&msg);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let dialog_width = self.base.compute_dialog_width(60, 40, 70);
        let content_width = self.base.content_width(dialog_width, 2);
        self.input.set_width(content_width.max(0) as usize);

        let help: Vec<String> = ["enter", "apply", "esc", "cancel"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut content = new_content(content_width);
        content
            .add_title(&format!("Set status: {} (v{})", self.name, self.version))
            .add_separator()
            .add_space()
            .add_content(&self.input.view())
            .add_space()
            .add_help_keys(&help);

        styles::current()
            .dialog_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for PlanStatusDialog {
    fn position(&mut self) -> (i32, i32) {
        let v = self.view();
        self.base.center_dialog(&v)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- Delete confirmation dialog ---

pub(crate) struct PlanDeleteConfirmDialog {
    base: BaseDialog,
    name: String,
    version: i64,
    key_map: ConfirmKeyMap,
    escape: Binding,
}

pub(crate) fn new_plan_delete_confirm_dialog(name: &str, version: i64) -> Box<dyn Dialog> {
    Box::new(PlanDeleteConfirmDialog {
        base: BaseDialog::new(),
        name: name.to_string(),
        version,
        key_map: default_confirm_key_map(),
        escape: Binding::new().with_keys(&["esc"]),
    })
}

impl Sizeable for PlanDeleteConfirmDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for PlanDeleteConfirmDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&self.escape]) {
                return close_dialog_cmd();
            }
            let (handled, cmd) = handle_confirm_keys(
                k,
                &self.key_map,
                || {
                    tea::sequence(vec![
                        close_dialog_cmd(),
                        cmd_handler(DeletePlanMsg {
                            plan_ref: shared_ref(&self.name),
                            expected_version: self.version,
                        }),
                    ])
                },
                close_dialog_cmd,
            );
            if handled {
                return cmd;
            }
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let dialog_width = self.base.compute_dialog_width(60, 40, 70);
        let content_width = self.base.content_width(dialog_width, 2);

        let help: Vec<String> = ["Y", "delete", "N/esc", "cancel"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut content = new_content(content_width);
        content
            .add_title("Delete plan")
            .add_separator()
            .add_space()
            .add_question(&format!(
                "Delete shared plan {:?} at version {}? This cannot be undone.",
                self.name, self.version
            ))
            .add_space()
            .add_help_keys(&help);

        styles::current()
            .dialog_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for PlanDeleteConfirmDialog {
    fn position(&mut self) -> (i32, i32) {
        let v = self.view();
        self.base.center_dialog(&v)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- New plan name dialog ---

pub(crate) struct PlanNameDialog {
    base: BaseDialog,
    input: Text,
}

pub(crate) fn new_plan_name_dialog() -> Box<dyn Dialog> {
    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = "plan-name (lowercase letters, digits, - and _)".to_string();
    ti.char_limit = 100;
    ti.set_width(50);
    let _ = ti.focus();

    Box::new(PlanNameDialog {
        base: BaseDialog::new(),
        input: ti,
    })
}

impl Sizeable for PlanNameDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for PlanNameDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<PasteMsg>() {
            return self.input.update(&msg);
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&Binding::new().with_keys(&["esc"])]) {
                return close_dialog_cmd();
            }
            if key::matches(k, &[&Binding::new().with_keys(&["enter"])]) {
                let name = self.input.value().trim().to_string();
                if name.is_empty() {
                    return notification::error_cmd("Plan name must not be empty.");
                }
                return tea::sequence(vec![
                    close_dialog_cmd(),
                    cmd_handler(CreatePlanMsg { name }),
                ]);
            }
            return self.input.update(&msg);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let dialog_width = self.base.compute_dialog_width(60, 40, 70);
        let content_width = self.base.content_width(dialog_width, 2);
        self.input.set_width(content_width.max(0) as usize);

        let help: Vec<String> = ["enter", "open editor", "esc", "cancel"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut content = new_content(content_width);
        content
            .add_title("New shared plan")
            .add_separator()
            .add_space()
            .add_content(&self.input.view())
            .add_space()
            .add_help_keys(&help);

        styles::current()
            .dialog_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for PlanNameDialog {
    fn position(&mut self) -> (i32, i32) {
        let v = self.view();
        self.base.center_dialog(&v)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
#[path = "plan_browser_test.rs"]
mod plan_browser_test;
