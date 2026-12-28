//! Port of `pkg/leantui/ui/tool.go`: tool-call render state and box layout.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::tools::{Tool, ToolCall};
use ruagent_tools::builtin::{
    filesystem::{
        types::WriteFileArgs, TOOL_NAME_DIRECTORY_TREE, TOOL_NAME_LIST_DIRECTORY,
        TOOL_NAME_READ_FILE, TOOL_NAME_READ_MULTIPLE_FILES, TOOL_NAME_SEARCH_FILES_CONTENT,
        TOOL_NAME_WRITE_FILE,
    },
    handoff::TOOL_NAME_HANDOFF,
    plan::{
        TOOL_NAME_EXPORT_PLAN_TO_FILE, TOOL_NAME_GET_PLAN_STATUS, TOOL_NAME_SET_PLAN_STATUS,
        TOOL_NAME_UPDATE_PLAN_FROM_FILE, TOOL_NAME_WRITE_PLAN,
    },
    shell::TOOL_NAME_SHELL,
    todo::{
        TOOL_NAME_CREATE_TODO, TOOL_NAME_CREATE_TODOS, TOOL_NAME_LIST_TODOS,
        TOOL_NAME_UPDATE_TODOS,
    },
    transfertask::TOOL_NAME_TRANSFER_TASK,
};
use ruagent_tui::animation::Runtime;
use ruagent_tui::ansi::strip;
use ruagent_tui::components::tool::{
    codemode, directorytree, handoff, listdirectory, plantool, readfile, readmultiplefiles,
    searchfilescontent, shell, todotool, transfertask, writefile, Builder, Registry,
};
use ruagent_tui::components::toolcommon::with_running_time;
use ruagent_tui::service::{SessionStateReader, StaticSessionState};
use ruagent_tui::styles;
use ruagent_tui::types::{tool_call_message, Message, ToolStatus};

use super::image::{render_inline_image, InlineImage};
use super::style::{st_muted, st_tool_box};
use super::text::{display_width, wrap_ansi};

pub const MAX_TOOL_OUTPUT_LINES: usize = 12;

/// `ToolView`: the render state of a single tool call.
#[derive(Clone)]
pub struct ToolView {
    pub(crate) renderers: Arc<Registry>,
    pub(crate) message: Option<Message>,
    pub(crate) images: Vec<InlineImage>,
    last_width: usize,
    last_lines: Vec<String>,
    pub(crate) full_file_preview: bool,
    pub(crate) write_args: WriteFileArgs,
    #[allow(dead_code)]
    pub(crate) block_id: usize,
}

impl Default for ToolView {
    fn default() -> Self {
        Self {
            renderers: new_default_registry(),
            message: None,
            images: Vec::new(),
            last_width: 0,
            last_lines: Vec::new(),
            full_file_preview: false,
            write_args: WriteFileArgs::default(),
            block_id: 0,
        }
    }
}

impl ToolView {
    /// `NewToolView`: creates a tool call render model.
    pub fn new(agent_name: &str, tool_call: ToolCall, tool_def: Tool, status: ToolStatus) -> Self {
        let def = ensure_tool_definition(&tool_call, tool_def);
        Self {
            message: Some(tool_call_message(agent_name, tool_call, def, status)),
            renderers: new_default_registry(),
            ..Default::default()
        }
    }

    pub fn message(&self) -> Option<&Message> {
        self.message.as_ref()
    }

    pub fn message_mut(&mut self) -> Option<&mut Message> {
        self.message.as_mut()
    }

    pub fn set_images(&mut self, images: Vec<InlineImage>) {
        self.images = images;
    }

    fn should_keep_last_pending_lines(&self, width: usize, lines: &[String]) -> bool {
        let Some(msg) = &self.message else {
            return false;
        };
        if msg.tool_status != ToolStatus::Pending
            || self.last_width != width
            || self.last_lines.is_empty()
        {
            return false;
        }
        if lines.is_empty() || lines.len() < self.last_lines.len() {
            return true;
        }
        lines.len() == self.last_lines.len()
            && total_content_width(lines) < total_content_width(&self.last_lines)
    }
}

/// Mirrors `pkg/tui/components/tool/defaults/defaults.go` (`NewRegistry`).
pub(crate) fn new_default_registry() -> Arc<Registry> {
    let r = Registry::new();
    let builders: &[(&str, Builder)] = &[
        (
            "run_tools_with_javascript",
            Arc::new(|ar, msg, ss| Some(codemode::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_TRANSFER_TASK,
            Arc::new(|ar, msg, ss| Some(transfertask::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_HANDOFF,
            Arc::new(|ar, msg, ss| Some(handoff::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_WRITE_FILE,
            Arc::new(|ar, msg, ss| Some(writefile::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_READ_FILE,
            Arc::new(|ar, msg, ss| Some(readfile::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_READ_MULTIPLE_FILES,
            Arc::new(|ar, msg, ss| Some(readmultiplefiles::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_LIST_DIRECTORY,
            Arc::new(|ar, msg, ss| Some(listdirectory::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_DIRECTORY_TREE,
            Arc::new(|ar, msg, ss| Some(directorytree::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_SEARCH_FILES_CONTENT,
            Arc::new(|ar, msg, ss| Some(searchfilescontent::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_SHELL,
            Arc::new(|ar, msg, ss| Some(shell::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_CREATE_TODO,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_CREATE_TODOS,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_UPDATE_TODOS,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_LIST_TODOS,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_WRITE_PLAN,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_SET_PLAN_STATUS,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_GET_PLAN_STATUS,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_UPDATE_PLAN_FROM_FILE,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_EXPORT_PLAN_TO_FILE,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
    ];
    for (key, b) in builders {
        r.register_builtin(key, b.clone());
    }
    Arc::new(r)
}

/// `EnsureToolDefinition`: fills a missing tool definition name from the call.
pub fn ensure_tool_definition(tool_call: &ToolCall, mut tool_def: Tool) -> Tool {
    if tool_def.name.is_empty() {
        tool_def.name = tool_call.function.name.clone();
    }
    tool_def
}

/// `RenderTool`: uses the full builtin renderer bundle, like the normal TUI.
pub fn render_tool(t: &mut ToolView, width: usize) -> Vec<String> {
    render_tool_with_state(t, width, Duration::ZERO, None)
}

/// `RenderToolWithState`: renders a tool call using session state.
pub fn render_tool_with_state(
    t: &mut ToolView,
    width: usize,
    elapsed: Duration,
    session_state: Option<Arc<dyn SessionStateReader>>,
) -> Vec<String> {
    let width = width.max(1);
    let Some(base_msg) = t.message.as_ref() else {
        return Vec::new();
    };
    let state: Arc<dyn SessionStateReader> =
        session_state.unwrap_or_else(|| Arc::new(StaticSessionState::default()));

    let box_style = st_tool_box(width);
    let inner_width = width.saturating_sub(box_style.get_horizontal_frame_size()).max(1);

    let ar = Runtime::new_snapshot_runtime(elapsed);
    let mut msg = base_msg.clone();
    msg.hide_tool_progress = true;
    let is_write_file = msg.tool_call.function.name == TOOL_NAME_WRITE_FILE;

    let content = if is_write_file {
        t.render_write_file(&msg, ar, state.as_ref(), inner_width)
    } else {
        let msg_arc = Arc::new(Mutex::new(msg.clone()));
        let mut view = t.renderers.new_view(ar, msg_arc, state);
        view.set_size(inner_width, 0);
        view.view()
    };

    let content = with_running_time(&content, &msg, inner_width as isize);
    let mut lines = split_rendered_lines(&render_tool_box(&content, width), width);
    for img in &t.images {
        lines.extend(render_inline_image(img, width));
    }

    if !is_write_file && t.should_keep_last_pending_lines(width, &lines) {
        return t.last_lines.clone();
    }
    let status = t
        .message
        .as_ref()
        .map(|m| m.tool_status)
        .unwrap_or(ToolStatus::Pending);
    if status == ToolStatus::Pending && !lines.is_empty() {
        t.last_width = width;
        t.last_lines = lines.clone();
    } else if status != ToolStatus::Pending {
        t.last_lines.clear();
        t.last_width = 0;
    }
    lines
}

fn render_tool_box(content: &str, width: usize) -> String {
    let content = content.trim_end_matches('\n');
    if content.is_empty() {
        return String::new();
    }
    styles::render_composite(&st_tool_box(width), content)
}

fn total_content_width(lines: &[String]) -> usize {
    lines
        .iter()
        .map(|line| display_width(strip(line).trim_end_matches(' ')))
        .sum()
}

pub(crate) fn split_rendered_lines(rendered: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let rendered = rendered.trim_end_matches('\n');
    if rendered.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in rendered.split('\n') {
        if display_width(line) > width {
            out.extend(wrap_ansi(line, width));
        } else {
            out.push(line.to_string());
        }
    }
    out
}

/// `RenderToolOutput`: renders plain streamed shell output.
pub fn render_tool_output(output: &str, width: usize) -> Vec<String> {
    let trimmed = output.trim_end_matches('\n');
    let mut lines: Vec<&str> = trimmed.split('\n').collect();
    let mut out = Vec::new();
    if lines.len() > MAX_TOOL_OUTPUT_LINES {
        let hidden = lines.len() - MAX_TOOL_OUTPUT_LINES;
        out.push(format!(
            "  {}",
            st_muted().render(&format!("… ({hidden} earlier lines)"))
        ));
        lines = lines[lines.len() - MAX_TOOL_OUTPUT_LINES..].to_vec();
    }
    let inner = width.saturating_sub(2);
    for l in lines {
        for wl in wrap_ansi(l, inner) {
            out.push(format!("  {}", st_muted().render(&wl)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::SystemTime;

    use ruagent_core::tools::{FunctionCall, ToolAnnotations, ToolCallResult};
    use ruagent_tui::components::tool::defaulttool;
    use ruagent_tui::service::SessionState;

    use super::*;
    use crate::ui::toolstate::{ToolResult, ToolTracker};

    fn make_call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            kind: "function".to_string(),
            function: FunctionCall {
                name: name.to_string(),
                arguments: args.to_string(),
            },
            ..Default::default()
        }
    }

    fn make_def(name: &str, title: &str) -> Tool {
        Tool {
            name: name.to_string(),
            annotations: ToolAnnotations {
                title: title.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    // TestRunningToolFooter
    #[test]
    fn running_tool_footer() {
        for name in ["shell", "write_file", "custom_tool", "transfer_task"] {
            let mut view = ToolView::new(
                "root",
                make_call(
                    "",
                    name,
                    r#"{"cmd":"pwd","path":"/tmp/file","content":"preview","agent":"helper","task":"help"}"#,
                ),
                make_def(name, ""),
                ToolStatus::Running,
            );
            let started = SystemTime::now() - Duration::from_millis(5100);
            view.message_mut().unwrap().started_at = Some(started);
            let render = |v: &mut ToolView| {
                strip(&render_tool_with_state(v, 80, Duration::ZERO, None).join("\n"))
            };
            let text = render(&mut view);
            assert_eq!(text.matches("Running for 5s").count(), 1, "tool {name}");
            assert!(text.trim().ends_with("Running for 5s"), "tool {name}");
            if name == "write_file" {
                assert!(text.contains("preview"));
            }
            view.message_mut().unwrap().started_at =
                Some(SystemTime::now() - Duration::from_millis(90100));
            assert!(render(&mut view).contains("Running for 1m30s"));
            for status in [
                ToolStatus::Pending,
                ToolStatus::Confirmation,
                ToolStatus::Completed,
                ToolStatus::Error,
            ] {
                view.message_mut().unwrap().tool_status = status;
                assert!(!render(&mut view).contains("Running for"));
            }
        }
    }

    // TestFinishedToolRetainsDuration
    #[test]
    fn finished_tool_retains_duration() {
        for failed in [false, true] {
            for finalize in [false, true] {
                let mut tracker = ToolTracker::new();
                let call = make_call("call", "shell", r#"{"cmd":"pwd"}"#);
                tracker.upsert("root", call.clone(), make_def("shell", ""), ToolStatus::Running);
                let started = SystemTime::now() - Duration::from_millis(5100);
                tracker
                    .get_mut(&call.id)
                    .unwrap()
                    .message_mut()
                    .unwrap()
                    .started_at = Some(started);
                let label = if failed { "Failed after 5s" } else { "Completed in 5s" };
                let status = if failed {
                    ToolStatus::Error
                } else {
                    ToolStatus::Completed
                };
                let mut snapshot = if finalize {
                    tracker.finalize_all(status).into_iter().next().unwrap()
                } else {
                    tracker
                        .finish(
                            &call.id,
                            ToolResult {
                                result: Some(ToolCallResult {
                                    is_error: failed,
                                    ..Default::default()
                                }),
                                ..Default::default()
                            },
                        )
                        .unwrap()
                };
                assert!(snapshot.message().unwrap().finished_at.is_some());
                let first = render_tool_with_state(&mut snapshot, 80, Duration::ZERO, None);
                assert!(strip(&first.join("\n")).contains(label));
                assert_eq!(
                    first,
                    render_tool_with_state(&mut snapshot, 80, Duration::from_secs(10), None)
                );
                let narrow = render_tool_with_state(&mut snapshot, 40, Duration::ZERO, None);
                assert!(strip(&narrow.join("\n")).contains(label));
            }
        }
    }

    // TestToolViewReusesInstanceRegistry
    #[test]
    fn tool_view_reuses_instance_registry() {
        let call = make_call("call", "shell", r#"{"cmd":"pwd"}"#);
        let mut view = ToolView::new("root", call.clone(), make_def("shell", ""), ToolStatus::Completed);
        let mut other = ToolView::new("root", call, make_def("shell", ""), ToolStatus::Completed);
        let registry = Arc::clone(&view.renderers);
        assert!(!Arc::ptr_eq(&registry, &other.renderers));

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        registry.register(
            "shell",
            Arc::new(move |ar, msg, state| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                Some(defaulttool::new(ar, msg, state))
            }),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        for frame in 0..3 {
            assert!(!render_tool_with_state(
                &mut view,
                80,
                Duration::from_millis(frame * 100),
                None
            )
            .is_empty());
            assert!(Arc::ptr_eq(&registry, &view.renderers));
            assert_eq!(calls.load(Ordering::SeqCst), (frame + 1) as usize);
        }
        let mut cloned = view.clone();
        render_tool(&mut cloned, 80);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        render_tool(&mut other, 80);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    // TestToolViewSnapshotsRetainRegistry
    #[test]
    fn tool_view_snapshots_retain_registry() {
        for finalize in [false, true] {
            let mut tracker = ToolTracker::new();
            let call = make_call("call", "shell", r#"{"cmd":"pwd"}"#);
            let def = make_def("shell", "");
            tracker.upsert("root", call.clone(), def.clone(), ToolStatus::Running);
            let original = tracker.get(&call.id).unwrap().clone();
            let mut snapshot = if finalize {
                let views = tracker.finalize_all(ToolStatus::Completed);
                assert_eq!(views.len(), 1);
                views.into_iter().next().unwrap()
            } else {
                tracker
                    .finish(
                        &call.id,
                        ToolResult {
                            tool_definition: def,
                            ..Default::default()
                        },
                    )
                    .unwrap()
            };
            assert!(tracker.empty());
            assert!(Arc::ptr_eq(&original.renderers, &snapshot.renderers));
            assert_eq!(original.message().unwrap().tool_status, ToolStatus::Running);
            assert_eq!(snapshot.message().unwrap().tool_status, ToolStatus::Completed);
            assert!(render_tool(&mut snapshot, 80).join("\n").contains("pwd"));
        }
    }

    // TestRenderToolWithoutRegistry
    #[test]
    fn render_tool_without_registry() {
        let mut empty = ToolView::default();
        assert!(render_tool_with_state(&mut empty, 0, Duration::ZERO, None).is_empty());

        let mut view = ToolView {
            message: Some(tool_call_message(
                "root",
                make_call("", "shell", r#"{"cmd":"pwd"}"#),
                make_def("shell", ""),
                ToolStatus::Completed,
            )),
            ..Default::default()
        };
        let first = render_tool_with_state(&mut view, 80, Duration::ZERO, None);
        assert_eq!(first, render_tool_with_state(&mut view, 80, Duration::ZERO, None));
        assert!(first.join("\n").contains("pwd"));
    }

    // TestWriteFileStreamingPreview
    #[test]
    fn write_file_streaming_preview() {
        let mut tracker = ToolTracker::new();
        let definition = make_def("write_file", "Write");
        let call = make_call(
            "write",
            "write_file",
            r#"{"path":"/tmp/file","content":"first\nsec"#,
        );
        tracker.upsert("root", call.clone(), definition, ToolStatus::Pending);
        let first = render_tool_with_state(
            tracker.get_mut(&call.id).unwrap(),
            80,
            Duration::ZERO,
            None,
        )
        .join("\n");
        assert!(first.contains("Write"));
        assert!(!first.contains("write_file"));
        assert!(first.contains("first"));
        assert!(first.contains("sec"));
        for fragment in [r#"ond\"#, r#"nthird\u26"#, r#"03"}"#] {
            tracker.upsert(
                "root",
                make_call(&call.id, "write_file", fragment),
                make_def("write_file", ""),
                ToolStatus::Pending,
            );
            let rendered = render_tool_with_state(
                tracker.get_mut(&call.id).unwrap(),
                80,
                Duration::ZERO,
                None,
            )
            .join("\n");
            assert!(rendered.contains("Write"));
            assert!(rendered.contains("second"));
        }
        let rendered = render_tool_with_state(
            tracker.get_mut(&call.id).unwrap(),
            80,
            Duration::ZERO,
            None,
        )
        .join("\n");
        assert!(rendered.contains("third☃"));
        let mut snapshot = tracker.finish(&call.id, ToolResult::default()).unwrap();
        let final_str = render_tool(&mut snapshot, 80).join("\n");
        assert!(final_str.contains("Write"));
        assert!(final_str.contains("third☃"));
    }

    // TestWriteFilePreviewHideAndError
    #[test]
    fn write_file_preview_hide_and_error() {
        let mut view = ToolView::new(
            "root",
            make_call(
                "",
                "write_file",
                r#"{"path":"/tmp/file","content":"secret"}"#,
            ),
            make_def("write_file", ""),
            ToolStatus::Error,
        );
        view.message_mut().unwrap().content = "permission denied".to_string();
        let rendered = render_tool(&mut view, 20).join("\n");
        assert!(!rendered.contains("secret"));
        assert!(rendered.contains("permission denied"));

        let state = Arc::new(SessionState::new(None));
        state.set_hide_tool_results(true);
        let rendered = render_tool_with_state(&mut view, 80, Duration::ZERO, Some(state)).join("\n");
        assert!(!rendered.contains("secret"));
        assert!(!rendered.contains("permission denied"));
    }

    // TestToolTitlesPersistAcrossLifecycle
    #[test]
    fn tool_titles_persist_across_lifecycle() {
        for (name, title, args) in [
            ("shell", "Shell", r#"{"cmd":"pwd"}"#),
            ("read_file", "Read", r#"{"path":"/tmp/file"}"#),
            ("custom_tool", "Custom Tool", r#"{"value":"test"}"#),
            ("untitled_tool", "", r#"{"value":"test"}"#),
        ] {
            let mut tracker = ToolTracker::new();
            let call = make_call("call", name, args);
            let definition = make_def(name, title);
            let assert_title = |view: &mut ToolView| {
                let rendered = render_tool_with_state(view, 80, Duration::ZERO, None).join("\n");
                if title.is_empty() {
                    assert!(rendered.contains(name));
                } else {
                    assert!(rendered.contains(title));
                    assert!(!rendered.contains(name));
                }
            };
            tracker.upsert("root", call.clone(), definition, ToolStatus::Pending);
            assert_title(tracker.get_mut(&call.id).unwrap());
            tracker.upsert(
                "root",
                make_call(&call.id, name, ""),
                make_def(name, ""),
                ToolStatus::Pending,
            );
            assert_title(tracker.get_mut(&call.id).unwrap());
            tracker.upsert("root", call.clone(), make_def(name, ""), ToolStatus::Running);
            assert_title(tracker.get_mut(&call.id).unwrap());
            let mut fin = tracker
                .finish(
                    &call.id,
                    ToolResult {
                        tool_definition: make_def(name, ""),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_title(&mut fin);
        }
    }
}
