//! Port of `pkg/leantui/ui/transcript.go`: scrollable conversation blocks,
//! in-progress streamed block, and in-flight tool calls.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::tools::{Tool, ToolCall};
use ruagent_tui::animation::CHAT;
use ruagent_tui::components::markdown::strip_terminal_controls;
use ruagent_tui::service::SessionStateReader;
use ruagent_tui::streamcontent::Identity;
use ruagent_tui::types::ToolStatus;

use crate::shims::markdowntransform::{Display, Input, Surface};

use super::render::{
    render_assistant_lines, render_pending_user_lines, render_reasoning_lines,
    render_transformed_lines,
};
use super::style::{st_accent, st_muted};
use super::tool::{render_tool_with_state, ToolView};
use super::toolstate::{ToolResult, ToolTracker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Reasoning,
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PendingUserKind {
    #[default]
    Steer,
    FollowUp,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingUserMessage {
    pub id: String,
    pub display: String,
    pub content: String,
    pub kind: PendingUserKind,
    pub recall: bool,
}

struct PendingBlock {
    id: usize,
    kind: BlockKind,
    identity: Identity,
    text: String,
    markdown: Option<AssistantMarkdown>,
}

struct AssistantMarkdown {
    surface: Surface,
    version: u64,
    streaming: bool,
}

impl AssistantMarkdown {
    fn refresh(&mut self, display: &Display) -> bool {
        let version = display.version(&self.surface);
        if version == self.version {
            return false;
        }
        self.version = version;
        true
    }
}

enum BlockRender {
    Custom(Box<dyn FnMut(usize) -> Vec<String>>),
    Text,
}

struct Block {
    id: usize,
    render: BlockRender,
    identity: Identity,
    kind: BlockKind,
    text: String,
    markdown: Option<AssistantMarkdown>,
    cache_w: usize,
    cache: Vec<String>,
    cached: bool,
}

impl Block {
    fn complete(&mut self) {
        if let Some(md) = self.markdown.as_mut() {
            if md.streaming {
                md.streaming = false;
                self.cached = false;
            }
        }
    }
}

/// `Transcript`: owns everything that scrolls: the finalized conversation
/// blocks, the in-progress streamed block, and the in-flight tool calls.
pub struct Transcript {
    markdown_display: Option<Arc<Display>>,
    settled: bool,
    full_file_preview: Rc<Cell<bool>>,
    blocks: Vec<Block>,
    pending: Option<PendingBlock>,
    toolz: ToolTracker,

    live_tool_rows: [usize; 2],
    row_blocks: Vec<usize>,
    last_block_id: usize,
}

impl Default for Transcript {
    fn default() -> Self {
        Self::new()
    }
}

impl Transcript {
    pub fn new() -> Self {
        Self {
            markdown_display: None,
            settled: false,
            full_file_preview: Rc::new(Cell::new(false)),
            blocks: Vec::new(),
            pending: None,
            toolz: ToolTracker::new(),
            live_tool_rows: [0, 0],
            row_blocks: Vec::new(),
            last_block_id: 0,
        }
    }

    /// `ClearActive`: drops the live region while keeping committed scrollback.
    pub fn clear_active(&mut self) {
        self.pending = None;
        self.toolz.reset();
        self.complete_blocks();
    }

    /// `AddBlock`: appends a finalized, lazily-rendered block.
    pub fn add_block(&mut self, render: impl FnMut(usize) -> Vec<String> + 'static) {
        let id = self.new_block_id();
        self.add_block_with_id(id, render);
    }

    fn add_block_with_id(
        &mut self,
        id: usize,
        render: impl FnMut(usize) -> Vec<String> + 'static,
    ) {
        self.blocks.push(Block {
            id,
            render: BlockRender::Custom(Box::new(render)),
            identity: Identity::default(),
            kind: BlockKind::Assistant,
            text: String::new(),
            markdown: None,
            cache_w: 0,
            cache: Vec::new(),
            cached: false,
        });
    }

    fn tool_block_id(&mut self, view: &mut ToolView) -> usize {
        if view.block_id == 0 {
            view.block_id = self.new_block_id();
        }
        view.block_id
    }

    fn append_pending(&mut self, kind: BlockKind, identity: Identity, content: &str) {
        if content.is_empty() {
            return;
        }
        let needs_new = self.pending.as_ref().is_none_or(|p| {
            p.kind != kind || p.identity != identity
        });
        if needs_new {
            self.flush_pending();
            let markdown = if kind == BlockKind::Assistant {
                Some(AssistantMarkdown {
                    surface: Surface::new(),
                    version: 0,
                    streaming: true,
                })
            } else {
                None
            };
            self.pending = Some(PendingBlock {
                id: self.new_block_id(),
                kind,
                identity,
                text: String::new(),
                markdown,
            });
        }
        if let Some(p) = self.pending.as_mut() {
            p.text.push_str(content);
        }
    }

    pub fn append_reasoning(&mut self, content: &str) {
        self.append_pending(BlockKind::Reasoning, Identity::default(), content);
    }

    pub fn append_assistant(&mut self, content: &str) {
        self.append_pending(BlockKind::Assistant, Identity::default(), content);
    }

    pub fn flush_pending(&mut self) {
        let Some(p) = self.pending.take() else {
            return;
        };
        self.blocks.push(Block {
            id: p.id,
            render: BlockRender::Text,
            identity: p.identity,
            kind: p.kind,
            text: p.text,
            markdown: p.markdown,
            cache_w: 0,
            cache: Vec::new(),
            cached: false,
        });
    }

    fn new_block_id(&mut self) -> usize {
        self.last_block_id += 1;
        self.last_block_id
    }

    pub fn complete_message(&mut self, identity: &Identity) {
        self.complete(|id| id == identity);
    }

    pub fn complete_session(&mut self, session_id: &str) {
        self.complete(|id| id.session_id == session_id);
    }

    fn complete(&mut self, mut matcher: impl FnMut(&Identity) -> bool) {
        if let Some(p) = self.pending.as_mut() {
            if matcher(&p.identity) {
                if let Some(md) = p.markdown.as_mut() {
                    md.streaming = false;
                }
            }
        }
        for b in &mut self.blocks {
            if matcher(&b.identity) {
                b.complete();
            }
        }
    }

    pub fn complete_stream(&mut self) {
        self.flush_pending();
        self.complete_blocks();
    }

    fn complete_blocks(&mut self) {
        for b in &mut self.blocks {
            b.complete();
        }
    }

    pub fn set_markdown_display(&mut self, display: Option<Arc<Display>>) {
        self.markdown_display = display;
    }

    pub fn refresh_markdown(&mut self) -> bool {
        let Some(display) = self.markdown_display.as_ref() else {
            return false;
        };
        let mut changed = false;
        for b in &mut self.blocks {
            if let Some(md) = b.markdown.as_mut() {
                if md.refresh(display) {
                    b.cached = false;
                    changed = true;
                }
            }
        }
        if let Some(p) = self.pending.as_mut() {
            if let Some(md) = p.markdown.as_mut() {
                if md.refresh(display) {
                    changed = true;
                }
            }
        }
        changed
    }

    fn assistant_lines(
        display: Option<&Display>,
        settled: bool,
        state: &AssistantMarkdown,
        identity: &Identity,
        text: &str,
        width: usize,
    ) -> Vec<String> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        let Some(display) = display else {
            return render_assistant_lines(text, width);
        };
        let input = markdown_input(state, identity, text, width);
        if !settled {
            return render_transformed_lines(&display.markdown(&state.surface, input), width);
        }
        if let Some(out) = settled_result(display, &state.surface, &input) {
            return render_transformed_lines(&out, width);
        }
        render_assistant_lines(text, width)
    }

    pub fn settle_markdown(&mut self) {
        self.settled = true;
        let Some(display) = self.markdown_display.as_ref() else {
            return;
        };
        for b in &mut self.blocks {
            let Some(md) = b.markdown.as_mut() else {
                continue;
            };
            let current = !b.cached
                || display.current(
                    &md.surface,
                    &markdown_input(md, &b.identity, &b.text, b.cache_w),
                );
            if md.refresh(display) || !current {
                b.cached = false;
            }
        }
    }

    fn render_block(&mut self, index: usize, width: usize) -> Vec<String> {
        let cached = self.blocks[index].cached && self.blocks[index].cache_w == width;
        if cached {
            return self.blocks[index].cache.clone();
        }
        let display = self.markdown_display.clone();
        let settled = self.settled;
        let b = &mut self.blocks[index];
        let lines = match &mut b.render {
            BlockRender::Custom(f) => f(width),
            BlockRender::Text => match b.kind {
                BlockKind::Reasoning => render_reasoning_lines(&b.text, width),
                BlockKind::Assistant => {
                    let md = b.markdown.as_ref().expect("assistant markdown");
                    Self::assistant_lines(
                        display.as_deref(),
                        settled,
                        md,
                        &b.identity,
                        &b.text,
                        width,
                    )
                }
            },
        };
        b.cache = lines.clone();
        b.cache_w = width;
        b.cached = true;
        lines
    }

    pub fn append_assistant_content(&mut self, identity: Identity, content: &str) {
        self.append_pending(BlockKind::Assistant, identity, content);
    }

    pub fn append_reasoning_content(&mut self, identity: Identity, content: &str) {
        self.append_pending(BlockKind::Reasoning, identity, content);
    }

    pub fn reset_reasoning_content(&mut self, identity: &Identity) {
        if let Some(p) = self.pending.as_ref() {
            if p.kind == BlockKind::Reasoning && &p.identity == identity {
                self.pending = None;
            }
        }
        self.blocks
            .retain(|b| !(b.kind == BlockKind::Reasoning && &b.identity == identity));
    }

    pub fn reconcile_assistant_content(&mut self, identity: &Identity, content: &str) {
        if content.is_empty() {
            return;
        }
        let mut matching_indices = Vec::new();
        let mut delivered = String::new();
        for (i, b) in self.blocks.iter().enumerate() {
            if &b.identity == identity && b.kind == BlockKind::Assistant {
                matching_indices.push(i);
                delivered.push_str(&b.text);
            }
        }
        let pending = self
            .pending
            .as_ref()
            .is_some_and(|p| p.kind == BlockKind::Assistant && &p.identity == identity);
        if pending {
            if let Some(p) = self.pending.as_ref() {
                delivered.push_str(&p.text);
            }
        }
        if delivered == content {
            return;
        }
        if matching_indices.is_empty() && !pending {
            self.append_assistant_content(identity.clone(), content);
            return;
        }
        if let Some(suffix) = content.strip_prefix(&delivered) {
            if pending {
                if let Some(p) = self.pending.as_mut() {
                    p.text.push_str(suffix);
                }
            } else if let Some(&last_idx) = matching_indices.last() {
                self.blocks[last_idx].text.push_str(suffix);
                self.blocks[last_idx].cached = false;
            }
            return;
        }
        for (pos, &idx) in matching_indices.iter().enumerate() {
            self.blocks[idx].text = if pos == 0 {
                content.to_string()
            } else {
                String::new()
            };
            self.blocks[idx].cached = false;
        }
        if pending {
            if let Some(p) = self.pending.as_mut() {
                p.text.clear();
                if matching_indices.is_empty() {
                    p.text.push_str(content);
                }
            }
        }
    }

    pub fn upsert_tool(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_def: Tool,
        status: ToolStatus,
    ) {
        self.toolz.upsert(agent_name, tool_call, tool_def, status);
    }

    pub fn tool(&self, id: &str) -> Option<&ToolView> {
        self.toolz.get(id)
    }

    pub fn tool_mut(&mut self, id: &str) -> Option<&mut ToolView> {
        self.toolz.get_mut(id)
    }

    pub fn remove_tool(&mut self, id: &str) {
        self.toolz.remove(id);
    }

    pub fn finish_tool(
        &mut self,
        id: &str,
        result: ToolResult,
        session_state: Option<Arc<dyn SessionStateReader>>,
    ) {
        self.toolz.complete(id, result);
        let drained = self.toolz.drain_completed();
        for mut view in drained {
            let block_id = self.tool_block_id(&mut view);
            let full_preview = Rc::clone(&self.full_file_preview);
            let shared_view = Rc::new(RefCell::new(view));
            let ss = session_state.clone();
            self.add_block_with_id(block_id, move |w| {
                let mut v = shared_view.borrow_mut();
                v.full_file_preview = full_preview.get();
                render_tool_with_state(&mut v, w, Duration::ZERO, ss.clone())
            });
        }
    }

    pub fn finalize_tools(
        &mut self,
        status: ToolStatus,
        session_state: Option<Arc<dyn SessionStateReader>>,
    ) {
        let finalized = self.toolz.finalize_all(status);
        for mut view in finalized {
            let block_id = self.tool_block_id(&mut view);
            let full_preview = Rc::clone(&self.full_file_preview);
            let shared_view = Rc::new(RefCell::new(view));
            let ss = session_state.clone();
            self.add_block_with_id(block_id, move |w| {
                let mut v = shared_view.borrow_mut();
                v.full_file_preview = full_preview.get();
                render_tool_with_state(&mut v, w, Duration::ZERO, ss.clone())
            });
        }
    }

    pub fn lines(
        &mut self,
        width: usize,
        elapsed: Duration,
        _busy: bool,
        session_state: Option<Arc<dyn SessionStateReader>>,
        pending_users: &[PendingUserMessage],
    ) -> Vec<String> {
        let mut lines = Vec::new();
        self.row_blocks.clear();

        for i in 0..self.blocks.len() {
            let block_id = self.blocks[i].id;
            let rows = self.render_block(i, width);
            let count = rows.len() + 1;
            lines.extend(rows);
            lines.push(String::new());
            self.row_blocks.extend(std::iter::repeat_n(block_id, count));
        }

        if let Some(p) = &self.pending {
            let block_id = p.id;
            let rows = self.pending_lines(width);
            let count = rows.len() + 1;
            lines.extend(rows);
            lines.push(String::new());
            self.row_blocks.extend(std::iter::repeat_n(block_id, count));
        }

        self.live_tool_rows[0] = lines.len();
        let full_preview = self.full_file_preview.get();
        let mut next_block_id = self.last_block_id;
        self.toolz.for_each_mut(|tv| {
            if tv.block_id == 0 {
                next_block_id += 1;
                tv.block_id = next_block_id;
            }
            let block_id = tv.block_id;
            tv.full_file_preview = full_preview;
            let rows = render_tool_with_state(tv, width, elapsed, session_state.clone());
            let count = rows.len() + 1;
            lines.extend(rows);
            lines.push(String::new());
            self.row_blocks.extend(std::iter::repeat_n(block_id, count));
        });
        self.last_block_id = next_block_id;
        self.live_tool_rows[1] = lines.len();

        for msg in pending_users {
            lines.extend(render_pending_user_lines(msg, width));
            lines.push(String::new());
        }
        lines
    }

    pub fn live_tool_rows(&self) -> [usize; 2] {
        self.live_tool_rows
    }

    pub fn row_blocks(&self) -> &[usize] {
        &self.row_blocks
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn block_lines(&mut self, index: usize, width: usize) -> Vec<String> {
        if index >= self.blocks.len() {
            return Vec::new();
        }
        self.render_block(index, width)
    }

    pub fn tool_count(&self) -> usize {
        self.toolz.len()
    }

    pub fn tool_by_id_count(&self) -> usize {
        self.toolz.by_id_len()
    }

    fn pending_lines(&self, width: usize) -> Vec<String> {
        let Some(p) = self.pending.as_ref() else {
            return Vec::new();
        };
        match p.kind {
            BlockKind::Reasoning => render_reasoning_lines(&p.text, width),
            BlockKind::Assistant => Self::assistant_lines(
                self.markdown_display.as_deref(),
                self.settled,
                p.markdown.as_ref().expect("assistant markdown"),
                &p.identity,
                &p.text,
                width,
            ),
        }
    }

    pub fn set_full_file_preview(&mut self, full: bool) {
        self.full_file_preview.set(full);
        for b in &mut self.blocks {
            b.cached = false;
        }
    }

    pub fn full_file_preview(&self) -> bool {
        self.full_file_preview.get()
    }
}

pub(crate) fn spinner_line(elapsed: Duration) -> String {
    let f = CHAT.frame_at(elapsed);
    format!("{} {}", st_accent().render(f), st_muted().render("Working…"))
}

fn settled_result(display: &Display, s: &Surface, input: &Input) -> Option<String> {
    let version = display.version(s);
    let out = display.result(s)?;
    if display.current(s, input) && display.version(s) == version {
        Some(out)
    } else {
        None
    }
}

fn markdown_input(
    state: &AssistantMarkdown,
    identity: &Identity,
    text: &str,
    width: usize,
) -> Input {
    Input {
        markdown: strip_terminal_controls(text),
        message_type: "assistant".to_string(),
        is_streaming: state.streaming,
        available_width: width.max(1),
        session_id: identity.session_id.clone(),
        message_id: identity.message_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::mpsc;

    use ruagent_core::tools::{FunctionCall, ToolAnnotations, ToolCallResult};
    use ruagent_tui::ansi::strip;
    use ruagent_tui::service::StaticSessionState;
    use serde_json::json;

    use super::*;
    use crate::ui::renderer::Renderer;

    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

    impl SharedBuffer {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
        fn reset(&self) {
            self.0.lock().unwrap().clear();
        }
    }

    impl io::Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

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

    // TestTranscriptToolsKeepInvocationOrder (transcript_test.go)
    #[test]
    fn transcript_tools_keep_invocation_order() {
        let mut transcript = Transcript::new();
        let state: Arc<dyn SessionStateReader> = Arc::new(StaticSessionState::default());
        for name in ["javascript_parent", "inner_first", "inner_second"] {
            transcript.upsert_tool(
                "root",
                make_call(name, name, r#"{"value":"test"}"#),
                make_def(name, ""),
                ToolStatus::Running,
            );
        }
        let assert_order = |t: &mut Transcript| {
            let text = strip(
                &t.lines(100, Duration::ZERO, false, Some(state.clone()), &[])
                    .join("\n"),
            );
            let parent = text.find("javascript_parent").expect("parent");
            let first = text.find("inner_first").expect("first");
            let second = text.find("inner_second").expect("second");
            assert!(parent < first);
            assert!(first < second);
        };
        assert_order(&mut transcript);
        transcript.finish_tool(
            "inner_second",
            ToolResult {
                tool_definition: make_def("inner_second", ""),
                result: Some(ToolCallResult::error("failed")),
                ..Default::default()
            },
            Some(state.clone()),
        );
        assert_order(&mut transcript);
        assert_eq!(transcript.block_count(), 0);

        transcript.finish_tool(
            "inner_first",
            ToolResult {
                tool_definition: make_def("inner_first", ""),
                result: Some(ToolCallResult::success("done")),
                ..Default::default()
            },
            Some(state.clone()),
        );
        assert_order(&mut transcript);
        assert_eq!(transcript.block_count(), 0);

        transcript.finish_tool(
            "javascript_parent",
            ToolResult {
                tool_definition: make_def("javascript_parent", ""),
                result: Some(ToolCallResult::success("done")),
                ..Default::default()
            },
            Some(state.clone()),
        );
        assert_order(&mut transcript);
        assert_eq!(transcript.block_count(), 3);
        assert_eq!(transcript.tool_count(), 0);
    }

    // TestFinalizeToolsPreservesCompletedResults (transcript_test.go)
    #[test]
    fn finalize_tools_preserves_completed_results() {
        let mut transcript = Transcript::new();
        for name in ["parent", "child"] {
            transcript.upsert_tool(
                "root",
                make_call(name, name, r#"{"value":"test"}"#),
                make_def(name, ""),
                ToolStatus::Running,
            );
        }
        transcript.finish_tool(
            "child",
            ToolResult {
                response: "child succeeded".to_string(),
                tool_definition: make_def("child", ""),
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            transcript
                .tool("child")
                .unwrap()
                .message()
                .unwrap()
                .tool_status,
            ToolStatus::Completed
        );
        transcript.finalize_tools(ToolStatus::Error, None);
        assert_eq!(transcript.block_count(), 2);
        assert_eq!(transcript.tool_count(), 0);
        assert!(transcript
            .block_lines(1, 100)
            .join("\n")
            .contains("child succeeded"));
    }

    // TestWriteFilePreviewModes (tool_test.go)
    #[test]
    fn write_file_preview_modes() {
        let mut content = String::new();
        for i in 0..15 {
            content.push_str(&format!("line-{i:02}\n"));
        }
        let raw = json!({"path": "/tmp/file", "content": content}).to_string();
        for full in [false, true] {
            let mut transcript = Transcript::new();
            transcript.set_full_file_preview(full);
            transcript.upsert_tool(
                "root",
                make_call("write", "write_file", &raw),
                make_def("write_file", "Write"),
                ToolStatus::Pending,
            );
            let rendered = transcript
                .lines(80, Duration::ZERO, true, None, &[])
                .join("\n");
            assert!(rendered.contains("line-14"));
            assert!(rendered.contains("line-05"));
            assert_eq!(rendered.contains("line-04"), full);

            transcript.finish_tool("write", ToolResult::default(), None);
            let rendered = transcript
                .lines(80, Duration::ZERO, false, None, &[])
                .join("\n");
            assert_eq!(rendered.contains("line-04"), full);

            transcript.set_full_file_preview(!full);
            let rendered = transcript
                .lines(80, Duration::ZERO, false, None, &[])
                .join("\n");
            assert_eq!(rendered.contains("line-04"), !full);
        }
    }

    fn transforming_transcript() -> (Transcript, Arc<Display>, mpsc::Receiver<Input>) {
        let (tx, rx) = mpsc::channel();
        let display = Display::new(vec![Arc::new(move |input: &Input| {
            let _ = tx.send(input.clone());
            Ok(input.markdown.replace("[[Done]]", "\x1b[32mDone\x1b[0m"))
        })]);
        display.start();
        let mut transcript = Transcript::new();
        transcript.set_markdown_display(Some(Arc::clone(&display)));
        (transcript, display, rx)
    }

    fn await_transform(display: &Display, render: impl FnOnce()) {
        let mut changed = display.changed();
        let before = *changed.borrow_and_update();
        render();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while *changed.borrow() == before {
            assert!(
                std::time::Instant::now() < deadline,
                "transform did not complete"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    // TestTranscriptMarkdownDisplay (transform_test.go)
    #[test]
    fn transcript_markdown_display() {
        let (mut transcript, display, inputs) = transforming_transcript();
        let identity = Identity {
            session_id: "s".to_string(),
            message_id: "m".to_string(),
        };
        transcript.append_assistant_content(identity.clone(), "[[Done]]");

        await_transform(&display, || {
            transcript.pending_lines(40);
        });
        assert!(inputs.recv_timeout(Duration::from_secs(1)).unwrap().is_streaming);
        assert!(transcript.refresh_markdown());
        assert!(transcript
            .pending_lines(40)
            .join("\n")
            .contains("\x1b[32mDone"));

        transcript.flush_pending();
        assert!(strip(&transcript.block_lines(0, 40).join("\n")).contains("Done"));
        assert!(inputs.try_recv().is_err());

        await_transform(&display, || {
            transcript.complete_message(&identity);
            transcript.block_lines(0, 40);
        });
        assert!(!inputs.recv_timeout(Duration::from_secs(1)).unwrap().is_streaming);
        assert_eq!(transcript.blocks[0].text, "[[Done]]");

        transcript.set_full_file_preview(true);
        transcript.block_lines(0, 40);
        assert!(inputs.try_recv().is_err());
        display.stop();
    }

    // TestTranscriptCompleteStreamCompletesLegacySegments (transform_test.go)
    #[test]
    fn transcript_complete_stream_completes_legacy_segments() {
        let (mut transcript, display, _inputs) = transforming_transcript();
        transcript.append_assistant("one");
        transcript.flush_pending();
        transcript.append_assistant("two");
        transcript.complete_stream();
        for b in &transcript.blocks {
            assert!(!b.markdown.as_ref().unwrap().streaming);
        }
        display.stop();
    }

    // TestTranscriptSettleMarkdownShowsSourceForPendingSnapshot (transform_test.go)
    #[test]
    fn transcript_settle_markdown_shows_source_for_pending_snapshot() {
        let (rel_tx, rel_rx) = mpsc::channel::<()>();
        let rel_rx = Arc::new(std::sync::Mutex::new(rel_rx));
        let display = Display::new(vec![Arc::new(move |input: &Input| {
            let _ = rel_rx.lock().unwrap().recv();
            Ok(format!("T:{}", input.markdown))
        })]);
        display.start();
        let mut transcript = Transcript::new();
        transcript.set_markdown_display(Some(Arc::clone(&display)));
        let identity = Identity {
            session_id: "s".to_string(),
            message_id: "m".to_string(),
        };

        transcript.append_assistant_content(identity.clone(), "partial");
        await_transform(&display, || {
            transcript.pending_lines(40);
            let _ = rel_tx.send(());
        });
        transcript.append_assistant_content(identity, " and the rest");
        transcript.complete_stream();
        assert!(transcript.refresh_markdown());
        assert!(strip(&transcript.block_lines(0, 40).join("\n")).contains("T:partial"));

        transcript.settle_markdown();
        let final_str = strip(&transcript.block_lines(0, 40).join("\n"));
        assert!(final_str.contains("partial and the rest"));
        assert!(!final_str.contains("T:"));
        let _ = rel_tx.send(());
        display.stop();
    }

    // TestRendererKeepsScrollbackWhenArchivedRowsChange (transform_test.go)
    #[test]
    fn renderer_keeps_scrollback_when_archived_rows_change() {
        let buf = SharedBuffer::default();
        let mut r = Renderer::new(Box::new(buf.clone()), 80, 2);
        r.frame(
            vec![
                "one".to_string(),
                "two".to_string(),
                "three".to_string(),
                "four".to_string(),
            ],
            3,
            0,
        );
        buf.reset();
        r.frame(
            vec![
                "\x1b[32mone\x1b[0m".to_string(),
                "two".to_string(),
                "three".to_string(),
                "four".to_string(),
            ],
            3,
            0,
        );
        assert!(!buf.text().contains("\x1b[3J"));
    }

    // TestRendererReplaysOnlyChangedArchivedRows (transform_test.go)
    #[test]
    fn renderer_replays_only_changed_archived_rows() {
        let frame = |edited: &str| {
            let mut lines = Vec::new();
            for i in 0..100 {
                lines.push(format!("{edited} before {i}"));
            }
            lines.push("unchanged middle".to_string());
            for i in 0..100 {
                lines.push(format!("{edited} after {i}"));
            }
            lines.push("input".to_string());
            lines
        };
        let buf = SharedBuffer::default();
        let mut r = Renderer::new(Box::new(buf.clone()), 80, 2);
        r.frame(frame("old"), 201, 0);
        buf.reset();

        r.frame(frame("new"), 201, 0);
        let out = buf.text();
        assert!(out.contains("new before 0"));
        assert!(out.contains("new after 99"));
        assert!(!out.contains("unchanged middle"));
    }

    // TestTranscriptSettleMarkdownPicksUpUnrefreshedResult (transform_test.go)
    #[test]
    fn transcript_settle_markdown_picks_up_unrefreshed_result() {
        let display = Display::new(vec![Arc::new(|input: &Input| {
            Ok(format!("T:{}", input.markdown))
        })]);
        display.start();
        let mut transcript = Transcript::new();
        transcript.set_markdown_display(Some(Arc::clone(&display)));
        let identity = Identity {
            session_id: "s".to_string(),
            message_id: "m".to_string(),
        };

        transcript.append_assistant_content(identity.clone(), "partial");
        await_transform(&display, || {
            transcript.pending_lines(40);
        });
        transcript.append_assistant_content(identity, " and the rest");
        transcript.complete_stream();
        assert!(transcript.refresh_markdown());
        await_transform(&display, || {
            transcript.block_lines(0, 40);
        });

        transcript.settle_markdown();
        assert!(strip(&transcript.block_lines(0, 40).join("\n")).contains("T:partial and the rest"));
        display.stop();
    }
}
