//! Port of `docker-agent/pkg/tui/components/reasoningblock/reasoningblock.go`:
//! collapsible reasoning + nested tool calls block.

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ruagent_core::tools::ToolCallResult;
use ruagent_tools::builtin::{handoff::TOOL_NAME_HANDOFF, transfertask::TOOL_NAME_TRANSFER_TASK};

use crate::animation::{progress_at, Runtime, Subscription, TickMsg};
use crate::ansi;
use crate::components::markdown;
use crate::components::tool::{self, Registry};
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::image;
use crate::lipgloss::{self, Style};
use crate::messages::ThemeChangedMsg;
use crate::service::SessionStateReader;
use crate::styles;
use crate::tea::{self, Cmd, Msg};
use crate::types::{Message, ToolStatus};

pub(crate) const PREVIEW_LINES: usize = 3;
pub(crate) const COMPLETED_TOOL_VISIBLE_DURATION: Duration = Duration::from_millis(1500);
pub(crate) const COMPLETED_TOOL_FADE_DURATION: Duration = Duration::from_millis(1000);
const FADE_STEPS: usize = 20;

fn fade_style_for_progress(progress: f64) -> Style {
    static FADE_STYLES: OnceLock<Vec<Style>> = OnceLock::new();
    let table = FADE_STYLES.get_or_init(|| {
        (0..=FADE_STEPS)
            .map(|i| {
                let p = i as f64 / FADE_STEPS as f64;
                let (sr, sg, sb) = (128.0, 128.0, 128.0);
                let (er, eg, eb) = (48.0, 48.0, 56.0);
                let r = (sr + p * (er - sr)) as u8;
                let g = (sg + p * (eg - sg)) as u8;
                let b = (sb + p * (eb - sb)) as u8;
                lipgloss::new_style().foreground(lipgloss::color(&format!("#{r:02X}{g:02X}{b:02X}")))
            })
            .collect()
    });
    let idx = ((progress * FADE_STEPS as f64) as usize).min(FADE_STEPS);
    table[idx].clone()
}

struct ToolEntry {
    msg: Arc<Mutex<Message>>,
    view: Box<dyn LayoutModel>,
    collapsed_visible_until: Option<Instant>,
    fade_progress: f64,
    stripped_collapsed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentItemKind {
    Reasoning,
    Tool,
}

#[derive(Debug, Clone)]
struct ContentItem {
    kind: ContentItemKind,
    reasoning: String,
    tool_index: usize,
}

#[derive(Debug, Clone)]
struct RenderCache {
    width: usize,
    reasoning_version: u64,
    lines: Vec<String>,
    has_extra: bool,
}

#[derive(Debug, Clone, Copy)]
struct ToolRow {
    tool_index: usize,
    start: usize,
    end: usize,
}

/// Collapsible reasoning + nested tool calls block (`reasoningblock.Model`).
pub struct ReasoningBlock {
    tool_renderers: Arc<Registry>,
    ar: Arc<Runtime>,
    id: String,
    agent_name: String,
    content_items: Vec<ContentItem>,
    tool_entries: Vec<ToolEntry>,
    expanded: bool,
    selected: bool,
    width: usize,
    height: usize,
    session_state: Arc<dyn SessionStateReader>,
    reasoning_active: bool,
    reasoning_version: u64,
    cache: Option<RenderCache>,
    animation_sub: Subscription,
    tool_rows: Vec<ToolRow>,
    work_owner: Option<u64>,
    pub(crate) now: Arc<dyn Fn() -> Instant + Send + Sync>,
}

impl ReasoningBlock {
    pub fn new(
        ar: Arc<Runtime>,
        id: impl Into<String>,
        agent_name: impl Into<String>,
        session_state: Arc<dyn SessionStateReader>,
    ) -> Self {
        let animation_sub = Runtime::subscribe(&ar);
        let expanded = session_state.expand_thinking();
        Self {
            tool_renderers: Arc::new(Registry::new()),
            ar,
            id: id.into(),
            agent_name: agent_name.into(),
            content_items: Vec::new(),
            tool_entries: Vec::new(),
            expanded,
            selected: false,
            width: 80,
            height: 0,
            session_state,
            reasoning_active: false,
            reasoning_version: 0,
            cache: None,
            animation_sub,
            tool_rows: Vec::new(),
            work_owner: None,
            now: Arc::new(Instant::now),
        }
    }

    pub fn with_tool_renderers(mut self, registry: Arc<Registry>) -> Self {
        self.tool_renderers = registry;
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn agent_name(&self) -> &str {
        &self.agent_name
    }

    pub fn set_reasoning(&mut self, content: &str) {
        self.content_items = vec![ContentItem {
            kind: ContentItemKind::Reasoning,
            reasoning: content.to_string(),
            tool_index: 0,
        }];
        self.reasoning_version += 1;
        self.cache = None;
    }

    pub fn clear_reasoning(&mut self) {
        self.content_items
            .retain(|item| item.kind != ContentItemKind::Reasoning);
        self.reasoning_version += 1;
        self.cache = None;
    }

    pub fn append_reasoning(&mut self, content: &str) {
        if content.is_empty() {
            return;
        }
        self.reasoning_version += 1;
        self.cache = None;

        if let Some(last) = self.content_items.last_mut() {
            if last.kind == ContentItemKind::Reasoning {
                last.reasoning.push_str(content);
                return;
            }
        }
        self.content_items.push(ContentItem {
            kind: ContentItemKind::Reasoning,
            reasoning: content.to_string(),
            tool_index: 0,
        });
    }

    pub fn reasoning(&self) -> String {
        let parts: Vec<&str> = self
            .content_items
            .iter()
            .filter(|item| item.kind == ContentItemKind::Reasoning && !item.reasoning.is_empty())
            .map(|item| item.reasoning.as_str())
            .collect();
        parts.join("\n\n")
    }

    pub fn add_tool_call(&mut self, mut msg: Message) -> Cmd {
        msg.compact_work_tool = self.hosted_by_work();
        let tool_id = msg.tool_call.id.clone();
        let cw = self.content_width();

        for entry in &mut self.tool_entries {
            let matches = entry.msg.lock().unwrap().tool_call.id == tool_id;
            if matches {
                *entry.msg.lock().unwrap() = msg;
                let mut view = self.tool_renderers.new_view(
                    Arc::clone(&self.ar),
                    Arc::clone(&entry.msg),
                    Arc::clone(&self.session_state),
                );
                view.set_size(cw, 0);
                let cmd = view.init();
                entry.view = view;
                return cmd;
            }
        }

        let msg_arc = Arc::new(Mutex::new(msg));
        let mut view = self.tool_renderers.new_view(
            Arc::clone(&self.ar),
            Arc::clone(&msg_arc),
            Arc::clone(&self.session_state),
        );
        view.set_size(cw, 0);
        let cmd = view.init();
        let tool_index = self.tool_entries.len();
        self.tool_entries.push(ToolEntry {
            msg: msg_arc,
            view,
            collapsed_visible_until: None,
            fade_progress: 0.0,
            stripped_collapsed: String::new(),
        });
        self.content_items.push(ContentItem {
            kind: ContentItemKind::Tool,
            reasoning: String::new(),
            tool_index,
        });
        cmd
    }

    pub fn update_tool_call(&mut self, tool_call_id: &str, status: ToolStatus, args: &str) {
        for entry in &mut self.tool_entries {
            let mut m = entry.msg.lock().unwrap();
            if m.tool_call.id != tool_call_id {
                continue;
            }
            m.set_tool_status(status);
            if !args.is_empty() {
                if status == ToolStatus::Pending {
                    m.tool_call.function.arguments.push_str(args);
                } else {
                    m.tool_call.function.arguments = args.to_string();
                }
            }
            return;
        }
    }

    pub fn append_tool_output(&mut self, tool_call_id: &str, output: &str) -> bool {
        for entry in &mut self.tool_entries {
            let mut m = entry.msg.lock().unwrap();
            if m.tool_call.id != tool_call_id {
                continue;
            }
            m.append_tool_output(output);
            if m.tool_status == ToolStatus::Pending {
                m.set_tool_status(ToolStatus::Running);
            }
            return true;
        }
        false
    }

    pub fn update_tool_result(
        &mut self,
        tool_call_id: &str,
        content: &str,
        status: ToolStatus,
        result: Option<&ToolCallResult>,
    ) -> Cmd {
        let cw = self.content_width();
        for entry in &mut self.tool_entries {
            let (was_in_progress, is_boundary) = {
                let mut m = entry.msg.lock().unwrap();
                if m.tool_call.id != tool_call_id {
                    continue;
                }
                let wip = matches!(m.tool_status, ToolStatus::Pending | ToolStatus::Running);
                m.content = content.replace('\t', "    ");
                m.set_tool_status(status);
                m.tool_result = result.map(|r| r.without_payload());
                m.images = image::from_tool_result(result);
                (wip, is_agent_boundary(&m))
            };

            let is_completed = matches!(status, ToolStatus::Completed | ToolStatus::Error);
            let fades = was_in_progress && is_completed && !is_boundary;
            let mut anim_cmd = Cmd::none();
            if fades {
                let total = COMPLETED_TOOL_VISIBLE_DURATION + COMPLETED_TOOL_FADE_DURATION;
                entry.collapsed_visible_until = Some((self.now)() + total);
                entry.fade_progress = 0.0;
                if !self.animation_sub.is_active() {
                    anim_cmd = self.animation_sub.start();
                }
            }

            let mut view = self.tool_renderers.new_view(
                Arc::clone(&self.ar),
                Arc::clone(&entry.msg),
                Arc::clone(&self.session_state),
            );
            view.set_size(cw, 0);
            if fades {
                entry.stripped_collapsed = ansi::strip(&view.collapsed_view());
            }
            let init_cmd = view.init();
            entry.view = view;
            return tea::batch(vec![init_cmd, anim_cmd]);
        }
        Cmd::none()
    }

    pub fn replay_fragment(&self) -> Self {
        let mut fragment = Self::new(
            Arc::clone(&self.ar),
            self.id.clone(),
            self.agent_name.clone(),
            Arc::clone(&self.session_state),
        )
        .with_tool_renderers(Arc::clone(&self.tool_renderers));
        for item in &self.content_items {
            if item.kind == ContentItemKind::Reasoning {
                fragment.append_reasoning(&item.reasoning);
            } else if let Some(entry) = self.tool_entries.get(item.tool_index) {
                let msg = entry.msg.lock().unwrap().clone();
                let _ = fragment.add_tool_call(msg);
            }
        }
        fragment
    }

    pub fn remove_tool_call(&mut self, tool_call_id: &str) -> bool {
        let Some(k) = self
            .tool_entries
            .iter()
            .position(|e| e.msg.lock().unwrap().tool_call.id == tool_call_id)
        else {
            return false;
        };
        self.tool_entries[k].view.stop_animation();
        self.tool_entries.remove(k);
        let mut items = Vec::with_capacity(self.content_items.len());
        for mut item in self.content_items.drain(..) {
            if item.kind == ContentItemKind::Tool {
                if item.tool_index == k {
                    continue;
                }
                if item.tool_index > k {
                    item.tool_index -= 1;
                }
            }
            items.push(item);
        }
        self.content_items = items;
        self.cache = None;
        true
    }

    pub fn has_tool_call(&self, tool_call_id: &str) -> bool {
        self.tool_call(tool_call_id).is_some()
    }

    pub fn tool_call(&self, tool_call_id: &str) -> Option<Message> {
        for entry in &self.tool_entries {
            let m = entry.msg.lock().unwrap();
            if m.tool_call.id == tool_call_id {
                return Some(m.clone());
            }
        }
        None
    }

    fn compute_fade_progress_at(&mut self, now: Instant) {
        for entry in &mut self.tool_entries {
            let Some(until) = entry.collapsed_visible_until else {
                continue;
            };
            let fade_start = until - COMPLETED_TOOL_FADE_DURATION;
            let elapsed = now.saturating_duration_since(fade_start);
            entry.fade_progress = progress_at(elapsed, COMPLETED_TOOL_FADE_DURATION, None);
        }
    }

    fn has_fading_tools(&self) -> bool {
        self.tool_entries
            .iter()
            .any(|e| e.collapsed_visible_until.is_some() && e.fade_progress < 1.0)
    }

    pub fn needs_tick(&self) -> bool {
        for entry in &self.tool_entries {
            let status = entry.msg.lock().unwrap().tool_status;
            if matches!(status, ToolStatus::Pending | ToolStatus::Running) {
                return true;
            }
            if entry.collapsed_visible_until.is_some() && entry.fade_progress < 1.0 {
                return true;
            }
        }
        false
    }

    pub fn get_tool_fade_progress(&self, tool_call_id: &str) -> f64 {
        for entry in &self.tool_entries {
            if entry.msg.lock().unwrap().tool_call.id == tool_call_id {
                return entry.fade_progress;
            }
        }
        0.0
    }

    pub fn tool_count(&self) -> usize {
        self.tool_entries.len()
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    pub fn toggle(&mut self) {
        self.expanded = !self.expanded;
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
    }

    pub fn set_expanded_immediately(&mut self, expanded: bool) {
        self.expanded = expanded;
    }

    pub fn set_selected(&mut self, selected: bool) {
        self.selected = selected;
    }

    fn message_style(&self) -> Style {
        let st = styles::current();
        if self.selected {
            st.selected_message_style.clone()
        } else {
            st.assistant_message_style.clone()
        }
    }

    fn content_width(&self) -> usize {
        let st = styles::current();
        self.width
            .saturating_sub(st.assistant_message_style.get_horizontal_frame_size())
    }

    fn ensure_cache(&mut self) -> RenderCache {
        let cw = self.content_width();
        if let Some(c) = &self.cache {
            if c.width == cw && c.reasoning_version == self.reasoning_version {
                return c.clone();
            }
        }
        let reasoning = self.reasoning();
        let lines = if reasoning.is_empty() {
            Vec::new()
        } else {
            let rendered = markdown::new_renderer_without_copy_icon(cw).render(&reasoning);
            let clean = ansi::strip(&rendered);
            let clean = clean.trim_end_matches(['\n', '\r', '\t', ' ']);
            clean.split('\n').map(String::from).collect()
        };
        let has_extra = !self.tool_entries.is_empty() || lines.len() > PREVIEW_LINES;
        let rc = RenderCache {
            width: cw,
            reasoning_version: self.reasoning_version,
            lines,
            has_extra,
        };
        self.cache = Some(rc.clone());
        rc
    }

    pub fn height(&mut self) -> usize {
        let rendered = self.view();
        rendered.matches('\n').count() + 1
    }

    pub fn get_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn render_expanded(&mut self) -> String {
        let mut parts = Vec::new();
        self.tool_rows.clear();
        let mut line = 0usize;
        let hosted = self.hosted_by_work();
        if !hosted {
            let hdr = self.render_header(true);
            line += hdr.matches('\n').count() + 1;
            parts.push(hdr);
        }

        let items = self.content_items.clone();
        let item_count = items.len();
        for (i, item) in items.iter().enumerate() {
            match item.kind {
                ContentItemKind::Reasoning => {
                    if !item.reasoning.is_empty() {
                        if i == 0 && !hosted {
                            line += 1;
                            parts.push(String::new());
                        }
                        let chunk = self.render_reasoning_chunk(&item.reasoning);
                        line += chunk.matches('\n').count() + 1;
                        parts.push(chunk);
                    }
                }
                ContentItemKind::Tool => {
                    if item.tool_index < self.tool_entries.len() {
                        if (i == 0 && !hosted)
                            || (i > 0 && items[i - 1].kind == ContentItemKind::Reasoning)
                        {
                            line += 1;
                            parts.push(String::new());
                        }
                        let rendered = self.tool_entries[item.tool_index].view.expanded_view();
                        let end = line + rendered.matches('\n').count() + 1;
                        self.tool_rows.push(ToolRow {
                            tool_index: item.tool_index,
                            start: line,
                            end,
                        });
                        line = end;
                        parts.push(rendered);
                        let is_last = i + 1 == item_count;
                        let next_is_reasoning =
                            !is_last && items[i + 1].kind == ContentItemKind::Reasoning;
                        if is_last || next_is_reasoning {
                            line += 1;
                            parts.push(String::new());
                        }
                    }
                }
            }
        }
        parts.join("\n")
    }

    fn render_collapsed(&mut self) -> String {
        let mut parts = vec![self.render_header(false)];

        if !self.reasoning().is_empty() {
            let (preview, _) = self.render_reasoning_preview_with_truncation_info();
            if !preview.is_empty() {
                parts.push(preview);
            }
        }

        let visible_indices = self.visible_tool_indices_collapsed();
        if !visible_indices.is_empty() {
            parts.push(String::new());
            for idx in visible_indices {
                let entry = &mut self.tool_entries[idx];
                let mut tool_view = entry.view.collapsed_view();
                if entry.fade_progress > 0.0 {
                    let stripped = if entry.stripped_collapsed.is_empty() {
                        ansi::strip(&tool_view)
                    } else {
                        entry.stripped_collapsed.clone()
                    };
                    tool_view = fade_style_for_progress(entry.fade_progress).render(&stripped);
                }
                parts.push(tool_view);
            }
        }

        parts.join("\n")
    }

    fn visible_tool_indices_collapsed(&self) -> Vec<usize> {
        let mut visible = Vec::new();
        for (idx, entry) in self.tool_entries.iter().enumerate() {
            let m = entry.msg.lock().unwrap();
            if is_agent_boundary(&m)
                || matches!(m.tool_status, ToolStatus::Pending | ToolStatus::Running)
            {
                visible.push(idx);
                continue;
            }
            if entry.collapsed_visible_until.is_some() && entry.fade_progress < 1.0 {
                visible.push(idx);
            }
        }
        visible
    }

    fn has_extra_content(&mut self) -> bool {
        self.ensure_cache().has_extra
    }

    fn render_header(&mut self, expanded: bool) -> String {
        let st = styles::current();
        let badge = st.thinking_badge_style.render("Thinking");
        let indicator = if expanded {
            st.muted_style.clone().bold(true).render(" [-]")
        } else if self.has_extra_content() {
            st.muted_style.clone().bold(true).render(" [+]")
        } else {
            String::new()
        };

        let tool_info = if !expanded && !self.tool_entries.is_empty() {
            if self.tool_entries.len() == 1 {
                st.muted_style.render(" (1 tool)")
            } else {
                st.muted_style
                    .render(&format!(" ({} tools)", self.tool_entries.len()))
            }
        } else {
            String::new()
        };

        self.message_style()
            .render(&format!("{badge}{indicator}{tool_info}"))
    }

    fn render_reasoning_chunk(&self, text: &str) -> String {
        let cw = self.content_width();
        let rendered = markdown::new_renderer_without_copy_icon(cw).render(text);
        let clean = ansi::strip(&rendered);
        let clean = clean.trim_end_matches(['\n', '\r', '\t', ' ']);
        let st = styles::current();
        let styled = st.muted_style.clone().italic(true).render(clean);
        self.message_style().render(&styled)
    }

    fn render_reasoning_preview_with_truncation_info(&mut self) -> (String, bool) {
        let cache = self.ensure_cache();
        if cache.lines.is_empty() {
            return (String::new(), false);
        }
        let lines: Vec<&str> = cache
            .lines
            .iter()
            .map(String::as_str)
            .filter(|l| !l.trim().is_empty())
            .collect();
        let (start, truncated) = if lines.len() > PREVIEW_LINES {
            (lines.len() - PREVIEW_LINES, true)
        } else {
            (0, false)
        };
        let st = styles::current();
        let styled: Vec<String> = lines[start..]
            .iter()
            .enumerate()
            .map(|(i, line)| {
                if i == 0 && truncated {
                    st.muted_style
                        .clone()
                        .italic(true)
                        .faint(true)
                        .render(line)
                } else {
                    st.muted_style.clone().italic(true).render(line)
                }
            })
            .collect();
        (self.message_style().render(&styled.join("\n")), truncated)
    }

    pub fn adopt_work_owner(&mut self, owner: u64) {
        self.work_owner = Some(owner);
        for entry in &self.tool_entries {
            entry.msg.lock().unwrap().compact_work_tool = true;
        }
    }

    pub fn release_work_owner(&mut self, owner: u64) {
        if self.work_owner == Some(owner) {
            self.work_owner = None;
            for entry in &self.tool_entries {
                entry.msg.lock().unwrap().compact_work_tool = false;
            }
        }
    }

    fn hosted_by_work(&self) -> bool {
        self.work_owner.is_some()
    }

    pub fn preview_lines(&mut self) -> (Vec<String>, bool) {
        let cache = self.ensure_cache();
        let mut lines = Vec::new();
        let mut truncated = false;
        for line in cache.lines.iter().rev() {
            if line.trim().is_empty() {
                continue;
            }
            if lines.len() == PREVIEW_LINES {
                truncated = true;
                break;
            }
            lines.push(line.clone());
        }
        lines.reverse();
        (lines, truncated)
    }

    pub fn set_reasoning_active(&mut self, active: bool) {
        self.reasoning_active = active;
    }

    pub fn reasoning_active(&self) -> bool {
        self.reasoning_active
    }

    pub fn is_header_line(&self, line_idx: usize) -> bool {
        !self.hosted_by_work() && line_idx == 0
    }

    pub fn is_toggle_line(&mut self, line_idx: usize) -> bool {
        self.is_header_line(line_idx) && (self.expanded || self.has_extra_content())
    }

    fn tool_at_line(&self, line: usize) -> Option<(usize, usize)> {
        if !self.expanded && !self.hosted_by_work() {
            return None;
        }
        for row in &self.tool_rows {
            if line >= row.start && line < row.end {
                return Some((row.tool_index, line - row.start));
            }
        }
        None
    }

    fn tool_column(&self, col: usize) -> Option<usize> {
        let style = self.message_style();
        let offset =
            style.get_margin()[3] + style.get_border_left_size() + style.get_padding()[3];
        col.checked_sub(offset)
    }
}

impl Sizeable for ReasoningBlock {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if self.width != width {
            self.cache = None;
        }
        self.width = width;
        self.height = height;
        let cw = self.content_width();
        for entry in &mut self.tool_entries {
            entry.view.set_size(cw, 0);
        }
        Cmd::none()
    }
}

impl LayoutModel for ReasoningBlock {
    fn init(&mut self) -> Cmd {
        let cmds: Vec<Cmd> = self
            .tool_entries
            .iter_mut()
            .map(|e| e.view.init())
            .filter(|c| !c.is_none())
            .collect();
        tea::batch(cmds)
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let is_theme = msg.is::<ThemeChangedMsg>();
        let tick_opt = msg.downcast_ref::<TickMsg>().cloned();

        if is_theme {
            self.cache = None;
        } else if let Some(tick) = &tick_opt {
            let before: Vec<usize> = self
                .tool_entries
                .iter()
                .map(|e| ((e.fade_progress * FADE_STEPS as f64) as usize).min(FADE_STEPS))
                .collect();
            let now = (self.now)();
            self.compute_fade_progress_at(now);
            for (i, entry) in self.tool_entries.iter().enumerate() {
                let after = ((entry.fade_progress * FADE_STEPS as f64) as usize).min(FADE_STEPS);
                if before[i] != after {
                    tick.mark_dirty();
                    break;
                }
            }
            if self.animation_sub.is_active() && !self.has_fading_tools() {
                self.animation_sub.stop();
            }
        }

        let mut cmds = Vec::new();
        for entry in &mut self.tool_entries {
            let forwarded: Msg = if is_theme {
                Box::new(ThemeChangedMsg)
            } else if let Some(t) = &tick_opt {
                Box::new(t.clone())
            } else {
                Box::new(())
            };
            let cmd = entry.view.update(forwarded);
            if !cmd.is_none() {
                cmds.push(cmd);
            }
        }
        tea::batch(cmds)
    }

    fn view(&mut self) -> String {
        if self.expanded || self.hosted_by_work() {
            self.render_expanded()
        } else {
            self.render_collapsed()
        }
    }

    fn stop_animation(&mut self) {
        self.animation_sub.stop();
        for entry in &mut self.tool_entries {
            entry.view.stop_animation();
        }
    }

    fn is_toggle_at(&self, line: usize, col: usize) -> bool {
        if self.is_header_line(line) && (self.expanded || self.cache.as_ref().is_some_and(|c| c.has_extra)) {
            return col < self.width;
        }
        let Some((idx, local)) = self.tool_at_line(line) else {
            return false;
        };
        let Some(tool_col) = self.tool_column(col) else {
            return false;
        };
        self.tool_entries[idx].view.is_toggle_at(local, tool_col)
    }

    fn toggle_at(&mut self, line: usize, col: usize) {
        if self.is_toggle_line(line) {
            if col < self.width {
                self.toggle();
            }
            return;
        }
        let Some((idx, local)) = self.tool_at_line(line) else {
            return;
        };
        let Some(tool_col) = self.tool_column(col) else {
            return;
        };
        self.tool_entries[idx].view.toggle_at(local, tool_col);
    }

    fn take_animation_cmd(&mut self) -> Cmd {
        let cmds: Vec<Cmd> = self
            .tool_entries
            .iter_mut()
            .map(|e| e.view.take_animation_cmd())
            .filter(|c| !c.is_none())
            .collect();
        tea::batch(cmds)
    }

    fn preview_lines(&mut self) -> Option<(Vec<String>, bool)> {
        Some(ReasoningBlock::preview_lines(self))
    }

    fn reasoning_active(&self) -> bool {
        ReasoningBlock::reasoning_active(self)
    }

    fn adopt_work_owner(&mut self, owner: u64) {
        ReasoningBlock::adopt_work_owner(self, owner);
    }

    fn release_work_owner(&mut self, owner: u64) {
        ReasoningBlock::release_work_owner(self, owner);
    }
}

fn is_agent_boundary(msg: &Message) -> bool {
    match msg.tool_call.function.name.as_str() {
        TOOL_NAME_TRANSFER_TASK => true,
        TOOL_NAME_HANDOFF => msg.tool_status != ToolStatus::Error,
        _ => false,
    }
}

// Keep unused import lint quiet until `tool` module items are used directly.
const _: fn() = || {
    let _ = std::any::type_name::<tool::Registry>();
};
