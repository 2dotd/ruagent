use super::*;
use crate::animation::Runtime as AnimRuntime;
use crate::components::toolcommon::EFFORT_GAUGE_CELLS;
use crate::styles::{GAUGE_EMPTY, GAUGE_FILLED};
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_runtime::plans::Plan;
use ruagent_runtime::runtime::event::{AgentContext, AgentDetails, Usage};
use ruagent_runtime::session::{Item as SessionItem, Message as SessionMessage, Session};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

pub(super) fn ansi_strip(s: &str) -> String {
    crate::ansi::strip(s)
}

pub(super) fn ansi_width(s: &str) -> usize {
    crate::ansi::string_width(s)
}

mod active_agents_test;
mod agent_click_test;
mod agent_context_test;
mod agent_cost_test;
mod agent_info_mode_test;
mod agent_info_test;
mod agent_panel_test;
mod agent_spinner_test;
mod agent_transfer_test;
mod background_agents_test;
mod budget_line_test;
mod context_gauge_test;
mod context_percent_test;
mod effort_gauge_test;
mod layout_test;
mod plans_test;
mod queue_test;
mod section_visibility_test;
mod streaming_perf_test;
mod title_edit_test;
mod token_usage_test;
mod usage_click_test;
mod working_directory_test;

pub(super) struct WorkingDirPin;

impl WorkingDirPin {
    pub(super) fn new() -> Self {
        set_working_directory_for_testing(Some(("/work/app", "")));
        Self
    }
}

impl Drop for WorkingDirPin {
    fn drop(&mut self) {
        set_working_directory_for_testing(None);
    }
}

pub(super) struct TestSidebar {
    pub(super) model: Sidebar,
}

impl Deref for TestSidebar {
    type Target = Sidebar;
    fn deref(&self) -> &Self::Target {
        &self.model
    }
}

impl DerefMut for TestSidebar {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.model
    }
}

impl TestSidebar {
    pub(super) fn start_stream(&mut self, session_id: &str, agent_name: &str) {
        self.model.current_agent = agent_name.to_string();
        self.model.working_agent = agent_name.to_string();
        if self.model.session_stack.is_empty() {
            self.model.root_session_id = session_id.to_string();
        }
        self.model.session_stack.push(StreamIdentity {
            session_id: session_id.to_string(),
            agent: agent_name.to_string(),
        });
    }

    pub(super) fn stop_stream(&mut self) {
        self.model.working_agent.clear();
        self.model.session_stack.pop();
    }

    pub(super) fn record_usage(
        &mut self,
        session_id: &str,
        agent_name: &str,
        context_len: i64,
        context_limit: i64,
    ) {
        self.model.set_token_usage(
            session_id,
            agent_name,
            &Usage {
                input_tokens: context_len / 2,
                output_tokens: context_len - context_len / 2,
                context_length: context_len,
                context_limit,
                ..Default::default()
            },
        );
    }

    pub(super) fn record_usage_tokens(&mut self, session_id: &str, agent_name: &str, input: i64, output: i64) {
        self.model.set_token_usage(
            session_id,
            agent_name,
            &Usage {
                input_tokens: input,
                output_tokens: output,
                ..Default::default()
            },
        );
    }

    pub(super) fn record_usage_with_threshold(
        &mut self,
        session_id: &str,
        agent_name: &str,
        context_len: i64,
        context_limit: i64,
        threshold: f64,
    ) {
        self.model.set_token_usage(
            session_id,
            agent_name,
            &Usage {
                input_tokens: context_len / 2,
                output_tokens: context_len - context_len / 2,
                context_length: context_len,
                context_limit,
                compaction_threshold: threshold,
                ..Default::default()
            },
        );
    }
}

pub(super) fn new_test_sidebar() -> TestSidebar {
    let sess = Session::new();
    let ss = Arc::new(SessionState::new(Some(&sess)));
    TestSidebar {
        model: Sidebar::new(AnimRuntime::new(), ss),
    }
}

pub(super) fn new_agent_panel_sidebar(width: usize, agents: &[AgentDetails]) -> Sidebar {
    let sess = Session::new();
    let ss = Arc::new(SessionState::new(Some(&sess)));
    ss.set_current_agent_name("root");
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.current_agent = "root".to_string();
    m.available_agents = agents.to_vec();
    m.width = width;
    m.height = 200;
    m.set_agent_info_mode(AgentInfoMode::Detailed);
    m
}

pub(super) fn new_compact_panel_sidebar(width: usize, agents: &[AgentDetails]) -> Sidebar {
    let sess = Session::new();
    let ss = Arc::new(SessionState::new(Some(&sess)));
    ss.set_current_agent_name("root");
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.current_agent = "root".to_string();
    m.available_agents = agents.to_vec();
    m.width = width;
    m.height = 200;
    m
}

pub(super) fn new_plan_sidebar() -> Sidebar {
    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_title = "T".to_string();
    m.working_directory.clear();
    m.set_size(40, 80);
    m.set_section_visibility(SectionVisibility {
        show_plans: true,
        hide_usage: true,
        hide_agents: true,
        hide_tools: true,
        hide_todos: true,
        ..Default::default()
    });
    m
}

pub(super) fn agent_details(name: &str, provider: &str, model: &str, thinking: &str) -> AgentDetails {
    AgentDetails {
        name: name.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        description: String::new(),
        thinking: thinking.to_string(),
    }
}

pub(super) fn record_agent_usage(
    m: &mut Sidebar,
    session_id: &str,
    agent_name: &str,
    context_len: i64,
    context_limit: i64,
) {
    m.set_token_usage(
        session_id,
        agent_name,
        &Usage {
            input_tokens: context_len / 2,
            output_tokens: context_len - context_len / 2,
            context_length: context_len,
            context_limit,
            ..Default::default()
        },
    );
}

pub(super) fn record_agent_usage_with_cost(
    m: &mut Sidebar,
    session_id: &str,
    agent_name: &str,
    context_len: i64,
    context_limit: i64,
    cost: f64,
) {
    m.set_token_usage(
        session_id,
        agent_name,
        &Usage {
            input_tokens: context_len / 2,
            output_tokens: context_len - context_len / 2,
            context_length: context_len,
            context_limit,
            cost,
            ..Default::default()
        },
    );
}

pub(super) fn restored_item(agent_name: &str, cost: f64) -> SessionItem {
    SessionItem::message(SessionMessage {
        id: 0,
        agent_name: agent_name.to_string(),
        message: ChatMessage {
            role: MessageRole::Assistant,
            content: "done".to_string(),
            cost,
            usage: Some(ChatUsage {
                input_tokens: 1000,
                output_tokens: 200,
                ..Default::default()
            }),
            ..Default::default()
        },
        implicit: false,
    })
}

pub(super) fn render_agent_panel(m: &mut Sidebar) -> Vec<String> {
    let cw = m.content_width(false);
    let out = ansi_strip(&m.agent_info(cw));
    out.split('\n').map(|s| s.to_string()).collect()
}

pub(super) const TAB_HEADER_LINES: usize = 2;

pub(super) fn agent_body(m: &mut Sidebar) -> Vec<String> {
    let lines = render_agent_panel(m);
    let end = (TAB_HEADER_LINES + m.agent_line_owners.len()).min(lines.len());
    lines[TAB_HEADER_LINES..end].to_vec()
}

pub(super) fn agent_card(m: &mut Sidebar, name: &str) -> Vec<String> {
    let body = agent_body(m);
    let mut lines = Vec::new();
    for (j, owner) in m.agent_line_owners.iter().enumerate() {
        if owner == name {
            lines.push(body[j].clone());
        }
    }
    lines
}

pub(super) fn agent_lines(m: &mut Sidebar, name: &str) -> (String, String) {
    let card = agent_card(m, name);
    match card.len() {
        0 => (String::new(), String::new()),
        1 => (card[0].clone(), String::new()),
        _ => (card[0].clone(), card[1].clone()),
    }
}

pub(super) fn agent_metrics(m: &mut Sidebar, name: &str) -> String {
    let card = agent_card(m, name);
    if card.len() <= 2 {
        return String::new();
    }
    card[2..].join("\n")
}

pub(super) fn gauge_pattern(filled: usize) -> String {
    format!(
        "{}{}",
        GAUGE_FILLED.repeat(filled),
        GAUGE_EMPTY.repeat(EFFORT_GAUGE_CELLS - filled)
    )
}

pub(super) fn transfer_roster() -> Vec<AgentDetails> {
    vec![
        agent_details("root", "anthropic", "opus", "high"),
        agent_details("Scout", "openai", "gpt-5.4-mini", "off"),
        agent_details("Coder", "anthropic", "claude-sonnet-4-6", "high"),
    ]
}

pub(super) fn active_agents_roster() -> Vec<AgentDetails> {
    vec![
        agent_details("root", "anthropic", "opus", ""),
        agent_details("planner", "openai", "gpt-5.4", ""),
        agent_details("reviewer", "openai", "gpt-4o", ""),
    ]
}

pub(super) fn roster_owners(m: &mut Sidebar) -> Vec<String> {
    render_agent_panel(m);
    let mut names: Vec<String> = Vec::new();
    for owner in &m.agent_line_owners {
        if owner.is_empty() {
            continue;
        }
        if names.last().map(String::as_str) != Some(owner.as_str()) {
            names.push(owner.clone());
        }
    }
    names
}

pub(super) fn transfer_relation_index(m: &mut Sidebar) -> isize {
    for (j, line) in agent_body(m).iter().enumerate() {
        if line.contains(TRANSFER_ARROW_HEAD) {
            return j as isize;
        }
    }
    -1
}

pub(super) fn visible_box_title(m: &mut Sidebar) -> String {
    let idx = transfer_relation_index(m);
    if idx <= 0 {
        return String::new();
    }
    let body = agent_body(m);
    let top = &body[(idx - 1) as usize];
    for title in [TRANSFER_BOX_TITLE, TRANSFER_RETURN_BOX_TITLE] {
        if top.contains(&format!(" {title} ")) {
            return title.to_string();
        }
    }
    String::new()
}

pub(super) fn fire_hop_timer(m: &mut Sidebar, from: &str, to: &str, kind: TransferTimerKind) {
    let gen = m
        .agent_transfers
        .iter()
        .find(|hop| hop.from == from && hop.to == to)
        .unwrap_or_else(|| panic!("no live hop {from}→{to}"))
        .gen;
    m.update(Box::new(TransferTimerMsg { gen, kind }));
}

pub(super) fn expire_return(m: &mut Sidebar) {
    let ret = m.agent_return.as_ref().expect("a Return presentation should be live");
    let gen = ret.gen;
    m.update(Box::new(TransferTimerMsg {
        gen,
        kind: TransferTimerKind::Return,
    }));
}

pub(super) fn run_cmd(cmd: Cmd) -> Option<Msg> {
    let fut = cmd.0?;
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("tokio test rt")
        .block_on(fut)
}

pub(super) fn tick_transfer_rail(m: &mut Sidebar) {
    let cmd = m.ar.ensure_running();
    let msg = run_cmd(cmd).expect("tick msg");
    let tick = msg
        .downcast::<crate::animation::TickMsg>()
        .expect("TickMsg");
    let (accepted, ok) = m.ar.accept(*tick);
    assert!(ok, "tick should be accepted");
    m.update(Box::new(accepted));
}

pub(super) fn dollar_offset(rendered_line: &str) -> usize {
    ansi_strip(rendered_line)
        .find('$')
        .expect("usage reading line must contain a cost figure")
}

pub(super) fn make_plan(name: &str) -> Plan {
    Plan {
        name: name.to_string(),
        ..Default::default()
    }
}
