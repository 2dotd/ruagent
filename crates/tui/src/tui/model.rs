//! Port of `docker-agent/pkg/tui/tui.go`: top-level [`AppModel`], its
//! options, `New`, `Init`, `Update`/`update` routing and `View`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_runtime::plans;
use ruagent_runtime::runtime::event::Event;
use ruagent_support::programstatus::Reporter;
use tokio_util::sync::CancellationToken;

use crate::animation::{Runtime as AnimationRuntime, TickMsg, CHAT, TAB_BUSY};
use crate::commands::defaults::build_command_categories;
use crate::commands::{Category, Parser as CommandParser};
use crate::components::completion::CompletionManager;
use crate::components::contextbar::Model as ContextBar;
use crate::components::editor::clipboard_image::ClipboardMsg;
use crate::components::editor::Editor as _;
use crate::components::notification::{self, Manager as NotificationManager};
use crate::components::spinner::Spinner;
use crate::components::statusbar::StatusBar;
use crate::components::tabbar::TabBar;
use crate::components::tool::{
    defaults as tooldefaults, Builder as ToolBuilder, Registry as ToolRegistry,
};
use crate::components::tour;
use crate::core::{cmd_handler, KeyMapHelp};
use crate::dialog::common::dialog::{CloseAllDialogsMsg, CloseDialogMsg, OpenDialogMsg};
use crate::dialog::common::multi_choice::MultiChoiceResultMsg;
use crate::dialog::toolconfirmation::{
    handle_tool_rejection_result, RuntimeResumeMsg, TOOL_REJECTION_DIALOG_ID,
};
use crate::dialog::{
    is_auth_dialog, is_help_dialog, new_tour_offer_dialog, new_with_animation, CloseLoginDialogMsg,
    CloseLogoutDialogMsg, ClosePlanDetailMsg, ExitConfirmedMsg, Manager as DialogManager,
    TourOfferResultMsg,
};
use crate::history::History;
use crate::internal::{resizegrip, termfeatures};
use crate::lipgloss::{self, Position};
use crate::markdowntransform::{self, Display as MarkdownDisplay};
use crate::messages::{
    AgentCommandMsg, AskSideQuestionMsg, AttachFileMsg, BellMsg, BranchFromEditMsg, ChangeModelMsg,
    ClearQueueMsg, ClearSessionMsg, CloseTabMsg, CompactSessionMsg, CopyLastResponseToClipboardMsg,
    CopySessionToClipboardMsg, DeleteSessionMsg, DropAttachedFileMsg, ElicitationResponseMsg,
    EvalSessionMsg, ExitAfterFirstResponseMsg, ExitSessionMsg, ExportSessionMsg, FocusPanel,
    ForkSessionMsg, InsertFileRefMsg, InterruptMode, InvalidateStatusBarMsg, LayoutSettings,
    LoadSessionMsg, MCPPromptMsg, MarkdownTransformedMsg, NewSessionMsg, OpenLoginDialogMsg,
    OpenLogoutDialogMsg, OpenModelPickerMsg, OpenSessionBrowserMsg, OpenSettingsDialogMsg,
    OpenURLMsg, PlanSidebarDataMsg, RefreshModelPickerMsg, RegenerateTitleMsg, ReorderTabMsg,
    RequestFocusMsg, ResetSnapshotMsg, RestartToolsetMsg, RestorePendingMessagesMsg, RoutedMsg,
    SendAttachmentMsg, SendMode, SendMsg, SetSessionTitleMsg, SetThinkingLevelMsg,
    ShowAgentDetailsMsg, ShowContextDialogMsg, ShowCostDialogMsg, ShowMCPPromptInputMsg,
    ShowPermissionsDialogMsg, ShowPlanBrowserMsg, ShowSkillsDialogMsg, ShowSnapshotsDialogMsg,
    ShowToolsDialogMsg, SpawnSessionMsg, StartShellMsg, StartTourMsg, StartupPromptsMsg,
    StreamCancelledMsg, SwitchAgentMsg, SwitchTabMsg, TabsUpdatedMsg, ToggleHideToolResultsMsg,
    TogglePauseMsg, ToggleSessionStarMsg, ToggleSidebarMsg, ToggleSplitDiffMsg, ToggleYoloMsg,
    TourFinishedMsg, UndoSnapshotMsg, VisibleReplies, WheelCoalescedMsg, WorkingStateChangedMsg,
};
use crate::page::chat::{
    self, with_banner_interaction, with_banner_snow, with_command_parser, with_hide_sidebar,
    with_interrupt_mode, with_layout_settings, with_lean_mode, with_markdown_display,
    with_send_mode, with_show_banner, with_tool_renderers, GlobalMsg, PageOption,
};
use crate::service::supervisor::{CleanupFn, SessionSpawner, Supervisor};
use crate::service::{tuistate, PauseState, SessionState};
use crate::styles;
use crate::tea::{
    self, BackgroundColorMsg, BlurMsg, Cmd, ColorSchemeMsg, FocusMsg, KeyPressMsg,
    KeyboardEnhancementsMsg, Model, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg, PasteMsg,
    ProgramHandle, ResumeMsg, SuspendMsg, WindowSizeMsg,
};

use super::app::TuiApp;
use super::composer::{composer_rows, ComposerHeight};
use super::lifecycle::{self, ExternalEditorDoneMsg, TerminalExecMsg};
use super::startup::{StartupCommandMsg, StartupDialogMsg};
use super::tabs::TabModel;
use super::visibility::{TmuxVisibilityMsg, TmuxVisibilityPollMsg, VisibilityProbe};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusedPanel {
    Content,
    #[default]
    Editor,
    Attachments,
}

/// Go `terminalFocus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TerminalFocus {
    #[default]
    Unknown,
    Focused,
    Blurred,
}

/// Go `tourMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TourMode {
    #[default]
    None,
    Offer,
    Start,
}

/// Configures the full TUI (`tui.Option`).
pub type TuiOption = Box<dyn FnOnce(&mut AppModel)>;

/// Builds command categories (Go `WithCommandBuilder`).
pub type CommandBuilder = Arc<dyn Fn(&Context) -> Vec<Category> + Send + Sync>;

pub fn with_explicit_session() -> TuiOption {
    Box::new(|m| m.explicit_session = true)
}

/// Go `WithProgramStatusProbe`: support is detected through the input parser.
pub fn with_program_status_probe(reporter: Arc<Mutex<Reporter>>) -> TuiOption {
    Box::new(move |m| {
        m.program_status = Some(reporter);
        m.program_status_probe = true;
    })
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

/// Go `WithTourStart`.
pub fn with_tour_start() -> TuiOption {
    Box::new(|m| m.tour_mode = TourMode::Start)
}

/// Go `WithTourOffer`.
pub fn with_tour_offer(show_telemetry_notice: bool) -> TuiOption {
    Box::new(move |m| {
        m.tour_mode = TourMode::Offer;
        m.tour_show_telemetry_notice = show_telemetry_notice;
    })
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

/// Go `WithCommandBuilder`: overrides the default command categories.
pub fn with_command_builder(f: CommandBuilder) -> TuiOption {
    Box::new(move |m| m.build_command_categories = Some(f))
}

/// Go `WithToolRenderers`: registered renderers take precedence.
pub fn with_tool_renderers_opt(renderers: Vec<(String, ToolBuilder)>) -> TuiOption {
    Box::new(move |m| {
        let reg = tooldefaults::new_registry();
        for (key, b) in renderers {
            reg.register(&key, b);
        }
        m.tool_renderers = Arc::new(reg);
    })
}

/// Go `WithPlansService` (test seam).
pub fn with_plans_service(svc: Arc<dyn plans::Service>) -> TuiOption {
    Box::new(move |m| m.plans_svc = Some(svc))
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
    pub(crate) tui_store: Option<Arc<tuistate::Store>>,
    pub(crate) tabs: HashMap<String, TabModel>,
    pub(crate) active_tab_id: String,
    pub(crate) application: Arc<dyn TuiApp>,
    pub(crate) history: Option<History>,

    pub(crate) explicit_session: bool,
    pub(crate) isolate_tab_state: bool,
    pub(crate) cleanup_all_done: bool,
    pub(crate) managed_cleanup_done: bool,
    pub(crate) exit_func: Option<Arc<dyn Fn(i32) + Send + Sync>>,
    pub(crate) shutdown_timeout: Duration,

    pub(crate) plans_svc: Option<Arc<dyn plans::Service>>,
    pub(crate) plan_sidebar_data: PlanSidebarDataMsg,
    pub(crate) sidebar_plan_edit_generation: u64,
    pub(crate) sidebar_plan_edit_in_flight: bool,
    pub(crate) plan_mutation_timeout: Duration,
    pub(crate) plan_read_timeout: Duration,
    pub(crate) plan_refresh_in_flight: bool,
    pub(crate) plan_refresh_queued: bool,
    pub(crate) plan_refresh_queued_warnings: bool,
    pub(crate) plan_browser_load_in_flight: bool,
    pub(crate) plan_detail_loads_in_flight: HashSet<String>,
    pub(crate) plan_exports_in_flight: HashSet<String>,

    pub(crate) notification: NotificationManager,
    pub(crate) notification_stopped: bool,
    pub(crate) dialog_mgr: Box<dyn DialogManager>,
    pub(crate) status_bar: StatusBar,
    pub(crate) completions: CompletionManager,
    pub(crate) context_bar: ContextBar,
    pub(crate) composer: ComposerHeight,
    pub(crate) composer_grip: resizegrip::Reveal,
    pub(crate) is_dragging: bool,
    pub(crate) login_ctx: Context,
    pub(crate) working_spinner: Spinner,
    pub(crate) cassette_mode: bool,

    pub(crate) pane_hidden: bool,
    pub(crate) terminal_exec_in_progress: bool,
    pub(crate) tmux_visibility_probe: Option<VisibilityProbe>,
    pub(crate) visibility_generation: u64,

    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) top_row: String,
    pub(crate) show_top_margin: bool,
    pub(crate) content_height: usize,
    pub(crate) startup_context_page: Option<String>,
    pub(crate) focused_panel: FocusedPanel,
    pub(crate) keyboard_enhancements: Option<KeyboardEnhancementsMsg>,
    pub(crate) keyboard_enhancements_supported: bool,
    pub(crate) program: Option<ProgramHandle>,

    pub(crate) theme_cancel: CancellationToken,
    pub(crate) theme_run: Option<(String, CancellationToken)>,
    pub(crate) theme_changes_tx:
        tokio::sync::mpsc::UnboundedSender<crate::messages::ThemeFileChangedMsg>,
    pub(crate) theme_changes_rx: Arc<
        tokio::sync::Mutex<
            tokio::sync::mpsc::UnboundedReceiver<crate::messages::ThemeFileChangedMsg>,
        >,
    >,
    pub(crate) docker_desktop: bool,
    pub(crate) terminal_focus: TerminalFocus,

    pub(crate) markdown: Option<Arc<MarkdownDisplay>>,
    pub(crate) markdown_done: CancellationToken,
    pub(crate) light_dark_mode_set: bool,

    pub(crate) program_status: Option<Arc<Mutex<Reporter>>>,
    pub(crate) program_status_closing: bool,
    pub(crate) program_status_probe: bool,
    pub(crate) program_status_unsupported: bool,

    pub(crate) pending_active_tab: String,
    pub(crate) ready: bool,
    pub(crate) err: Option<String>,

    pub(crate) lean_mode: bool,
    pub(crate) tour: tour::Model,
    pub(crate) tour_mode: TourMode,
    pub(crate) tour_show_telemetry_notice: bool,
    pub(crate) hide_sidebar: bool,
    pub(crate) default_new_session_dir: String,
    pub(crate) layout_settings: LayoutSettings,
    pub(crate) send_mode: SendMode,
    pub(crate) interrupt_mode: InterruptMode,
    pub(crate) show_banner: bool,
    pub(crate) startup_banner_animation: bool,
    pub(crate) banner_snow: bool,
    pub(crate) compact_work_log: bool,
    pub(crate) visible_replies: VisibleReplies,
    pub(crate) build_command_categories: Option<CommandBuilder>,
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

/// Go `appModel.Help` as seen by the status bar.
struct StatusHelp(Vec<crate::bubbles::key::Binding>);

impl KeyMapHelp for StatusHelp {
    fn help(&self) -> Box<dyn crate::bubbles::help::KeyMap> {
        crate::core::new_simple_help(self.0.clone())
    }
}

/// Go `layoutSettingsFromConfig`.
pub(crate) fn layout_settings_from_config(
    l: &ruagent_platform::userconfig::LayoutSettings,
) -> LayoutSettings {
    use crate::messages::{SectionSpacing, SidebarInfoMode, SidebarPosition};
    LayoutSettings {
        sidebar_position: SidebarPosition::parse(&l.sidebar_position),
        section_spacing: SectionSpacing::parse(&l.section_spacing),
        sidebar_info_mode: SidebarInfoMode::parse(&l.sidebar_info_mode),
        active_agents_only: l.active_agents_only,
        hide_session_path: l.hide_session_path,
        hide_usage: l.hide_usage,
        hide_agents: l.hide_agents,
        hide_tools: l.hide_tools,
        show_plans: l.show_plans,
        hide_todos: l.hide_todos,
    }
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
    let settings = ruagent_platform::userconfig::get();
    crate::components::scrollview::set_edge_fade_enabled(settings.get_fade_scroll_edges());
    crate::components::messages::set_sticky_user_message_enabled(
        settings.get_sticky_user_message(),
    );
    let mut tab_bar = TabBar::new(
        Arc::clone(&ar),
        settings.get_tab_title_max_length().max(0) as usize,
    );
    tab_bar.set_can_spawn(spawner.is_some());
    tab_bar.set_hide_single(settings.hide_single_tab);
    let tui_store = match tuistate::Store::new() {
        Ok(s) => Some(Arc::new(s)),
        Err(err) => {
            tracing::warn!(error = %err, "Failed to open TUI state store, tabs won't persist");
            None
        }
    };
    let history = match History::new("") {
        Ok(h) => Some(h),
        Err(err) => {
            tracing::warn!(error = %err, "Failed to initialize command history");
            None
        }
    };

    let initial_session = initial_app.session();
    let sess_id = initial_session
        .as_ref()
        .map(|s| s.read().unwrap().id.clone())
        .unwrap_or_else(|| "root".to_string());
    let sess_title = initial_session
        .as_ref()
        .map(|s| s.read().unwrap().title.clone())
        .unwrap_or_default();
    let ss = Arc::new(SessionState::new(
        initial_session
            .as_ref()
            .map(|s| s.read().unwrap())
            .as_deref(),
    ));
    let wd = initial_working_dir.into();
    let markdown_done = CancellationToken::new();
    let markdown = markdowntransform::start(&markdowntransform::configs_from_value(
        settings
            .markdown_transformers
            .as_ref()
            .and_then(|v| serde_json::to_value(v).ok())
            .as_ref(),
    ));
    let (theme_tx, theme_rx) = tokio::sync::mpsc::unbounded_channel();

    let mut model = AppModel {
        ar: Arc::clone(&ar),
        base_ctx: ctx.without_cancel(),
        tool_renderers: Arc::new(tooldefaults::new_registry()),
        supervisor: sv,
        tab_bar,
        tui_store,
        tabs: HashMap::new(),
        active_tab_id: sess_id.clone(),
        application: Arc::clone(&initial_app),
        history,
        explicit_session: false,
        isolate_tab_state: false,
        cleanup_all_done: false,
        managed_cleanup_done: false,
        exit_func: None,
        shutdown_timeout: Duration::ZERO,
        plans_svc: None,
        plan_sidebar_data: PlanSidebarDataMsg {
            result: Default::default(),
            loading: false,
            err: None,
        },
        sidebar_plan_edit_generation: 0,
        sidebar_plan_edit_in_flight: false,
        plan_mutation_timeout: Duration::ZERO,
        plan_read_timeout: Duration::ZERO,
        plan_refresh_in_flight: false,
        plan_refresh_queued: false,
        plan_refresh_queued_warnings: false,
        plan_browser_load_in_flight: false,
        plan_detail_loads_in_flight: HashSet::new(),
        plan_exports_in_flight: HashSet::new(),
        notification: NotificationManager::new(),
        notification_stopped: false,
        dialog_mgr: new_with_animation(Arc::clone(&ar)),
        status_bar: StatusBar::new(None::<Arc<dyn KeyMapHelp + Send + Sync>>),
        completions: CompletionManager::new(),
        context_bar: ContextBar::new(&ar),
        composer: ComposerHeight::new(&ar),
        composer_grip: resizegrip::Reveal::new(&ar),
        is_dragging: false,
        login_ctx: ctx.child(),
        working_spinner: lifecycle::new_working_spinner(&ar),
        cassette_mode: false,
        pane_hidden: false,
        terminal_exec_in_progress: false,
        tmux_visibility_probe: None,
        visibility_generation: 0,
        width: 0,
        height: 0,
        top_row: String::new(),
        show_top_margin: settings.top_margin,
        content_height: 1,
        startup_context_page: None,
        focused_panel: FocusedPanel::Editor,
        keyboard_enhancements: None,
        keyboard_enhancements_supported: termfeatures::supports_modified_enter(Some(|k: &str| {
            std::env::var(k).unwrap_or_default()
        })),
        program: None,
        theme_cancel: CancellationToken::new(),
        theme_run: None,
        theme_changes_tx: theme_tx,
        theme_changes_rx: Arc::new(tokio::sync::Mutex::new(theme_rx)),
        docker_desktop: std::env::var("TERM_PROGRAM").is_ok_and(|v| v == "docker_desktop"),
        terminal_focus: TerminalFocus::Unknown,
        markdown,
        markdown_done,
        light_dark_mode_set: false,
        program_status: None,
        program_status_closing: false,
        program_status_probe: false,
        program_status_unsupported: false,
        pending_active_tab: String::new(),
        ready: false,
        err: None,
        lean_mode: false,
        tour: tour::new(),
        tour_mode: TourMode::None,
        tour_show_telemetry_notice: false,
        hide_sidebar: false,
        default_new_session_dir: String::new(),
        layout_settings: layout_settings_from_config(&settings.get_layout()),
        send_mode: SendMode::parse(&settings.busy_send_mode),
        interrupt_mode: InterruptMode::parse(settings.get_interrupt_confirmation()),
        show_banner: settings.get_show_banner(),
        startup_banner_animation: false,
        banner_snow: false,
        compact_work_log: settings.get_compact_work_log(),
        visible_replies: VisibleReplies::parse(settings.get_visible_replies()),
        build_command_categories: None,
        app_name: "docker agent".to_string(),
        app_version: ruagent_support::version::VERSION.to_string(),
        disabled_commands: HashSet::new(),
        exit_cleanup: None,
        login_providers_fn: None,
        image_writer: None,
        foreground: Default::default(),
        notification_occupied: Vec::new(),
        program_resume: Default::default(),
    };

    for opt in opts {
        opt(&mut model);
    }
    // The status bar advertises the root's single shortcut (Go passes m).
    let help: Arc<dyn KeyMapHelp + Send + Sync> = Arc::new(StatusHelp(model.bindings()));
    model.status_bar =
        StatusBar::new(Some(help)).with_title(format!("{} {}", model.app_name, model.app_version));

    let app_handle = Arc::clone(&initial_app).as_app_handle();
    let tab_id = model.supervisor.add_session(
        Some(app_handle),
        crate::service::supervisor::SessionInfo {
            id: sess_id,
            title: sess_title,
        },
        &wd,
        cleanup,
    );
    model.active_tab_id = tab_id.clone();
    let initial_tab = model.build_tab(tab_id.clone(), initial_app, ss, wd.clone(), false);
    model.tabs.insert(tab_id.clone(), initial_tab);

    model.init_program_resume(ctx.cancel.clone());
    if !model.isolate_tab_state {
        model.restore_tabs(&tab_id, &wd);
    }
    model.sync_tabs();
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

    pub(crate) fn active_tab_mut(&mut self) -> Option<&mut TabModel> {
        self.tabs.get_mut(&self.active_tab_id)
    }

    /// Go `commandCategories`: disabled slash commands are stripped.
    pub(crate) fn command_categories(&self) -> Vec<Category> {
        let categories = match &self.build_command_categories {
            Some(f) => f(&self.ctx()),
            None => build_command_categories(
                &self.ctx(),
                Arc::new(super::app::CommandSourceBox(
                    Arc::clone(&self.application).as_command_source(),
                )),
            ),
        };
        if self.disabled_commands.is_empty() {
            return categories;
        }
        categories
            .into_iter()
            .filter_map(|mut cat| {
                cat.commands
                    .retain(|item| !self.disabled_commands.contains(&item.slash_command));
                (!cat.commands.is_empty()).then_some(cat)
            })
            .collect()
    }

    /// Go `chatPageOpts`.
    pub(crate) fn chat_page_opts(&self, _app: &dyn TuiApp) -> Vec<PageOption> {
        let mut opts = vec![
            with_tool_renderers(Arc::clone(&self.tool_renderers)),
            with_command_parser(CommandParser::new(self.command_categories())),
            with_layout_settings(self.layout_settings),
            with_send_mode(self.send_mode),
            with_interrupt_mode(self.interrupt_mode),
            with_show_banner(self.show_banner),
            with_banner_interaction(self.startup_banner_animation),
            with_banner_snow(self.banner_snow),
        ];
        if let Some(md) = &self.markdown {
            opts.push(with_markdown_display(Arc::clone(md)));
        }
        if self.lean_mode {
            opts.push(with_lean_mode());
        }
        if self.hide_sidebar {
            opts.push(with_hide_sidebar());
        }
        opts
    }

    pub(crate) fn sync_context_bar(&mut self) {
        let (used, limit, known) = self
            .active_tab()
            .map(|t| t.chat_page.active_context_usage())
            .unwrap_or((0, 0, false));
        if known && !self.lean_mode {
            let _ = self.context_bar.set_context_usage(used, limit);
        }
    }

    /// Go `topMargin`.
    pub(crate) fn top_margin(&self) -> usize {
        usize::from(!self.top_row.is_empty())
    }

    /// Go `topMarginForHeight`.
    pub(crate) fn top_margin_for_height(&self, height: usize) -> usize {
        usize::from(self.show_top_margin && height > 24)
    }

    /// Go `handleWindowResize`: lays out from the full terminal size.
    pub(crate) fn handle_window_resize(&mut self, width: usize, height: usize) -> Cmd {
        let margin = self.top_margin_for_height(height);
        self.top_row = if margin != 0 {
            format!("{}\n", " ".repeat(width))
        } else {
            String::new()
        };
        let height = height - margin;
        if let Some(w) = self.image_writer.as_mut() {
            w.set_row_offset(margin as i32);
        }
        if !self.is_dragging && (width != self.width || height != self.height) {
            self.composer_grip.reset();
        }
        self.status_bar.set_width(width);
        self.width = width;
        self.height = height;
        let first_size = !self.ready;
        self.ready = true;
        let resize = self.resize_all();
        if first_size && self.startup_banner_animation && !self.pane_hidden && !self.lean_mode {
            let banner = self
                .tabs
                .get_mut(&self.active_tab_id)
                .map_or_else(Cmd::none, |t| {
                    chat::start_startup_banner(t.chat_page.as_mut())
                });
            return tea::batch(vec![resize, banner]);
        }
        resize
    }

    /// Go `resizeAll`.
    pub(crate) fn resize_all(&mut self) -> Cmd {
        let (width, height) = (self.width, self.height);
        let chrome = self.composer_chrome_rows();
        let extra = self.composer_extra_rows();
        let banner_cmd = self.prepare_composer_banner(chrome);
        let (floor, ceiling) = self.composer_row_limits(chrome, extra);
        let editor_width = self.composer_editor_width();
        let target = self.composer_text_target(editor_width, floor, ceiling);
        let resize = self.resize_composer(chrome, extra, target, ceiling, false);
        let dialog = self
            .dialog_mgr
            .update(tea::msg(WindowSizeMsg { width, height }));
        let _ = crate::core::layout::Model::update(
            &mut self.completions,
            tea::msg(WindowSizeMsg { width, height }),
        );
        self.notification.set_size(width as i32, height as i32);
        tea::batch(vec![banner_cmd, resize, dialog])
    }

    /// Go `Bindings`: the single shortcut advertised by the status bar.
    pub(crate) fn bindings(&self) -> Vec<crate::bubbles::key::Binding> {
        let keys = crate::core::get_keys();
        if self.lean_mode {
            return vec![keys.quit];
        }
        vec![keys.help]
    }

    /// Go `tourStartupCmd`.
    fn tour_startup_cmd(&self) -> Cmd {
        if self.lean_mode {
            return Cmd::none();
        }
        match self.tour_mode {
            TourMode::Start => cmd_handler(StartTourMsg),
            TourMode::Offer => cmd_handler(OpenDialogMsg {
                model: new_tour_offer_dialog(self.tour_show_telemetry_notice),
                originating_event: None,
            }),
            TourMode::None => Cmd::none(),
        }
    }

    /// Go `loadHistoryCmd`: the history is read off the UI loop.
    fn load_history_cmd(&self) -> Cmd {
        let Some(mut hist) = self.history.clone() else {
            return Cmd::none();
        };
        Cmd::from_fn(move || {
            if let Err(err) = hist.load() {
                tracing::warn!(error = %err, "Failed to load command history");
            }
            None
        })
    }

    /// Go `init`.
    fn init_inner(&mut self) -> Cmd {
        // `startup_input` is (prompt, attachment, queued), like Go `StartupInput`.
        let (prompt, attachment, queued) = self.application.startup_input();
        let prompt = prompt.unwrap_or_default();
        let init = self.init_tabs();
        let first = if super::startup::is_startup_auth_command(&prompt) {
            self.resolve_startup_command(&prompt, &attachment, queued)
        } else {
            match self.application.send_first_message() {
                Some(first) => {
                    let session_id = self
                        .application
                        .session()
                        .map(|s| s.read().unwrap().id.clone())
                        .unwrap_or_default();
                    let mut prompts = vec![prompt];
                    prompts.extend(queued);
                    if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                        chat::reserve_startup_prompts(
                            tab.chat_page.as_mut(),
                            StartupPromptsMsg {
                                session_id,
                                prompts,
                                first_attachment: None,
                                err: None,
                            },
                        );
                    }
                    first
                }
                None => Cmd::none(),
            }
        };
        tea::batch(vec![init, first])
    }

    /// Go `initTabs`.
    fn init_tabs(&mut self) -> Cmd {
        if !self.pending_active_tab.is_empty() {
            let tab_id = std::mem::take(&mut self.pending_active_tab);
            let switch = self.handle_switch_tab_id(&tab_id);
            if self.supervisor.active_id() != tab_id {
                return tea::batch(vec![self.init_tabs(), switch]);
            }
            return tea::batch(vec![self.dialog_mgr.init(), switch]);
        }
        let active_id = self.active_tab_id.clone();
        let mut restore_failure = Cmd::none();
        let pending = self
            .tabs
            .get_mut(&active_id)
            .and_then(|t| t.pending_restore.take());
        if let Some(old_session_id) = pending {
            if let Some(store) = self.application.session_store() {
                if let Ok(sess) = super::tabs::block_on(store.get_session(&old_session_id)) {
                    let loaded = sess.id.clone();
                    let wd = sess.working_dir.clone();
                    let cmd = self.replace_active_session(sess);
                    let current = self
                        .application
                        .session()
                        .map(|s| s.read().unwrap().id.clone())
                        .unwrap_or_default();
                    if current != loaded {
                        restore_failure = cmd;
                        self.clear_failed_restore_tab(&active_id, &old_session_id, &current);
                        self.persist_active_tab(&current);
                    } else {
                        if self.persist_tabs_enabled() && !wd.is_empty() {
                            if let Some(ts) = &self.tui_store {
                                if let Err(err) = ts.update_tab_working_dir(&old_session_id, &wd) {
                                    tracing::warn!(error = %err, "Failed to update persisted working dir");
                                }
                            }
                        }
                        let collapsed = self.apply_sidebar_collapsed(&active_id);
                        self.persist_active_tab(&loaded);
                        return tea::batch(vec![self.dialog_mgr.init(), cmd, collapsed]);
                    }
                }
            }
        }
        let dialog_init = self.dialog_mgr.init();
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return tea::batch(vec![restore_failure, dialog_init]);
        };
        tea::batch(vec![
            restore_failure,
            dialog_init,
            tab.chat_page.init(),
            chat::watch_git_branch(tab.chat_page.as_mut()),
            tab.editor.init(),
            tab.editor.focus(),
        ])
    }

    /// Overlay stacking of Go `composeView`: tour, dialogs, notifications
    /// and completions, with Help painted last over the completion it explains.
    fn compose_foreground(&mut self) {
        self.foreground = Default::default();
        let has_overlays = !self.lean_mode
            && (self.dialog_mgr.open()
                || self.notification.open()
                || self.completions.open()
                || self.tour.is_active());
        if !has_overlays {
            return;
        }
        let mut layers = Vec::new();
        // The tour card sits above the base UI but below dialogs.
        if let Some(tour_layer) = self.tour.layer() {
            layers.push(tour_layer);
        }
        let help_on_top = self.dialog_mgr.top_dialog().is_some_and(is_help_dialog);
        let plain_copy =
            crate::dialog::uses_native_text_selection(self.dialog_mgr.top_dialog().map(|d| &*d));
        let mut dialog_layers = self.dialog_mgr.get_layers();
        let help_layer = if help_on_top {
            dialog_layers.pop()
        } else {
            None
        };
        let has_help =
            help_layer.is_some() || self.dialog_mgr.has_dialog_mut(&mut |d| is_help_dialog(d));
        let mut completion_layers = Vec::new();
        if self.completions.open() && (!self.dialog_mgr.open() || has_help) {
            completion_layers = self.completions.get_layers();
            // Keep completion below Help even when another dialog is stacked above it.
            if help_layer.is_none() && has_help {
                layers.append(&mut completion_layers);
            }
        }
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

    /// Go `composeView`.
    fn compose_view(&mut self) -> tea::View {
        self.foreground = Default::default();
        let title = self.window_title();
        let st = styles::current();
        if let Some(err) = self.err.clone() {
            if let Some(w) = self.image_writer.as_mut() {
                let _ = w.set_content("", &[]);
            }
            return lifecycle::to_fullscreen_view(
                st.error_style.render(&err),
                title,
                false,
                self.lean_mode,
            );
        }
        if !self.ready {
            if let Some(w) = self.image_writer.as_mut() {
                let _ = w.set_content("", &[]);
            }
            let loading = st
                .center_style
                .clone()
                .width(self.width)
                .height(self.height)
                .render(&st.muted_style.render("Loading…"));
            return lifecycle::to_fullscreen_view(loading, title, false, self.lean_mode);
        }

        let mut content_view = self
            .tabs
            .get_mut(&self.active_tab_id)
            .map(|t| t.chat_page.view())
            .unwrap_or_default();
        // Lean transcripts still bottom-align so dock coordinates work.
        if self.lean_mode && self.content_height > 0 {
            content_view = lifecycle::place_bottom(self.content_height, &content_view);
        }
        let mut parts = Vec::new();
        if self.content_height > 0 {
            parts.push(composer_rows(
                &content_view,
                0,
                self.width,
                self.content_height,
            ));
        }
        if self.height == 0 {
            parts.push(content_view);
        }
        parts.push(self.composer_view());
        if self.composer.footer_rows > 0 {
            // Persistent pause state lives in the footer.
            let pause = self
                .active_tab()
                .map_or(PauseState::None, |t| t.session_state.pause_state());
            let status = match pause {
                PauseState::Pausing => format!(
                    "{} {}",
                    st.warning_style.render("Pausing…"),
                    st.muted_style.render("(/pause to cancel)")
                ),
                PauseState::Paused => format!(
                    "{} {}",
                    st.warning_style.render("⏸ Paused"),
                    st.muted_style.render("(/pause to resume)")
                ),
                PauseState::None => String::new(),
            };
            self.status_bar.set_status(status);
            parts.push(self.status_bar.view());
        }
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let mut base = lipgloss::join_vertical(Position::TOP, &refs);

        self.compose_foreground();
        if let Some(writer) = self.image_writer.as_mut() {
            // Extract markers before the compositor consumes their APC sequences.
            let layers = super::sidebar_resize::image_layers(&self.foreground.layers);
            base = writer.set_content(&base, &layers);
        }
        if !self.foreground.layers.is_empty() {
            base = self.foreground.compose(&base);
        }
        let working = self.active_tab().is_some_and(|t| t.chat_page.is_working());
        lifecycle::to_fullscreen_view(base, title, working, self.lean_mode)
    }

    /// Go `canReuseUsageView` is a frame-cache optimisation; the Rust driver
    /// diffs frames instead, so every update re-renders.
    fn forward_dialog_or_chat(&mut self, msg: Msg) -> Cmd {
        if self.dialog_mgr.open() {
            if let Some(chat_msg) = clone_broadcast(&msg) {
                let d = self.dialog_mgr.update(msg);
                let c = self.update_active_tab(chat_msg);
                return tea::batch(vec![d, c]);
            }
            return self.dialog_mgr.update(msg);
        }
        self.update_active_tab(msg)
    }
}

/// Messages Go fans out to dialog and chat in parallel; Rust messages are
/// moved, so only clonable ones reach both.
fn clone_broadcast(msg: &Msg) -> Option<Msg> {
    if let Some(m) = msg.downcast_ref::<crate::dialog::SideQueryUpdateMsg>() {
        return Some(tea::msg(m.clone()));
    }
    None
}

impl Model for AppModel {
    /// Go `Init`.
    fn init(&mut self) -> Cmd {
        let init = self.init_inner();
        self.update_program_resume();
        tea::batch(vec![
            init,
            self.load_history_cmd(),
            self.wait_for_theme_change(),
            self.tour_startup_cmd(),
            self.auto_theme_init_cmd(),
            self.refresh_plan_sidebar_cmd(),
            self.init_tmux_visibility_cmd(),
            self.refresh_program_status(),
            self.program_status_probe_cmd(),
            self.wait_markdown_transform(),
        ])
    }

    /// Go `Update`: wraps `update` so the tour observes every message.
    fn update(&mut self, msg: Msg) -> Cmd {
        if !self.application.is_current_operation(&msg) {
            return Cmd::none();
        }
        let mut resume = Cmd::none();
        if self.terminal_exec_in_progress && !msg.is::<TerminalExecMsg>() {
            self.terminal_exec_in_progress = false;
            if !self.pane_hidden {
                resume = self.ar.resume();
            }
        }
        self.acknowledge_program_status(&msg);
        let msg = crate::messages::local_mouse(msg, 0, self.top_margin() as i32);
        let previous_tab = self.active_tab_id.clone();
        let previous_editor = self.active_tab().map(|t| t.editor.instance_id);
        let pointer_cmd = self.update_scrollbar_pointer(&msg);
        let state_cmd = self.apply_tab_event(&previous_tab, &msg);
        let was_content = self.focused_panel == FocusedPanel::Content;
        let is_tick = msg.is::<TickMsg>();
        let is_state_event = super::attention::is_tab_state_event(&msg);
        let is_resume = msg.is::<ResumeMsg>();
        let resume_changed = super::program_resume::should_update_program_resume(&msg);
        let observe = self.tour.observe(&msg);

        let mut cmd = self.update_msg(msg);

        if is_resume {
            self.program_resume_continued();
        }
        if resume_changed {
            self.update_program_resume();
        }
        if self.active_tab().map(|t| t.editor.instance_id) != previous_editor {
            if let Some(old) = self
                .tabs
                .values_mut()
                .find(|t| Some(t.editor.instance_id) == previous_editor)
            {
                old.editor.banner_mut().set_focused(false);
                old.editor.banner_mut().clear_hover();
            }
            if self.focused_panel == FocusedPanel::Attachments {
                self.focused_panel = FocusedPanel::Editor;
            }
        }
        if !is_tick && self.ready {
            cmd = tea::batch(vec![cmd, self.sync_composer_context()]);
        }
        if was_content != (self.focused_panel == FocusedPanel::Content) {
            cmd = tea::batch(vec![cmd, self.sync_composer_height_for_focus(true)]);
        }
        self.clear_inactive_scrollbar_pointer(&previous_tab);
        if is_state_event {
            let active = self.supervisor.active_id();
            cmd = tea::batch(vec![cmd, state_cmd, self.replay_pending_event(&active)]);
        }
        let avoid_cmd = self.sync_notification_avoidance();
        let status_cmd = self.refresh_program_status();
        let snow_cmd = self.sync_banner_snow(&previous_tab);
        tea::batch(vec![
            resume,
            cmd,
            observe,
            pointer_cmd,
            avoid_cmd,
            status_cmd,
            snow_cmd,
        ])
    }

    /// Go `View`.
    fn view(&mut self) -> tea::View {
        let mut view = self.compose_view();
        view.content = format!("{}{}", self.top_row, view.content);
        if self.ready && self.err.is_none() && !self.lean_mode && !self.pane_hidden {
            // Banner dots never paint over overlays.
            let margin = self.top_margin() as i32;
            let masks: Vec<lipgloss::Rect> =
                super::sidebar_resize::foreground_bounds(&self.foreground.layers)
                    .into_iter()
                    .map(|r| {
                        lipgloss::Rect::new(r.min_x, r.min_y + margin, r.max_x, r.max_y + margin)
                    })
                    .collect();
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                view.content =
                    chat::composite_banner(tab.chat_page.as_ref(), &view.content, &masks);
            }
        }
        view
    }

    fn set_program(&mut self, program: ProgramHandle) {
        self.supervisor.set_program(program.clone());
        self.program = Some(program);
        self.watch_current_theme();
    }

    fn shutdown(&mut self) {
        self.shutdown_model();
    }
}

impl AppModel {
    /// Go `update`: the root message switch.
    fn update_msg(&mut self, msg: Msg) -> Cmd {
        if self.handle_program_status_reply(&msg) {
            return Cmd::none();
        }
        if msg.is::<TmuxVisibilityPollMsg>() {
            return self.check_tmux_visibility_cmd();
        }
        if let Some(v) = msg.downcast_ref::<TmuxVisibilityMsg>() {
            let v = TmuxVisibilityMsg {
                hidden: v.hidden,
                generation: v.generation,
            };
            return self.handle_tmux_visibility(&v);
        }
        // Lean mode silently drops messages for features that don't exist.
        if self.lean_mode
            && (msg.is::<SpawnSessionMsg>()
                || msg.is::<SwitchTabMsg>()
                || msg.is::<CloseTabMsg>()
                || msg.is::<ReorderTabMsg>()
                || msg.is::<ToggleSidebarMsg>()
                || msg.is::<OpenSettingsDialogMsg>()
                || msg.is::<ShowPlanBrowserMsg>()
                || msg.is::<OpenLoginDialogMsg>()
                || msg.is::<OpenLogoutDialogMsg>())
        {
            return Cmd::none();
        }

        // --- Routing & animation ---
        let msg = match msg.downcast::<RoutedMsg>() {
            Ok(routed) => return self.handle_routed_msg(*routed),
            Err(m) => m,
        };
        let msg = match msg.downcast::<GlobalMsg>() {
            Ok(g) => return self.handle_global_msg(*g),
            Err(m) => m,
        };
        let msg = match msg.downcast::<TickMsg>() {
            Ok(tick) => return self.handle_tick(*tick),
            Err(m) => m,
        };

        // --- Tabs ---
        if msg.is::<TabsUpdatedMsg>() {
            // Subscription and lifecycle notifications may arrive out of order.
            return self.refresh_tabs();
        }
        if let Some(sp) = msg.downcast_ref::<SpawnSessionMsg>() {
            return self.handle_spawn_session(&sp.working_dir.clone());
        }
        if let Some(sw) = msg.downcast_ref::<SwitchTabMsg>() {
            return self.handle_switch_tab_id(&sw.session_id.clone());
        }
        if let Some(c) = msg.downcast_ref::<CloseTabMsg>() {
            return self.handle_close_tab(&c.session_id.clone());
        }
        if let Some(r) = msg.downcast_ref::<ReorderTabMsg>() {
            let r = *r;
            return self.handle_reorder_tab(&r);
        }
        if msg.is::<ToggleSidebarMsg>() {
            if self.hide_sidebar {
                return Cmd::none();
            }
            if self.persist_tabs_enabled() {
                let id = self.persisted_session_id(&self.supervisor.active_id());
                if let Some(ts) = &self.tui_store {
                    if let Err(err) = ts.toggle_sidebar_collapsed(&id) {
                        tracing::warn!(error = %err, "Failed to persist sidebar collapsed state");
                    }
                }
            }
            return Cmd::none();
        }

        // --- Focus / working state ---
        if let Some(req) = msg.downcast_ref::<RequestFocusMsg>() {
            let req = *req;
            return self.handle_request_focus(req);
        }
        if let Some(w) = msg.downcast_ref::<WorkingStateChangedMsg>() {
            return self.handle_working_state_changed(w.working);
        }
        if msg.is::<InvalidateStatusBarMsg>() {
            self.status_bar.invalidate_cache();
            return Cmd::none();
        }

        // --- Window / terminal ---
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            if let Some(w) = self.image_writer.as_mut() {
                w.invalidate();
            }
            let (w, h) = (ws.width, ws.height);
            return self.handle_window_resize(w, h);
        }
        let msg = match msg.downcast::<TerminalExecMsg>() {
            Ok(exec) => {
                // Go `FilterTerminalHandoff`: animations pause before the
                // terminal is relinquished.
                self.ar.pause();
                self.terminal_exec_in_progress = true;
                return lifecycle::run_terminal_exec(*exec);
            }
            Err(m) => m,
        };
        if msg.is::<SuspendMsg>() {
            if cfg!(windows) {
                return Cmd::none();
            }
            self.ar.pause();
            return lifecycle::suspend_process();
        }
        if msg.is::<ResumeMsg>() {
            if self.pane_hidden {
                return Cmd::none();
            }
            return self.ar.resume();
        }
        if msg.is::<BlurMsg>() {
            self.reset_resize_grips();
            self.terminal_focus = TerminalFocus::Blurred;
            self.tab_bar.cancel_hover();
            return Cmd::none();
        }
        if msg.is::<FocusMsg>() {
            // Focus proves visibility and supersedes any tmux snapshot.
            self.visibility_generation += 1;
            let resume = self.set_pane_hidden(false);
            if self.terminal_focus == TerminalFocus::Focused {
                return resume;
            }
            self.terminal_focus = TerminalFocus::Focused;
            let mut cmds = vec![resume];
            if styles::auto_theme_enabled() {
                cmds.push(tea::request_background_color());
            }
            if self.docker_desktop && self.program.is_some() {
                // Docker Desktop may have lost every terminal mode.
                cmds.push(Cmd::from_fn(|| {
                    super::terminal::release_terminal();
                    super::terminal::restore_terminal();
                    None
                }));
            }
            return tea::batch(cmds);
        }
        if let Some(bg) = msg.downcast_ref::<BackgroundColorMsg>() {
            return self.handle_color_scheme_change(bg.dark);
        }
        if let Some(cs) = msg.downcast_ref::<ColorSchemeMsg>() {
            return self.handle_color_scheme_change(cs.dark);
        }
        if let Some(ke) = msg.downcast_ref::<KeyboardEnhancementsMsg>() {
            let ke = *ke;
            self.keyboard_enhancements = Some(ke);
            self.keyboard_enhancements_supported = ke.flags != 0
                || termfeatures::supports_modified_enter(Some(|k: &str| {
                    std::env::var(k).unwrap_or_default()
                }));
            self.status_bar.invalidate_cache();
            let c = self.update_active_tab(tea::msg(ke));
            let e = self.update_active_editor(tea::msg(ke));
            return tea::batch(vec![c, e]);
        }

        // --- Keyboard / paste / clipboard ---
        let msg = match msg.downcast::<KeyPressMsg>() {
            Ok(kp) => return self.handle_key_press(*kp),
            Err(m) => m,
        };
        if msg.is::<PasteMsg>() {
            if self.dialog_mgr.open() {
                return self.dialog_mgr.update(msg);
            }
            if self
                .active_tab()
                .is_some_and(|t| t.chat_page.is_inline_editing())
            {
                return self.update_active_tab(msg);
            }
            return self.update_active_editor(msg);
        }
        let msg = match msg.downcast::<ClipboardMsg>() {
            Ok(clip) => return self.route_clipboard(*clip),
            Err(m) => m,
        };
        if let Some(copied) =
            msg.downcast_ref::<super::notification_clipboard::NotificationCopiedMsg>()
        {
            self.notification.mark_copied(copied.id);
            return Cmd::none();
        }

        // --- Mouse ---
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            return self.handle_mouse_click(*mc);
        }
        if let Some(mm) = msg.downcast_ref::<MouseMotionMsg>() {
            return self.handle_mouse_motion(*mm);
        }
        if let Some(mr) = msg.downcast_ref::<MouseReleaseMsg>() {
            return self.handle_mouse_release(*mr);
        }
        if let Some(w) = msg.downcast_ref::<WheelCoalescedMsg>() {
            return self.handle_wheel_coalesced(*w);
        }

        // --- Dialog lifecycle ---
        let msg = match msg.downcast::<OpenDialogMsg>() {
            Ok(open) => return self.handle_open_dialog(*open),
            Err(m) => m,
        };
        if let Some(close) = msg.downcast_ref::<CloseDialogMsg>() {
            if !close.elicitation_id.is_empty() {
                let matches = matches!(
                    self.dialog_mgr.top_background_event().and_then(|e| e.downcast_ref::<Event>()),
                    Some(Event::ElicitationRequest { elicitation_id, .. }) if *elicitation_id == close.elicitation_id
                );
                if !matches {
                    return Cmd::none();
                }
            }
            if self.program_status.is_some() {
                let ev = self
                    .dialog_mgr
                    .top_background_event()
                    .and_then(|e| e.downcast_ref::<Event>())
                    .and_then(super::program_status::to_session_event);
                if let (Some(ev), Some(tab)) = (ev, self.tabs.get(&self.active_tab_id)) {
                    tab.program_status.lock().unwrap().resolve(&ev);
                }
            }
            return self.dialog_mgr.update(msg);
        }
        if msg.is::<CloseAllDialogsMsg>()
            || msg.is::<ClosePlanDetailMsg>()
            || msg.is::<CloseLoginDialogMsg>()
            || msg.is::<CloseLogoutDialogMsg>()
        {
            return self.dialog_mgr.update(msg);
        }
        if msg.is::<ExitConfirmedMsg>() {
            self.clear_program_resume();
            self.cleanup_all();
            return self.quit_cmd();
        }
        if let Some(r) = msg.downcast_ref::<RuntimeResumeMsg>() {
            self.application.resume(r.request.clone());
            return Cmd::none();
        }
        if let Some(mc) = msg.downcast_ref::<MultiChoiceResultMsg>() {
            if mc.dialog_id == TOOL_REJECTION_DIALOG_ID && !mc.result.is_cancelled {
                if let Some(resume) = handle_tool_rejection_result(mc.result.clone()) {
                    return tea::sequence(vec![
                        cmd_handler(CloseDialogMsg::default()),
                        cmd_handler(resume),
                    ]);
                }
            }
            return Cmd::none();
        }

        // --- Tour ---
        if msg.is::<StartTourMsg>() {
            return self.handle_start_tour();
        }
        if let Some(t) = msg.downcast_ref::<TourFinishedMsg>() {
            return self.handle_tour_finished(t.completed);
        }
        if let Some(t) = msg.downcast_ref::<TourOfferResultMsg>() {
            return self.handle_tour_offer_result(t.choice);
        }

        // --- Bell / notifications ---
        if msg.is::<BellMsg>() {
            // Alerts the user that an inactive tab needs attention.
            use std::io::Write;
            let _ = write!(std::io::stderr(), "\x07");
            return Cmd::none();
        }
        if msg.is::<notification::ShowMsg>()
            || msg.is::<notification::HideMsg>()
            || msg.is::<notification::DismissMsg>()
            || msg.is::<notification::AutoHideMsg>()
        {
            if self.notification_stopped {
                return Cmd::none();
            }
            return self.notification.update(msg);
        }

        // --- Runtime event specializations ---
        if let Some(ev) = msg.downcast_ref::<Event>() {
            return self.handle_runtime_event(msg_event_kind(ev), msg);
        }

        // --- Sessions ---
        if let Some(ns) = msg.downcast_ref::<NewSessionMsg>() {
            return self.handle_new_session(&ns.working_dir.clone());
        }
        if msg.is::<ClearSessionMsg>() {
            return self.handle_clear_session();
        }
        if msg.is::<ExitSessionMsg>() {
            // Several tabs: close only the current one.
            if self.supervisor.count() > 1 {
                let id = self.supervisor.active_id();
                return self.handle_close_tab(&id);
            }
            if self.active_tab().is_some_and(|t| t.chat_page.is_working()) {
                return cmd_handler(OpenDialogMsg {
                    model: crate::dialog::new_exit_confirmation_dialog(),
                    originating_event: None,
                });
            }
            self.clear_program_resume();
            self.cleanup_all();
            return self.quit_cmd();
        }
        if msg.is::<ExitAfterFirstResponseMsg>() {
            self.cleanup_all();
            return self.quit_cmd();
        }
        let msg = match msg.downcast::<RestorePendingMessagesMsg>() {
            Ok(r) => {
                let id = self.active_tab_id.clone();
                return self.restore_pending_draft(&id, *r);
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<StartupPromptsMsg>() {
            Ok(s) => return self.handle_startup_prompts(*s),
            Err(m) => m,
        };
        let msg = match msg.downcast::<StartupDialogMsg>() {
            Ok(s) => return self.handle_startup_dialog(*s),
            Err(m) => m,
        };
        let msg = match msg.downcast::<StartupCommandMsg>() {
            Ok(s) => return self.handle_startup_command(*s),
            Err(m) => m,
        };
        if msg.is::<SendMsg>() || msg.is::<SendAttachmentMsg>() || msg.is::<ClearQueueMsg>() {
            return self.update_active_tab(msg);
        }
        if let Some(i) = msg.downcast_ref::<InsertFileRefMsg>() {
            return self.handle_insert_file_ref(&i.file_path.clone());
        }

        // --- Agents ---
        if let Some(s) = msg.downcast_ref::<SwitchAgentMsg>() {
            return self.handle_switch_agent(&s.agent_name.clone());
        }
        if let Some(s) = msg.downcast_ref::<ShowAgentDetailsMsg>() {
            return self.handle_show_agent_details(&s.agent_name.clone());
        }

        // --- Session browser / branching ---
        if msg.is::<OpenSessionBrowserMsg>() {
            return self.handle_open_session_browser();
        }
        if let Some(l) = msg.downcast_ref::<LoadSessionMsg>() {
            return self.handle_load_session(&l.session_id.clone());
        }
        let msg = match msg.downcast::<BranchFromEditMsg>() {
            Ok(b) => return self.handle_branch_from_edit(*b),
            Err(m) => m,
        };
        let msg = match msg.downcast::<super::handlers::BranchReadyMsg>() {
            Ok(b) => return self.handle_branch_ready(*b),
            Err(m) => m,
        };
        if msg.is::<ForkSessionMsg>() {
            return self.handle_fork_session();
        }
        let msg = match msg.downcast::<super::handlers::ForkReadyMsg>() {
            Ok(f) => return self.handle_fork_ready(*f),
            Err(m) => m,
        };
        if let Some(q) = msg.downcast_ref::<AskSideQuestionMsg>() {
            return self.handle_ask_side_question(&q.question.clone());
        }

        // --- Login ---
        let msg = match self.handle_login_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };

        // --- Session commands ---
        if msg.is::<ToggleYoloMsg>() {
            return self.handle_toggle_yolo();
        }
        if msg.is::<TogglePauseMsg>() {
            return self.handle_toggle_pause();
        }
        if msg.is::<ToggleHideToolResultsMsg>() {
            return self.handle_toggle_hide_tool_results();
        }
        if msg.is::<ToggleSplitDiffMsg>() {
            return self.handle_toggle_split_diff();
        }
        if let Some(c) = msg.downcast_ref::<CompactSessionMsg>() {
            let c = c.clone();
            return self.handle_compact_session(&c);
        }
        if msg.is::<CopySessionToClipboardMsg>() {
            return self.handle_copy_session_to_clipboard();
        }
        if msg.is::<CopyLastResponseToClipboardMsg>() {
            return self.handle_copy_last_response_to_clipboard();
        }
        if msg.is::<UndoSnapshotMsg>() {
            return self.handle_undo_snapshot();
        }
        if msg.is::<ShowSnapshotsDialogMsg>() {
            return self.handle_show_snapshots_dialog();
        }
        if let Some(r) = msg.downcast_ref::<ResetSnapshotMsg>() {
            return self.handle_reset_snapshot(r.keep);
        }
        if let Some(e) = msg.downcast_ref::<EvalSessionMsg>() {
            return self.handle_eval_session(&e.filename.clone());
        }
        if let Some(e) = msg.downcast_ref::<ExportSessionMsg>() {
            return self.handle_export_session(&e.filename.clone());
        }
        if let Some(t) = msg.downcast_ref::<ToggleSessionStarMsg>() {
            let mut id = t.session_id.clone();
            if id.is_empty() {
                match self.application.session() {
                    Some(s) => id = s.read().unwrap().id.clone(),
                    None => return Cmd::none(),
                }
            }
            return self.handle_toggle_session_star(&id);
        }
        if let Some(d) = msg.downcast_ref::<DeleteSessionMsg>() {
            return self.handle_delete_session(&d.session_id.clone());
        }
        if let Some(t) = msg.downcast_ref::<SetSessionTitleMsg>() {
            return self.handle_set_session_title(&t.title.clone());
        }
        if msg.is::<RegenerateTitleMsg>() {
            return self.handle_regenerate_title();
        }
        if msg.is::<ShowCostDialogMsg>() {
            return self.handle_show_cost_dialog();
        }
        if msg.is::<ShowContextDialogMsg>() {
            return self.handle_show_context_dialog();
        }
        if let Some(d) = msg.downcast_ref::<DropAttachedFileMsg>() {
            return self.handle_drop_attached_file(&d.path.clone());
        }
        if msg.is::<ShowPermissionsDialogMsg>() {
            return self.handle_show_permissions_dialog();
        }
        if msg.is::<ShowToolsDialogMsg>() {
            return self.handle_show_tools_dialog();
        }
        if msg.is::<ShowSkillsDialogMsg>() {
            return self.handle_show_skills_dialog();
        }

        // --- Plans ---
        let msg = match self.handle_plans_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };

        if let Some(r) = msg.downcast_ref::<RestartToolsetMsg>() {
            return self.handle_restart_toolset(&r.name.clone());
        }
        if let Some(c) = msg.downcast_ref::<AgentCommandMsg>() {
            return self.handle_agent_command(&c.command.clone());
        }
        if msg.is::<StartShellMsg>() {
            return self.start_shell();
        }
        let msg = match msg.downcast::<ExternalEditorDoneMsg>() {
            Ok(d) => return self.handle_external_editor_done(*d),
            Err(m) => m,
        };

        // --- Model picker ---
        if msg.is::<OpenModelPickerMsg>() {
            return self.handle_open_model_picker();
        }
        let msg = match msg.downcast::<RefreshModelPickerMsg>() {
            Ok(r) => return self.handle_refresh_model_picker_msg(*r),
            Err(m) => m,
        };
        let msg = match msg.downcast::<super::handlers::ModelPickerRefreshResult>() {
            Ok(r) => return self.handle_model_picker_refreshed(*r),
            Err(m) => m,
        };
        let msg = match msg.downcast::<super::handlers::ModelPickerRefreshEffect>() {
            Ok(r) => return self.handle_model_picker_refresh_effect(*r),
            Err(m) => m,
        };
        if let Some(c) = msg.downcast_ref::<ChangeModelMsg>() {
            return self.handle_change_model(&c.model_ref.clone());
        }
        if let Some(t) = msg.downcast_ref::<SetThinkingLevelMsg>() {
            return self.handle_set_thinking_level(&t.level.clone());
        }

        // --- Theme ---
        let msg = match self.handle_theme_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };
        if msg.is::<MarkdownTransformedMsg>() {
            return self.handle_markdown_transformed();
        }

        // --- Settings ---
        let msg = match self.handle_settings_msg(msg) {
            Ok(cmd) => return cmd,
            Err(m) => m,
        };

        // --- MCP prompts ---
        let msg = match msg.downcast::<ShowMCPPromptInputMsg>() {
            Ok(s) => return self.handle_show_mcp_prompt_input(*s),
            Err(m) => m,
        };
        if let Some(p) = msg.downcast_ref::<MCPPromptMsg>() {
            let (name, args) = (p.prompt_name.clone(), p.arguments.clone());
            return self.handle_mcp_prompt(&name, &args);
        }

        // --- Files / URLs / elicitation ---
        if let Some(a) = msg.downcast_ref::<AttachFileMsg>() {
            return self.handle_attach_file(&a.file_path.clone());
        }
        if let Some(o) = msg.downcast_ref::<OpenURLMsg>() {
            return self.handle_open_url(&o.url.clone());
        }
        if let Some(r) = msg.downcast_ref::<ElicitationResponseMsg>() {
            let r = r.clone();
            return self.handle_elicitation_response(&r);
        }

        // --- Errors ---
        if let Some(err) = msg.downcast_ref::<anyhow::Error>() {
            self.err = Some(err.to_string());
            return Cmd::none();
        }

        if msg.is::<StreamCancelledMsg>() {
            return self.update_active_tab(msg);
        }

        // Dialog (and chat in parallel) or completions, editor and chat.
        if self.dialog_mgr.open() {
            return self.forward_dialog_or_chat(msg);
        }
        if msg.is::<crate::components::completion::QueryMsg>()
            || msg.is::<crate::components::completion::OpenMsg>()
            || msg.is::<crate::components::completion::CloseMsg>()
        {
            return crate::core::layout::Model::update(&mut self.completions, msg);
        }
        if msg.is::<crate::components::completion::SelectedMsg>()
            || msg.is::<crate::components::completion::ClosedMsg>()
        {
            return self.update_active_editor(msg);
        }
        self.update_active_tab(msg)
    }

    /// Go `case animation.TickMsg`.
    fn handle_tick(&mut self, tick: TickMsg) -> Cmd {
        let (tick, ok) = self.ar.accept(tick);
        if !ok {
            return Cmd::none();
        }
        self.composer_grip.tick(&tick);
        self.tab_bar.tick_hover(&tick);
        let mut cmds = vec![
            self.update_active_tab(tea::msg(tick.clone())),
            self.dialog_mgr.update(tea::msg(tick.clone())),
            self.tick_composer_height(&tick),
            self.tab_bar.update(tea::msg(tick.clone())),
        ];
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            tab.editor.banner_mut().tick(&tick);
        }
        self.context_bar.update(&tick);
        if self.lean_mode && self.active_tab().is_some_and(|t| t.chat_page.is_working()) {
            cmds.push(crate::core::layout::Model::update(
                &mut self.working_spinner,
                tea::msg(tick.clone()),
            ));
        }
        // Root-owned title and tab indicators are time based.
        let (before, after) = tick.elapsed_bounds();
        if self.active_tab().is_some_and(|t| t.chat_page.is_working())
            && CHAT.frame_index_at(before) != CHAT.frame_index_at(after)
        {
            tick.mark_dirty();
        }
        let (tabs, _) = self.supervisor.get_tabs();
        if lifecycle::any_running_tab(&tabs)
            && TAB_BUSY.frame_index_at(before) != TAB_BUSY.frame_index_at(after)
        {
            tick.mark_dirty();
        }
        cmds.push(self.notification.update(tea::msg(tick)));
        cmds.push(self.ar.continue_());
        tea::batch(cmds)
    }

    /// Go `case dialog.OpenDialogMsg`.
    fn handle_open_dialog(&mut self, mut open: OpenDialogMsg) -> Cmd {
        if !self.lean_mode
            && is_help_dialog(open.model.as_mut())
            && self.dialog_mgr.has_dialog_mut(&mut |d| is_help_dialog(d))
        {
            return Cmd::none();
        }
        if is_auth_dialog(open.model.as_mut()) {
            if let Some(cmd) = self.reject_auth_dialog_open(open.model.as_mut()) {
                return cmd;
            }
        }
        self.cancel_sidebar_plan_edit();
        self.dialog_mgr.update(tea::msg(open))
    }

    /// Go `case messages.RequestFocusMsg`.
    fn handle_request_focus(&mut self, req: RequestFocusMsg) -> Cmd {
        match req.target {
            FocusPanel::Messages => {
                let focus = self.set_panel_focus(FocusedPanel::Content);
                if req.click_x != 0 || req.click_y != 0 {
                    let at = self
                        .tabs
                        .get_mut(&self.active_tab_id)
                        .map_or_else(Cmd::none, |t| {
                            t.chat_page.focus_message_at(req.click_x, req.click_y)
                        });
                    return tea::batch(vec![focus, at]);
                }
                if !focus.is_none() {
                    return focus;
                }
                self.tabs
                    .get_mut(&self.active_tab_id)
                    .map_or_else(Cmd::none, |t| t.chat_page.focus_messages())
            }
            FocusPanel::SidebarTitle => {
                let _ = self.set_panel_focus(FocusedPanel::Content);
                if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                    tab.chat_page.blur_messages();
                }
                Cmd::none()
            }
            FocusPanel::Editor => {
                if self.focused_panel != FocusedPanel::Editor {
                    return self.set_panel_focus(FocusedPanel::Editor);
                }
                self.sync_composer_height()
            }
        }
    }

    /// Go's runtime-event cases of `update`.
    fn handle_runtime_event(&mut self, kind: EventKind, msg: Msg) -> Cmd {
        let ss = self.active_tab().map(|t| Arc::clone(&t.session_state));
        let ev = msg.downcast_ref::<Event>().expect("runtime event");
        match kind {
            EventKind::TeamInfo => {
                if let (
                    Some(ss),
                    Event::TeamInfo {
                        available_agents,
                        current_agent,
                        ..
                    },
                ) = (&ss, ev)
                {
                    ss.set_available_agents(available_agents.clone());
                    if !current_agent.is_empty() {
                        ss.set_current_agent_name(current_agent.clone());
                    }
                }
                self.update_active_tab(msg)
            }
            EventKind::AgentInfo => {
                if let (Some(ss), Event::AgentInfo { model, .. }) = (&ss, ev) {
                    ss.set_current_agent_name(ev.agent_name());
                    self.application.track_current_agent_model(model);
                }
                self.update_active_tab(msg)
            }
            EventKind::SessionTitle => {
                if let (
                    Some(ss),
                    Event::SessionTitle {
                        session_id,
                        title,
                        version,
                        source,
                        ..
                    },
                ) = (&ss, ev)
                {
                    let te = crate::service::SessionTitleEvent {
                        session_id: session_id.clone(),
                        title: title.clone(),
                        version: *version,
                        source: match source.as_str() {
                            "auto" => ruagent_runtime::session::TitleSource::Auto,
                            "manual" => ruagent_runtime::session::TitleSource::Manual,
                            _ => ruagent_runtime::session::TitleSource::Unset,
                        },
                    };
                    if !title.is_empty() && !ss.apply_title_event(&te) {
                        return Cmd::none();
                    }
                }
                self.update_active_tab(msg)
            }
            EventKind::PlanChanged => self.handle_plan_changed_event(msg),
            EventKind::Usage => self.update_active_tab(msg),
            EventKind::Other => {
                if let Some(ss) = &ss {
                    let name = ev.agent_name();
                    if !name.is_empty() {
                        ss.set_current_agent_name(name);
                    }
                    apply_pause_event(ss, ev);
                }
                self.update_active_tab(msg)
            }
        }
    }
}

/// Runtime event cases distinguished by Go's `update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventKind {
    TeamInfo,
    AgentInfo,
    SessionTitle,
    PlanChanged,
    Usage,
    Other,
}

pub(crate) fn msg_event_kind(ev: &Event) -> EventKind {
    match ev {
        Event::TeamInfo { .. } => EventKind::TeamInfo,
        Event::AgentInfo { .. } => EventKind::AgentInfo,
        Event::SessionTitle { .. } => EventKind::SessionTitle,
        Event::PlanChanged { .. } => EventKind::PlanChanged,
        Event::TokenUsage { .. }
        | Event::EvaluationUsage { .. }
        | Event::BackgroundAgentStatus { .. } => EventKind::Usage,
        _ => EventKind::Other,
    }
}

/// Go `applyPauseEvent`: a paused loop or a stream that stopped while
/// "Pausing…" resolves to "Paused".
pub(crate) fn apply_pause_event(ss: &SessionState, ev: &Event) {
    match ev {
        Event::Paused { .. } if ss.pause_state() != PauseState::None => {
            ss.set_pause_state(PauseState::Paused);
        }
        Event::StreamStopped { .. } if ss.pause_state() == PauseState::Pausing => {
            ss.set_pause_state(PauseState::Paused);
        }
        _ => {}
    }
}
