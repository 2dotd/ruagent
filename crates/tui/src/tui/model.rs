//! Port of `docker-agent/pkg/tui/tui.go`: top-level [`AppModel`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ruagent_core::context::Context;

use crate::animation::{Runtime as AnimationRuntime, TickMsg};
use crate::bubbles::key::{self, Binding};
use crate::commands::defaults::build_command_categories;
use crate::commands::Parser as CommandParser;
use crate::components::completion::CompletionManager;
use crate::components::contextbar::Model as ContextBar;
use crate::components::editor::Editor as _;
use crate::components::notification::{self, Manager as NotificationManager};
use crate::components::statusbar::StatusBar;
use crate::components::tabbar::TabBar;
use crate::components::tool::{defaults as tooldefaults, Registry as ToolRegistry};
use crate::core::{cmd_handler, KeyMapHelp};
use crate::dialog::common::dialog::{CloseAllDialogsMsg, CloseDialogMsg, OpenDialogMsg};
use crate::dialog::{new as new_dialog_manager, Manager as DialogManager};
use crate::history::History;
use crate::internal::resizegrip;
use crate::lipgloss::{self, Position};
use crate::messages::{
    InterruptMode, LayoutSettings, ReorderTabMsg, RoutedMsg, SendMode, SwitchTabMsg,
    TabsUpdatedMsg, VisibleReplies, WheelCoalescedMsg,
};
use crate::page::chat::{
    self, with_banner_snow, with_command_parser, with_hide_sidebar, with_interrupt_mode,
    with_layout_settings, with_lean_mode, with_send_mode, with_show_banner, with_tool_renderers,
    GlobalMsg, PageOption,
};
use crate::service::supervisor::{CleanupFn, SessionSpawner, Supervisor};
use crate::service::SessionState;
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, Model, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg,
    WindowSizeMsg, KEY_ESCAPE,
};
use crate::userconfig;

use super::app::TuiApp;
use super::composer::{composer_rows, ComposerDock, ComposerHeight};
use super::tabs::TabModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusedPanel {
    Content,
    #[default]
    Editor,
    Attachments,
}

/// Configures the full TUI (`tui.Option`).
pub type TuiOption = Box<dyn FnOnce(&mut AppModel)>;

pub fn with_explicit_session() -> TuiOption {
    Box::new(|m| m.explicit_session = true)
}

pub fn with_lean_mode_opt() -> TuiOption {
    Box::new(|m| m.lean_mode = true)
}

pub fn with_cassette_mode() -> TuiOption {
    Box::new(|m| m.cassette_mode = true)
}

pub fn with_hide_sidebar_opt() -> TuiOption {
    Box::new(|m| m.hide_sidebar = true)
}

pub fn with_default_working_dir(dir: impl Into<String>) -> TuiOption {
    let dir = dir.into();
    Box::new(move |m| m.default_new_session_dir = dir)
}

pub fn with_app_name(name: impl Into<String>) -> TuiOption {
    let name = name.into();
    Box::new(move |m| m.app_name = name)
}

pub fn with_version(v: impl Into<String>) -> TuiOption {
    let v = v.into();
    Box::new(move |m| m.app_version = v)
}

pub fn with_show_banner_opt(show: bool) -> TuiOption {
    Box::new(move |m| m.show_banner = show)
}

pub fn with_startup_banner_animation() -> TuiOption {
    Box::new(|m| m.startup_banner_animation = true)
}

pub fn with_banner_snow_opt() -> TuiOption {
    Box::new(|m| m.banner_snow = true)
}

/// Enables image overlays for the cell-based renderer (`WithImageWriter`).
pub fn with_image_writer(writer: crate::image::Writer) -> TuiOption {
    Box::new(move |m| m.image_writer = Some(writer))
}

pub fn with_disabled_commands(cmds: Vec<String>) -> TuiOption {
    Box::new(move |m| {
        for c in cmds {
            let mut s = c.trim().to_lowercase();
            if s.is_empty() {
                continue;
            }
            if !s.starts_with('/') {
                s.insert(0, '/');
            }
            m.disabled_commands.insert(s);
        }
    })
}

/// Top-level TUI model (`appModel`).
pub struct AppModel {
    pub(crate) ar: Arc<AnimationRuntime>,
    pub(crate) base_ctx: Context,
    pub(crate) tool_renderers: Arc<ToolRegistry>,
    pub(crate) supervisor: Supervisor,
    pub(crate) tab_bar: TabBar,
    pub(crate) tabs: HashMap<String, TabModel>,
    pub(crate) active_tab_id: String,
    pub(crate) application: Arc<dyn TuiApp>,
    pub(crate) history: Option<History>,

    pub(crate) notification: NotificationManager,
    pub(crate) dialog_mgr: Box<dyn DialogManager>,
    pub(crate) status_bar: StatusBar,
    pub(crate) completions: CompletionManager,
    pub(crate) context_bar: ContextBar,
    pub(crate) composer: ComposerHeight,
    #[allow(dead_code)]
    pub(crate) composer_grip: resizegrip::Reveal,

    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) content_height: usize,
    pub(crate) focused_panel: FocusedPanel,

    pub(crate) explicit_session: bool,
    pub(crate) lean_mode: bool,
    pub(crate) cassette_mode: bool,
    pub(crate) hide_sidebar: bool,
    pub(crate) default_new_session_dir: String,
    pub(crate) layout_settings: LayoutSettings,
    pub(crate) send_mode: SendMode,
    pub(crate) interrupt_mode: InterruptMode,
    pub(crate) show_banner: bool,
    pub(crate) startup_banner_animation: bool,
    pub(crate) banner_snow: bool,
    #[allow(dead_code)]
    pub(crate) compact_work_log: bool,
    #[allow(dead_code)]
    pub(crate) visible_replies: VisibleReplies,
    pub(crate) app_name: String,
    pub(crate) app_version: String,
    pub(crate) disabled_commands: HashSet<String>,
    pub(crate) exit_cleanup: Option<CleanupFn>,
    /// Test seam for `/login` providers (Go `loginProvidersFn`).
    pub(crate) login_providers_fn:
        Option<Arc<dyn Fn() -> Vec<crate::dialog::LoginProvider> + Send + Sync>>,
    /// Kitty image overlays for the cell renderer (Go `imageWriter`).
    pub(crate) image_writer: Option<crate::image::Writer>,
    /// Overlay layers painted by the last `view` (Go `foreground`).
    pub(crate) foreground: super::sidebar_resize::ViewForeground,
    /// Scratch editor cells the notification stack avoids.
    pub(crate) notification_occupied: Vec<crate::lipgloss::Rect>,
    /// Terminal program-resume seam (Go `resumeUpdate`/`instanceTabs`…).
    pub(crate) program_resume: super::program_resume::ProgramResumeState,
}

/// Creates a new top-level TUI model (`tui.New`).
pub fn new(
    ctx: &Context,
    spawner: Option<SessionSpawner>,
    initial_app: Arc<dyn TuiApp>,
    initial_working_dir: impl Into<String>,
    cleanup: Option<CleanupFn>,
    opts: Vec<TuiOption>,
) -> AppModel {
    let ar = AnimationRuntime::new();
    let sv = Supervisor::new(spawner.clone());
    let mut tab_bar = TabBar::new(Arc::clone(&ar), 24);
    tab_bar.set_can_spawn(spawner.is_some());
    let history = History::new("").ok();

    let sess_id = initial_app
        .session()
        .map(|s| s.read().unwrap().id.clone())
        .unwrap_or_else(|| "root".to_string());
    let sess_title = initial_app
        .session()
        .map(|s| s.read().unwrap().title.clone())
        .unwrap_or_default();
    let ss = Arc::new(SessionState::new(
        initial_app
            .session()
            .as_ref()
            .map(|s| s.read().unwrap())
            .as_deref(),
    ));
    let wd = initial_working_dir.into();
    let app_handle = Arc::clone(&initial_app).as_app_handle();
    let tab_id = sv.add_session(
        Some(app_handle),
        crate::service::supervisor::SessionInfo {
            id: sess_id,
            title: sess_title,
        },
        &wd,
        None,
    );

    let mut model = AppModel {
        ar: Arc::clone(&ar),
        base_ctx: ctx.without_cancel(),
        tool_renderers: Arc::new(tooldefaults::new_registry()),
        supervisor: sv,
        tab_bar,
        tabs: HashMap::new(),
        active_tab_id: tab_id.clone(),
        application: Arc::clone(&initial_app),
        history,
        notification: NotificationManager::new(),
        dialog_mgr: new_dialog_manager(),
        status_bar: StatusBar::new(None::<Arc<dyn KeyMapHelp + Send + Sync>>),
        completions: CompletionManager::new(),
        context_bar: ContextBar::new(&ar),
        composer: ComposerHeight::new(&ar),
        composer_grip: resizegrip::Reveal::new(&ar),
        width: 0,
        height: 0,
        content_height: 1,
        focused_panel: FocusedPanel::Editor,
        explicit_session: false,
        lean_mode: false,
        cassette_mode: false,
        hide_sidebar: false,
        default_new_session_dir: String::new(),
        layout_settings: LayoutSettings::default(),
        send_mode: SendMode::default(),
        interrupt_mode: InterruptMode::default(),
        show_banner: true,
        startup_banner_animation: false,
        banner_snow: false,
        compact_work_log: false,
        visible_replies: VisibleReplies::default(),
        app_name: "docker agent".to_string(),
        app_version: String::new(),
        disabled_commands: HashSet::new(),
        exit_cleanup: cleanup,
        login_providers_fn: None,
        image_writer: None,
        foreground: Default::default(),
        notification_occupied: Vec::new(),
        program_resume: Default::default(),
    };

    for opt in opts {
        opt(&mut model);
    }

    let initial_tab = model.build_tab(tab_id.clone(), initial_app, ss, wd, false);
    model.tabs.insert(tab_id, initial_tab);
    model.init_program_resume(ctx.cancel.clone());
    model.sync_tabs_to_bar();
    model
}

/// Runs the full TUI interactively on the terminal (`tui.Run`).
pub async fn run(
    ctx: &Context,
    spawner: Option<SessionSpawner>,
    initial_app: Arc<dyn TuiApp>,
    initial_working_dir: impl Into<String>,
    cleanup: Option<CleanupFn>,
    opts: Vec<TuiOption>,
) -> anyhow::Result<()> {
    let model = new(
        ctx,
        spawner,
        initial_app,
        initial_working_dir,
        cleanup,
        opts,
    );
    let mut final_model = super::terminal::run_terminal(model).await?;
    final_model.cleanup_on_exit();
    Ok(())
}

impl AppModel {
    pub(crate) fn ctx(&self) -> Context {
        self.base_ctx.clone()
    }

    pub(crate) fn active_tab(&self) -> Option<&TabModel> {
        self.tabs.get(&self.active_tab_id)
    }

    pub(crate) fn active_tab_id(&self) -> String {
        self.active_tab_id.clone()
    }

    pub(crate) fn chat_page_opts(&self, app: &dyn TuiApp) -> Vec<PageOption> {
        let mut opts = vec![
            with_tool_renderers(Arc::clone(&self.tool_renderers)),
            with_layout_settings(self.layout_settings),
            with_send_mode(self.send_mode),
            with_interrupt_mode(self.interrupt_mode),
            with_show_banner(self.show_banner),
            with_banner_snow(self.banner_snow),
        ];
        if self.lean_mode {
            opts.push(with_lean_mode());
        }
        if self.hide_sidebar {
            opts.push(with_hide_sidebar());
        }
        let cats = build_command_categories(
            &self.ctx(),
            Arc::new(super::app::CommandSourceBox(
                Arc::clone(&self.application).as_command_source(),
            )),
        );
        let _ = app;
        opts.push(with_command_parser(CommandParser::new(cats)));
        opts
    }

    pub(crate) fn composer_chrome_rows(&mut self) -> usize {
        let mut sep = 0;
        let mut tab = 0;
        let mut strip = 0;
        let mut footer = 0;
        let mut ind = 0;
        let st = styles::current();
        let mut remaining = self
            .height
            .saturating_sub(st.editor_style.get_vertical_border_size() + 2);
        if !self.lean_mode {
            sep = 1.min(remaining);
            remaining -= sep;
            footer = self.status_bar.height().min(remaining);
            remaining -= footer;
            tab = self.tab_bar.height().min(remaining);
            remaining -= tab;
            strip = super::composer::context_bar_height().min(remaining);
        } else if self.active_tab().is_some_and(|t| t.chat_page.is_working()) {
            ind = 1.min(remaining);
        }
        self.composer.separator_rows = sep;
        self.composer.tab_rows = tab;
        self.composer.strip_rows = strip;
        self.composer.footer_rows = footer;
        self.composer.indicator_rows = ind;
        sep + tab + strip + footer + ind
    }

    pub(crate) fn composer_dock(&self) -> ComposerDock {
        let mut d = ComposerDock {
            width: self.width,
            banner_top: self.content_height,
            ..Default::default()
        };
        d.separator_top = d.banner_top;
        d.tabs_top = d.separator_top + self.composer.separator_rows;
        d.editor_top = d.tabs_top + self.composer.tab_rows + self.composer.indicator_rows;
        let h = self
            .active_tab()
            .map(|t| t.editor.get_size().1)
            .unwrap_or(0);
        d.strip_top = d.editor_top + h;
        d.footer_top = d.strip_top + self.composer.strip_rows;
        d
    }

    pub(crate) fn sync_context_bar(&mut self) {
        let (used, limit, known) = self
            .active_tab()
            .map(|t| t.chat_page.active_context_usage())
            .unwrap_or((0, 0, false));
        if known {
            let _ = self.context_bar.set_context_usage(used, limit);
        }
    }

    pub(crate) fn set_panel_focus(&mut self, panel: FocusedPanel) -> Cmd {
        if self.focused_panel == panel {
            return Cmd::none();
        }
        self.focused_panel = panel;
        self.status_bar.invalidate_cache();
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        if panel == FocusedPanel::Content {
            tab.editor.blur();
            tab.chat_page.focus_messages()
        } else {
            tab.chat_page.blur_messages();
            tab.editor.focus()
        }
    }
}

impl Model for AppModel {
    fn init(&mut self) -> Cmd {
        let mut cmds = Vec::new();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            cmds.push(tab.chat_page.init());
            cmds.push(tab.editor.init());
            cmds.push(chat::watch_git_branch(tab.chat_page.as_mut()));
            if self.startup_banner_animation {
                cmds.push(chat::start_startup_banner(tab.chat_page.as_mut()));
            }
        }
        let (first_att, first_msg, queued) = self.application.startup_input();
        let _ = (first_att, queued);
        if !first_msg.is_empty() {
            cmds.push(cmd_handler(crate::messages::SendMsg {
                content: first_msg,
                ..Default::default()
            }));
        }
        let _ = userconfig::interface_settings();
        self.update_program_resume();
        tea::batch(cmds)
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let previous_tab = self.active_tab_id.clone();
        let pointer_cmd = self.update_scrollbar_pointer(&msg);
        let resume = super::program_resume::should_update_program_resume(&msg);
        let cmd = self.update_msg(msg);
        if resume {
            self.update_program_resume();
        }
        self.clear_inactive_scrollbar_pointer(&previous_tab);
        let avoid_cmd = self.sync_notification_avoidance();
        tea::batch(vec![cmd, pointer_cmd, avoid_cmd])
    }

    fn view(&mut self) -> tea::View {
        let width = self.width;
        let d = self.composer_dock();

        let chat_view = self
            .tabs
            .get_mut(&self.active_tab_id)
            .map(|t| t.chat_page.view())
            .unwrap_or_default();

        let mut rows = Vec::new();
        if self.composer.separator_rows > 0 {
            rows.push(composer_rows(&"─".repeat(width), 0, width, 1));
        }
        if self.composer.tab_rows > 0 {
            let tv = self.tab_bar.view();
            rows.push(composer_rows(
                &tv,
                d.tab_origin(),
                d.tab_width(),
                self.composer.tab_rows,
            ));
        }
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            let ev = tab.editor.view();
            rows.push(composer_rows(&ev, 0, width, tab.editor.get_size().1.max(1)));
        }
        if self.composer.strip_rows > 0 {
            let cv = self.context_bar.view();
            rows.push(composer_rows(
                &cv,
                d.strip_origin(),
                d.strip_width(),
                self.composer.strip_rows,
            ));
        }
        if self.composer.footer_rows > 0 {
            let sv = self.status_bar.view();
            rows.push(composer_rows(&sv, 0, width, self.composer.footer_rows));
        }

        let composer = rows.join("\n");
        let mut base = lipgloss::join_vertical(Position::TOP, &[&chat_view, &composer]);
        self.compose_foreground();
        if let Some(writer) = self.image_writer.as_mut() {
            // Extract markers before the compositor consumes their APC sequences.
            let layers = super::sidebar_resize::image_layers(&self.foreground.layers);
            base = writer.set_content(&base, &layers);
        }
        if !self.foreground.layers.is_empty() {
            base = self.foreground.compose(&base);
        }
        if !self.lean_mode {
            // Banner dots never paint over overlays.
            let masks = super::sidebar_resize::foreground_bounds(&self.foreground.layers);
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                base = chat::composite_banner(tab.chat_page.as_ref(), &base, &masks);
            }
        }
        tea::View::new(base)
    }
}

impl AppModel {
    /// Overlay stacking of Go `composeView`: dialogs, notifications and
    /// completions, with Help painted last over the completion it explains.
    fn compose_foreground(&mut self) {
        self.foreground = Default::default();
        let has_overlays = !self.lean_mode
            && (self.dialog_mgr.open() || self.notification.open() || self.completions.open());
        if !has_overlays {
            return;
        }
        let help_on_top = self
            .dialog_mgr
            .top_dialog()
            .is_some_and(crate::dialog::is_help_dialog);
        let plain_copy =
            crate::dialog::uses_native_text_selection(self.dialog_mgr.top_dialog().map(|d| &*d));
        let mut dialog_layers = self.dialog_mgr.get_layers();
        let help_layer = if help_on_top {
            dialog_layers.pop()
        } else {
            None
        };
        let completion_layers =
            if self.completions.open() && (!self.dialog_mgr.open() || help_layer.is_some()) {
                self.completions.get_layers()
            } else {
                Vec::new()
            };
        let mut layers = Vec::new();
        if plain_copy {
            // The borderless copy surface stays above runtime toasts.
            layers.extend(self.notification.get_layers());
            layers.extend(dialog_layers);
        } else {
            layers.extend(dialog_layers);
            layers.extend(self.notification.get_layers());
        }
        layers.extend(completion_layers);
        if let Some(help) = help_layer {
            self.foreground.help_bounds = super::sidebar_resize::foreground_layer_bounds(&help);
            layers.push(help);
        }
        self.foreground.layers = layers;
    }

    fn update_msg(&mut self, msg: Msg) -> Cmd {
        if let Some(copied) =
            msg.downcast_ref::<super::notification_clipboard::NotificationCopiedMsg>()
        {
            self.notification.mark_copied(copied.id);
            return Cmd::none();
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            self.width = ws.width;
            self.height = ws.height;
            return self.relayout_active_tab();
        }

        let msg = match msg.downcast::<OpenDialogMsg>() {
            Ok(open) => return self.dialog_mgr.update(tea::msg(*open)),
            Err(m) => m,
        };
        if let Some(close) = msg.downcast_ref::<CloseDialogMsg>() {
            return self.dialog_mgr.update(tea::msg(close.clone()));
        }
        if msg.is::<CloseAllDialogsMsg>() {
            return self.dialog_mgr.update(tea::msg(CloseAllDialogsMsg));
        }

        if msg.is::<notification::ShowMsg>()
            || msg.is::<notification::HideMsg>()
            || msg.is::<notification::DismissMsg>()
            || msg.is::<notification::AutoHideMsg>()
        {
            return self.notification.update(msg);
        }

        let msg = match msg.downcast::<RoutedMsg>() {
            Ok(routed) => return self.handle_routed_msg(*routed),
            Err(m) => m,
        };
        let msg = match msg.downcast::<GlobalMsg>() {
            Ok(g) => return self.handle_global_msg(*g),
            Err(m) => m,
        };
        if let Some(tu) = msg.downcast_ref::<TabsUpdatedMsg>() {
            return self.handle_tabs_updated(tu.clone());
        }
        if let Some(sw) = msg.downcast_ref::<SwitchTabMsg>() {
            return self.handle_switch_tab(sw);
        }
        if let Some(re) = msg.downcast_ref::<ReorderTabMsg>() {
            return self.handle_reorder_tab(re.from_idx, re.to_idx);
        }

        let msg = match self.handle_login_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };
        let msg = match self.handle_theme_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };
        let msg = match self.handle_command_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };
        let msg = match self.handle_settings_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };
        let msg = match self.handle_routing_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };
        if let Some(cmd) = self.handle_action_msg(&msg) {
            return cmd;
        }

        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            let d_cmd = self.dialog_mgr.update(tea::msg(tick.clone()));
            let t_cmd = self.tab_bar.update(tea::msg(tick.clone()));
            self.context_bar.update(tick);
            let p_cmd = self.update_active_tab(tea::msg(tick.clone()));
            return tea::batch(vec![d_cmd, t_cmd, p_cmd]);
        }

        if let Some(kp) = msg.downcast_ref::<KeyPressMsg>() {
            if key::matches(kp, &[&Binding::new().with_keys(&["ctrl+c"])]) {
                self.cleanup_on_exit();
                return tea::quit();
            }
            if self.dialog_mgr.open() {
                return self.dialog_mgr.update(tea::msg(kp.clone()));
            }
            if kp.key().code == KEY_ESCAPE {
                if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                    if tab.chat_page.is_working() {
                        return self.update_active_tab(tea::msg(kp.clone()));
                    }
                }
            }
            if self.focused_panel == FocusedPanel::Content {
                return self.update_active_tab(tea::msg(kp.clone()));
            }
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                return tab.editor.update(tea::msg(kp.clone()));
            }
            return Cmd::none();
        }

        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            if !self.lean_mode {
                let (x, y) = (mc.0.x, mc.0.y);
                let cmd = self.notification.handle_click(x, y);
                if !cmd.is_none() {
                    return cmd;
                }
                if let Some((id, text)) = self.notification.copy_hit(x, y) {
                    return super::notification_clipboard::copy_notification_to_clipboard(id, text);
                }
                // An unhovered body does not copy, but still covers controls behind it.
                if self.notification.body_hit(x, y).is_some()
                    && mc.0.button == crate::tea::MouseButton::Left
                {
                    return Cmd::none();
                }
            }
            if self.dialog_mgr.open() {
                return self.dialog_mgr.update(tea::msg(*mc));
            }
            let d = self.composer_dock();
            if (mc.0.y as usize) >= d.editor_top {
                let focus_cmd = self.set_panel_focus(FocusedPanel::Editor);
                let ed_cmd = self
                    .tabs
                    .get_mut(&self.active_tab_id)
                    .map_or_else(Cmd::none, |t| t.editor.update(tea::msg(*mc)));
                return tea::batch(vec![focus_cmd, ed_cmd]);
            }
            return self.update_active_tab(tea::msg(*mc));
        }

        if msg.is::<MouseMotionMsg>()
            || msg.is::<MouseReleaseMsg>()
            || msg.is::<WheelCoalescedMsg>()
        {
            if self.dialog_mgr.open() {
                return self.dialog_mgr.update(msg);
            }
            return self.update_active_tab(msg);
        }

        if self.dialog_mgr.open() {
            return self.dialog_mgr.update(msg);
        }
        self.update_active_tab(msg)
    }
}
