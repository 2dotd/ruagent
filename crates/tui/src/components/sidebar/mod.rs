//! Port of `docker-agent/pkg/tui/components/sidebar/sidebar.go`:
//! vertical/collapsed session sidebar with usage, budgets, queue, agents,
//! transfer/return animations, tools, todos, and plans.

pub mod collapsed_view;
pub mod layout;
mod plans;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use ruagent_core::tools::ToolCallResult;
use ruagent_runtime::plans::Plan;
use ruagent_runtime::runtime::event::{AgentDetails, Event, Usage};
use ruagent_runtime::session::{Session, TitleOrder, TitleSource};
use ruagent_support::effort;
use ruagent_support::gitbranch;
use ruagent_support::path as pathx;
use serde::Deserialize;

use crate::animation::{timed_step, Runtime, Subscription, TickMsg, TRANSFER_RAIL_STEP_DURATION};
use crate::components::spinner::{Mode as SpinnerMode, Spinner};
use crate::components::tool::todotool::SidebarComponent as TodoSidebarComponent;
use crate::components::{scrollbar, scrollview, tab, toolcommon};
use crate::core::input::Text;
use crate::core::layout::{self as core_layout, Model as _};
use crate::lipgloss::{self, Position, Style};
use crate::messages::{
    PlanSidebarDataMsg, SessionToggleChangedMsg, StreamCancelledMsg, ThemeChangedMsg,
    WheelCoalescedMsg,
};
use crate::service::SessionState;
use crate::styles::{self, ContextGaugeLevel};
use crate::tea::{
    self, Cmd, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg, WindowSizeMsg,
};

use collapsed_view::{lines_needed, render_collapsed_view, CollapsedViewModel};
use layout::{
    LayoutConfig, Metrics, AGENT_MARKER_WIDTH, AGENT_SHORTCUT_WIDTH, DEFAULT_SECTION_GAP,
    MAX_WIDTH_PERCENT, MIN_GAP, MIN_WIDTH, ROW_GLYPH_ONLY_MIN_WIDTH, STAR_CLICK_WIDTH,
    TREE_PREFIX_WIDTH, VERTICAL_STAR_Y,
};
pub use layout::{DEFAULT_WIDTH, MIN_WIDTH as SIDEBAR_MIN_WIDTH};
use plans::PlanClickZone;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Vertical,
    Collapsed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentInfoMode {
    #[default]
    Compact,
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SectionVisibility {
    pub show_plans: bool,
    pub hide_session_path: bool,
    pub hide_usage: bool,
    pub hide_agents: bool,
    pub hide_tools: bool,
    pub hide_todos: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClickResult {
    #[default]
    None,
    Plan,
    PlanBrowser,
    PlanRefresh,
    Star,
    Title,
    WorkingDir,
    Agent,
    UsageContext,
    Usage,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BudgetStatus {
    pub name: String,
    pub cost: f64,
    pub max_cost: f64,
    pub tokens: i64,
    pub max_tokens: i64,
    pub elapsed_seconds: f64,
    pub max_time_seconds: f64,
    pub unpriced: bool,
}

#[derive(Debug, Clone)]
struct StreamIdentity {
    session_id: String,
    agent: String,
}

#[derive(Debug, Clone, Default)]
struct SessionUsage {
    usage: Usage,
    restored: bool,
}

#[derive(Debug, Clone)]
struct AgentTransfer {
    from: String,
    to: String,
    gen: i64,
    min_elapsed: bool,
    activity: bool,
    acked: bool,
}

#[derive(Debug, Clone)]
struct AgentReturnState {
    from: String,
    to: String,
    gen: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TransferPresentation {
    from: String,
    to: String,
    title: &'static str,
    gen: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferTimerKind {
    Min,
    Max,
    Return,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferTimerMsg {
    pub gen: i64,
    pub kind: TransferTimerKind,
}

static TRANSFER_GEN_COUNTER: AtomicI64 = AtomicI64::new(1);

pub struct TransferTimer {
    pub duration: Duration,
    pub msg: TransferTimerMsg,
}

impl TransferTimer {
    pub fn cmd(&self) -> Cmd {
        let m = self.msg;
        tea::tick(self.duration, move |_| tea::msg(m))
    }
}

#[derive(Default)]
pub struct AgentSwitchResult {
    pub cmd: Cmd,
    pub timers: Vec<TransferTimer>,
    pub accepted: bool,
}

const TRANSFER_MIN_VISIBLE: Duration = Duration::from_millis(1500);
const TRANSFER_MAX_VISIBLE: Duration = Duration::from_secs(3);
const TRANSFER_RETURN_VISIBLE: Duration = Duration::from_millis(1500);

fn transfer_timer(d: Duration, gen: i64, kind: TransferTimerKind) -> TransferTimer {
    TransferTimer {
        duration: d,
        msg: TransferTimerMsg { gen, kind },
    }
}

struct RagIndexingState {
    current: i64,
    total: i64,
    spinner: Spinner,
}

#[derive(Debug, Clone)]
struct PendingTitleEdit {
    confirmed_title: String,
    confirmed_generated: bool,
    confirmed_order: TitleOrder,
    latest_id: u64,
}

struct UsageStats {
    tokens: i64,
    context_pct: String,
    context_level: ContextGaugeLevel,
    total_cost: f64,
    session_count: usize,
}

#[derive(Debug, Clone)]
struct RosterAgent {
    agent: AgentDetails,
    index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkingKind {
    None,
    Off,
    Adaptive,
    Tokens,
    Level,
}

struct MetricSegment {
    full: String,
    minimal: String,
}

static TEST_DIR_OVERRIDE: RwLock<Option<(String, String)>> = RwLock::new(None);

/// Overrides working directory and branch for newly created sidebars in tests.
pub fn set_working_directory_for_testing(
    dir: Option<(&str, &str)>,
) {
    let mut g = TEST_DIR_OVERRIDE.write().unwrap();
    *g = dir.map(|(d, b)| (d.to_string(), b.to_string()));
}

pub struct Sidebar {
    ar: Arc<Runtime>,
    width: usize,
    height: usize,
    x_pos: i32,
    y_pos: i32,
    layout_cfg: LayoutConfig,
    session_usage: HashMap<String, SessionUsage>,
    budget_usage: Vec<BudgetStatus>,
    todo_comp: TodoSidebarComponent,
    rag_indexing: BTreeMap<String, RagIndexingState>,
    spinner: Spinner,
    spinner_active: bool,
    mode: Mode,
    session_title: String,
    title_order: TitleOrder,
    pending_title_edit: Option<PendingTitleEdit>,
    next_title_edit_id: u64,
    session_starred: bool,
    session_has_content: bool,
    current_agent: String,
    agent_model: String,
    agent_description: String,
    agent_compaction_model: String,
    agent_primary_limit: i64,
    available_agents: Vec<AgentDetails>,
    background_agents: HashMap<String, String>,
    agent_transfers: Vec<AgentTransfer>,
    agent_return: Option<AgentReturnState>,
    available_tools: usize,
    available_skills: usize,
    tools_loading: bool,
    session_state: Arc<SessionState>,
    working_agent: String,
    session_stack: Vec<StreamIdentity>,
    root_session_id: String,
    scrollview: scrollview::Model,
    working_directory: String,
    git_branch_name: String,
    queued_messages: Vec<String>,
    stream_cancelled: bool,
    compacting: bool,
    collapsed: bool,
    title_regenerating: bool,
    title_generated: bool,
    preferred_width: usize,
    editing_title: bool,
    title_input: Text,
    last_title_click_time: Option<Instant>,
    section_visibility: SectionVisibility,
    section_gap: usize,
    agent_info_mode: AgentInfoMode,
    active_agents_only: bool,

    transfer_animation: Subscription,
    transfer_started_at: Duration,

    cached_lines: Vec<String>,
    cached_width: usize,
    cached_needs_scrollbar: bool,
    cache_dirty: Arc<Mutex<bool>>,
    layout_dirty: Arc<Mutex<bool>>,
    visual_generation: Arc<Mutex<u64>>,

    agent_click_zones: HashMap<i32, String>,
    usage_reading_line: i32,
    usage_section_end: i32,
    usage_context_seg_width: usize,
    agent_line_owners: Vec<String>,

    plan_data: Option<PlanSidebarDataMsg>,
    recent_plans: Vec<Plan>,
    plan_click_zones: HashMap<i32, PlanClickZone>,
}

type RagGroupMap<'a> = BTreeMap<String, Vec<(&'a str, &'a RagIndexingState)>>;

impl Sidebar {
    pub fn new(ar: Arc<Runtime>, session_state: Arc<SessionState>) -> Self {
        let (wd, branch) = if let Some((dir, br)) = TEST_DIR_OVERRIDE.read().unwrap().as_ref() {
            (pathx::shorten_home(dir), br.clone())
        } else {
            let raw_dir = std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            format_working_directory(&raw_dir)
        };

        let cache_dirty = Arc::new(Mutex::new(true));
        let layout_dirty = Arc::new(Mutex::new(true));
        let visual_generation = Arc::new(Mutex::new(0));

        let mut ti = Text::new_text();
        ti.placeholder = "Session title".to_string();
        ti.char_limit = 50;
        ti.prompt = String::new();
        {
            let cd = Arc::clone(&cache_dirty);
            let vg = Arc::clone(&visual_generation);
            ti.on_cursor_change(move || {
                *cd.lock().unwrap() = true;
                *vg.lock().unwrap() += 1;
            });
        }

        let transfer_animation = Runtime::subscribe(&ar);
        let spinner = Spinner::new_themed(Arc::clone(&ar), SpinnerMode::SpinnerOnly, || {
            styles::current().spinner_dots_highlight_style.clone()
        });
        let mut sv = scrollview::Model::new()
            .with_wheel_step(1)
            .with_key_map(None);
        sv.set_animation_runtime(Some(Arc::clone(&ar)));

        Self {
            ar,
            width: 20,
            height: 24,
            x_pos: 0,
            y_pos: 0,
            layout_cfg: LayoutConfig::default(),
            session_usage: HashMap::new(),
            budget_usage: Vec::new(),
            todo_comp: TodoSidebarComponent::new(),
            rag_indexing: BTreeMap::new(),
            spinner,
            spinner_active: false,
            mode: Mode::Vertical,
            session_title: "New session".to_string(),
            title_order: TitleOrder::default(),
            pending_title_edit: None,
            next_title_edit_id: 0,
            session_starred: false,
            session_has_content: false,
            current_agent: String::new(),
            agent_model: String::new(),
            agent_description: String::new(),
            agent_compaction_model: String::new(),
            agent_primary_limit: 0,
            available_agents: Vec::new(),
            background_agents: HashMap::new(),
            agent_transfers: Vec::new(),
            agent_return: None,
            available_tools: 0,
            available_skills: 0,
            tools_loading: false,
            session_state,
            working_agent: String::new(),
            session_stack: Vec::new(),
            root_session_id: String::new(),
            scrollview: sv,
            working_directory: wd,
            git_branch_name: branch,
            queued_messages: Vec::new(),
            stream_cancelled: false,
            compacting: false,
            collapsed: false,
            title_regenerating: false,
            title_generated: false,
            preferred_width: DEFAULT_WIDTH,
            editing_title: false,
            title_input: ti,
            last_title_click_time: None,
            section_visibility: SectionVisibility::default(),
            section_gap: DEFAULT_SECTION_GAP,
            agent_info_mode: AgentInfoMode::Compact,
            active_agents_only: false,
            transfer_animation,
            transfer_started_at: Duration::ZERO,
            cached_lines: Vec::new(),
            cached_width: 0,
            cached_needs_scrollbar: false,
            cache_dirty,
            layout_dirty,
            visual_generation,
            agent_click_zones: HashMap::new(),
            usage_reading_line: -1,
            usage_section_end: -1,
            usage_context_seg_width: 0,
            agent_line_owners: Vec::new(),
            plan_data: None,
            recent_plans: Vec::new(),
            plan_click_zones: HashMap::new(),
        }
    }

    fn needs_spinner(&self) -> bool {
        !self.working_agent.is_empty()
            || self.tools_loading
            || self.title_regenerating
            || self.compacting
    }

    fn start_spinner(&mut self) -> Cmd {
        if self.spinner_active {
            return Cmd::none();
        }
        self.spinner_active = true;
        self.spinner.init()
    }

    fn stop_spinner(&mut self) {
        if !self.spinner_active || self.needs_spinner() {
            return;
        }
        self.spinner_active = false;
        self.spinner.stop();
    }

    pub(crate) fn invalidate_cache(&self) {
        *self.cache_dirty.lock().unwrap() = true;
        *self.layout_dirty.lock().unwrap() = true;
        *self.visual_generation.lock().unwrap() += 1;
    }

    fn invalidate_animation(&self) {
        *self.cache_dirty.lock().unwrap() = true;
        *self.visual_generation.lock().unwrap() += 1;
    }

    pub fn set_token_usage(&mut self, session_id: &str, agent_name: &str, usage: &Usage) {
        if session_id.is_empty() || agent_name.is_empty() {
            return;
        }
        let mut snapshot = SessionUsage {
            usage: usage.clone(),
            restored: false,
        };
        if usage.context_length == 0 && usage.context_limit == 0 {
            if let Some(prev) = self.session_usage.get(session_id) {
                snapshot.usage.context_length = prev.usage.context_length;
                snapshot.usage.context_limit = prev.usage.context_limit;
                snapshot.usage.compaction_threshold = prev.usage.compaction_threshold;
                snapshot.restored = prev.restored;
            }
        }
        self.session_state
            .set_agent_usage(session_id, agent_name, snapshot.usage.clone());
        self.session_usage.insert(session_id.to_string(), snapshot);
        self.session_has_content = true;
        self.invalidate_cache();
    }

    pub fn set_todos(&mut self, result: Option<&ToolCallResult>) -> Result<(), String> {
        self.invalidate_cache();
        self.todo_comp.set_todos(result)
    }

    pub fn set_agent_info(
        &mut self,
        agent_name: &str,
        model_id: &str,
        description: &str,
        context_limit: i64,
        compaction_model: &str,
        primary_context_limit: i64,
    ) -> Cmd {
        if context_limit > 0 && !agent_name.is_empty() {
            self.update_context_limit(agent_name, context_limit);
        }
        if self.current_agent == agent_name
            && self.agent_model == model_id
            && self.agent_description == description
            && self.agent_compaction_model == compaction_model
            && self.agent_primary_limit == primary_context_limit
        {
            return Cmd::none();
        }
        self.current_agent = agent_name.to_string();
        self.agent_model = model_id.to_string();
        self.agent_description = description.to_string();
        self.agent_compaction_model = compaction_model.to_string();
        self.agent_primary_limit = primary_context_limit;

        for agent in &mut self.available_agents {
            if agent.name == agent_name && !model_id.is_empty() {
                if let Some((provider, model_name)) = model_id.split_once('/') {
                    agent.provider = provider.to_string();
                    agent.model = model_name.to_string();
                } else {
                    agent.model = model_id.to_string();
                }
                break;
            }
        }
        self.invalidate_cache();
        Cmd::none()
    }

    fn update_context_limit(&mut self, agent: &str, limit: i64) {
        let id = self.active_session_id();
        let active_agent = if !self.working_agent.is_empty() {
            self.working_agent.as_str()
        } else if let Some(last) = self.session_stack.last() {
            last.agent.as_str()
        } else {
            ""
        };
        if !active_agent.is_empty() && agent != active_agent {
            return;
        }
        if let Some(usage) = self.session_usage.get_mut(&id) {
            if (!usage.restored || usage.usage.context_length > 0)
                && usage.usage.context_limit != limit
            {
                usage.usage.context_limit = limit;
                usage.restored = false;
                self.invalidate_cache();
            }
        }
        let (mut agent_usage, ok) = self.session_state.agent_usage(agent);
        if ok && agent_usage.context_limit != limit {
            agent_usage.context_limit = limit;
            self.session_state.set_agent_usage("", agent, agent_usage);
            self.invalidate_cache();
        }
    }

    pub fn set_team_info(&mut self, available_agents: Vec<AgentDetails>) {
        self.available_agents = available_agents;
        self.invalidate_cache();
    }

    pub fn set_agent_switching(
        &mut self,
        switching: bool,
        from_agent: &str,
        to_agent: &str,
    ) -> AgentSwitchResult {
        if self.stream_cancelled {
            return AgentSwitchResult::default();
        }
        let prev = self.visible_transfer();
        if switching {
            let gen = TRANSFER_GEN_COUNTER.fetch_add(1, Ordering::Relaxed);
            self.agent_transfers.push(AgentTransfer {
                from: from_agent.to_string(),
                to: to_agent.to_string(),
                gen,
                min_elapsed: false,
                activity: false,
                acked: false,
            });
            self.agent_return = None;
            return AgentSwitchResult {
                cmd: self.resync_transfer_presentation(prev.as_ref()),
                timers: vec![
                    transfer_timer(TRANSFER_MIN_VISIBLE, gen, TransferTimerKind::Min),
                    transfer_timer(TRANSFER_MAX_VISIBLE, gen, TransferTimerKind::Max),
                ],
                accepted: true,
            };
        }
        if self.agent_transfers.is_empty() {
            return AgentSwitchResult::default();
        }
        if from_agent.is_empty() && to_agent.is_empty() {
            self.agent_transfers.pop();
            return AgentSwitchResult {
                cmd: self.resync_transfer_presentation(prev.as_ref()),
                timers: Vec::new(),
                accepted: false,
            };
        }
        let Some(idx) = self
            .agent_transfers
            .iter()
            .rposition(|h| h.from == to_agent && h.to == from_agent)
        else {
            return AgentSwitchResult::default();
        };
        self.agent_transfers.remove(idx);
        let gen = TRANSFER_GEN_COUNTER.fetch_add(1, Ordering::Relaxed);
        self.agent_return = Some(AgentReturnState {
            from: from_agent.to_string(),
            to: to_agent.to_string(),
            gen,
        });
        AgentSwitchResult {
            cmd: self.resync_transfer_presentation(prev.as_ref()),
            timers: vec![transfer_timer(
                TRANSFER_RETURN_VISIBLE,
                gen,
                TransferTimerKind::Return,
            )],
            accepted: true,
        }
    }

    pub fn set_agent_activity(&mut self, agent_name: &str) -> Cmd {
        if agent_name.is_empty() {
            return Cmd::none();
        }
        let prev = self.visible_transfer();
        for hop in self.agent_transfers.iter_mut().rev() {
            if hop.to != agent_name || hop.acked {
                continue;
            }
            hop.activity = true;
            if !hop.min_elapsed {
                return Cmd::none();
            }
            hop.acked = true;
            return self.resync_transfer_presentation(prev.as_ref());
        }
        Cmd::none()
    }

    fn handle_transfer_timer(&mut self, msg: TransferTimerMsg) -> Cmd {
        if msg.kind == TransferTimerKind::Return {
            if self.agent_return.as_ref().map_or(true, |r| r.gen != msg.gen) {
                return Cmd::none();
            }
            let prev = self.visible_transfer();
            self.agent_return = None;
            return self.resync_transfer_presentation(prev.as_ref());
        }
        let prev = self.visible_transfer();
        for hop in &mut self.agent_transfers {
            if hop.gen != msg.gen {
                continue;
            }
            if msg.kind == TransferTimerKind::Min {
                hop.min_elapsed = true;
                if !hop.activity {
                    return Cmd::none();
                }
            }
            if hop.acked {
                return Cmd::none();
            }
            hop.acked = true;
            return self.resync_transfer_presentation(prev.as_ref());
        }
        Cmd::none()
    }

    fn visible_transfer(&self) -> Option<TransferPresentation> {
        if let Some(r) = &self.agent_return {
            return Some(TransferPresentation {
                from: r.from.clone(),
                to: r.to.clone(),
                title: TRANSFER_RETURN_BOX_TITLE,
                gen: r.gen,
            });
        }
        self.agent_transfers
            .iter()
            .rev()
            .find(|h| !h.acked)
            .map(|hop| TransferPresentation {
                from: hop.from.clone(),
                to: hop.to.clone(),
                title: TRANSFER_BOX_TITLE,
                gen: hop.gen,
            })
    }

    fn resync_transfer_presentation(&mut self, prev: Option<&TransferPresentation>) -> Cmd {
        self.invalidate_cache();
        let Some(cur) = self.visible_transfer() else {
            self.transfer_started_at = Duration::ZERO;
            self.transfer_animation.stop();
            return Cmd::none();
        };
        if prev != Some(&cur) {
            self.transfer_started_at = self.ar.now();
        }
        self.transfer_animation.start()
    }

    fn delegation_in_flight(&self) -> bool {
        !self.agent_transfers.is_empty() || self.agent_return.is_some()
    }

    fn clear_transfer_presentation(&mut self) {
        self.agent_transfers.clear();
        self.agent_return = None;
        self.transfer_animation.stop();
        self.transfer_started_at = Duration::ZERO;
    }

    pub fn set_toolset_info(&mut self, available_tools: usize, loading: bool) {
        self.available_tools = available_tools;
        self.tools_loading = loading;
        self.invalidate_cache();
    }

    pub fn set_skills_info(&mut self, available_skills: usize) {
        self.available_skills = available_skills;
        self.invalidate_cache();
    }

    pub fn set_session_starred(&mut self, starred: bool) {
        self.session_starred = starred;
        self.invalidate_cache();
    }

    pub fn set_queued_messages(&mut self, queued: Vec<String>) {
        self.queued_messages = queued;
        self.invalidate_cache();
    }

    pub fn set_section_visibility(&mut self, v: SectionVisibility) {
        if self.section_visibility == v {
            return;
        }
        self.section_visibility = v;
        self.invalidate_cache();
    }

    pub fn set_section_gap(&mut self, lines: usize) {
        if self.section_gap == lines {
            return;
        }
        self.section_gap = lines;
        self.invalidate_cache();
    }

    pub fn set_agent_info_mode(&mut self, mode: AgentInfoMode) {
        if self.agent_info_mode == mode {
            return;
        }
        self.agent_info_mode = mode;
        self.invalidate_cache();
    }

    pub fn set_active_agents_only(&mut self, enabled: bool) {
        if self.active_agents_only == enabled {
            return;
        }
        self.active_agents_only = enabled;
        self.invalidate_cache();
    }

    pub fn set_title_regenerating(&mut self, regenerating: bool) -> Cmd {
        self.title_regenerating = regenerating;
        self.invalidate_cache();
        if regenerating {
            self.start_spinner()
        } else {
            self.stop_spinner();
            Cmd::none()
        }
    }

    pub fn scrollbar_opacity(&self) -> f64 {
        self.scrollview.scrollbar_opacity()
    }

    pub fn set_scrollbar_pointer(&mut self, x: i32, y: i32) -> Cmd {
        if self.mode == Mode::Vertical {
            self.scrollview.set_scrollbar_pointer(x, y)
        } else {
            Cmd::none()
        }
    }

    pub fn clear_scrollbar_pointer(&mut self) {
        self.scrollview.clear_scrollbar_pointer();
    }

    pub fn is_scrollbar_dragging(&self) -> bool {
        self.scrollview.is_dragging()
    }

    pub fn working_directory(&self) -> &str {
        &self.working_directory
    }

    pub fn handle_click(&mut self, x: i32, y: i32) -> bool {
        self.handle_click_type(x, y).0 != ClickResult::None
    }

    pub fn handle_click_type(&mut self, x: i32, y: i32) -> (ClickResult, String) {
        let adjusted_x = x - self.layout_cfg.padding_left as i32;
        if adjusted_x < 0 {
            return (ClickResult::None, String::new());
        }
        let adj_x = adjusted_x as usize;

        let segment_click = |seg_width: usize, offset: usize| -> ClickResult {
            if offset < seg_width {
                ClickResult::UsageContext
            } else {
                ClickResult::Usage
            }
        };

        if self.mode == Mode::Collapsed {
            let title_lines = self.title_line_count() as i32;
            if y >= 0 && y < title_lines {
                if y == 0 && self.session_has_content && adj_x <= STAR_CLICK_WIDTH {
                    return (ClickResult::Star, String::new());
                }
                if self.title_generated && !self.editing_title {
                    return (ClickResult::Title, String::new());
                }
            }

            let vm = self.compute_collapsed_view_model(self.content_width(false));
            if !vm.plans_summary.is_empty() && adj_x < vm.content_width {
                let lc = vm.line_count() as i32;
                let start = lc - 1 - lines_needed(lipgloss::width(&vm.plans_summary), vm.content_width) as i32;
                if y >= start && y < lc - 1 {
                    return (ClickResult::PlanBrowser, String::new());
                }
            }
            let wd_start_y = vm.title_section_lines() as i32;
            let wd_lines = lines_needed(lipgloss::width(&vm.working_dir), vm.content_width) as i32;

            if !vm.usage_summary.is_empty() {
                let usage_width = lipgloss::width(&vm.usage_summary);
                if !vm.working_dir.is_empty() && vm.wd_and_usage_on_one_line {
                    if y == wd_start_y && adj_x >= vm.content_width.saturating_sub(usage_width) {
                        let off = adj_x - vm.content_width.saturating_sub(usage_width);
                        return (segment_click(self.usage_context_seg_width, off), String::new());
                    }
                } else {
                    let mut usage_start_y = wd_start_y;
                    if !vm.working_dir.is_empty() {
                        usage_start_y += wd_lines;
                    }
                    let u_lines = lines_needed(usage_width, vm.content_width) as i32;
                    if y >= usage_start_y && y < usage_start_y + u_lines {
                        let off = (y - usage_start_y) as usize * vm.content_width + adj_x;
                        return (segment_click(self.usage_context_seg_width, off), String::new());
                    }
                }
            }

            if !self.working_directory.is_empty()
                && !self.section_visibility.hide_session_path
                && y >= wd_start_y
                && y < wd_start_y + wd_lines
            {
                return (ClickResult::WorkingDir, String::new());
            }
            return (ClickResult::None, String::new());
        }

        let scroll_offset = self.scrollview.scroll_offset() as i32;
        let content_y = y + scroll_offset;
        let title_lines = self.title_line_count() as i32;

        if self.cached_needs_scrollbar && adj_x >= self.content_width(true) {
            return (ClickResult::None, String::new());
        }

        if content_y >= VERTICAL_STAR_Y && content_y < VERTICAL_STAR_Y + title_lines {
            if content_y == VERTICAL_STAR_Y && self.session_has_content && adj_x <= STAR_CLICK_WIDTH
            {
                return (ClickResult::Star, String::new());
            }
            if self.title_generated && !self.editing_title {
                return (ClickResult::Title, String::new());
            }
        }

        if !self.working_directory.is_empty()
            && !self.section_visibility.hide_session_path
            && content_y == VERTICAL_STAR_Y + title_lines + 1
        {
            return (ClickResult::WorkingDir, String::new());
        }

        if content_y == self.usage_reading_line {
            return (segment_click(self.usage_context_seg_width, adj_x), String::new());
        }
        if self.usage_reading_line >= 0
            && content_y > self.usage_reading_line
            && content_y < self.usage_section_end
        {
            return (ClickResult::Usage, String::new());
        }

        if let Some(agent_name) = self.agent_click_zones.get(&content_y) {
            return (ClickResult::Agent, agent_name.clone());
        }
        if self.section_visibility.show_plans {
            if let Some(zone) = self.plan_click_zones.get(&content_y) {
                return (zone.kind, zone.name.clone());
            }
        }

        (ClickResult::None, String::new())
    }

    fn title_line_count(&self) -> usize {
        if !self.title_generated || self.session_title.is_empty() {
            return 1;
        }
        let content_width = self.content_width(false);
        if content_width == 0 {
            return 1;
        }
        let star_width = lipgloss::width(&self.star_indicator());
        let title_width = lipgloss::width(&self.session_title);
        (star_width + title_width).div_ceil(content_width).max(1)
    }

    pub fn load_from_session(&mut self, sess: &Session) {
        self.session_usage.clear();
        if self.root_session_id != sess.id {
            self.background_agents.clear();
        }
        self.session_state.seed_restored_costs(Some(sess));
        let total_cost = sess.total_cost();

        if sess.input_tokens > 0 || sess.output_tokens > 0 || total_cost > 0.0 {
            self.session_usage.insert(
                sess.id.clone(),
                SessionUsage {
                    restored: true,
                    usage: Usage {
                        input_tokens: sess.input_tokens,
                        output_tokens: sess.output_tokens,
                        context_length: sess.input_tokens + sess.output_tokens,
                        cost: total_cost,
                        ..Default::default()
                    },
                },
            );
        }

        self.root_session_id = sess.id.clone();
        self.session_stack.clear();
        self.clear_transfer_presentation();

        self.title_order = TitleOrder::default();
        self.pending_title_edit = None;
        let ts = sess.title_state();
        if !ts.title.is_empty() {
            self.session_title = ts.title.clone();
            self.title_generated = true;
            self.title_order = TitleOrder {
                version: ts.version,
                source: ts.source,
                title: ts.title,
            };
        }

        self.session_starred = sess.starred;

        if !sess.working_dir.is_empty() {
            self.working_directory = pathx::shorten_home(&sess.working_dir);
            if TEST_DIR_OVERRIDE.read().unwrap().is_none() {
                self.git_branch_name = gitbranch::current(&sess.working_dir);
            }
        }

        self.session_has_content =
            !sess.messages.is_empty() || sess.input_tokens > 0 || sess.output_tokens > 0;
        self.todo_comp.load_from_session(sess);
        self.invalidate_cache();
    }

    pub fn reset_stream_tracking(&mut self) {
        if self.session_stack.is_empty()
            && self.agent_transfers.is_empty()
            && self.agent_return.is_none()
        {
            return;
        }
        self.session_stack.clear();
        self.clear_transfer_presentation();
        self.invalidate_cache();
    }

    fn active_session_id(&self) -> String {
        if let Some(last) = self.session_stack.last() {
            last.session_id.clone()
        } else {
            self.root_session_id.clone()
        }
    }

    fn active_session_usage(&self) -> Option<&SessionUsage> {
        let id = self.active_session_id();
        if !id.is_empty() {
            return self.session_usage.get(&id);
        }
        if self.session_usage.len() == 1 {
            return self.session_usage.values().next();
        }
        None
    }

    fn active_session_tokens(&self) -> (i64, bool) {
        match self.active_session_usage() {
            Some(u) => (u.usage.input_tokens + u.usage.output_tokens, true),
            None => (0, false),
        }
    }

    pub fn active_context_usage(&self) -> (i64, i64, bool) {
        if let Some(u) = self.active_session_usage() {
            if !u.restored {
                return (
                    u.usage.context_length,
                    u.usage.context_limit,
                    u.usage.context_length > 0 || u.usage.context_limit > 0,
                );
            }
        }
        (0, 0, false)
    }

    fn context_percent(&self) -> String {
        let (used, limit, _) = self.active_context_usage();
        styles::context_percent(used, limit)
    }

    fn agent_context_percent(&self, agent_name: &str) -> String {
        let (u, ok) = self.session_state.agent_usage(agent_name);
        if ok {
            styles::context_percent(u.context_length, u.context_limit)
        } else {
            String::new()
        }
    }

    fn agent_context_gauge_level(&self, agent_name: &str) -> ContextGaugeLevel {
        let (u, ok) = self.session_state.agent_usage(agent_name);
        if ok {
            usage_gauge_level(&u)
        } else {
            ContextGaugeLevel::Normal
        }
    }

    fn working_dir_with_branch(&self) -> String {
        if self.working_directory.is_empty() {
            return String::new();
        }
        let mut result = self.working_directory.clone();
        if !self.git_branch_name.is_empty() {
            let st = styles::current();
            result.push_str(&st.muted_style.render(&format!(" ({})", self.git_branch_name)));
        }
        result
    }

    fn working_dir_line(&self) -> String {
        if self.working_directory.is_empty() || self.section_visibility.hide_session_path {
            return String::new();
        }
        let st = styles::current();
        format!(
            "{}{}",
            st.tab_accent_style.render("█"),
            st.tab_primary_style
                .render(&format!(" {}", self.working_dir_with_branch()))
        )
    }

    pub fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            self.scrollview.update_scrollbar_animation(tick);
        }
        if let Some(m) = msg.downcast_ref::<PlanSidebarDataMsg>() {
            self.set_plans(m.clone());
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(m.width, m.height);
        }
        if msg.downcast_ref::<MouseClickMsg>().is_some()
            || msg.downcast_ref::<MouseMotionMsg>().is_some()
            || msg.downcast_ref::<MouseReleaseMsg>().is_some()
            || msg.downcast_ref::<WheelCoalescedMsg>().is_some()
        {
            if self.mode == Mode::Vertical {
                let before_offset = self.scrollview.scroll_offset();
                let before_dragging = self.scrollview.is_dragging();
                let (_, cmd) = self.scrollview.update(&msg);
                if self.scrollview.scroll_offset() != before_offset
                    || self.scrollview.is_dragging() != before_dragging
                {
                    *self.visual_generation.lock().unwrap() += 1;
                }
                return cmd;
            }
            return Cmd::none();
        }
        if let Some(t) = msg.downcast_ref::<TransferTimerMsg>() {
            return self.handle_transfer_timer(*t);
        }
        if msg.downcast_ref::<StreamCancelledMsg>().is_some() {
            self.stream_cancelled = true;
            self.working_agent.clear();
            self.session_stack.clear();
            self.clear_transfer_presentation();
            self.tools_loading = false;
            self.title_regenerating = false;
            self.compacting = false;
            if self.spinner_active {
                self.spinner_active = false;
                self.spinner.stop();
            }
            for state in self.rag_indexing.values_mut() {
                state.spinner.stop();
            }
            self.rag_indexing.clear();
            self.invalidate_cache();
            return Cmd::none();
        }
        if msg.downcast_ref::<SessionToggleChangedMsg>().is_some() {
            self.invalidate_cache();
            return Cmd::none();
        }
        if msg.downcast_ref::<ThemeChangedMsg>().is_some() {
            self.todo_comp.invalidate_cache();
            self.invalidate_cache();
            return Cmd::none();
        }

        if let Some(ev) = msg.downcast_ref::<Event>() {
            return self.handle_runtime_event(ev);
        }

        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            let mut needs_invalidate = false;
            if self.transfer_animation.is_active() {
                let (before, after) = tick.elapsed_bounds();
                if self.transfer_phase_at(before) != self.transfer_phase_at(after) {
                    needs_invalidate = true;
                    tick.mark_dirty();
                }
            }
            if (self.tools_loading || !self.working_agent.is_empty() || self.title_regenerating)
                && self.spinner.update_tick(tick)
            {
                needs_invalidate = true;
            }
            for state in self.rag_indexing.values_mut() {
                if state.spinner.update_tick(tick) {
                    needs_invalidate = true;
                }
            }
            if needs_invalidate {
                self.invalidate_animation();
            }
        }
        Cmd::none()
    }

    fn handle_runtime_event(&mut self, ev: &Event) -> Cmd {
        match ev {
            Event::BackgroundAgentStatus {
                ctx,
                session_id,
                running,
            } => {
                if session_id.is_empty() {
                    return Cmd::none();
                }
                if *running {
                    self.background_agents
                        .insert(session_id.clone(), ctx.agent_name.clone());
                } else {
                    self.background_agents.remove(session_id);
                }
                self.invalidate_cache();
                Cmd::none()
            }
            Event::TokenUsage {
                ctx,
                session_id,
                usage,
                ..
            } => {
                self.set_token_usage(session_id, &ctx.agent_name, usage);
                Cmd::none()
            }
            Event::BudgetUsage { budgets, .. } => {
                self.budget_usage = budgets
                    .iter()
                    .filter_map(|v| serde_json::from_value::<BudgetStatus>(v.clone()).ok())
                    .collect();
                Cmd::none()
            }
            Event::SessionCompaction {
                session_id, status, ..
            } => {
                let active = self.active_session_id();
                if !active.is_empty() && !session_id.is_empty() && session_id != &active {
                    return Cmd::none();
                }
                self.compacting = status == "started";
                self.invalidate_cache();
                if self.compacting {
                    self.start_spinner()
                } else {
                    self.stop_spinner();
                    Cmd::none()
                }
            }
            Event::RagIndexingStarted {
                rag_name,
                strategy_name,
                ..
            } => {
                if self.stream_cancelled {
                    return Cmd::none();
                }
                let key = format!("{rag_name}/{strategy_name}");
                let mut sp = self.spinner.reset();
                let cmd = sp.init();
                self.rag_indexing.insert(
                    key,
                    RagIndexingState {
                        current: 0,
                        total: 0,
                        spinner: sp,
                    },
                );
                self.invalidate_cache();
                cmd
            }
            Event::RagIndexingProgress {
                rag_name,
                strategy_name,
                current,
                total,
                ..
            } => {
                let key = format!("{rag_name}/{strategy_name}");
                if let Some(st) = self.rag_indexing.get_mut(&key) {
                    st.current = *current;
                    st.total = *total;
                    self.invalidate_cache();
                }
                Cmd::none()
            }
            Event::RagIndexingCompleted {
                rag_name,
                strategy_name,
                ..
            } => {
                let key = format!("{rag_name}/{strategy_name}");
                if let Some(st) = self.rag_indexing.remove(&key) {
                    st.spinner.stop();
                    self.invalidate_cache();
                }
                Cmd::none()
            }
            Event::ToolCall { ctx, .. } => {
                if !ctx.agent_name.is_empty() {
                    self.working_agent = ctx.agent_name.clone();
                    self.invalidate_cache();
                }
                let act_cmd = self.set_agent_activity(&ctx.agent_name);
                let sp_cmd = self.start_spinner();
                tea::batch(vec![sp_cmd, act_cmd])
            }
            Event::ToolCallResponse { ctx, .. } => {
                if !ctx.agent_name.is_empty() {
                    self.working_agent = ctx.agent_name.clone();
                    self.invalidate_cache();
                }
                self.start_spinner()
            }
            Event::SessionTitle {
                title,
                version,
                source,
                ..
            } => {
                let src = match source.as_str() {
                    "auto" => TitleSource::Auto,
                    "manual" => TitleSource::Manual,
                    _ => TitleSource::Unset,
                };
                if !title.is_empty() && !self.title_order.accept(title, *version, src) {
                    if let Some(pending) = &mut self.pending_title_edit {
                        if pending.confirmed_order.accept(title, *version, src) {
                            pending.confirmed_title = title.clone();
                            pending.confirmed_generated = true;
                            if self.title_regenerating {
                                self.title_regenerating = false;
                                self.stop_spinner();
                                self.invalidate_cache();
                            }
                        }
                    }
                    return Cmd::none();
                }
                if self.title_regenerating {
                    self.title_regenerating = false;
                    self.stop_spinner();
                }
                if !title.is_empty() {
                    self.session_title = title.clone();
                    self.title_generated = true;
                    self.pending_title_edit = None;
                }
                self.invalidate_cache();
                Cmd::none()
            }
            Event::StreamStarted { ctx, session_id } => {
                self.stream_cancelled = false;
                self.working_agent = ctx.agent_name.clone();
                let is_root = self.session_stack.is_empty();
                if is_root && !session_id.is_empty() {
                    self.root_session_id = session_id.clone();
                }
                let sid = if session_id.is_empty() {
                    self.active_session_id()
                } else {
                    session_id.clone()
                };
                self.session_stack.push(StreamIdentity {
                    session_id: sid,
                    agent: ctx.agent_name.clone(),
                });
                if is_root && !self.title_generated {
                    self.title_regenerating = true;
                }
                self.invalidate_cache();
                self.start_spinner()
            }
            Event::SessionRecovered { .. } => {
                self.working_agent.clear();
                self.session_stack.clear();
                self.clear_transfer_presentation();
                self.compacting = false;
                self.invalidate_cache();
                self.stop_spinner();
                Cmd::none()
            }
            Event::StreamStopped { .. } => {
                self.working_agent.clear();
                self.session_stack.pop();
                if self.session_stack.is_empty() {
                    self.clear_transfer_presentation();
                }
                self.invalidate_cache();
                self.stop_spinner();
                Cmd::none()
            }
            Event::AgentInfo {
                ctx,
                model,
                description,
                context_limit,
                session_id,
                ..
            } => {
                if !session_id.is_empty()
                    && session_id == &self.active_session_id()
                    && !self.working_agent.is_empty()
                    && ctx.agent_name != self.working_agent
                {
                    self.working_agent = ctx.agent_name.clone();
                    self.invalidate_cache();
                }
                self.set_agent_info(&ctx.agent_name, model, description, *context_limit, "", 0)
            }
            Event::TeamInfo {
                available_agents, ..
            } => {
                self.set_team_info(available_agents.clone());
                Cmd::none()
            }
            Event::AgentSwitching {
                switching,
                from_agent,
                to_agent,
                ..
            } => {
                let res = self.set_agent_switching(*switching, from_agent, to_agent);
                let mut cmds = vec![res.cmd];
                for t in res.timers {
                    cmds.push(t.cmd());
                }
                tea::batch(cmds)
            }
            Event::ToolsetInfo {
                available_tools,
                loading,
                ..
            } => {
                if self.stream_cancelled && *loading {
                    return Cmd::none();
                }
                self.set_toolset_info(*available_tools, *loading);
                if *loading {
                    self.start_spinner()
                } else {
                    self.stop_spinner();
                    Cmd::none()
                }
            }
            _ => Cmd::none(),
        }
    }

    pub fn visual_generation(&self) -> u64 {
        *self.visual_generation.lock().unwrap()
    }

    pub fn view(&mut self) -> String {
        let mut content = if self.mode == Mode::Vertical {
            self.vertical_view()
        } else {
            self.collapsed_view()
        };

        if self.layout_cfg.padding_left > 0 || self.layout_cfg.padding_right > 0 {
            let left_pad = " ".repeat(self.layout_cfg.padding_left);
            let right_pad = " ".repeat(self.layout_cfg.padding_right);
            content = content
                .split('\n')
                .map(|line| format!("{left_pad}{line}{right_pad}"))
                .collect::<Vec<_>>()
                .join("\n");
        }
        content
    }

    fn star_indicator(&self) -> String {
        if !self.session_has_content {
            return String::new();
        }
        styles::current().star_indicator(self.session_starred)
    }

    fn compute_collapsed_view_model(&mut self, content_width: usize) -> CollapsedViewModel {
        let st = styles::current();
        let star = self.star_indicator();

        let title_with_star = if self.editing_title {
            format!("{star}{}", self.title_input.view())
        } else if self.title_regenerating {
            format!(
                "{star}{}{}",
                self.spinner.view(),
                st.muted_style.render(" Generating title…")
            )
        } else {
            format!("{star}{}", self.session_title)
        };

        let info_line = lipgloss::wrap(&self.collapsed_info_line(content_width), content_width, "");
        let plans_summary = toolcommon::truncate_text(&self.plans_summary(), content_width as isize);
        let usage_summary = if self.section_visibility.hide_usage {
            String::new()
        } else {
            self.token_usage_summary()
        };

        let mut vm = CollapsedViewModel {
            title_with_star,
            working_indicator: self.working_indicator_collapsed(),
            working_dir: self.working_dir_line(),
            usage_summary,
            info_line,
            plans_summary,
            title_and_indicator_on_one_line: false,
            wd_and_usage_on_one_line: false,
            content_width,
        };

        let title_w = lipgloss::width(&vm.title_with_star);
        let wi_w = lipgloss::width(&vm.working_indicator);
        let wd_w = lipgloss::width(&vm.working_dir);
        let usage_w = lipgloss::width(&vm.usage_summary);

        vm.title_and_indicator_on_one_line = self.editing_title
            || (vm.working_indicator.is_empty() && title_w <= content_width)
            || (!vm.working_indicator.is_empty() && title_w + MIN_GAP + wi_w <= content_width);
        vm.wd_and_usage_on_one_line = wd_w + MIN_GAP + usage_w <= content_width;
        vm
    }

    pub fn collapsed_height(&mut self, outer_width: usize) -> usize {
        let cw = outer_width
            .saturating_sub(self.layout_cfg.padding_left + self.layout_cfg.padding_right)
            .max(1);
        self.compute_collapsed_view_model(cw).line_count()
    }

    fn collapsed_info_line(&mut self, content_width: usize) -> String {
        let mut parts = Vec::new();
        let mut push_part = |s: String| {
            if !s.is_empty() {
                parts.push(s);
            }
        };

        if !self.section_visibility.hide_agents {
            push_part(self.background_agents_summary());
            push_part(self.agent_summary_collapsed());
            push_part(self.transfer_summary_collapsed(content_width));
        }
        if !self.section_visibility.hide_tools {
            push_part(self.tools_summary_collapsed());
        }
        if !self.section_visibility.hide_todos {
            push_part(self.todos_summary_collapsed());
        }

        let st = styles::current();
        parts.join(&st.muted_style.render(" · "))
    }

    fn background_agents_summary(&self) -> String {
        if self.background_agents.is_empty() {
            return String::new();
        }
        styles::current().active_style.render(&format!(
            "Background: {} running",
            self.background_agents.len()
        ))
    }

    fn agent_summary_collapsed(&self) -> String {
        let name = self.session_state.current_agent_name();
        if name.is_empty() {
            return String::new();
        }
        let st = styles::current();
        let mut out = styles::agent_accent_style_for(&name).render(&format!("▶ {name}"));
        if !self.agent_model.is_empty() {
            out.push_str(&st.muted_style.render(&format!(" {}", self.agent_model)));
        }
        for entry in self.roster_agents() {
            if entry.agent.name == name {
                continue;
            }
            out.push_str(&st.muted_style.render(" · "));
            out.push_str(
                &styles::agent_accent_style_for(&entry.agent.name).render(&entry.agent.name),
            );
        }
        out
    }

    fn transfer_summary_collapsed(&self, content_width: usize) -> String {
        let Some(pres) = self.visible_transfer() else {
            return String::new();
        };
        let title = format!("{} ", pres.title);
        let title_w = lipgloss::width(&title);
        if content_width < title_w + TRANSFER_RAIL_CELLS + 1 {
            return self.transfer_relation_line(&pres, content_width);
        }
        let st = styles::current();
        format!(
            "{}{}",
            st.muted_style.render(&title),
            self.transfer_relation_line(&pres, content_width - title_w)
        )
    }

    fn tools_summary_collapsed(&mut self) -> String {
        let st = styles::current();
        if self.tools_loading {
            return format!(
                "{}{}",
                self.spinner.view(),
                st.tab_primary_style.render(" loading tools…")
            );
        }
        let mut parts = Vec::new();
        if self.available_tools > 0 {
            let label = if self.available_tools == 1 {
                "tool"
            } else {
                "tools"
            };
            parts.push(format!("{} {label}", self.available_tools));
        }
        if self.available_skills > 0 {
            let label = if self.available_skills == 1 {
                "skill"
            } else {
                "skills"
            };
            parts.push(format!("{} {label}", self.available_skills));
        }
        if parts.is_empty() {
            return String::new();
        }
        format!(
            "{}{}",
            st.tab_accent_style.render("█"),
            st.tab_primary_style
                .render(&format!(" {}", parts.join(", ")))
        )
    }

    fn todos_summary_collapsed(&self) -> String {
        let (completed, total) = self.todo_comp.counts();
        if total == 0 {
            return String::new();
        }
        let st = styles::current();
        let icon = if completed == total {
            st.completed_style.render("✓")
        } else if completed == 0 {
            st.to_be_done_style.render("◯")
        } else {
            st.in_progress_style.render("◔")
        };
        format!(
            "{icon}{}",
            st.tab_primary_style
                .render(&format!(" {completed}/{total} todos"))
        )
    }

    fn collapsed_view(&mut self) -> String {
        let cw = self.content_width(false);
        let vm = self.compute_collapsed_view_model(cw);
        render_collapsed_view(&vm)
    }

    fn vertical_view(&mut self) -> String {
        let content_width_no_scroll = self.content_width(false);
        let cache_dirty = *self.cache_dirty.lock().unwrap();
        let layout_dirty = *self.layout_dirty.lock().unwrap();

        if !cache_dirty && !self.cached_lines.is_empty() && self.cached_width == content_width_no_scroll
        {
            return self.render_from_cache();
        }

        if !layout_dirty
            && !self.cached_lines.is_empty()
            && self.cached_width == content_width_no_scroll
        {
            let width = if self.cached_needs_scrollbar {
                self.content_width(true)
            } else {
                content_width_no_scroll
            };
            self.cached_lines = self.render_sections(width);
            *self.cache_dirty.lock().unwrap() = false;
            return self.render_from_cache();
        }

        let mut lines = self.render_sections(content_width_no_scroll);
        let needs_scrollbar = lines.len() > self.height;
        if needs_scrollbar {
            let cw_scroll = self.content_width(true);
            lines = self.render_sections(cw_scroll);
        }

        self.cached_lines = lines;
        self.cached_width = content_width_no_scroll;
        self.cached_needs_scrollbar = needs_scrollbar;
        *self.cache_dirty.lock().unwrap() = false;
        *self.layout_dirty.lock().unwrap() = false;

        self.render_from_cache()
    }

    fn render_from_cache(&mut self) -> String {
        let mut region_width = self.content_width(self.cached_needs_scrollbar);
        if self.cached_needs_scrollbar {
            region_width += self.layout_cfg.scrollbar_gap + scrollbar::WIDTH;
        }
        self.scrollview.set_size(region_width, self.height);
        self.scrollview
            .set_content(self.cached_lines.clone(), self.cached_lines.len());
        self.scrollview.view()
    }

    fn render_sections(&mut self, content_width: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        const TAB_HEADER_LINES: usize = 2;

        let section_gap = self.section_gap;
        let append_section = |lines: &mut Vec<String>, section: &str| -> usize {
            if section.is_empty() {
                return lines.len();
            }
            if !lines.is_empty() {
                lines.extend(std::iter::repeat(String::new()).take(section_gap));
            }
            let start = lines.len();
            lines.extend(section.split('\n').map(String::from));
            start
        };

        let sess_sec = self.session_info(content_width);
        append_section(&mut lines, &sess_sec);

        self.usage_reading_line = -1;
        self.usage_section_end = -1;
        if !self.section_visibility.hide_usage {
            let usage_sec = self.token_usage(content_width);
            let section_start = append_section(&mut lines, &usage_sec);
            self.usage_reading_line = (section_start + TAB_HEADER_LINES) as i32;
            self.usage_section_end = lines.len() as i32;
        }

        let queue_sec = self.queue_section(content_width);
        append_section(&mut lines, &queue_sec);

        let mut agent_section_start = lines.len();
        if self.section_visibility.hide_agents {
            self.agent_line_owners.clear();
        } else {
            let agent_sec = self.agent_info(content_width);
            agent_section_start = append_section(&mut lines, &agent_sec);
        }
        self.build_agent_click_zones(agent_section_start);

        if !self.section_visibility.hide_tools {
            let tool_sec = self.toolset_info(content_width);
            append_section(&mut lines, &tool_sec);
        }

        if !self.section_visibility.hide_todos {
            self.todo_comp.set_size(content_width);
            let todo_sec = self.todo_comp.render();
            append_section(&mut lines, &todo_sec);
        }

        self.plan_click_zones.clear();
        if self.section_visibility.show_plans {
            let (section, zones) = self.plans_section(content_width);
            let start = append_section(&mut lines, &section);
            for (i, zone) in zones.into_iter().enumerate() {
                if zone.kind != ClickResult::None {
                    self.plan_click_zones
                        .insert((start + TAB_HEADER_LINES + i) as i32, zone);
                }
            }
        }

        lines
    }

    fn grouped_rag_indexing(&self) -> (Vec<String>, RagGroupMap<'_>) {
        let mut groups: RagGroupMap<'_> = BTreeMap::new();
        for (key, state) in &self.rag_indexing {
            if let Some((rag, strat)) = key.split_once('/') {
                groups.entry(rag.to_string()).or_default().push((strat, state));
            }
        }
        for list in groups.values_mut() {
            list.sort_by(|a, b| a.0.cmp(b.0));
        }
        let names = groups.keys().cloned().collect();
        (names, groups)
    }

    fn working_indicator(&self) -> String {
        let st = styles::current();
        let (rag_names, rag_groups) = self.grouped_rag_indexing();
        let mut indicators = Vec::new();
        for rag_name in rag_names {
            let display_rag = rag_name.replace('_', " ");
            let header = format!("Indexing {}", st.bold_style.render(&display_rag));
            indicators.push(st.active_style.render(&header));
            if let Some(strategies) = rag_groups.get(&rag_name) {
                for &(strat_name, state) in strategies {
                    let display_strat = strat_name.replace('-', " ");
                    let progress = format_progress(state);
                    indicators.push(format!(
                        "  {} {}{progress}",
                        state.spinner.clone().view(),
                        st.bold_style.render(&display_strat)
                    ));
                }
            }
        }
        indicators.join("\n")
    }

    fn working_indicator_collapsed(&mut self) -> String {
        let st = styles::current();
        let (rag_names, rag_groups) = self.grouped_rag_indexing();
        let mut labels = Vec::new();
        for rag_name in rag_names {
            let display_rag = rag_name.replace('_', " ");
            labels.push(format!("Indexing {}", st.bold_style.render(&display_rag)));
            if let Some(strategies) = rag_groups.get(&rag_name) {
                for &(strat_name, state) in strategies {
                    let display_strat = strat_name.replace('-', " ");
                    let progress = format_progress(state);
                    labels.push(format!(
                        "  • {}{progress}",
                        st.bold_style.render(&display_strat)
                    ));
                }
            }
        }
        if labels.is_empty() {
            return String::new();
        }
        st.active_style
            .render(&format!("{} {}", self.spinner.view(), labels.join(" | ")))
    }

    fn compute_usage_stats(&self) -> UsageStats {
        let mut total_cost = 0.0;
        let session_count = self.session_usage.len();
        for u in self.session_usage.values() {
            total_cost += u.usage.cost;
        }
        let (tokens, _) = self.active_session_tokens();
        let context_pct = self.context_percent();
        let context_level = match self.active_session_usage() {
            Some(u) => usage_gauge_level(&u.usage),
            None => ContextGaugeLevel::Normal,
        };
        UsageStats {
            tokens,
            context_pct,
            context_level,
            total_cost,
            session_count,
        }
    }

    fn token_usage(&mut self, content_width: usize) -> String {
        let mut body = self.token_usage_line();
        let b = self.budget_line(content_width);
        if !b.is_empty() {
            body.push('\n');
            body.push_str(&b);
        }
        self.render_tab("Token Usage", &body, content_width)
    }

    fn token_usage_line(&mut self) -> String {
        let st = styles::current();
        let s = self.compute_usage_stats();

        let mut line = format!(
            "{}{}",
            st.muted_style.render(&format!("{} ", styles::TOKEN_GLYPH)),
            toolcommon::format_token_count(s.tokens)
        );
        if self.compacting {
            line.push(' ');
            line.push_str(&st.warning_style.render("(compacting…)"));
        } else if !s.context_pct.is_empty() {
            let pct_style = context_gauge_style(&st, s.context_level, st.no_style.clone());
            line.push(' ');
            line.push_str(&pct_style.render(&format!("({})", s.context_pct)));
        }
        if !self.agent_compaction_model.is_empty() {
            line.push(' ');
            line.push_str(&st.warning_style.render("⚠ capped"));
        }
        self.usage_context_seg_width = lipgloss::width(&line);

        line.push(' ');
        line.push_str(
            &st.tab_accent_style
                .render(&toolcommon::format_cost_usd(s.total_cost)),
        );
        if s.session_count > 1 {
            line.push(' ');
            line.push_str(
                &st.muted_style
                    .render(&format!("({} sub-sessions)", s.session_count - 1)),
            );
        }
        line
    }

    fn token_usage_summary(&mut self) -> String {
        self.token_usage_line()
    }

    fn budget_line(&self, content_width: usize) -> String {
        if self.budget_usage.is_empty() {
            return String::new();
        }
        let mut name_width = self
            .budget_usage
            .iter()
            .map(|s| lipgloss::width(&s.name))
            .max()
            .unwrap_or(0);
        let limit = content_width / 3;
        if limit > 0 && name_width > limit {
            name_width = limit;
        }
        let st = styles::current();
        let lines: Vec<String> = self
            .budget_usage
            .iter()
            .filter_map(|s| one_budget_line(&st, s, name_width))
            .collect();
        lines.join("\n")
    }

    fn session_info(&mut self, content_width: usize) -> String {
        let st = styles::current();
        let star = self.star_indicator();
        let title_line = if self.editing_title {
            format!("{star}{}", self.title_input.view())
        } else if self.title_regenerating {
            format!(
                "{star}{}{}",
                self.spinner.view(),
                st.muted_style.render(" Generating title…")
            )
        } else {
            format!("{star}{}", self.session_title)
        };

        let mut lines = vec![title_line];
        let wd = self.working_dir_line();
        if !wd.is_empty() {
            lines.push(String::new());
            lines.push(wd);
        }
        self.render_tab("Session", &lines.join("\n"), content_width)
    }

    fn queue_section(&self, content_width: usize) -> String {
        if self.queued_messages.is_empty() {
            return String::new();
        }
        let st = styles::current();
        let max_msg_width = content_width.saturating_sub(TREE_PREFIX_WIDTH);
        let mut lines = Vec::with_capacity(self.queued_messages.len() + 1);
        for (i, msg) in self.queued_messages.iter().enumerate() {
            let prefix = if i + 1 == self.queued_messages.len() {
                st.muted_style.render("└ ")
            } else {
                st.muted_style.render("├ ")
            };
            let truncated = toolcommon::truncate_text(msg, max_msg_width as isize);
            lines.push(format!("{prefix}{truncated}"));
        }
        lines.push(st.muted_style.render("  Ctrl+X to clear"));
        let title = format!("Queue ({})", self.queued_messages.len());
        self.render_tab(&title, &lines.join("\n"), content_width)
    }

    fn agent_info(&mut self, content_width: usize) -> String {
        let current_agent = self.session_state.current_agent_name();
        if current_agent.is_empty() {
            return String::new();
        }
        let roster = self.roster_agents();
        let mut agent_title = if roster.len() > 1 {
            "Agents".to_string()
        } else {
            "Agent".to_string()
        };
        if self.delegation_in_flight() {
            agent_title.push_str(" ↔");
        }

        let mut body_lines = Vec::new();
        let mut owners = Vec::new();

        if self.agent_info_mode == AgentInfoMode::Detailed {
            let metric_width = content_width.saturating_sub(AGENT_MARKER_WIDTH);
            let narrow = roster.iter().any(|entry| {
                lipgloss::width(&join_segments(&self.metric_segments(&entry.agent, false)))
                    > metric_width
            });
            let name_width = content_width
                .saturating_sub(AGENT_MARKER_WIDTH + MIN_GAP + AGENT_SHORTCUT_WIDTH)
                .max(1);
            for entry in &roster {
                if !body_lines.is_empty() {
                    body_lines.push(String::new());
                    owners.push(String::new());
                }
                let current = entry.agent.name == current_agent;
                for line in self.render_agent_card(
                    &entry.agent,
                    entry.index,
                    content_width,
                    name_width,
                    narrow,
                    current,
                ) {
                    body_lines.push(line);
                    owners.push(entry.agent.name.clone());
                }
            }
        } else {
            let glyph_only = content_width < ROW_GLYPH_ONLY_MIN_WIDTH;
            let badge_width = badge_column_width(&roster, glyph_only);
            let name_width = content_width
                .saturating_sub(
                    AGENT_MARKER_WIDTH + MIN_GAP + badge_width + 1 + AGENT_SHORTCUT_WIDTH,
                )
                .max(1);
            for entry in &roster {
                if !body_lines.is_empty() {
                    body_lines.push(String::new());
                    owners.push(String::new());
                }
                let current = entry.agent.name == current_agent;
                for line in self.render_agent_line(
                    &entry.agent,
                    entry.index,
                    content_width,
                    name_width,
                    badge_width,
                    glyph_only,
                    current,
                ) {
                    body_lines.push(line);
                    owners.push(entry.agent.name.clone());
                }
            }
        }

        if let Some(pres) = self.visible_transfer() {
            body_lines.push(String::new());
            owners.push(String::new());
            for line in self.render_transfer_panel(&pres, content_width) {
                body_lines.push(line);
                owners.push(String::new());
            }
        }
        let summary = self.background_agents_summary();
        if !summary.is_empty() {
            body_lines.push(String::new());
            owners.push(String::new());
            for line in lipgloss::new_style()
                .width(content_width)
                .render(&summary)
                .split('\n')
            {
                body_lines.push(line.to_string());
                owners.push(String::new());
            }
        }

        self.agent_line_owners = owners;
        self.render_tab(&agent_title, &body_lines.join("\n"), content_width)
    }

    fn roster_agents(&self) -> Vec<RosterAgent> {
        self.available_agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| !self.active_agents_only || self.agent_active_in_session(&agent.name))
            .map(|(index, agent)| RosterAgent {
                agent: agent.clone(),
                index,
            })
            .collect()
    }

    fn agent_active_in_session(&self, name: &str) -> bool {
        if name == self.session_state.current_agent_name() || name == self.working_agent {
            return true;
        }
        if self.background_agents.values().any(|a| a == name) {
            return true;
        }
        if self
            .agent_transfers
            .iter()
            .any(|h| h.from == name || h.to == name)
        {
            return true;
        }
        if let Some(r) = &self.agent_return {
            if r.from == name || r.to == name {
                return true;
            }
        }
        self.session_state.agent_usage(name).1
            || self.session_state.agent_cost(name).1
    }

    fn context_segment(&self, agent_name: &str, narrow: bool) -> MetricSegment {
        let st = styles::current();
        let label = if narrow { "Ctx" } else { "Context" };
        let value = self.agent_context_percent(agent_name);
        if value.is_empty() {
            let s = st.muted_style.render(&format!("{label} {METRIC_UNKNOWN}"));
            return MetricSegment {
                full: s.clone(),
                minimal: s,
            };
        }
        let style = context_gauge_style(
            &st,
            self.agent_context_gauge_level(agent_name),
            st.muted_style.clone(),
        );
        let s = format!(
            "{}{}",
            st.muted_style.render(&format!("{label} ")),
            style.render(&value)
        );
        MetricSegment {
            full: s.clone(),
            minimal: s,
        }
    }

    fn cost_segment(&self, agent_name: &str) -> MetricSegment {
        let st = styles::current();
        let (cost, ok) = self.session_state.agent_cost(agent_name);
        let value = if ok {
            toolcommon::format_cost_precise(cost)
        } else {
            METRIC_UNKNOWN.to_string()
        };
        let s = st.muted_style.render(&format!("Cost {value}"));
        MetricSegment {
            full: s.clone(),
            minimal: s,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_agent_line(
        &self,
        agent: &AgentDetails,
        index: usize,
        content_width: usize,
        name_width: usize,
        badge_width: usize,
        glyph_only: bool,
        current: bool,
    ) -> [String; 2] {
        let st = styles::current();
        let agent_style = styles::agent_accent_style_for(&agent.name);

        let marker = if self.working_agent == agent.name {
            agent_style.render(self.spinner.raw_frame())
        } else if current {
            agent_style.render("▶")
        } else {
            String::new()
        };
        let left = format!(
            "{}{}",
            pad_right(&marker, AGENT_MARKER_WIDTH),
            agent_style.render(&toolcommon::truncate_text(&agent.name, name_width as isize))
        );

        let (full_badge, compact_badge) = thinking_badge(&st, &agent.thinking);
        let badge = if glyph_only {
            compact_badge
        } else {
            full_badge
        };

        let shortcut = if index < 9 {
            st.muted_style.render(&format!("^{}", index + 1))
        } else {
            String::new()
        };
        let right = format!(
            "{} {}",
            pad_left(&badge, badge_width),
            pad_left(&shortcut, AGENT_SHORTCUT_WIDTH)
        );
        let gap = content_width
            .saturating_sub(lipgloss::width(&left) + lipgloss::width(&right))
            .max(1);
        let line1 = format!("{left}{}{right}", " ".repeat(gap));

        let model_text = if agent.provider.is_empty() {
            agent.model.clone()
        } else {
            format!("{}/{}", agent.provider, agent.model)
        };
        let ctx_percent = self.agent_context_percent(&agent.name);
        let ctx_style = context_gauge_style(
            &st,
            self.agent_context_gauge_level(&agent.name),
            st.muted_style.clone(),
        );
        let mut model_width = content_width.saturating_sub(AGENT_MARKER_WIDTH);
        if !ctx_percent.is_empty() {
            model_width = model_width.saturating_sub(lipgloss::width(&ctx_percent) + 1);
        }
        let model = toolcommon::truncate_text_left(&model_text, model_width.max(1) as isize);
        let mut line2 = format!(
            "{}{}",
            " ".repeat(AGENT_MARKER_WIDTH),
            st.muted_style.render(&model)
        );
        if !ctx_percent.is_empty() {
            let gap2 = content_width
                .saturating_sub(lipgloss::width(&line2) + lipgloss::width(&ctx_percent))
                .max(1);
            line2.push_str(&" ".repeat(gap2));
            line2.push_str(&ctx_style.render(&ctx_percent));
        }
        [line1, line2]
    }

    fn render_agent_card(
        &self,
        agent: &AgentDetails,
        index: usize,
        content_width: usize,
        name_width: usize,
        narrow: bool,
        current: bool,
    ) -> Vec<String> {
        let st = styles::current();
        let agent_style = styles::agent_accent_style_for(&agent.name);

        let marker = if self.working_agent == agent.name {
            agent_style.render(self.spinner.raw_frame())
        } else if current {
            agent_style.render("▶")
        } else {
            String::new()
        };
        let left = format!(
            "{}{}",
            pad_right(&marker, AGENT_MARKER_WIDTH),
            agent_style.render(&toolcommon::truncate_text(&agent.name, name_width as isize))
        );

        let shortcut = if index < 9 {
            st.muted_style.render(&format!("^{}", index + 1))
        } else {
            String::new()
        };
        let right = pad_left(&shortcut, AGENT_SHORTCUT_WIDTH);
        let gap = content_width
            .saturating_sub(lipgloss::width(&left) + lipgloss::width(&right))
            .max(1);
        let line1 = format!("{left}{}{right}", " ".repeat(gap));

        let model_text = if agent.provider.is_empty() {
            agent.model.clone()
        } else {
            format!("{}/{}", agent.provider, agent.model)
        };
        let model = toolcommon::truncate_text_left(
            &model_text,
            content_width.saturating_sub(AGENT_MARKER_WIDTH).max(1) as isize,
        );
        let indent = " ".repeat(AGENT_MARKER_WIDTH);
        let line2 = format!("{indent}{}", st.muted_style.render(&model));

        let mut lines = vec![line1, line2];
        for metric_line in self.metric_lines(agent, content_width.saturating_sub(AGENT_MARKER_WIDTH), narrow) {
            lines.push(format!("{indent}{metric_line}"));
        }
        lines
    }

    fn metric_segments(&self, agent: &AgentDetails, narrow: bool) -> Vec<MetricSegment> {
        let mut segments = Vec::with_capacity(3);
        let eff = effort_segment(&agent.thinking, narrow);
        if !eff.full.is_empty() {
            segments.push(eff);
        }
        segments.push(self.context_segment(&agent.name, narrow));
        segments.push(self.cost_segment(&agent.name));
        segments
    }

    fn metric_lines(&self, agent: &AgentDetails, width: usize, narrow: bool) -> Vec<String> {
        flow_metric_lines(&self.metric_segments(agent, narrow), width, narrow)
    }

    fn transfer_phase(&self) -> usize {
        if !self.transfer_animation.is_active() {
            return 0;
        }
        self.transfer_phase_at(self.ar.now())
    }

    fn transfer_phase_at(&self, elapsed: Duration) -> usize {
        let delta = elapsed.saturating_sub(self.transfer_started_at);
        timed_step(delta, TRANSFER_RAIL_STEP_DURATION) % TRANSFER_RAIL_CELLS
    }

    fn transfer_rail_view(&self) -> String {
        let st = styles::current();
        let phase = self.transfer_phase();
        let mut rail = String::new();
        for i in 0..TRANSFER_RAIL_CELLS {
            if i == phase {
                rail.push_str(&st.spinner_dots_highlight_style.render(TRANSFER_DOT));
            } else {
                rail.push_str(&st.muted_style.render(TRANSFER_TRACK));
            }
        }
        rail.push_str(TRANSFER_ARROW_HEAD);
        rail
    }

    fn render_transfer_relation(&self, t: &TransferPresentation, width: usize) -> String {
        pad_right(&self.transfer_relation_line(t, width), width)
    }

    fn transfer_relation_line(&self, t: &TransferPresentation, width: usize) -> String {
        const RAIL_WIDTH: usize = TRANSFER_RAIL_CELLS + 1;
        let st = styles::current();
        if width < RAIL_WIDTH {
            return st.muted_style.render(&TRANSFER_TRACK.repeat(width));
        }
        let name_avail = width.saturating_sub(RAIL_WIDTH + 2);
        if name_avail < 2 {
            return self.transfer_rail_view();
        }
        let from_w = lipgloss::width(&t.from);
        let to_w = lipgloss::width(&t.to);
        let (from_budget, to_budget) = if from_w + to_w > name_avail {
            let half = name_avail / 2;
            if from_w <= half {
                (from_w, name_avail - from_w)
            } else if to_w <= name_avail - half {
                (name_avail - to_w, to_w)
            } else {
                (half, name_avail - half)
            }
        } else {
            (from_w, to_w)
        };
        format!(
            "{} {} {}",
            styles::agent_accent_style_for(&t.from).render(&truncate_agent_name(&t.from, from_budget)),
            self.transfer_rail_view(),
            styles::agent_accent_style_for(&t.to).render(&truncate_agent_name(&t.to, to_budget))
        )
    }

    fn render_transfer_panel(&self, t: &TransferPresentation, content_width: usize) -> Vec<String> {
        let st = styles::current();
        let border = lipgloss::rounded_border();
        if content_width < 2 + TRANSFER_RAIL_CELLS + 1 {
            return vec![self.render_transfer_relation(t, content_width)];
        }
        let inner = content_width - 2;

        let mut top = format!("{}{}{}", border.top_left, border.top.repeat(inner), border.top_right);
        let head = format!("{}{} {} ", border.top_left, border.top, t.title);
        let head_w = lipgloss::width(&head);
        if head_w < content_width {
            top = format!(
                "{head}{}{}",
                border.top.repeat(content_width - head_w - 1),
                border.top_right
            );
        }

        let (rel_width, margin) = if inner >= TRANSFER_RAIL_CELLS + 1 + 2 {
            (inner - 2, " ")
        } else {
            (inner, "")
        };
        let middle = format!(
            "{}{margin}{}{margin}{}",
            st.muted_style.render(&border.left),
            self.render_transfer_relation(t, rel_width),
            st.muted_style.render(&border.right),
        );
        let bottom = format!(
            "{}{}{}",
            border.bottom_left,
            border.bottom.repeat(inner),
            border.bottom_right
        );
        vec![
            st.muted_style.render(&top),
            middle,
            st.muted_style.render(&bottom),
        ]
    }

    fn build_agent_click_zones(&mut self, agent_section_start: usize) {
        self.agent_click_zones.clear();
        const TAB_HEADER_LINES: usize = 2;
        for (j, owner) in self.agent_line_owners.iter().enumerate() {
            if !owner.is_empty() {
                self.agent_click_zones
                    .insert((agent_section_start + TAB_HEADER_LINES + j) as i32, owner.clone());
            }
        }
    }

    fn toolset_info(&mut self, content_width: usize) -> String {
        let mut lines = Vec::new();
        let tools_status = self.render_tools_status();
        if !tools_status.is_empty() {
            lines.push(tools_status);
        }
        if self.available_skills > 0 {
            lines.push(self.render_skills_status());
        }
        for (enabled, label, shortcut) in [
            (self.session_state.yolo_mode(), "YOLO mode enabled", "^y"),
            (
                self.session_state.hide_tool_results(),
                "Tool output hidden",
                "^o",
            ),
            (
                self.session_state.split_diff_view(),
                "Split Diff View",
                "/split-diff",
            ),
        ] {
            if enabled {
                lines.push(render_toggle_indicator(label, shortcut, content_width));
            }
        }
        let working = self.working_indicator();
        if !working.is_empty() {
            lines.push(working);
        }
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.render_tab("Tools", &lipgloss::join_vertical(Position::TOP, &refs), content_width)
    }

    fn render_tools_status(&mut self) -> String {
        let st = styles::current();
        if self.tools_loading {
            if self.available_tools > 0 {
                return format!(
                    "{}{}",
                    self.spinner.view(),
                    st.tab_primary_style
                        .render(&format!(" {} tools available…", self.available_tools))
                );
            }
            return format!(
                "{}{}",
                self.spinner.view(),
                st.tab_primary_style.render(" Loading tools…")
            );
        }
        if self.available_tools > 0 {
            return format!(
                "{}{}",
                st.tab_accent_style.render("█"),
                st.tab_primary_style
                    .render(&format!(" {} tools available", self.available_tools))
            );
        }
        String::new()
    }

    fn render_skills_status(&self) -> String {
        let st = styles::current();
        let label = if self.available_skills == 1 {
            "skill available"
        } else {
            "skills available"
        };
        format!(
            "{}{}",
            st.tab_accent_style.render("█"),
            st.tab_primary_style
                .render(&format!(" {} {label}", self.available_skills))
        )
    }

    pub fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if self.width == width && self.height == height {
            return Cmd::none();
        }
        self.width = width;
        self.height = height;
        self.update_scrollview_position();
        self.update_title_input_width();
        self.invalidate_cache();
        Cmd::none()
    }

    fn update_title_input_width(&mut self) {
        if self.mode == Mode::Collapsed {
            let star_w = lipgloss::width(&self.star_indicator());
            let input_w = self.content_width(false).saturating_sub(star_w);
            self.title_input.width = input_w.max(10);
        } else {
            self.title_input.width = self.title_input.char_limit;
        }
    }

    pub fn set_position(&mut self, x: i32, y: i32) -> Cmd {
        self.x_pos = x;
        self.y_pos = y;
        self.update_scrollview_position();
        Cmd::none()
    }

    fn update_scrollview_position(&mut self) {
        self.scrollview
            .set_position(self.x_pos + self.layout_cfg.padding_left as i32, self.y_pos);
    }

    pub fn get_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if mode != Mode::Vertical {
            self.clear_scrollbar_pointer();
        }
        self.mode = mode;
        self.invalidate_cache();
    }

    pub fn set_mirrored_padding(&mut self, mirrored: bool) {
        let mut cfg = LayoutConfig::default();
        if mirrored {
            std::mem::swap(&mut cfg.padding_left, &mut cfg.padding_right);
        }
        if self.layout_cfg == cfg {
            return;
        }
        self.layout_cfg = cfg;
        self.update_scrollview_position();
        self.update_title_input_width();
        self.invalidate_cache();
    }

    pub(crate) fn render_tab(&self, title: &str, content: &str, content_width: usize) -> String {
        tab::render(title, content, content_width)
    }

    fn metrics(&self, scrollbar_visible: bool) -> Metrics {
        self.layout_cfg.compute(self.width, scrollbar_visible)
    }

    pub(crate) fn content_width(&self, scrollbar_visible: bool) -> usize {
        self.metrics(scrollbar_visible).content_width
    }

    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    pub fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
        if !self.collapsed && self.preferred_width < MIN_WIDTH {
            self.preferred_width = DEFAULT_WIDTH;
        }
    }

    pub fn set_collapsed(&mut self, collapsed: bool) {
        self.collapsed = collapsed;
        if !collapsed && self.preferred_width < MIN_WIDTH {
            self.preferred_width = DEFAULT_WIDTH;
        }
    }

    pub fn get_preferred_width(&self) -> usize {
        self.preferred_width
    }

    pub fn set_preferred_width(&mut self, width: usize) {
        self.preferred_width = width;
    }

    pub fn clamp_width(&self, width: usize, window_inner_width: usize) -> usize {
        let max_w = ((window_inner_width as f64 * MAX_WIDTH_PERCENT) as usize)
            .min(window_inner_width.saturating_sub(20));
        width.min(max_w).max(MIN_WIDTH)
    }

    pub fn handle_title_click(&mut self) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_title_click_time {
            if now.duration_since(last) < styles::DOUBLE_CLICK_THRESHOLD {
                self.last_title_click_time = None;
                return true;
            }
        }
        self.last_title_click_time = Some(now);
        false
    }

    pub fn begin_title_edit(&mut self) {
        self.editing_title = true;
        self.title_input.set_value(&self.session_title);
        self.update_title_input_width();
        self.title_input.focus();
        self.title_input.cursor_end();
        self.invalidate_cache();
    }

    pub fn cursor_input(&mut self) -> Option<&mut Text> {
        if self.editing_title {
            Some(&mut self.title_input)
        } else {
            None
        }
    }

    pub fn is_editing_title(&self) -> bool {
        self.editing_title
    }

    pub fn commit_title_edit(&mut self) -> String {
        let new_title = self.title_input.value().trim().to_string();
        if !new_title.is_empty() {
            self.next_title_edit_id += 1;
            let edit_id = self.next_title_edit_id;
            match &mut self.pending_title_edit {
                None => {
                    self.pending_title_edit = Some(PendingTitleEdit {
                        confirmed_title: self.session_title.clone(),
                        confirmed_generated: self.title_generated,
                        confirmed_order: self.title_order.clone(),
                        latest_id: edit_id,
                    });
                }
                Some(pending) => {
                    pending.latest_id = edit_id;
                }
            }
            self.session_title = new_title.clone();
            self.title_order.record_manual(&new_title, 0);
        }
        self.editing_title = false;
        self.title_input.blur();
        self.invalidate_cache();
        self.session_title.clone()
    }

    pub fn pending_title_edit_id(&self) -> u64 {
        self.pending_title_edit.as_ref().map_or(0, |p| p.latest_id)
    }

    pub fn rollback_title_edit(&mut self, edit_id: u64) {
        let Some(pending) = &self.pending_title_edit else {
            return;
        };
        if pending.latest_id != edit_id {
            return;
        }
        let p = self.pending_title_edit.take().unwrap();
        self.session_title = p.confirmed_title;
        self.title_generated = p.confirmed_generated;
        self.title_order = p.confirmed_order;
        self.invalidate_cache();
    }

    pub fn cancel_title_edit(&mut self) {
        self.editing_title = false;
        self.title_input.blur();
        self.invalidate_cache();
    }

    pub fn update_title_input(&mut self, msg: &Msg) -> Cmd {
        let cmd = self.title_input.update(msg);
        self.invalidate_cache();
        cmd
    }
}

impl core_layout::Sizeable for Sidebar {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        Sidebar::set_size(self, width, height)
    }
}

impl core_layout::Positionable for Sidebar {
    fn set_position(&mut self, x: i32, y: i32) -> Cmd {
        Sidebar::set_position(self, x, y)
    }
}

impl core_layout::Model for Sidebar {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        Sidebar::update(self, msg)
    }

    fn view(&mut self) -> String {
        Sidebar::view(self)
    }
}

fn format_working_directory(raw_dir: &str) -> (String, String) {
    if raw_dir.is_empty() {
        return (String::new(), String::new());
    }
    (pathx::shorten_home(raw_dir), gitbranch::current(raw_dir))
}

fn format_progress(state: &RagIndexingState) -> String {
    if state.total > 0 {
        format!(" [{}/{}]", state.current, state.total)
    } else {
        String::new()
    }
}

fn usage_gauge_level(usage: &Usage) -> ContextGaugeLevel {
    if usage.context_limit <= 0 {
        return ContextGaugeLevel::Normal;
    }
    let fill = usage.context_length as f64 / usage.context_limit as f64;
    styles::context_gauge_level_for(fill, usage.compaction_threshold)
}

fn context_gauge_style(st: &styles::Styles, level: ContextGaugeLevel, normal: Style) -> Style {
    match level {
        ContextGaugeLevel::Critical => st.error_style.clone(),
        ContextGaugeLevel::Warning => st.warning_style.clone(),
        ContextGaugeLevel::Normal => normal,
    }
}

fn one_budget_line(st: &styles::Styles, s: &BudgetStatus, name_width: usize) -> Option<String> {
    let mut parts = Vec::new();
    if s.max_cost > 0.0 {
        parts.push(
            budget_part_style(st, s.cost, s.max_cost).render(&format!(
                "{}/{}",
                toolcommon::format_cost_precise(s.cost),
                toolcommon::format_cost_precise(s.max_cost)
            )),
        );
    }
    if s.max_tokens > 0 {
        parts.push(
            budget_part_style(st, s.tokens as f64, s.max_tokens as f64).render(&format!(
                "{}/{}",
                toolcommon::format_token_count(s.tokens),
                toolcommon::format_token_count(s.max_tokens)
            )),
        );
    }
    if s.max_time_seconds > 0.0 {
        parts.push(
            budget_part_style(st, s.elapsed_seconds, s.max_time_seconds).render(&format!(
                "{}/{}",
                format_budget_duration(s.elapsed_seconds),
                format_budget_duration(s.max_time_seconds)
            )),
        );
    }
    if parts.is_empty() {
        return None;
    }
    let name = toolcommon::truncate_text(&s.name, name_width as isize);
    let mut line = format!(
        "{} {}",
        st.muted_style.render(&pad_right(&name, name_width)),
        parts.join(&metric_separator())
    );
    if s.unpriced {
        line.push(' ');
        line.push_str(&st.warning_style.render("(unpriced spend)"));
    }
    Some(line)
}

fn budget_part_style(st: &styles::Styles, used: f64, limit: f64) -> Style {
    if limit <= 0.0 {
        return st.tab_accent_style.clone();
    }
    let level = styles::context_gauge_level_for(used / limit, 1.0);
    context_gauge_style(st, level, st.tab_accent_style.clone())
}

fn format_budget_duration(seconds: f64) -> String {
    let total_secs = seconds.max(0.0) as u64;
    if total_secs == 0 {
        return "0s".to_string();
    }
    if total_secs < 60 {
        return format!("{total_secs}s");
    }
    if total_secs < 3600 {
        let mins = total_secs / 60;
        let rem_s = total_secs % 60;
        if rem_s != 0 {
            return format!("{mins}m{rem_s}s");
        }
        return format!("{mins}m");
    }
    let hours = total_secs / 3600;
    let rem_m = (total_secs % 3600) / 60;
    if rem_m != 0 {
        return format!("{hours}h{rem_m}m");
    }
    format!("{hours}h")
}

fn classify_thinking(label: &str) -> (ThinkingKind, i64) {
    match label {
        "" => (ThinkingKind::None, 0),
        "off" => (ThinkingKind::Off, 0),
        "adaptive" => (ThinkingKind::Adaptive, 0),
        _ if !label.is_empty() && label.chars().all(|c| c.is_ascii_digit()) => {
            (ThinkingKind::Tokens, label.parse().unwrap_or(0))
        }
        _ => (ThinkingKind::Level, 0),
    }
}

fn thinking_badge(st: &styles::Styles, label: &str) -> (String, String) {
    let (kind, tokens) = classify_thinking(label);
    match kind {
        ThinkingKind::None => (String::new(), String::new()),
        ThinkingKind::Off => {
            let cell = lipgloss::new_style()
                .foreground(st.text_muted)
                .faint(true)
                .render(styles::GAUGE_EMPTY);
            (toolcommon::effort_gauge_empty(), cell)
        }
        ThinkingKind::Adaptive => {
            let auto = st.thinking_badge_style.render("auto");
            (auto.clone(), auto)
        }
        ThinkingKind::Tokens => (
            st.thinking_badge_style.render(&format!(
                "{} {}",
                styles::TOKEN_GLYPH,
                toolcommon::format_token_count(tokens)
            )),
            st.thinking_badge_style.render(styles::TOKEN_GLYPH),
        ),
        ThinkingKind::Level => match effort::parse(label) {
            Some(level) => (
                toolcommon::effort_gauge(level),
                toolcommon::effort_fill_style(level).render(styles::GAUGE_FILLED),
            ),
            None => {
                let b = st.thinking_badge_style.render(label);
                (b.clone(), b)
            }
        },
    }
}

fn badge_column_width(roster: &[RosterAgent], glyph_only: bool) -> usize {
    let st = styles::current();
    roster
        .iter()
        .map(|entry| {
            let (full, compact) = thinking_badge(&st, &entry.agent.thinking);
            let b = if glyph_only { compact } else { full };
            lipgloss::width(&b)
        })
        .max()
        .unwrap_or(0)
}

fn effort_segment(label: &str, narrow: bool) -> MetricSegment {
    let st = styles::current();
    let (kind, tokens) = classify_thinking(label);
    let (value, gauge) = match kind {
        ThinkingKind::None => return MetricSegment {
            full: String::new(),
            minimal: String::new(),
        },
        ThinkingKind::Off => (
            st.muted_style.clone().faint(true).render("off"),
            toolcommon::effort_gauge_empty(),
        ),
        ThinkingKind::Adaptive => (st.thinking_badge_style.render("auto"), String::new()),
        ThinkingKind::Tokens => (
            st.thinking_badge_style.render(&format!(
                "{} {}",
                styles::TOKEN_GLYPH,
                toolcommon::format_token_count(tokens)
            )),
            String::new(),
        ),
        ThinkingKind::Level => match effort::parse(label) {
            Some(level) => (
                st.muted_style.render(label),
                toolcommon::effort_gauge(level),
            ),
            None => (st.thinking_badge_style.render(label), String::new()),
        },
    };

    let compact = format!("{}{value}", st.muted_style.render("Eff "));
    if narrow {
        return MetricSegment {
            full: compact.clone(),
            minimal: compact,
        };
    }
    let wide = if gauge.is_empty() {
        value
    } else {
        format!("{gauge} {value}")
    };
    MetricSegment {
        full: format!("{}{wide}", st.muted_style.render("Effort ")),
        minimal: compact,
    }
}

fn pad_right(s: &str, width: usize) -> String {
    let w = lipgloss::width(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - w))
    }
}

fn pad_left(s: &str, width: usize) -> String {
    let w = lipgloss::width(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(width - w))
    }
}

const METRIC_UNKNOWN: &str = "—";

fn metric_separator() -> String {
    styles::current().muted_style.render(" · ")
}

fn flow_metric_lines(segments: &[MetricSegment], width: usize, narrow: bool) -> Vec<String> {
    if segments.is_empty() {
        return Vec::new();
    }
    let mut rest = segments;
    let mut lines = Vec::new();
    let mut current = String::new();
    if !narrow {
        let all = join_segments(segments);
        if lipgloss::width(&all) <= width {
            return vec![all];
        }
        let first = &segments[0];
        rest = &segments[1..];
        if lipgloss::width(&first.full) <= width || first.minimal.is_empty() {
            lines.push(first.full.clone());
        } else {
            current = first.minimal.clone();
        }
    }

    let sep = metric_separator();
    for seg in rest {
        if current.is_empty() {
            current = seg.full.clone();
        } else if lipgloss::width(&format!("{current}{sep}{}", seg.full)) <= width {
            current.push_str(&sep);
            current.push_str(&seg.full);
        } else {
            lines.push(current);
            current = seg.full.clone();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn join_segments(segments: &[MetricSegment]) -> String {
    let parts: Vec<&str> = segments.iter().map(|s| s.full.as_str()).collect();
    parts.join(&metric_separator())
}

const TRANSFER_BOX_TITLE: &str = "Transfer";
const TRANSFER_RETURN_BOX_TITLE: &str = "Return";
const TRANSFER_TRACK: &str = "─";
const TRANSFER_DOT: &str = "●";
const TRANSFER_ARROW_HEAD: &str = "►";
const TRANSFER_RAIL_CELLS: usize = 3;

fn truncate_agent_name(name: &str, budget: usize) -> String {
    let s = toolcommon::truncate_text(name, budget as isize);
    if lipgloss::width(&s) > budget {
        "…".to_string()
    } else {
        s
    }
}

fn render_toggle_indicator(label: &str, shortcut: &str, content_width: usize) -> String {
    let st = styles::current();
    let indicator = format!(
        "{}{}",
        st.tab_accent_style.render("✓"),
        st.tab_primary_style.render(&format!(" {label}"))
    );
    let right_w = content_width.saturating_sub(lipgloss::width(&indicator));
    let shortcut_styled = lipgloss::place_horizontal(
        right_w,
        Position::Right,
        &st.muted_style.render(shortcut),
        " ",
        None,
    );
    format!("{indicator}{shortcut_styled}")
}
