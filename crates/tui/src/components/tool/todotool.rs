//! Port of `pkg/tui/components/tool/todotool` (`component.go`, `sidebar.go`,
//! `todotool.go`): the unified todo tool shows only the tool-call header
//! (icon + name) — the TODOs themselves live in the sidebar.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ruagent_core::chat::MessageRole;
use ruagent_core::tools::ToolCallResult;
use ruagent_runtime::session::Session;
use ruagent_tools::builtin::todo::Todo;

use crate::animation::Runtime;
use crate::components::{tab, toolcommon};
use crate::core::layout::Model;
use crate::lipgloss::{self, Style};
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::Message;

const RENDER_CACHE_CAP: usize = 8;

/// Go's `todotool.New`. This component handles create,
/// create_multiple, list, and update operations.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = Arc::new(toolcommon::no_args_renderer);
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

fn render_todo_icon(st: &styles::Styles, status: &str) -> (&'static str, Style) {
    match status {
        "pending" => ("◯", st.to_be_done_style.clone()),
        "in-progress" => ("◔", st.in_progress_style.clone()),
        "completed" => ("✓", st.completed_style.clone()),
        _ => ("?", st.to_be_done_style.clone()),
    }
}

/// Todo display component for the sidebar (`todotool.SidebarComponent`).
#[derive(Debug, Clone)]
pub struct SidebarComponent {
    todos: Vec<Todo>,
    width: usize,
    render_cache: HashMap<usize, String>,
}

impl Default for SidebarComponent {
    fn default() -> Self {
        Self::new()
    }
}

impl SidebarComponent {
    pub fn new() -> Self {
        Self {
            todos: Vec::new(),
            width: 20,
            render_cache: HashMap::new(),
        }
    }

    pub fn set_size(&mut self, width: usize) {
        self.width = width;
    }

    pub fn set_todos(&mut self, result: Option<&ToolCallResult>) -> Result<(), String> {
        let Some(meta) = result.and_then(|r| r.meta.as_ref()) else {
            return Ok(());
        };
        let Ok(todos) = serde_json::from_value::<Vec<Todo>>(meta.clone()) else {
            return Ok(());
        };
        self.todos = todos;
        self.render_cache.clear();
        Ok(())
    }

    /// Shows the latest successful todo result from `sess`, sub-sessions included.
    pub fn load_from_session(&mut self, sess: &Session) {
        self.todos.clear();
        self.render_cache.clear();
        if let Some(result) = last_todo_result(sess) {
            let _ = self.set_todos(Some(&result));
        }
    }

    /// Drops the memoized render cache (e.g. on theme change).
    pub fn invalidate_cache(&mut self) {
        self.render_cache.clear();
    }

    /// Returns `(completed, total)`.
    pub fn counts(&self) -> (usize, usize) {
        let completed = self
            .todos
            .iter()
            .filter(|t| t.status == "completed")
            .count();
        (completed, self.todos.len())
    }

    pub fn render(&mut self) -> String {
        if self.todos.is_empty() {
            return String::new();
        }
        if let Some(cached) = self.render_cache.get(&self.width) {
            return cached.clone();
        }

        let st = styles::current();
        let lines: Vec<String> = self
            .todos
            .iter()
            .map(|t| self.render_todo_line(&st, t))
            .collect();
        let rendered = tab::render("TO-DO", &lines.join("\n"), self.width);

        if self.render_cache.len() >= RENDER_CACHE_CAP {
            self.render_cache.clear();
        }
        self.render_cache.insert(self.width, rendered.clone());
        rendered
    }

    fn render_todo_line(&self, st: &styles::Styles, item: &Todo) -> String {
        let (icon, style) = render_todo_icon(st, &item.status);
        let prefix = format!("{icon} ");
        let prefix_width = lipgloss::width(&prefix);
        let max_desc_width = self.width.saturating_sub(prefix_width).max(1);

        let wrapped = toolcommon::wrap_lines_words(&item.description, max_desc_width as isize);
        let indent = " ".repeat(prefix_width);

        let mut out = String::new();
        for (i, line) in wrapped.iter().enumerate() {
            if i == 0 {
                out.push_str(&prefix);
                out.push_str(line);
            } else {
                out.push('\n');
                out.push_str(&indent);
                out.push_str(line);
            }
        }
        st.tab_primary_style.render(&style.render(&out))
    }
}

fn last_todo_result(sess: &Session) -> Option<ToolCallResult> {
    let mut last: Option<ToolCallResult> = None;
    let mut todo_calls: HashSet<String> = HashSet::new();

    for item in &sess.messages {
        if let Some(sub) = &item.sub_session {
            if let Some(res) = last_todo_result(sub) {
                last = Some(res);
            }
            continue;
        }
        let Some(msg) = &item.message else {
            continue;
        };
        if msg.implicit {
            continue;
        }
        let chat_msg = &msg.message;
        match chat_msg.role {
            MessageRole::Assistant => {
                for call in &chat_msg.tool_calls {
                    let is_todo = chat_msg
                        .tool_definitions
                        .iter()
                        .any(|def| def.name == call.function.name && def.category == "todo");
                    if is_todo {
                        todo_calls.insert(call.id.clone());
                    }
                }
            }
            MessageRole::Tool
                if todo_calls.contains(&chat_msg.tool_call_id)
                    && !chat_msg.is_error
                    && chat_msg.tool_result_meta.is_some() =>
            {
                last = Some(ToolCallResult {
                    meta: chat_msg.tool_result_meta.clone(),
                    ..Default::default()
                });
            }
            _ => {}
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::Message as ChatMessage;
    use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
    use ruagent_runtime::session::{Item, Message as SessionMessage};
    use ruagent_tools::builtin::todo::TOOL_NAME_UPDATE_TODOS;

    fn todo_result(descriptions: &[&str]) -> ToolCallResult {
        let items: Vec<Todo> = descriptions
            .iter()
            .map(|d| Todo {
                id: (*d).into(),
                description: (*d).into(),
                status: "pending".into(),
            })
            .collect();
        ToolCallResult {
            meta: Some(serde_json::to_value(items).unwrap()),
            ..Default::default()
        }
    }

    #[test]
    fn render_cache_reflects_todo_changes() {
        let _g = styles::test_lock();
        let mut c = SidebarComponent::new();
        c.set_size(40);

        c.set_todos(Some(&todo_result(&["alpha task"]))).unwrap();
        let first = c.render();
        assert!(first.contains("alpha"));
        assert_eq!(first, c.render());

        c.set_todos(Some(&todo_result(&["beta task"]))).unwrap();
        let second = c.render();
        assert!(second.contains("beta"));
        assert!(!second.contains("alpha"));
    }

    #[test]
    fn render_cache_keyed_by_width() {
        let _g = styles::test_lock();
        let mut c = SidebarComponent::new();
        c.set_todos(Some(&todo_result(&[
            "a task with a fairly long description that wraps",
        ])))
        .unwrap();

        c.set_size(50);
        let wide = c.render();
        c.set_size(20);
        let narrow = c.render();
        c.set_size(50);
        let wide_again = c.render();

        assert_ne!(wide, narrow);
        assert_eq!(wide, wide_again);
        assert!(narrow.matches('\n').count() > wide.matches('\n').count());
    }

    #[test]
    fn invalidate_cache_forces_recompute() {
        let _g = styles::test_lock();
        let mut c = SidebarComponent::new();
        c.set_size(40);
        c.set_todos(Some(&todo_result(&["a task"]))).unwrap();

        let _ = c.render();
        assert!(!c.render_cache.is_empty());
        c.invalidate_cache();
        assert!(c.render_cache.is_empty());
    }

    #[test]
    fn render_cache_bounded() {
        let _g = styles::test_lock();
        let mut c = SidebarComponent::new();
        c.set_todos(Some(&todo_result(&["a task"]))).unwrap();
        for w in 20..200 {
            c.set_size(w);
            let _ = c.render();
        }
        assert!(c.render_cache.len() <= RENDER_CACHE_CAP);
    }

    #[test]
    fn load_from_session_shows_last_todo_list() {
        let _g = styles::test_lock();
        let todo_tool = Tool {
            name: TOOL_NAME_UPDATE_TODOS.into(),
            category: "todo".into(),
            ..Default::default()
        };
        let call = |id: &str, tool: Tool| {
            Item::message(SessionMessage::agent(
                "root",
                ChatMessage {
                    role: MessageRole::Assistant,
                    tool_calls: vec![ToolCall {
                        id: id.into(),
                        function: FunctionCall {
                            name: tool.name.clone(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }],
                    tool_definitions: vec![tool],
                    ..Default::default()
                },
            ))
        };
        let unknown_then_todo = Item::message(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                tool_calls: vec![
                    ToolCall {
                        id: "unknown".into(),
                        function: FunctionCall {
                            name: "hallucinated".into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    ToolCall {
                        id: "last".into(),
                        function: FunctionCall {
                            name: todo_tool.name.clone(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ],
                tool_definitions: vec![todo_tool.clone()],
                ..Default::default()
            },
        ));
        let result = |id: &str, is_error: bool, descriptions: &[&str]| {
            Item::message(SessionMessage::agent(
                "root",
                ChatMessage {
                    role: MessageRole::Tool,
                    tool_call_id: id.into(),
                    is_error,
                    tool_result_meta: todo_result(descriptions).meta,
                    ..Default::default()
                },
            ))
        };

        let child = Session {
            messages: vec![
                call("child", todo_tool.clone()),
                result("child", false, &["delegated"]),
            ],
            ..Default::default()
        };

        let sess = Session {
            messages: vec![
                call("first", todo_tool.clone()),
                result("first", false, &["first"]),
                Item::sub_session(child.clone()),
                call("second", todo_tool.clone()),
                result("second", false, &["plan", "ship"]),
                call("failed", todo_tool.clone()),
                result("failed", true, &[]),
                call(
                    "other",
                    Tool {
                        name: "shell".into(),
                        category: "shell".into(),
                        ..Default::default()
                    },
                ),
                result("other", false, &["not a todo"]),
            ],
            ..Default::default()
        };

        let mut c = SidebarComponent::new();
        c.set_size(100);
        c.load_from_session(&sess);
        assert_eq!(c.counts().1, 2);
        assert!(c.render().contains("ship"));

        let sess2 = Session {
            messages: vec![
                call("first", todo_tool.clone()),
                result("first", false, &["first"]),
                Item::sub_session(child),
            ],
            ..Default::default()
        };
        c.load_from_session(&sess2);
        assert!(c.render().contains("delegated"));

        let sess3 = Session {
            messages: vec![
                call("first", todo_tool),
                result("first", false, &["first"]),
                unknown_then_todo,
                result("unknown", false, &["not a todo either"]),
                result("last", false, &["after an unknown tool"]),
            ],
            ..Default::default()
        };
        c.load_from_session(&sess3);
        assert!(c.render().contains("after an unknown tool"));

        c.load_from_session(&Session::default());
        assert!(c.render().is_empty());
    }
}
