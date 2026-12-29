//! Port of `docker-agent/pkg/tui/page/chat/chat.go`.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ruagent_core::chat::MessagePartType;
use ruagent_core::context::Context;
use ruagent_runtime::runtime::message_queue::with_recall;

use crate::animation::{Runtime as AnimationRuntime, Subscription, TickMsg, Transition};
use crate::banner::{self as tuibanner, Flock, Snow};
use crate::bubbles::help::KeyMap as HelpKeyMap;
use crate::bubbles::key::{self, Binding};
use crate::commands::Parser as CommandParser;
use crate::components::messages::{Model as MessagesModel, SessionState as MessagesSessionState};
use crate::components::notification;
use crate::components::sidebar::{
    AgentInfoMode, ClickResult, Mode as SidebarMode, SectionVisibility, Sidebar as SidebarModel,
    TransferTimerMsg,
};
use crate::components::tool::defaults as tooldefaults;
use crate::components::tool::Registry as ToolRegistry;
use crate::core::layout::{Focusable, Help, Model as LayoutModel, Positionable, Sizeable};
use crate::core::{cmd_handler, get_keys, new_simple_help};
use crate::dialog::{
    common::dialog::OpenDialogMsg, new_interrupt_confirmation_dialog, InterruptConfirmedMsg,
};
use crate::internal::resizegrip;
use crate::lipgloss::{self, Position, Style};
use crate::markdowntransform::Display as MarkdownDisplay;
use crate::messages::{
    Attachment, BranchFromEditMsg, ClearQueueMsg, EditUserMessageMsg, ExitSessionMsg,
    ImageRenderingChangedMsg, InterruptMode, LayoutSettings, PlanSidebarDataMsg,
    RestorePendingMessagesMsg, RetryMsg, RouteScope, RoutedMsg, SendAttachmentMsg, SendMode,
    SendMsg, SidebarInfoMode, SidebarPosition, StartupPromptsMsg, StreamCancelledMsg,
    ThemeChangedMsg, ToggleHideToolResultsMsg, VisibleReplies, WheelCoalescedMsg,
};
use crate::service::SessionState;
use crate::streamcontent::{Streams, Tracker};
use crate::styles;
use crate::tea::{
    self, BlurMsg, Cmd, KeyPressMsg, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg,
    WindowSizeMsg,
};

use super::app::ChatApp;
use super::async_input::InputScope;
use super::effects::{append_cmd, Effects};
use super::generated_media::GeneratedMediaResolvedMsg;
use super::input_handlers::TitlePersistFailedMsg;
use super::render::ChatPaneCache;

pub(crate) const APP_PADDING_HORIZONTAL: usize = styles::APP_PADDING * 2;
pub(crate) const MIN_WINDOW_WIDTH: usize = 120;
pub(crate) const TOGGLE_COLUMN_WIDTH: usize = 1;
pub(crate) const MAX_QUEUED_MESSAGES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SidebarLayoutMode {
    #[default]
    Vertical,
    Collapsed,
    CollapsedNarrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SidebarLayout {
    pub(crate) mode: SidebarLayoutMode,
    pub(crate) inner_width: usize,
    pub(crate) sidebar_width: usize,
    pub(crate) sidebar_height: usize,
    pub(crate) chat_width: usize,
    pub(crate) chat_height: usize,
    pub(crate) chat_start_x: usize,
    pub(crate) sidebar_start_x: usize,
    pub(crate) handle_x: usize,
    pub(crate) sidebar_on_left: bool,
    pub(crate) band_at_bottom: bool,
}

impl SidebarLayout {
    pub(crate) fn show_toggle(&self) -> bool {
        self.mode != SidebarLayoutMode::CollapsedNarrow
    }

    pub(crate) fn band_height(&self) -> usize {
        if self.mode == SidebarLayoutMode::Vertical || self.band_at_bottom {
            0
        } else {
            self.sidebar_height
        }
    }

    pub(crate) fn band_y(&self) -> i32 {
        if self.band_at_bottom {
            self.chat_height as i32
        } else {
            0
        }
    }

    pub(crate) fn band_content_y(&self, y: i32) -> i32 {
        if self.band_at_bottom {
            y - self.chat_height as i32 - 1
        } else {
            y
        }
    }

    pub(crate) fn divider_x(&self, sidebar_width: usize) -> usize {
        if self.sidebar_on_left {
            sidebar_width.saturating_sub(TOGGLE_COLUMN_WIDTH)
        } else {
            self.chat_width
        }
    }

    /// `isOnHandle`: `adjusted_x` is already adjusted for app padding.
    pub(crate) fn is_on_handle(&self, adjusted_x: i32) -> bool {
        self.mode == SidebarLayoutMode::Vertical && adjusted_x == self.handle_x as i32
    }

    /// `isInBand`: `y` falls within the collapsed sidebar band.
    pub(crate) fn is_in_band(&self, y: i32) -> bool {
        if self.mode == SidebarLayoutMode::Vertical {
            return false;
        }
        y >= self.band_y() && y < self.band_y() + self.sidebar_height as i32
    }

    pub(crate) fn is_in_sidebar(&self, adjusted_x: i32) -> bool {
        if self.mode != SidebarLayoutMode::Vertical {
            return false;
        }
        if self.sidebar_on_left {
            adjusted_x >= 0 && adjusted_x < self.handle_x as i32
        } else {
            adjusted_x >= self.sidebar_start_x as i32
        }
    }
}

/// Captures the user-controlled sidebar display state (`SidebarSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SidebarSettings {
    pub collapsed: bool,
    pub preferred_width: usize,
}

/// Represents the main chat page (`Page`).
pub trait Page: LayoutModel + Sizeable + Help {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;

    fn is_scrollbar_dragging(&self) -> bool;
    fn compact_session(&mut self, additional_prompt: &str) -> Cmd;
    fn set_session_starred(&mut self, starred: bool);
    fn set_title_regenerating(&mut self, regenerating: bool) -> Cmd;
    fn scroll_to_bottom(&mut self) -> Cmd;
    fn is_working(&self) -> bool;
    fn is_inline_editing(&self) -> bool;
    fn is_selecting(&self) -> bool;
    fn queue_length(&self) -> usize;
    fn focus_messages(&mut self) -> Cmd;
    fn focus_message_at(&mut self, x: i32, y: i32) -> Cmd;
    fn blur_messages(&mut self);
    fn get_sidebar_settings(&self) -> SidebarSettings;
    fn set_sidebar_settings(&mut self, settings: SidebarSettings);
    fn set_layout_settings(&mut self, settings: LayoutSettings) -> Cmd;
    fn set_send_mode(&mut self, mode: SendMode);
    fn set_interrupt_mode(&mut self, mode: InterruptMode);
    fn set_show_banner(&mut self, show: bool);
    fn set_compact_work_log(&mut self, enabled: bool) -> Cmd;
    fn set_visible_replies(&mut self, policy: VisibleReplies);
    fn set_routing_id(&mut self, id: String);
    fn update_effects(&mut self, msg: Msg) -> Effects;
    fn visual_generation(&self) -> u64;
    fn active_context_usage(&self) -> (i64, i64, bool);
}

impl dyn Page {
    pub fn as_chat_page(&self) -> Option<&ChatPage> {
        self.as_any().downcast_ref::<ChatPage>()
    }

    pub fn as_chat_page_mut(&mut self) -> Option<&mut ChatPage> {
        self.as_any_mut().downcast_mut::<ChatPage>()
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct QueuedMessage {
    pub(crate) id: String,
    pub(crate) content: String,
    pub(crate) runtime_content: String,
    pub(crate) attachments: Vec<Attachment>,
    pub(crate) follow_up: bool,
    pub(crate) recall: bool,
    pub(crate) order: u64,
}

/// Key bindings for the chat page (`KeyMap`).
#[derive(Clone)]
pub struct KeyMap {
    pub cancel: Binding,
    pub toggle_split_diff: Binding,
    pub toggle_sidebar: Binding,
}

fn default_key_map() -> KeyMap {
    let mut split_diff = key::Binding::new()
        .with_keys(&["ctrl+t"])
        .with_help("Ctrl+t", "toggle split diff");
    split_diff.set_enabled(false);

    KeyMap {
        cancel: key::Binding::new()
            .with_keys(&["esc"])
            .with_help("Esc", "interrupt"),
        toggle_split_diff: split_diff,
        toggle_sidebar: get_keys().toggle_sidebar,
    }
}

pub type RunFinishCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Concrete chat page implementation (`chatPage`).
pub struct ChatPage {
    pub(crate) on_run_start: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) on_run_cancel: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) on_run_finish: Option<RunFinishCallback>,
    pub(crate) tool_renderers: Arc<ToolRegistry>,
    pub(crate) ar: Arc<AnimationRuntime>,
    pub(crate) width: usize,
    pub(crate) height: usize,

    pub(crate) sidebar: SidebarModel,
    pub(crate) messages: MessagesModel,
    pub(crate) chat_pane_cache: ChatPaneCache,
    pub(crate) session_state: Arc<SessionState>,

    pub(crate) working: bool,
    pub(crate) work_started_at: Option<Instant>,
    pub(crate) lean_mode: bool,
    pub(crate) hide_sidebar: bool,
    pub(crate) layout_settings: LayoutSettings,
    pub(crate) send_mode: SendMode,

    pub(crate) msg_cancel: Option<Context>,
    pub(crate) page_ctx: Context,
    pub(crate) base_ctx: Context,
    pub(crate) stream_cancelled: bool,
    pub(crate) stream_depth: usize,
    pub(crate) agent_stack: Vec<String>,
    pub(crate) stream_start_time: Option<Instant>,
    pub(crate) content_session_id: String,
    pub(crate) content_identity: Tracker,
    pub(crate) session_streams: Streams,
    pub(crate) media_keys: HashMap<String, u64>,

    pub(crate) routing_id: String,
    pub(crate) route_scope: Arc<RouteScope>,
    pub(crate) input_scope: Arc<InputScope>,
    pub(crate) collecting_effects: bool,
    pub(crate) current_effects: Effects,

    pub(crate) has_received_assistant_content: bool,
    pub(crate) show_startup_banner: bool,
    pub(crate) hide_banner: bool,
    pub(crate) banner_transition: Transition,
    pub(crate) banner_interactive: bool,
    pub(crate) banner_flock: Flock,
    pub(crate) banner_motion: Subscription,
    pub(crate) banner_snow_enabled: bool,
    pub(crate) banner_snow: Snow,
    pub(crate) banner_snow_motion: Subscription,
    pub(crate) last_banner_click: Duration,

    pub(crate) startup_prompts: Option<StartupPromptsMsg>,
    pub(crate) startup_order: u64,
    pub(crate) startup_dispatching: bool,
    pub(crate) startup_cancelled: bool,
    pub(crate) shell_commands: HashSet<String>,
    pub(crate) message_queue: Vec<QueuedMessage>,
    pub(crate) pending_messages: Vec<QueuedMessage>,
    pub(crate) pending_sequence: u64,

    pub(crate) editing: bool,
    pub(crate) branch_at_position: usize,
    pub(crate) edit_attachments: Vec<Attachment>,

    pub(crate) key_map: KeyMap,
    pub(crate) interrupt_mode: InterruptMode,
    pub(crate) last_interrupt_time: Option<Instant>,

    pub(crate) app: Option<Arc<dyn ChatApp>>,
    pub(crate) command_parser: Option<CommandParser>,

    pub(crate) sidebar_grip: resizegrip::Reveal,
    pub(crate) is_dragging_sidebar: bool,
    pub(crate) sidebar_drag_start_x: i32,
    pub(crate) sidebar_drag_width: usize,
    pub(crate) sidebar_drag_start_width: usize,
    pub(crate) sidebar_drag_moved: bool,

    pub(crate) applied_layout: SidebarLayout,
}

pub type PageOption = Box<dyn FnOnce(&mut ChatPage)>;

pub fn with_tool_renderers(registry: Arc<ToolRegistry>) -> PageOption {
    Box::new(move |p| {
        p.tool_renderers = Arc::clone(&registry);
        p.messages.set_tool_renderers(registry);
    })
}

pub fn with_markdown_display(display: Arc<MarkdownDisplay>) -> PageOption {
    Box::new(move |p| {
        p.messages.set_markdown_display(display);
    })
}

pub fn with_run_lifecycle(
    start: Option<Arc<dyn Fn() + Send + Sync>>,
    cancel: Option<Arc<dyn Fn() + Send + Sync>>,
    finish: Option<RunFinishCallback>,
) -> PageOption {
    Box::new(move |p| {
        p.on_run_start = start;
        p.on_run_cancel = cancel;
        p.on_run_finish = finish;
    })
}

pub fn with_lean_mode() -> PageOption {
    Box::new(|p| {
        p.lean_mode = true;
    })
}

pub fn with_hide_sidebar() -> PageOption {
    Box::new(|p| {
        p.hide_sidebar = true;
        p.key_map.toggle_sidebar.set_enabled(false);
    })
}

pub fn with_banner_interaction(enabled: bool) -> PageOption {
    Box::new(move |p| {
        p.banner_interactive = enabled;
    })
}

pub fn with_banner_snow(enabled: bool) -> PageOption {
    Box::new(move |p| {
        p.banner_snow_enabled = enabled;
    })
}

pub fn with_show_banner(show: bool) -> PageOption {
    Box::new(move |p| {
        p.hide_banner = !show;
    })
}

pub fn with_command_parser(parser: CommandParser) -> PageOption {
    Box::new(move |p| {
        p.command_parser = Some(parser);
    })
}

pub fn with_layout_settings(settings: LayoutSettings) -> PageOption {
    Box::new(move |p| {
        p.layout_settings = settings;
        p.sidebar
            .set_section_visibility(section_visibility(settings));
        p.sidebar
            .set_section_gap(settings.section_spacing.blank_lines());
        p.sidebar
            .set_agent_info_mode(agent_info_mode(settings.sidebar_info_mode));
        p.sidebar
            .set_active_agents_only(settings.active_agents_only);
    })
}

pub fn with_send_mode(mode: SendMode) -> PageOption {
    Box::new(move |p| {
        p.send_mode = mode;
    })
}

pub fn with_interrupt_mode(mode: InterruptMode) -> PageOption {
    Box::new(move |p| {
        p.interrupt_mode = mode;
    })
}

pub fn new(
    ar: Arc<AnimationRuntime>,
    ctx: &Context,
    app: Option<Arc<dyn ChatApp>>,
    session_state: Arc<SessionState>,
    opts: Vec<PageOption>,
) -> Box<dyn Page> {
    Box::new(ChatPage::new(ar, ctx, app, session_state, opts))
}

impl ChatPage {
    pub fn new(
        ar: Arc<AnimationRuntime>,
        ctx: &Context,
        app: Option<Arc<dyn ChatApp>>,
        session_state: Arc<SessionState>,
        opts: Vec<PageOption>,
    ) -> Self {
        let page_ctx = ctx.child();
        let base_ctx = ctx.without_cancel();
        let registry = Arc::new(tooldefaults::new_registry());
        let messages = MessagesModel::new(
            Arc::clone(&ar),
            Arc::clone(&session_state) as Arc<dyn MessagesSessionState>,
            vec![crate::components::messages::with_tool_renderers(
                Arc::clone(&registry),
            )],
        );
        let sidebar = SidebarModel::new(Arc::clone(&ar), Arc::clone(&session_state));
        let input_scope = InputScope::new(&base_ctx, app.clone());
        let mut p = Self {
            on_run_start: None,
            on_run_cancel: None,
            on_run_finish: None,
            tool_renderers: registry,
            ar: Arc::clone(&ar),
            width: 0,
            height: 0,
            sidebar,
            messages,
            chat_pane_cache: ChatPaneCache::default(),
            session_state,
            working: false,
            work_started_at: None,
            lean_mode: false,
            hide_sidebar: false,
            layout_settings: LayoutSettings::default(),
            send_mode: SendMode::default(),
            msg_cancel: None,
            page_ctx,
            base_ctx,
            stream_cancelled: false,
            stream_depth: 0,
            agent_stack: Vec::new(),
            stream_start_time: None,
            content_session_id: String::new(),
            content_identity: Tracker::default(),
            session_streams: Streams::default(),
            media_keys: HashMap::new(),
            routing_id: String::new(),
            route_scope: Arc::new(RouteScope::default()),
            input_scope,
            collecting_effects: false,
            current_effects: Effects::default(),
            has_received_assistant_content: false,
            show_startup_banner: true,
            hide_banner: false,
            banner_transition: AnimationRuntime::transition(&ar),
            banner_interactive: false,
            banner_flock: Flock::default(),
            banner_motion: AnimationRuntime::subscribe(&ar),
            banner_snow_enabled: false,
            banner_snow: Snow::default(),
            banner_snow_motion: AnimationRuntime::subscribe(&ar),
            last_banner_click: Duration::ZERO,
            startup_prompts: None,
            startup_order: 0,
            startup_dispatching: false,
            startup_cancelled: false,
            shell_commands: HashSet::new(),
            message_queue: Vec::new(),
            pending_messages: Vec::new(),
            pending_sequence: 0,
            editing: false,
            branch_at_position: 0,
            edit_attachments: Vec::new(),
            key_map: default_key_map(),
            interrupt_mode: InterruptMode::default(),
            last_interrupt_time: None,
            app,
            command_parser: Some(CommandParser::default()),
            sidebar_grip: resizegrip::Reveal::new(&ar),
            is_dragging_sidebar: false,
            sidebar_drag_start_x: 0,
            sidebar_drag_width: 0,
            sidebar_drag_start_width: 0,
            sidebar_drag_moved: false,
            applied_layout: SidebarLayout::default(),
        };
        for opt in opts {
            opt(&mut p);
        }
        p
    }

    pub(crate) fn ctx(&self) -> Context {
        self.base_ctx.clone()
    }

    pub(crate) fn tab_local(&mut self, cmd: Cmd) -> Cmd {
        if !self.collecting_effects || cmd.is_none() {
            return cmd;
        }
        append_cmd(&mut self.current_effects.local, cmd);
        Cmd::none()
    }

    pub(crate) fn global(&mut self, cmd: Cmd) -> Cmd {
        if !self.collecting_effects || cmd.is_none() {
            return cmd;
        }
        append_cmd(&mut self.current_effects.global, cmd);
        Cmd::none()
    }

    pub(crate) fn started_run(&mut self) {
        self.work_started_at = Some(Instant::now());
        if let Some(cb) = &self.on_run_start {
            cb();
        }
    }

    pub(crate) fn sidebar_hidden(&self) -> bool {
        self.lean_mode || self.hide_sidebar
    }

    pub(crate) fn compute_sidebar_layout(&mut self) -> SidebarLayout {
        let mut l = self.compute_sidebar_layout_core();
        match l.mode {
            SidebarLayoutMode::Collapsed => {
                l.sidebar_width = l.inner_width.saturating_sub(TOGGLE_COLUMN_WIDTH);
                l.chat_width = l.inner_width;
                l.sidebar_height = self.sidebar.collapsed_height(l.sidebar_width);
                l.chat_height = self.height.saturating_sub(l.sidebar_height).max(1);
            }
            SidebarLayoutMode::CollapsedNarrow if !self.sidebar_hidden() => {
                l.sidebar_width = l.inner_width;
                l.chat_width = l.inner_width;
                l.sidebar_height = self.sidebar.collapsed_height(l.sidebar_width);
                l.chat_height = self.height.saturating_sub(l.sidebar_height).max(1);
            }
            _ => {}
        }
        l
    }

    pub(crate) fn compute_sidebar_layout_immut(&self) -> SidebarLayout {
        let mut l = self.compute_sidebar_layout_core();
        match l.mode {
            SidebarLayoutMode::Collapsed => {
                l.sidebar_width = l.inner_width.saturating_sub(TOGGLE_COLUMN_WIDTH);
                l.chat_width = l.inner_width;
                l.sidebar_height = self.applied_layout.sidebar_height;
                l.chat_height = self.height.saturating_sub(l.sidebar_height).max(1);
            }
            SidebarLayoutMode::CollapsedNarrow if !self.sidebar_hidden() => {
                l.sidebar_width = l.inner_width;
                l.chat_width = l.inner_width;
                l.sidebar_height = self.applied_layout.sidebar_height;
                l.chat_height = self.height.saturating_sub(l.sidebar_height).max(1);
            }
            _ => {}
        }
        l
    }

    fn compute_sidebar_layout_core(&self) -> SidebarLayout {
        let inner_width = self.width.saturating_sub(APP_PADDING_HORIZONTAL);
        if self.sidebar_hidden() {
            return SidebarLayout {
                mode: SidebarLayoutMode::CollapsedNarrow,
                inner_width,
                chat_width: inner_width,
                chat_height: self.height.max(1),
                ..Default::default()
            };
        }

        let position = self.layout_settings.sidebar_position;
        let side_by_side = matches!(position, SidebarPosition::Left | SidebarPosition::Right);

        let mode = if side_by_side && self.width >= MIN_WINDOW_WIDTH && !self.sidebar.is_collapsed()
        {
            SidebarLayoutMode::Vertical
        } else if side_by_side && self.width >= MIN_WINDOW_WIDTH {
            SidebarLayoutMode::Collapsed
        } else {
            SidebarLayoutMode::CollapsedNarrow
        };

        let mut l = SidebarLayout {
            mode,
            inner_width,
            sidebar_on_left: position == SidebarPosition::Left,
            band_at_bottom: position == SidebarPosition::Bottom,
            ..Default::default()
        };

        if mode == SidebarLayoutMode::Vertical {
            let width = if self.is_dragging_sidebar {
                self.sidebar_drag_width
            } else {
                self.sidebar.get_preferred_width()
            };
            l.sidebar_width = self.sidebar.clamp_width(width, inner_width);
            l.chat_width = inner_width.saturating_sub(l.sidebar_width).max(1);
            l.handle_x = l.divider_x(l.sidebar_width);
            if l.sidebar_on_left {
                l.sidebar_start_x = 0;
                l.chat_start_x = l.sidebar_width;
            } else {
                l.sidebar_start_x = l.chat_width + TOGGLE_COLUMN_WIDTH;
            }
            l.chat_height = self.height.max(1);
            l.sidebar_height = l.chat_height;
        }
        l
    }

    fn relayout_if_needed(&mut self) -> Cmd {
        if self.width == 0 || self.height == 0 {
            return Cmd::none();
        }
        if self.compute_sidebar_layout() == self.applied_layout {
            return Cmd::none();
        }
        self.set_size(self.width, self.height)
    }

    fn update_inner(&mut self, msg: Msg) -> Cmd {
        if let Some(failed) = msg.downcast_ref::<TitlePersistFailedMsg>() {
            if !Arc::ptr_eq(&failed.scope, &self.input_scope) || self.input_scope.ctx.is_cancelled()
            {
                return Cmd::none();
            }
            self.sidebar.rollback_title_edit(failed.edit_id);
            if failed.is_title_generating {
                return notification::warning_cmd("Title is being generated, please wait");
            }
            tracing::warn!(title = %failed.failed_title, error = %failed.err_message, "Failed to persist session title");
            return notification::error_cmd(format!(
                "Failed to set session title: {}",
                failed.err_message
            ));
        }

        if let Some(steer) = msg.downcast_ref::<SteerSentMsg>() {
            if !Arc::ptr_eq(&steer.scope, &self.input_scope) || self.input_scope.ctx.is_cancelled()
            {
                return Cmd::none();
            }
            self.input_scope.complete(&steer.pending.id);
            self.add_pending_message(steer.pending.clone());
            return notification::info_cmd(
                "Message sent to the working agent · /settings to queue instead",
            );
        }
        if let Some(steer_fail) = msg.downcast_ref::<SteerFailedMsg>() {
            if !Arc::ptr_eq(&steer_fail.scope, &self.input_scope)
                || self.input_scope.ctx.is_cancelled()
            {
                return Cmd::none();
            }
            let mut original = steer_fail.original.clone();
            original.queue = true;
            let cmd = self.handle_send_msg(original);
            return tea::batch(vec![
                notification::warning_cmd("Could not attach the message to the running stream"),
                cmd,
            ]);
        }
        if let Some(follow) = msg.downcast_ref::<FollowUpSentMsg>() {
            if !Arc::ptr_eq(&follow.scope, &self.input_scope) || self.input_scope.ctx.is_cancelled()
            {
                return Cmd::none();
            }
            self.input_scope.complete(&follow.pending.id);
            self.add_pending_message(follow.pending.clone());
            return notification::info_cmd("Follow-up queued for the next turn");
        }
        if let Some(follow_fail) = msg.downcast_ref::<FollowUpFailedMsg>() {
            if !Arc::ptr_eq(&follow_fail.scope, &self.input_scope)
                || self.input_scope.ctx.is_cancelled()
            {
                return Cmd::none();
            }
            let mut original = follow_fail.original.clone();
            original.follow_up = false;
            original.queue = true;
            let cmd = self.handle_send_msg(original);
            return tea::batch(vec![
                notification::warning_cmd("Could not enqueue the follow-up"),
                cmd,
            ]);
        }

        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            let (before, after) = tick.elapsed_bounds();
            let dt = after.saturating_sub(before);
            if self.banner_snow_motion.is_active() {
                self.advance_snow(dt);
                tick.mark_dirty();
            }
            if self.banner_motion.is_active() {
                let progress = self.banner_progress();
                let chat_w = self.compute_sidebar_layout().chat_width;
                let (active, changed) = self.banner_flock.step(dt, progress, chat_w);
                if !active && !self.banner_transition.running() {
                    self.banner_motion.stop();
                }
                if changed {
                    tick.mark_dirty();
                }
            }
            self.sidebar_grip.tick(tick);
            if self.banner_transition.running() {
                self.banner_transition.tick();
                tick.mark_dirty();
            }
            let sb_cmd = self.sidebar.update(tea::msg(tick.clone()));
            let msg_cmd = self.messages.update(tea::msg(tick.clone()));
            return tea::batch(vec![sb_cmd, msg_cmd]);
        }

        // Go forwards unhandled messages to the sidebar too; transfer-box
        // deadlines are sidebar-only.
        if msg.is::<PlanSidebarDataMsg>() || msg.is::<TransferTimerMsg>() {
            return self.sidebar.update(msg);
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<BlurMsg>() {
            let cmd = self.leave_banner();
            super::sidebar_grip::reset_sidebar_grip(self);
            return cmd;
        }
        if let Some(kp) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key_press(kp);
        }
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            return self.handle_mouse_click(*mc);
        }
        if let Some(mm) = msg.downcast_ref::<MouseMotionMsg>() {
            return self.handle_mouse_motion(*mm);
        }
        if let Some(mr) = msg.downcast_ref::<MouseReleaseMsg>() {
            return self.handle_mouse_release(*mr);
        }
        if let Some(wc) = msg.downcast_ref::<WheelCoalescedMsg>() {
            return self.handle_wheel_coalesced(*wc);
        }
        if msg.is::<crate::messages::MarkdownTransformedMsg>() {
            return self.refresh_markdown();
        }
        if let Some(cancelled) = msg.downcast_ref::<StreamCancelledMsg>() {
            let show_msg = cancelled.show_message;
            let m_cmd = self.messages.update(tea::msg(*cancelled));
            let s_cmd = self.sidebar.update(tea::msg(*cancelled));
            let mut cmds = vec![m_cmd, s_cmd];
            if show_msg {
                cmds.push(self.messages.add_cancelled_message());
            }
            cmds.push(self.messages.scroll_to_bottom());
            let q_cmd = self.process_next_queued_message();
            cmds.push(q_cmd);
            return tea::batch(cmds);
        }
        if let Some(edit) = msg.downcast_ref::<EditUserMessageMsg>() {
            return self.handle_edit_user_message(edit);
        }
        if let Some(committed) =
            msg.downcast_ref::<crate::components::messages::InlineEditCommittedMsg>()
        {
            return self.handle_inline_edit_committed(committed);
        }
        if let Some(cancelled) =
            msg.downcast_ref::<crate::components::messages::InlineEditCancelledMsg>()
        {
            return self.handle_inline_edit_cancelled(cancelled);
        }
        if let Some(att) = msg.downcast_ref::<SendAttachmentMsg>() {
            if self.app.as_ref().is_some_and(|a| a.is_read_only()) {
                return notification::warning_cmd(
                    "Session is read-only. No new messages can be sent.",
                );
            }
            let ctx = self.ctx().child();
            self.msg_cancel = Some(ctx.clone());
            self.started_run();
            let working = self.set_working(true);
            if let (Some(app), Some(content)) = (&self.app, att.content.clone()) {
                app.run_with_message(&ctx, content.message);
            }
            return working;
        }
        if let Some(send) = msg.downcast_ref::<SendMsg>() {
            return self.handle_send_msg(send.clone());
        }
        if msg.is::<RetryMsg>() {
            return self.handle_retry();
        }
        if msg.is::<ToggleHideToolResultsMsg>() {
            return self.messages.update(msg);
        }
        if msg.is::<ClearQueueMsg>() {
            return self.handle_clear_queue();
        }
        if msg.is::<RestorePendingMessagesMsg>() {
            return Cmd::none();
        }
        if let Some(resolved) = msg.downcast_ref::<GeneratedMediaResolvedMsg>() {
            return self.messages.update_assistant_media(&resolved.media);
        }
        if msg.is::<ImageRenderingChangedMsg>() {
            self.chat_pane_cache = ChatPaneCache::default();
            return self.messages.update(msg);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.chat_pane_cache = ChatPaneCache::default();
            let m_cmd = self.messages.update(tea::msg(ThemeChangedMsg));
            let s_cmd = self.sidebar.update(tea::msg(ThemeChangedMsg));
            return tea::batch(vec![m_cmd, s_cmd]);
        }
        if msg.is::<InterruptConfirmedMsg>() {
            return self.cancel_stream(true);
        }

        let (handled, cmd) = self.handle_runtime_event(&msg);
        if handled {
            return cmd;
        }

        let m_cmd = self.messages.update(msg);
        tea::batch(vec![m_cmd])
    }

    pub(crate) fn set_working(&mut self, working: bool) -> Cmd {
        if working && self.work_started_at.is_none() {
            self.work_started_at = Some(Instant::now());
        }
        self.update_working_status(working, Duration::ZERO)
    }

    pub(crate) fn finish_work_turn(&mut self) -> Cmd {
        let elapsed = self
            .work_started_at
            .take()
            .map(|t| t.elapsed())
            .unwrap_or(Duration::ZERO);
        self.update_working_status(false, elapsed)
    }

    fn update_working_status(&mut self, working: bool, elapsed: Duration) -> Cmd {
        if working == self.working {
            if !elapsed.is_zero() {
                return self.messages.set_work_status(working, elapsed);
            }
            return Cmd::none();
        }
        self.working = working;
        let work_cmd = self.messages.set_work_status(working, elapsed);
        let state_cmd = cmd_handler(crate::messages::WorkingStateChangedMsg {
            working,
            queue_length: self.queue_length(),
        });
        tea::batch(vec![work_cmd, state_cmd])
    }

    pub(crate) fn set_pending_response(&mut self, pending: bool) -> Cmd {
        if pending {
            let (sender, label) = self.pending_spinner_context();
            return self.messages.add_assistant_message(&sender, &label);
        }
        self.messages.remove_spinner();
        Cmd::none()
    }

    pub(crate) fn pending_spinner_context(&self) -> (String, String) {
        let n = self.agent_stack.len();
        if n < 2 {
            return (String::new(), String::new());
        }
        let child = &self.agent_stack[n - 1];
        let parent = &self.agent_stack[n - 2];
        (child.clone(), format!("{parent} → {child}"))
    }

    pub(crate) fn render_collapsed_sidebar(&mut self, sl: &SidebarLayout) -> String {
        let width = sl.inner_width;
        let height = sl.sidebar_height;
        if width == 0 || height == 0 {
            return String::new();
        }
        let sidebar_view = self.sidebar.view();
        let mut lines: Vec<String> = sidebar_view.split('\n').map(str::to_string).collect();
        if sl.show_toggle() && sl.mode != SidebarLayoutMode::Vertical && !lines.is_empty() {
            let toggle_glyph = styles::current().muted_style.render("«");
            let glyph_w = lipgloss::width(&toggle_glyph);
            let padded = Style::default()
                .width(width.saturating_sub(glyph_w))
                .render(&lines[0]);
            lines[0] = format!("{padded}{toggle_glyph}");
        }
        let divider = " ".repeat(width);
        if sl.band_at_bottom {
            lines.insert(0, divider);
            if lines.len() > height {
                lines.truncate(height);
            }
        } else if lines.len() >= height {
            lines[height - 1] = divider;
        } else {
            lines.push(divider);
        }
        Style::default()
            .width(width)
            .height(height)
            .align(&[Position::Left, Position::TOP])
            .render(&lines.join("\n"))
    }

    pub(crate) fn messages_view(&mut self, sl: &SidebarLayout) -> String {
        let messages_view = self.messages.view();
        if !messages_view.is_empty() || !self.show_startup_banner || self.hide_banner {
            return messages_view;
        }
        if sl.chat_width < tuibanner::WIDTH || sl.chat_height < tuibanner::HEIGHT {
            return String::new();
        }
        if self.banner_flock.displaced() {
            return String::new();
        }
        let lines = if self.banner_transition.running() {
            tuibanner::render_frame(self.banner_transition.progress(), sl.chat_width)
                .unwrap_or_else(tuibanner::render)
        } else {
            tuibanner::render()
        };
        let banner = lines.join("\n");
        Style::default()
            .width(sl.chat_width)
            .height(sl.chat_height)
            .align(&[Position::Center, Position::Center])
            .render(&banner)
    }

    pub(crate) fn set_size_internal(
        &mut self,
        width: usize,
        height: usize,
        from_sidebar_drag: bool,
    ) -> Cmd {
        self.width = width;
        self.height = height;
        let mut cmds = Vec::new();
        let mut sl = self.compute_sidebar_layout();
        let old = self.applied_layout;
        if sl != old {
            self.cancel_banner();
        }
        if !from_sidebar_drag
            && sl != old
            && (sl.mode != SidebarLayoutMode::Vertical
                || sl.chat_height != old.chat_height
                || self.is_dragging_sidebar
                || (sl.sidebar_on_left == old.sidebar_on_left && sl.handle_x != old.handle_x))
        {
            self.is_dragging_sidebar = false;
            self.sidebar_grip.reset();
            sl = self.compute_sidebar_layout();
        }
        self.applied_layout = sl;

        match sl.mode {
            SidebarLayoutMode::Vertical => {
                self.sidebar.set_mode(SidebarMode::Vertical);
                self.sidebar.set_mirrored_padding(sl.sidebar_on_left);
                cmds.push(self.sidebar.set_size(
                    sl.sidebar_width.saturating_sub(TOGGLE_COLUMN_WIDTH),
                    sl.chat_height,
                ));
                cmds.push(
                    self.sidebar
                        .set_position((styles::APP_PADDING + sl.sidebar_start_x) as i32, 0),
                );
                cmds.push(
                    self.messages
                        .set_position((styles::APP_PADDING + sl.chat_start_x) as i32, 0),
                );
            }
            SidebarLayoutMode::Collapsed | SidebarLayoutMode::CollapsedNarrow => {
                self.sidebar.set_mode(SidebarMode::Collapsed);
                self.sidebar.set_mirrored_padding(false);
                let messages_y = if sl.band_at_bottom {
                    0
                } else {
                    sl.sidebar_height as i32
                };
                cmds.push(self.sidebar.set_size(sl.sidebar_width, sl.sidebar_height));
                cmds.push(
                    self.sidebar
                        .set_position(styles::APP_PADDING as i32, sl.band_y()),
                );
                cmds.push(
                    self.messages
                        .set_position(styles::APP_PADDING as i32, messages_y),
                );
            }
        }

        if !self.is_dragging_sidebar {
            cmds.push(self.messages.set_size(sl.chat_width, sl.chat_height));
        }
        if (self.banner_transition.running() || self.banner_flock.displaced())
            && !self.banner_visible(&sl)
        {
            self.cancel_banner();
        }
        tea::batch(cmds)
    }

    pub(crate) fn set_scrollbar_pointer(&mut self, x: i32, y: i32) -> Cmd {
        let mut cmds = Vec::new();
        if !self.is_dragging_sidebar {
            cmds.push(self.messages.set_scrollbar_pointer(x, y));
        }
        cmds.push(self.sidebar.set_scrollbar_pointer(x, y));
        tea::batch(cmds)
    }

    pub(crate) fn clear_scrollbar_pointer(&mut self) {
        self.messages.clear_scrollbar_pointer();
        self.sidebar.clear_scrollbar_pointer();
    }

    pub(crate) fn cancel_stream(&mut self, show_cancel_message: bool) -> Cmd {
        let Some(cancel) = self.msg_cancel.take() else {
            return Cmd::none();
        };
        cancel.cancel.cancel();
        if let Some(cb) = &self.on_run_cancel {
            cb();
        }
        self.stream_cancelled = true;
        self.stream_depth = 0;
        self.agent_stack.clear();
        self.session_streams.reset();
        let _ = self.set_pending_response(false);
        tea::batch(vec![
            cmd_handler(StreamCancelledMsg {
                show_message: show_cancel_message,
            }),
            self.finish_work_turn(),
        ])
    }

    pub(crate) fn handle_interrupt(&mut self) -> Cmd {
        match self.interrupt_mode {
            InterruptMode::DoubleTap => {
                let now = Instant::now();
                if let Some(last) = self.last_interrupt_time {
                    if now.duration_since(last) <= Duration::from_secs(1) {
                        self.last_interrupt_time = None;
                        return self.cancel_stream(true);
                    }
                }
                self.last_interrupt_time = Some(now);
                Cmd::none()
            }
            InterruptMode::None => self.cancel_stream(true),
            InterruptMode::Always => cmd_handler(OpenDialogMsg {
                model: new_interrupt_confirmation_dialog(),
                originating_event: None,
            }),
        }
    }

    fn parse_immediate_command(&self, content: &str) -> (Cmd, bool) {
        let Some(parser) = &self.command_parser else {
            return (Cmd::none(), false);
        };
        parser.resolve(content)
    }

    fn immediate<T: Any + Send>(&mut self, action: T) -> Cmd {
        let cmd = cmd_handler(action);
        if !self.collecting_effects {
            return cmd;
        }
        self.current_effects.immediate = cmd;
        Cmd::none()
    }

    pub(crate) fn handle_send_msg(&mut self, msg: SendMsg) -> Cmd {
        if !msg.bypass_queue {
            match msg.content.trim() {
                "exit" | "quit" | ":q" => return self.immediate(ExitSessionMsg),
                _ => {}
            }
            let (cmd, message_only) = self.parse_immediate_command(&msg.content);
            if !cmd.is_none() {
                if !message_only || !self.collecting_effects {
                    return cmd;
                }
                self.current_effects.immediate = cmd;
                return Cmd::none();
            }
        }

        if self.app.as_ref().is_some_and(|a| a.is_read_only()) {
            return notification::warning_cmd("Session is read-only. No new messages can be sent.");
        }

        if !msg.bypass_queue
            && (self.startup_dispatching
                || self
                    .startup_prompts
                    .as_ref()
                    .is_some_and(|s| !s.prompts.is_empty()))
        {
            return self.enqueue_message(msg);
        }

        if msg.bypass_queue || is_bang_command(&msg.content) || !self.working {
            return self.process_message(msg);
        }

        if msg.follow_up && self.working && self.app.is_some() {
            let cmd = self.follow_up_message(msg);
            return self.tab_local(cmd);
        }

        if msg.queue
            || self.app.is_none()
            || self.send_mode == SendMode::Queue
            || self.is_fork_skill_command(&msg.content)
        {
            return self.enqueue_message(msg);
        }

        let cmd = self.steer_message(msg);
        self.tab_local(cmd)
    }

    fn is_fork_skill_command(&self, content: &str) -> bool {
        self.app
            .as_ref()
            .is_some_and(|a| a.skill_command_fork(&self.ctx(), content).is_some())
    }

    pub(crate) fn enqueue_message(&mut self, msg: SendMsg) -> Cmd {
        if self.message_queue.len() >= MAX_QUEUED_MESSAGES {
            return notification::warning_cmd(format!(
                "Queue full (max {MAX_QUEUED_MESSAGES} messages). Please wait."
            ));
        }
        self.pending_sequence += 1;
        self.message_queue.push(QueuedMessage {
            content: msg.content,
            attachments: msg.attachments,
            recall: msg.recall,
            order: self.pending_sequence,
            ..Default::default()
        });
        self.sync_queue_to_sidebar();
        let queue_len = self.queue_length();
        notification::info_cmd(format!(
            "Message queued ({queue_len} waiting) · Ctrl+X to clear"
        ))
    }

    fn steer_message(&mut self, msg: SendMsg) -> Cmd {
        let Some(application) = self.app.clone() else {
            return Cmd::none();
        };
        let scope = Arc::clone(&self.input_scope);
        let sess = application.session();
        let routing_id = self.routing_id.clone();
        let ctx = with_recall(&scope.ctx, msg.recall);
        self.pending_sequence += 1;
        let order = self.pending_sequence;
        Cmd::from_fn(move || {
            if ctx.is_cancelled() {
                return None;
            }
            let content = application.resolve_input_for_session(&ctx, sess.as_ref(), &msg.content);
            match application.queue_steering_message_for_session(
                &ctx,
                sess.as_ref(),
                &content,
                &msg.attachments,
            ) {
                Err(err) => {
                    if ctx.is_cancelled() {
                        return None;
                    }
                    tracing::warn!(error = %err, "Failed to steer message; falling back to queue");
                    Some(super::async_input::route_input_result(
                        &routing_id,
                        SteerFailedMsg {
                            scope,
                            original: msg,
                        },
                    ))
                }
                Ok(queued) => {
                    let id = queued.id.clone();
                    if !scope.track(queued, false) {
                        return None;
                    }
                    Some(super::async_input::route_input_result(
                        &routing_id,
                        SteerSentMsg {
                            scope,
                            pending: QueuedMessage {
                                id,
                                content: msg.content,
                                runtime_content: content,
                                attachments: msg.attachments,
                                follow_up: false,
                                recall: false,
                                order,
                            },
                        },
                    ))
                }
            }
        })
    }

    fn follow_up_message(&mut self, msg: SendMsg) -> Cmd {
        let Some(application) = self.app.clone() else {
            return Cmd::none();
        };
        let scope = Arc::clone(&self.input_scope);
        let sess = application.session();
        let routing_id = self.routing_id.clone();
        let ctx = with_recall(&scope.ctx, msg.recall);
        self.pending_sequence += 1;
        let order = self.pending_sequence;
        Cmd::from_fn(move || {
            if ctx.is_cancelled() {
                return None;
            }
            let content = application.resolve_input_for_session(&ctx, sess.as_ref(), &msg.content);
            match application.queue_follow_up_message_for_session(
                &ctx,
                sess.as_ref(),
                &content,
                &msg.attachments,
            ) {
                Err(err) => {
                    if ctx.is_cancelled() {
                        return None;
                    }
                    tracing::warn!(error = %err, "Failed to enqueue follow-up; falling back to local queue");
                    Some(super::async_input::route_input_result(
                        &routing_id,
                        FollowUpFailedMsg {
                            scope,
                            original: msg,
                        },
                    ))
                }
                Ok(queued) => {
                    let id = queued.id.clone();
                    if !scope.track(queued, true) {
                        return None;
                    }
                    Some(super::async_input::route_input_result(
                        &routing_id,
                        FollowUpSentMsg {
                            scope,
                            pending: QueuedMessage {
                                id,
                                content: msg.content,
                                runtime_content: content,
                                attachments: msg.attachments,
                                follow_up: true,
                                recall: false,
                                order,
                            },
                        },
                    ))
                }
            }
        })
    }

    fn handle_edit_user_message(&mut self, msg: &EditUserMessageMsg) -> Cmd {
        self.editing = true;
        self.branch_at_position = msg.session_position;
        self.edit_attachments = self.extract_attachments_from_session(msg.session_position);
        let edit_cmd = self.messages.start_inline_edit(
            msg.msg_index,
            msg.session_position,
            &msg.original_content,
        );
        let focus_cmd = cmd_handler(crate::messages::RequestFocusMsg {
            target: crate::messages::FocusPanel::Messages,
            ..Default::default()
        });
        tea::batch(vec![edit_cmd, focus_cmd])
    }

    fn handle_inline_edit_committed(
        &mut self,
        msg: &crate::components::messages::InlineEditCommittedMsg,
    ) -> Cmd {
        if !self.editing {
            return Cmd::none();
        }
        self.editing = false;
        let branch_position = self.branch_at_position;
        self.branch_at_position = 0;
        let attachments = std::mem::take(&mut self.edit_attachments);

        let cancel_cmd = if self.msg_cancel.is_some() {
            self.cancel_stream(false)
        } else {
            Cmd::none()
        };
        self.reset_queue();
        let parent_id = self
            .app
            .as_ref()
            .and_then(|a| a.session())
            .map(|s| s.read().unwrap().id.clone())
            .unwrap_or_default();
        let branch_cmd = cmd_handler(BranchFromEditMsg {
            parent_session_id: parent_id,
            branch_at_position: branch_position,
            content: msg.content.clone(),
            attachments,
        });
        tea::batch(vec![cancel_cmd, branch_cmd])
    }

    fn handle_inline_edit_cancelled(
        &mut self,
        msg: &crate::components::messages::InlineEditCancelledMsg,
    ) -> Cmd {
        self.editing = false;
        self.branch_at_position = 0;
        self.edit_attachments.clear();
        let target = if msg.was_in_selection_mode {
            crate::messages::FocusPanel::Messages
        } else {
            crate::messages::FocusPanel::Editor
        };
        cmd_handler(crate::messages::RequestFocusMsg {
            target,
            ..Default::default()
        })
    }

    pub(crate) fn extract_attachments_from_session(&self, position: usize) -> Vec<Attachment> {
        let Some(sess) = self.app.as_ref().and_then(|a| a.session()) else {
            return Vec::new();
        };
        let guard = sess.read().unwrap();
        let Some(item) = guard.messages.get(position) else {
            return Vec::new();
        };
        let Some(sess_msg) = item.message.as_ref() else {
            return Vec::new();
        };
        let msg = &sess_msg.message;
        if msg.multi_content.len() <= 1 {
            return Vec::new();
        }
        let mut attachments = Vec::new();
        const LEGACY_PREFIX: &str = "Contents of ";
        for part in &msg.multi_content[1..] {
            if part.kind == Some(MessagePartType::Document) {
                if let Some(doc) = part.document.as_ref() {
                    if !doc.source.inline_text.is_empty() || !doc.source.inline_data.is_empty() {
                        attachments.push(Attachment {
                            name: doc.name.clone(),
                            content: doc.source.inline_text.clone(),
                            mime_type: doc.mime_type.clone(),
                            data: doc.source.inline_data.clone(),
                            ..Default::default()
                        });
                    }
                }
                continue;
            }
            if part.kind != Some(MessagePartType::Text) {
                continue;
            }
            let Some(rest) = part.text.strip_prefix(LEGACY_PREFIX) else {
                continue;
            };
            let Some((filename, content)) = rest.split_once(": ") else {
                continue;
            };
            if !filename.is_empty() && !content.is_empty() {
                attachments.push(Attachment {
                    name: filename.to_string(),
                    content: content.to_string(),
                    ..Default::default()
                });
            }
        }
        attachments
    }

    pub(crate) fn add_pending_message(&mut self, mut msg: QueuedMessage) {
        if msg.order == 0 {
            self.pending_sequence += 1;
            msg.order = self.pending_sequence;
        }
        self.pending_messages.push(msg);
    }

    pub(crate) fn consume_pending_message(&mut self, content: &str) {
        let trimmed = content.strip_suffix('\n').unwrap_or(content);
        if let Some(idx) = self
            .pending_messages
            .iter()
            .position(|m| m.runtime_content == content || m.runtime_content == trimmed)
        {
            self.pending_messages.remove(idx);
        }
    }

    pub(crate) fn restore_pending_messages(&mut self) -> Cmd {
        let mut pending = Vec::new();
        pending.extend(self.pending_messages.iter().cloned());
        pending.extend(self.message_queue.iter().cloned());
        if let Some(sp) = &self.startup_prompts {
            for prompt in &sp.prompts {
                pending.push(QueuedMessage {
                    content: prompt.clone(),
                    order: self.startup_order,
                    ..Default::default()
                });
            }
        }
        if pending.is_empty() {
            return notification::info_cmd("No pending messages");
        }
        pending.sort_by_key(|m| m.order);

        let mut restored = Vec::with_capacity(pending.len());
        let mut restored_attachments = Vec::new();
        let mut remaining = Vec::with_capacity(self.pending_messages.len());
        for msg in pending {
            if !msg.id.is_empty() {
                let cancelled = self.app.as_ref().is_some_and(|a| {
                    a.cancel_pending_message(
                        &self.ctx(),
                        &ruagent_runtime::runtime::QueuedMessage {
                            id: msg.id.clone(),
                            ..Default::default()
                        },
                        msg.follow_up,
                    )
                });
                if !cancelled {
                    remaining.push(msg);
                    continue;
                }
            }
            restored.push(msg.content);
            restored_attachments.extend(msg.attachments);
        }
        if restored.is_empty() {
            return notification::info_cmd("No pending messages");
        }

        self.pending_messages = remaining;
        self.reset_queue();
        let restore = RestorePendingMessagesMsg {
            content: restored.join("\n"),
            attachments: restored_attachments,
        };
        if self.routing_id.is_empty() {
            return cmd_handler(restore);
        }
        let scope = Arc::clone(&self.input_scope);
        cmd_handler(RoutedMsg {
            session_id: self.routing_id.clone(),
            inner: tea::msg(restore),
            valid: Some(Arc::new(move || !scope.ctx.is_cancelled())),
            scope: None,
        })
    }

    pub(crate) fn reserve_startup_order(&mut self) {
        if self.startup_order == 0 {
            self.pending_sequence += 1;
            self.startup_order = self.pending_sequence;
        }
    }

    pub(crate) fn startup_first(&self) -> bool {
        self.message_queue.is_empty() || self.startup_order < self.message_queue[0].order
    }

    pub(crate) fn ready_for_next_turn(&self) -> bool {
        !self.working
            && self.msg_cancel.is_none()
            && self.stream_depth == 0
            && self.shell_commands.is_empty()
    }

    pub(crate) fn process_next_queued_message(&mut self) -> Cmd {
        if self.startup_dispatching {
            return Cmd::none();
        }
        if let Some(sp) = self.startup_prompts.clone() {
            if !sp.prompts.is_empty() && self.startup_first() {
                if !self.ready_for_next_turn() {
                    return Cmd::none();
                }
                self.startup_dispatching = true;
                return self.global(cmd_handler(sp));
            }
        }
        if self.message_queue.is_empty() {
            return Cmd::none();
        }
        let queued = self.message_queue.remove(0);
        self.sync_queue_to_sidebar();
        let msg = SendMsg {
            content: queued.content,
            attachments: queued.attachments,
            recall: queued.recall,
            ..Default::default()
        };
        self.process_message(msg)
    }

    pub(crate) fn reset_queue(&mut self) {
        if self.startup_order != 0 {
            self.startup_cancelled = true;
        }
        self.message_queue.clear();
        self.startup_prompts = None;
        self.startup_order = 0;
        self.startup_dispatching = false;
        self.sync_queue_to_sidebar();
    }

    fn handle_clear_queue(&mut self) -> Cmd {
        let count = self.queue_length();
        if count == 0 {
            return notification::info_cmd("No messages queued");
        }
        self.reset_queue();
        let msg = if count == 1 {
            "Cleared 1 queued message".to_string()
        } else {
            format!("Cleared {count} queued messages")
        };
        notification::success_cmd(msg)
    }

    pub(crate) fn sync_queue_to_sidebar(&mut self) {
        let mut previews = Vec::with_capacity(self.message_queue.len() + 1);
        let mut startup = self
            .startup_prompts
            .as_ref()
            .filter(|s| !s.prompts.is_empty())
            .map(|s| format!("{} startup prompt(s)", s.prompts.len()))
            .unwrap_or_default();
        for qm in &self.message_queue {
            if !startup.is_empty() && self.startup_order < qm.order {
                previews.push(std::mem::take(&mut startup));
            }
            let mut content = qm.content.trim().to_string();
            if let Some(idx) = content.find(['\n', '\r']) {
                content.truncate(idx);
            }
            previews.push(content);
        }
        if !startup.is_empty() {
            previews.push(startup);
        }
        self.sidebar.set_queued_messages(previews);
    }

    pub(crate) fn process_message(&mut self, msg: SendMsg) -> Cmd {
        if !msg.bypass_queue {
            let (cmd, _) = self.parse_immediate_command(&msg.content);
            if !cmd.is_none() {
                return cmd;
            }
        }
        if is_bang_command(&msg.content) {
            if let Some(app) = &self.app {
                let id = app.run_bang_command(&self.ctx(), &msg.content[1..]);
                if !id.is_empty() {
                    self.shell_commands.insert(id);
                }
            }
            return self.messages.scroll_to_bottom();
        }

        if let Some(cancel) = self.msg_cancel.take() {
            cancel.cancel.cancel();
        }
        self.stream_depth = 0;
        self.agent_stack.clear();
        self.session_streams.reset();
        self.sidebar.reset_stream_tracking();

        let ctx = self.ctx().child();
        let ctx = if let Some(app) = &self.app {
            with_recall(&app.begin_operation(&ctx), msg.recall)
        } else {
            with_recall(&ctx, msg.recall)
        };
        self.msg_cancel = Some(ctx.clone());

        self.started_run();
        let spinner_cmd = self.set_working(true);
        let mut loading_cmd = Cmd::none();
        if let Some(command) = msg.content.strip_prefix('/') {
            let cmd_name = command.split(' ').next().unwrap_or("");
            if let Some(app) = &self.app {
                if let Some(cmd) = app.current_agent_commands(&ctx).get(cmd_name) {
                    loading_cmd = self.messages.add_loading_message(&cmd.display_text());
                }
            }
        }

        if let Some(app) = self.app.clone() {
            let content = msg.content;
            let attachments = msg.attachments;
            let run_task = move || {
                if let Some((skill_name, task)) = app.skill_command_fork(&ctx, &content) {
                    app.run_skill_fork(&ctx, &skill_name, &task, &attachments);
                    return;
                }
                let resolved = app.resolve_input(&ctx, &content);
                app.run(&ctx, &resolved, &attachments);
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move { run_task() });
            } else {
                std::thread::spawn(run_task);
            }
        }

        tea::batch(vec![
            self.messages.scroll_to_bottom(),
            spinner_cmd,
            loading_cmd,
        ])
    }

    pub(crate) fn handle_retry(&mut self) -> Cmd {
        let Some(app) = self.app.clone() else {
            return notification::warning_cmd("Session is read-only. No new messages can be sent.");
        };
        if app.is_read_only() {
            return notification::warning_cmd("Session is read-only. No new messages can be sent.");
        }
        if self.working {
            return Cmd::none();
        }
        if let Some(cancel) = self.msg_cancel.take() {
            cancel.cancel.cancel();
        }
        self.stream_depth = 0;
        self.agent_stack.clear();
        self.session_streams.reset();
        self.sidebar.reset_stream_tracking();

        let ctx = self.ctx().child();
        let ctx = app.begin_operation(&ctx);
        self.msg_cancel = Some(ctx.clone());
        self.started_run();
        let spinner_cmd = self.set_working(true);
        app.retry(&ctx);
        tea::batch(vec![self.messages.scroll_to_bottom(), spinner_cmd])
    }

    pub(crate) fn banner_visible(&self, sl: &SidebarLayout) -> bool {
        self.show_startup_banner
            && !self.hide_banner
            && sl.chat_width >= tuibanner::WIDTH
            && sl.chat_height >= tuibanner::HEIGHT
            && self.messages.empty()
    }

    fn refresh_markdown(&mut self) -> Cmd {
        let loads = self.messages.refresh_markdown();
        let routing_id = self.routing_id.clone();
        let wrapped: Vec<Cmd> = loads
            .into_iter()
            .map(|load| {
                if routing_id.is_empty() {
                    load
                } else {
                    let rid = routing_id.clone();
                    Cmd::new(async move {
                        let inner = load.0?.await?;
                        Some(tea::msg(RoutedMsg {
                            session_id: rid,
                            inner,
                            valid: None,
                            scope: None,
                        }))
                    })
                }
            })
            .collect();
        let cmd = tea::batch(wrapped);
        self.tab_local(cmd)
    }

    pub(crate) fn handle_sidebar_click_type(&mut self, x: i32, y: i32) -> (ClickResult, String) {
        let adjusted_x = x - styles::APP_PADDING as i32;
        let sl = self.compute_sidebar_layout();
        match sl.mode {
            SidebarLayoutMode::CollapsedNarrow | SidebarLayoutMode::Collapsed => self
                .sidebar
                .handle_click_type(adjusted_x, sl.band_content_y(y)),
            SidebarLayoutMode::Vertical => {
                if sl.is_in_sidebar(adjusted_x) {
                    self.sidebar
                        .handle_click_type(adjusted_x - sl.sidebar_start_x as i32, y)
                } else {
                    (ClickResult::None, String::new())
                }
            }
        }
    }

    pub(crate) fn route_mouse_event(&mut self, x: i32, msg: Msg) -> Cmd {
        let sl = self.compute_sidebar_layout();
        if sl.mode == SidebarLayoutMode::Vertical && !self.sidebar.is_collapsed() {
            let adjusted_x = x - styles::APP_PADDING as i32;
            if sl.is_in_sidebar(adjusted_x) {
                return self.sidebar.update(msg);
            }
        }
        self.messages.update(msg)
    }
}

impl Sizeable for ChatPage {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.set_size_internal(width, height, false)
    }
}

impl Help for ChatPage {
    fn bindings(&self) -> Vec<Binding> {
        self.messages.bindings()
    }

    fn help(&self) -> Box<dyn HelpKeyMap> {
        new_simple_help(self.bindings())
    }
}

impl LayoutModel for ChatPage {
    fn init(&mut self) -> Cmd {
        self.content_session_id.clear();
        let mut cmds = vec![self.messages.init()];
        if let Some(sess) = self.app.as_ref().and_then(|a| a.session()) {
            let guard = sess.read().unwrap();
            self.sidebar.load_from_session(&guard);
            let has_msgs = !guard.messages.is_empty();
            let (restored_media, media_requests) = if has_msgs {
                self.collect_restored_generated_media(&guard)
            } else {
                (None, Vec::new())
            };
            drop(guard);
            if has_msgs {
                let guard = sess.read().unwrap();
                cmds.push(
                    self.messages
                        .load_from_session(&guard, restored_media.as_ref()),
                );
                drop(guard);
                let resolve = self.resolve_generated_media_cmd(media_requests);
                if !resolve.is_none() {
                    cmds.push(resolve);
                }
            }
        }
        tea::batch(cmds)
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.update_effects(msg).cmd(true)
    }

    fn view(&mut self) -> String {
        let sl = self.compute_sidebar_layout();
        let mut messages_view = self.messages_view(&sl);
        let st = styles::current();
        let chat_style = st
            .base_style
            .clone()
            .align(&[Position::Left, Position::TOP]);

        let body_content = match sl.mode {
            SidebarLayoutMode::Vertical => {
                if self.clipped_chat_columns() > 0 {
                    messages_view = messages_view
                        .split('\n')
                        .map(|line| crate::ansi::truncate(line, sl.chat_width, ""))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                let gen = self.messages.visual_generation();
                let chat_view = self
                    .chat_pane_cache
                    .render(
                        &messages_view,
                        sl.chat_width,
                        sl.chat_height,
                        gen,
                        &chat_style,
                    )
                    .to_string();
                let sidebar_view = Style::default()
                    .width(sl.sidebar_width.saturating_sub(TOGGLE_COLUMN_WIDTH))
                    .height(sl.chat_height)
                    .align(&[Position::Left, Position::TOP])
                    .render(&self.sidebar.view());
                let toggle_col = self.render_sidebar_handle(sl.chat_height);
                if sl.sidebar_on_left {
                    lipgloss::join_horizontal(
                        Position::Left,
                        &[&sidebar_view, &toggle_col, &chat_view],
                    )
                } else {
                    lipgloss::join_horizontal(
                        Position::Left,
                        &[&chat_view, &toggle_col, &sidebar_view],
                    )
                }
            }
            SidebarLayoutMode::Collapsed | SidebarLayoutMode::CollapsedNarrow => {
                if self.lean_mode {
                    chat_style.width(sl.inner_width).render(&messages_view)
                } else if self.hide_sidebar {
                    chat_style
                        .height(sl.chat_height)
                        .width(sl.inner_width)
                        .render(&messages_view)
                } else {
                    let sidebar_rendered = self.render_collapsed_sidebar(&sl);
                    let chat_view = chat_style
                        .height(sl.chat_height)
                        .width(sl.inner_width)
                        .render(&messages_view);
                    if sl.band_at_bottom {
                        lipgloss::join_vertical(Position::TOP, &[&chat_view, &sidebar_rendered])
                    } else {
                        lipgloss::join_vertical(Position::TOP, &[&sidebar_rendered, &chat_view])
                    }
                }
            }
        };

        let mut app_style = st.app_style.clone();
        if !self.lean_mode {
            app_style = app_style.height(self.height);
        }
        app_style.render(&body_content)
    }
}

impl Page for ChatPage {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn is_scrollbar_dragging(&self) -> bool {
        ChatPage::is_scrollbar_dragging(self)
    }

    fn compact_session(&mut self, additional_prompt: &str) -> Cmd {
        let cancel_cmd = self.cancel_stream(false);
        let ctx = self.ctx().child();
        let ctx = if let Some(app) = &self.app {
            app.begin_operation(&ctx)
        } else {
            ctx
        };
        self.msg_cancel = Some(ctx.clone());
        self.started_run();
        if let Some(app) = &self.app {
            app.compact_session(&ctx, additional_prompt);
        }
        tea::batch(vec![
            cancel_cmd,
            self.set_working(true),
            self.set_pending_response(true),
            self.messages.scroll_to_bottom(),
        ])
    }

    fn set_session_starred(&mut self, starred: bool) {
        self.sidebar.set_session_starred(starred);
    }

    fn set_title_regenerating(&mut self, regenerating: bool) -> Cmd {
        self.sidebar.set_title_regenerating(regenerating)
    }

    fn scroll_to_bottom(&mut self) -> Cmd {
        self.messages.scroll_to_bottom()
    }

    fn is_working(&self) -> bool {
        self.working
    }

    fn is_inline_editing(&self) -> bool {
        self.messages.is_inline_editing()
    }

    fn is_selecting(&self) -> bool {
        self.messages.is_selecting()
    }

    fn queue_length(&self) -> usize {
        self.message_queue.len() + self.startup_prompts.as_ref().map_or(0, |s| s.prompts.len())
    }

    fn focus_messages(&mut self) -> Cmd {
        self.messages.focus()
    }

    fn focus_message_at(&mut self, x: i32, y: i32) -> Cmd {
        self.messages.focus_at(x, y)
    }

    fn blur_messages(&mut self) {
        let _ = self.messages.blur();
    }

    fn get_sidebar_settings(&self) -> SidebarSettings {
        SidebarSettings {
            collapsed: self.sidebar.is_collapsed(),
            preferred_width: self.sidebar.get_preferred_width(),
        }
    }

    fn set_sidebar_settings(&mut self, settings: SidebarSettings) {
        self.sidebar.set_collapsed(settings.collapsed);
        self.sidebar.set_preferred_width(settings.preferred_width);
    }

    fn set_layout_settings(&mut self, settings: LayoutSettings) -> Cmd {
        self.layout_settings = settings;
        self.sidebar
            .set_section_visibility(section_visibility(settings));
        self.sidebar
            .set_section_gap(settings.section_spacing.blank_lines());
        self.sidebar
            .set_agent_info_mode(agent_info_mode(settings.sidebar_info_mode));
        self.sidebar
            .set_active_agents_only(settings.active_agents_only);
        if self.width == 0 || self.height == 0 {
            return Cmd::none();
        }
        self.set_size(self.width, self.height)
    }

    fn set_send_mode(&mut self, mode: SendMode) {
        self.send_mode = mode;
    }

    fn set_interrupt_mode(&mut self, mode: InterruptMode) {
        self.interrupt_mode = mode;
    }

    fn set_show_banner(&mut self, show: bool) {
        self.hide_banner = !show;
        if !show {
            self.cancel_banner();
        }
    }

    fn set_compact_work_log(&mut self, enabled: bool) -> Cmd {
        self.messages.set_compact_work_log(enabled)
    }

    fn set_visible_replies(&mut self, policy: VisibleReplies) {
        let _ = self.messages.set_visible_replies(policy);
    }

    fn set_routing_id(&mut self, id: String) {
        self.routing_id = id;
    }

    fn update_effects(&mut self, msg: Msg) -> Effects {
        self.current_effects = Effects::default();
        self.collecting_effects = true;
        let cmd = self.update_inner(msg);
        self.collecting_effects = false;

        let sl = self.compute_sidebar_layout();
        if (self.banner_transition.running() || self.banner_flock.displaced())
            && !self.banner_visible(&sl)
        {
            self.cancel_banner();
        }
        let relayout = self.relayout_if_needed();
        let visible = tea::batch(vec![cmd, relayout]);
        let mut effects = std::mem::take(&mut self.current_effects);
        effects.visible = visible;
        effects
    }

    fn visual_generation(&self) -> u64 {
        self.messages.visual_generation()
    }

    fn active_context_usage(&self) -> (i64, i64, bool) {
        self.sidebar.active_context_usage()
    }
}

pub(crate) struct SteerSentMsg {
    pub(crate) scope: Arc<InputScope>,
    pub(crate) pending: QueuedMessage,
}

pub(crate) struct SteerFailedMsg {
    pub(crate) scope: Arc<InputScope>,
    pub(crate) original: SendMsg,
}

pub(crate) struct FollowUpSentMsg {
    pub(crate) scope: Arc<InputScope>,
    pub(crate) pending: QueuedMessage,
}

pub(crate) struct FollowUpFailedMsg {
    pub(crate) scope: Arc<InputScope>,
    pub(crate) original: SendMsg,
}

pub(crate) fn section_visibility(settings: LayoutSettings) -> SectionVisibility {
    SectionVisibility {
        show_plans: settings.show_plans,
        hide_session_path: settings.hide_session_path,
        hide_usage: settings.hide_usage,
        hide_agents: settings.hide_agents,
        hide_tools: settings.hide_tools,
        hide_todos: settings.hide_todos,
    }
}

pub(crate) fn agent_info_mode(mode: SidebarInfoMode) -> AgentInfoMode {
    if SidebarInfoMode::parse(mode.as_str()) == SidebarInfoMode::Detailed {
        AgentInfoMode::Detailed
    } else {
        AgentInfoMode::Compact
    }
}

fn is_bang_command(content: &str) -> bool {
    content.starts_with('!')
}

pub fn watch_git_branch(page: &mut dyn Page) -> Cmd {
    page.as_chat_page_mut()
        .map_or_else(Cmd::none, |p| p.sidebar.init())
}

pub fn cleanup(page: &mut dyn Page) {
    let Some(p) = page.as_chat_page_mut() else {
        return;
    };
    p.clear_scrollbar_pointer();
    super::sidebar_grip::reset_sidebar_grip(p);
    p.cancel_banner();
    p.messages.stop_animations();
    p.input_scope.close();
    if let Some(cancel) = p.msg_cancel.take() {
        cancel.cancel.cancel();
    }
    p.page_ctx.cancel.cancel();
}

pub fn startup_cancelled(page: &dyn Page) -> bool {
    page.as_chat_page().is_some_and(|p| p.startup_cancelled)
}

pub fn reserve_startup_prompts(page: &mut dyn Page, msg: StartupPromptsMsg) {
    if let Some(p) = page.as_chat_page_mut() {
        p.reserve_startup_order();
        p.startup_prompts = Some(msg);
        p.startup_dispatching = true;
        p.sync_queue_to_sidebar();
    }
}

pub fn release_startup_prompts(page: &mut dyn Page) {
    if let Some(p) = page.as_chat_page_mut() {
        p.startup_prompts = None;
        p.startup_dispatching = false;
        p.sync_queue_to_sidebar();
    }
}

pub fn defer_startup_prompts(page: &mut dyn Page, msg: StartupPromptsMsg) -> bool {
    let Some(p) = page.as_chat_page_mut() else {
        return false;
    };
    p.reserve_startup_order();
    if p.ready_for_next_turn() && p.startup_first() {
        release_startup_prompts(page);
        return false;
    }
    p.startup_dispatching = false;
    p.startup_prompts = Some(msg);
    p.sync_queue_to_sidebar();
    true
}

pub fn finish_startup_prompts(page: &mut dyn Page) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    p.startup_order = 0;
    p.startup_prompts = None;
    p.startup_dispatching = false;
    p.sync_queue_to_sidebar();
    if !p.ready_for_next_turn() {
        return Cmd::none();
    }
    p.process_next_queued_message()
}

pub fn start_startup_banner(page: &mut dyn Page) -> Cmd {
    let Some(p) = page.as_chat_page_mut() else {
        return Cmd::none();
    };
    let sl = p.compute_sidebar_layout();
    if p.banner_visible(&sl) {
        return p.start_banner_transition();
    }
    Cmd::none()
}

pub fn cancel_startup_banner(page: &mut dyn Page) {
    if let Some(p) = page.as_chat_page_mut() {
        p.cancel_banner();
    }
}

pub fn is_title_editing(page: &dyn Page) -> bool {
    page.as_chat_page()
        .is_some_and(|p| p.sidebar.is_editing_title())
}
