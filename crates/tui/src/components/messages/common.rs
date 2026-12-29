//! Shared types and helpers for the messages component port.

use std::any::Any;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};

use ruagent_core::tools::ToolCallResult;

use crate::components::message::{MarkdownImagesLoadedMsg, MessageView};
use crate::components::reasoningblock::ReasoningBlock;
pub(crate) use crate::components::workblock::ChildView;
use crate::components::workblock::WorkBlock;
use crate::core::layout::Model as LayoutModel;
use crate::messages::{ImageRenderingChangedMsg, ThemeChangedMsg, ToggleHideToolResultsMsg};
use ruagent_runtime::runtime::event::AgentDetails;

use crate::service::{
    EmbeddedSessionState, PauseState, SessionState as ServiceSessionState, SessionStateReader,
    StaticSessionState,
};
use crate::tea::{self, Cmd, Msg, WindowSizeMsg};
use crate::types::Message;

pub type SharedMessage = Arc<Mutex<Message>>;
pub type Block = Arc<Mutex<WorkBlock>>;

/// Pointer-identity key mirroring Go's `map[*types.Message]...`.
#[derive(Clone)]
pub struct MsgKey(pub SharedMessage);

impl MsgKey {
    pub fn new(msg: &SharedMessage) -> Self {
        Self(Arc::clone(msg))
    }
}

impl PartialEq for MsgKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for MsgKey {}

impl Hash for MsgKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

pub(crate) fn shared_message(msg: Message) -> SharedMessage {
    Arc::new(Mutex::new(msg))
}

pub(crate) fn lock_msg(msg: &SharedMessage) -> MutexGuard<'_, Message> {
    msg.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn lock_view(view: &ChildView) -> MutexGuard<'_, Box<dyn LayoutModel>> {
    view.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn lock_block(block: &Block) -> MutexGuard<'_, WorkBlock> {
    block.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn with_message_view<R>(
    view: &ChildView,
    f: impl FnOnce(&mut MessageView) -> R,
) -> Option<R> {
    let mut guard = lock_view(view);
    let any: &mut dyn Any = &mut **guard;
    any.downcast_mut::<MessageView>().map(f)
}

pub(crate) fn with_reasoning_block<R>(
    view: &ChildView,
    f: impl FnOnce(&mut ReasoningBlock) -> R,
) -> Option<R> {
    let mut guard = lock_view(view);
    let any: &mut dyn Any = &mut **guard;
    any.downcast_mut::<ReasoningBlock>().map(f)
}

pub(crate) fn view_is_reasoning(view: &ChildView) -> bool {
    let guard = lock_view(view);
    let any: &dyn Any = &**guard;
    any.is::<ReasoningBlock>()
}

pub(crate) fn view_ptr(view: &ChildView) -> usize {
    Arc::as_ptr(view) as *const () as usize
}

pub(crate) fn view_update(view: &ChildView, msg: Msg) -> Cmd {
    lock_view(view).update(msg)
}

pub(crate) fn view_init(view: &ChildView) -> Cmd {
    lock_view(view).init()
}

pub(crate) fn view_set_size(view: &ChildView, width: usize, height: usize) -> Cmd {
    lock_view(view).set_size(width, height)
}

pub(crate) fn view_stop_animation(view: &ChildView) {
    lock_view(view).stop_animation();
}

pub(crate) fn view_view(view: &ChildView) -> String {
    lock_view(view).view()
}

pub(crate) fn block_ptr(block: &Block) -> usize {
    Arc::as_ptr(block) as *const () as usize
}

/// Go `messages.SessionState`: reader plus the two mutators.
pub trait SessionState: SessionStateReader {
    fn set_previous_message(&self, msg: Option<Message>);
    fn toggle_hide_tool_results(&self);
}

impl SessionState for ServiceSessionState {
    fn set_previous_message(&self, msg: Option<Message>) {
        ServiceSessionState::set_previous_message(self, msg);
    }
    fn toggle_hide_tool_results(&self) {
        ServiceSessionState::toggle_hide_tool_results(self);
    }
}

impl SessionState for EmbeddedSessionState {
    fn set_previous_message(&self, msg: Option<Message>) {
        EmbeddedSessionState::set_previous_message(self, msg);
    }
    fn toggle_hide_tool_results(&self) {
        EmbeddedSessionState::toggle_hide_tool_results(self);
    }
}

impl SessionState for StaticSessionState {
    fn set_previous_message(&self, _msg: Option<Message>) {}
    fn toggle_hide_tool_results(&self) {}
}

/// Local counterpart of `runtime.ToolCallOutputEvent`.
#[derive(Debug, Clone, Default)]
pub struct ToolCallOutputEvent {
    pub tool_call_id: String,
    pub output: String,
}

/// Local counterpart of `runtime.ToolCallResponseEvent`.
#[derive(Debug, Clone, Default)]
pub struct ToolCallResponseEvent {
    pub tool_call_id: String,
    pub response: String,
    pub result: Option<ToolCallResult>,
}

/// Local counterpart of `runtime.SessionRecoveredEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionRecoveredEvent;

/// Local counterpart of `session.RoutingDecision` (only the fields the
/// transcript consumes; `ruagent-runtime` does not model routing items yet).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RoutingDecision {
    pub id: String,
    pub invocation_id: String,
    pub step_id: String,
    pub phase: String,
    pub from_agent: String,
    pub to_agent: String,
    pub action: String,
    pub evaluator: String,
    pub selected: String,
    pub probability: Option<f64>,
    pub model: String,
    pub fallback_reason: String,
    pub reason: String,
}

/// Non-cloneable `tea.Msg` fanout reconstruction for child views.
pub(crate) enum ForwardMsg {
    Tick(crate::animation::TickMsg),
    ThemeChanged,
    ImageRenderingChanged,
    ToggleHideToolResults,
    WindowSize(WindowSizeMsg),
    ImagesLoaded(MarkdownImagesLoadedMsg),
}

impl ForwardMsg {
    fn rebuild(&self) -> Msg {
        match self {
            Self::Tick(t) => tea::msg(t.clone()),
            Self::ThemeChanged => tea::msg(ThemeChangedMsg),
            Self::ImageRenderingChanged => tea::msg(ImageRenderingChangedMsg),
            Self::ToggleHideToolResults => tea::msg(ToggleHideToolResultsMsg),
            Self::WindowSize(ws) => tea::msg(*ws),
            Self::ImagesLoaded(m) => tea::msg(m.clone()),
        }
    }
}

pub(crate) fn clone_forward_msg(msg: &Msg) -> Option<ForwardMsg> {
    if let Some(t) = msg.downcast_ref::<crate::animation::TickMsg>() {
        return Some(ForwardMsg::Tick(t.clone()));
    }
    if msg.is::<ThemeChangedMsg>() {
        return Some(ForwardMsg::ThemeChanged);
    }
    if msg.is::<ImageRenderingChangedMsg>() {
        return Some(ForwardMsg::ImageRenderingChanged);
    }
    if msg.is::<ToggleHideToolResultsMsg>() {
        return Some(ForwardMsg::ToggleHideToolResults);
    }
    if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
        return Some(ForwardMsg::WindowSize(*ws));
    }
    if let Some(m) = msg.downcast_ref::<MarkdownImagesLoadedMsg>() {
        return Some(ForwardMsg::ImagesLoaded(m.clone()));
    }
    None
}

pub(crate) fn forward_msg_to_views(
    views: &[ChildView],
    msg: &Msg,
    original: Option<Msg>,
) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    let fallback = clone_forward_msg(msg);
    let mut original = original;
    for (i, view) in views.iter().enumerate() {
        let forwarded = if views.len() == 1 {
            match original.take() {
                Some(m) => m,
                None => match fallback.as_ref() {
                    Some(f) => f.rebuild(),
                    None => Box::new(()),
                },
            }
        } else if let Some(f) = fallback.as_ref() {
            f.rebuild()
        } else {
            let _ = i;
            Box::new(())
        };
        let cmd = view_update(view, forwarded);
        if !cmd.is_none() {
            cmds.push(cmd);
        }
    }
    cmds
}

pub(crate) fn visible_assistant_content(content: &str) -> String {
    match content.split_once("<tool_call>") {
        Some((visible, _)) => visible.to_string(),
        None => content.to_string(),
    }
}

pub(crate) fn next_block_id(counter: &mut u64) -> String {
    *counter += 1;
    format!("block-{}", *counter)
}

/// Adapts a `SessionState` trait object for components that only read state.
pub(crate) struct SessionStateReaderAdapter(pub(crate) Arc<dyn SessionState>);

impl SessionStateReader for SessionStateReaderAdapter {
    fn split_diff_view(&self) -> bool {
        self.0.split_diff_view()
    }
    fn expand_thinking(&self) -> bool {
        self.0.expand_thinking()
    }
    fn yolo_mode(&self) -> bool {
        self.0.yolo_mode()
    }
    fn hide_tool_results(&self) -> bool {
        self.0.hide_tool_results()
    }
    fn current_agent_name(&self) -> String {
        self.0.current_agent_name()
    }
    fn previous_message(&self) -> Option<Message> {
        self.0.previous_message()
    }
    fn session_title(&self) -> String {
        self.0.session_title()
    }
    fn available_agents(&self) -> Vec<AgentDetails> {
        self.0.available_agents()
    }
    fn current_agent(&self) -> AgentDetails {
        self.0.current_agent()
    }
    fn pause_state(&self) -> PauseState {
        self.0.pause_state()
    }
}

pub(crate) fn session_state_reader(state: &Arc<dyn SessionState>) -> Arc<dyn SessionStateReader> {
    Arc::new(SessionStateReaderAdapter(Arc::clone(state)))
}

pub(crate) fn wrap_view(model: impl LayoutModel + 'static) -> ChildView {
    Arc::new(Mutex::new(Box::new(model) as Box<dyn LayoutModel>))
}

pub(crate) fn default_tool_renderers() -> Arc<crate::components::tool::Registry> {
    Arc::new(crate::components::tool::Registry::new())
}
