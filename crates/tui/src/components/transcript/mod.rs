//! Port of `docker-agent/pkg/tui/components/transcript/transcript.go`.

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{Tool, ToolCall};
use ruagent_tools::builtin::transfertask::TOOL_NAME_TRANSFER_TASK;

use crate::animation::{Runtime, TickMsg};
use crate::components::message::{MarkdownImagesLoadedMsg, MessageView};
use crate::components::tool::Registry;
use crate::core::layout::{Model, Sizeable};
use crate::messages::{ImageRenderingChangedMsg, ThemeChangedMsg};
use crate::service::SessionStateReader;
use crate::tea::{self, batch, Cmd, Msg, WindowSizeMsg};
use crate::types::{agent, tool_call_message, Message, MessageType, ToolStatus};

enum TranscriptView {
    Message(Box<MessageView>),
    Tool(Box<dyn Model>),
}

impl TranscriptView {
    fn init(&mut self) -> Cmd {
        match self {
            Self::Message(v) => Model::init(v.as_mut()),
            Self::Tool(v) => v.init(),
        }
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        match self {
            Self::Message(v) => Model::update(v.as_mut(), msg),
            Self::Tool(v) => v.update(msg),
        }
    }

    fn view(&mut self) -> String {
        match self {
            Self::Message(v) => Model::view(v.as_mut()),
            Self::Tool(v) => v.view(),
        }
    }

    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        match self {
            Self::Message(v) => Sizeable::set_size(v.as_mut(), width, height),
            Self::Tool(v) => v.set_size(width, height),
        }
    }

    fn stop_animation(&mut self) {
        match self {
            Self::Message(v) => Model::stop_animation(v.as_mut()),
            Self::Tool(v) => v.stop_animation(),
        }
    }
}

pub type TranscriptOption = Box<dyn FnOnce(&mut Transcript)>;

pub fn with_tool_renderers(registry: Arc<Registry>) -> TranscriptOption {
    Box::new(move |t| {
        t.tool_renderers = registry;
    })
}

/// `tea.Msg` is a non-cloneable boxed value; fanout to several views
/// reconstructs the few message types the ported views consume.
enum ForwardMsg {
    Tick(TickMsg),
    ThemeChanged,
    ImageRenderingChanged,
    WindowSize(WindowSizeMsg),
    ImagesLoaded(MarkdownImagesLoadedMsg),
}

impl ForwardMsg {
    fn rebuild(&self) -> Msg {
        match self {
            Self::Tick(t) => tea::msg(t.clone()),
            Self::ThemeChanged => tea::msg(ThemeChangedMsg),
            Self::ImageRenderingChanged => tea::msg(ImageRenderingChangedMsg),
            Self::WindowSize(ws) => tea::msg(*ws),
            Self::ImagesLoaded(m) => tea::msg(m.clone()),
        }
    }
}

fn clone_forward_msg(msg: &Msg) -> Option<ForwardMsg> {
    if let Some(t) = msg.downcast_ref::<TickMsg>() {
        return Some(ForwardMsg::Tick(t.clone()));
    }
    if msg.is::<ThemeChangedMsg>() {
        return Some(ForwardMsg::ThemeChanged);
    }
    if msg.is::<ImageRenderingChangedMsg>() {
        return Some(ForwardMsg::ImageRenderingChanged);
    }
    if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
        return Some(ForwardMsg::WindowSize(*ws));
    }
    if let Some(m) = msg.downcast_ref::<MarkdownImagesLoadedMsg>() {
        return Some(ForwardMsg::ImagesLoaded(m.clone()));
    }
    None
}

pub struct Transcript {
    tool_renderers: Arc<Registry>,
    ar: Arc<Runtime>,
    state: Arc<dyn SessionStateReader>,
    msgs: Vec<Arc<Mutex<Message>>>,
    views: Vec<TranscriptView>,
    width: usize,
}

impl Transcript {
    pub fn new(
        ar: Arc<Runtime>,
        state: Arc<dyn SessionStateReader>,
        opts: Vec<TranscriptOption>,
    ) -> Self {
        let mut t = Self {
            tool_renderers: Arc::new(Registry::new()),
            ar,
            state,
            msgs: Vec::new(),
            views: Vec::new(),
            width: 80,
        };
        for opt in opts {
            opt(&mut t);
        }
        t
    }

    pub fn append(&mut self, msg: Message) -> Cmd {
        let msg_arc = Arc::new(Mutex::new(msg));
        let mut view = self.new_view(&msg_arc);
        let cmd = view.init();
        self.msgs.push(msg_arc);
        self.views.push(view);
        cmd
    }

    fn new_view(&self, msg: &Arc<Mutex<Message>>) -> TranscriptView {
        let is_tool = msg.lock().expect("message lock").kind == MessageType::ToolCall;
        let mut view = if is_tool {
            TranscriptView::Tool(self.tool_renderers.new_view(
                self.ar.clone(),
                msg.clone(),
                self.state.clone(),
            ))
        } else {
            let snapshot = msg.lock().expect("message lock").clone();
            TranscriptView::Message(Box::new(MessageView::new(self.ar.clone(), snapshot)))
        };
        let _ = view.set_size(self.width, 0);
        view
    }

    pub fn append_to_last_message(&mut self, agent_name: &str, content: &str) -> Cmd {
        self.remove_last(MessageType::Spinner);
        let n = self.msgs.len();
        if n > 0 {
            let snapshot = {
                let mut last = self.msgs[n - 1].lock().expect("message lock");
                if last.kind == MessageType::Assistant && last.sender == agent_name {
                    last.content.push_str(content);
                    Some(last.clone())
                } else {
                    None
                }
            };
            if let Some(snapshot) = snapshot {
                if let Some(TranscriptView::Message(v)) = self.views.get_mut(n - 1) {
                    return v.set_message(snapshot);
                }
                return Cmd::none();
            }
        }
        self.append(agent(MessageType::Assistant, agent_name, content))
    }

    pub fn add_or_update_tool_call(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_def: Tool,
        status: ToolStatus,
    ) -> Cmd {
        for i in (0..self.msgs.len()).rev() {
            let same_status = {
                let mut msg = self.msgs[i].lock().expect("message lock");
                if msg.kind != MessageType::ToolCall || msg.tool_call.id != tool_call.id {
                    continue;
                }
                if !tool_call.function.arguments.is_empty() {
                    if status == ToolStatus::Pending {
                        msg.tool_call
                            .function
                            .arguments
                            .push_str(&tool_call.function.arguments);
                    } else {
                        msg.tool_call.function.arguments = tool_call.function.arguments.clone();
                    }
                }
                msg.tool_status == status
            };
            if same_status {
                return Cmd::none();
            }
            return self.refresh_tool_view(i, status);
        }
        self.remove_last(MessageType::Spinner);
        self.append(tool_call_message(agent_name, tool_call, tool_def, status))
    }

    pub fn set_tool_status(&mut self, call_id: &str, status: ToolStatus) -> (Cmd, bool) {
        for i in (0..self.msgs.len()).rev() {
            let matched = {
                let msg = self.msgs[i].lock().expect("message lock");
                msg.kind == MessageType::ToolCall && msg.tool_call.id == call_id
            };
            if matched {
                return (self.refresh_tool_view(i, status), true);
            }
        }
        (Cmd::none(), false)
    }

    pub fn finalize_tool_calls(&mut self, status: ToolStatus) {
        for i in 0..self.msgs.len() {
            let should_finalize = {
                let msg = self.msgs[i].lock().expect("message lock");
                msg.kind == MessageType::ToolCall
                    && matches!(
                        msg.tool_status,
                        ToolStatus::Pending | ToolStatus::Running | ToolStatus::Confirmation
                    )
            };
            if should_finalize {
                let _ = self.refresh_tool_view(i, status);
            }
        }
    }

    fn refresh_tool_view(&mut self, i: usize, status: ToolStatus) -> Cmd {
        let msg = self.msgs[i].clone();
        msg.lock().expect("message lock").set_tool_status(status);
        self.views[i].stop_animation();
        let mut view = self.new_view(&msg);
        let cmd = view.init();
        self.views[i] = view;
        cmd
    }

    pub fn last_is(&self, typ: MessageType) -> bool {
        self.msgs
            .last()
            .is_some_and(|m| m.lock().expect("message lock").kind == typ)
    }

    pub fn remove_last(&mut self, typ: MessageType) {
        if !self.last_is(typ) {
            return;
        }
        if let Some(mut view) = self.views.pop() {
            view.stop_animation();
        }
        self.msgs.pop();
    }

    pub fn update(&mut self, msg: Msg) -> Cmd {
        let mut cmds = Vec::new();
        if self.views.len() == 1 {
            let cmd = self.views[0].update(msg);
            if !cmd.is_none() {
                cmds.push(cmd);
            }
            return batch(cmds);
        }
        let Some(forward) = clone_forward_msg(&msg) else {
            return batch(cmds);
        };
        for v in &mut self.views {
            let cmd = v.update(forward.rebuild());
            if !cmd.is_none() {
                cmds.push(cmd);
            }
        }
        batch(cmds)
    }

    pub fn render(&mut self, width: usize) -> String {
        self.set_width(width);
        let mut lines: Vec<String> = Vec::new();
        for i in 0..self.views.len() {
            let rendered = self.views[i].view();
            if rendered.is_empty() {
                continue;
            }
            if !lines.is_empty() && !self.groups_with_previous(i) {
                lines.push(String::new());
            }
            let trimmed = rendered.strip_suffix('\n').unwrap_or(&rendered);
            lines.extend(trimmed.split('\n').map(str::to_string));
        }
        lines.join("\n")
    }

    fn groups_with_previous(&self, i: usize) -> bool {
        if i == 0 {
            return false;
        }
        let cur = self.msgs[i].lock().expect("message lock");
        let prev = self.msgs[i - 1].lock().expect("message lock");
        cur.kind == MessageType::ToolCall
            && prev.kind == MessageType::ToolCall
            && cur.tool_call.function.name != TOOL_NAME_TRANSFER_TASK
    }

    fn set_width(&mut self, width: usize) {
        if width == self.width {
            return;
        }
        self.width = width;
        for v in &mut self.views {
            let _ = v.set_size(width, 0);
        }
    }

    pub fn rebuild(&mut self) -> Cmd {
        self.stop_animations();
        let mut cmds = Vec::new();
        for i in 0..self.msgs.len() {
            let msg = self.msgs[i].clone();
            let mut v = self.new_view(&msg);
            let cmd = v.init();
            self.views[i] = v;
            if !cmd.is_none() {
                cmds.push(cmd);
            }
        }
        batch(cmds)
    }

    pub fn stop_animations(&mut self) {
        for v in &mut self.views {
            v.stop_animation();
        }
    }

    pub fn messages(&self) -> &[Arc<Mutex<Message>>] {
        &self.msgs
    }
}
