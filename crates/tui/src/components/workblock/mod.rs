//! Port of `docker-agent/pkg/tui/components/workblock/workblock.go`:
//! compact, expandable group of source-owned TUI views.

mod disclosure;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::animation::{ease_out_cubic, Runtime, TickMsg, Transition, SHORT_DURATION};
use crate::ansi;
use crate::components::spinner::{Mode as SpinnerMode, Spinner};
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::lipgloss::Style;
use crate::styles::{self, color_to_rgb};
use crate::tea::{self, Cmd, Msg};

use disclosure::Disclosure;

const FOLD_PREVIEW_LINES: usize = 3;
const WORK_PREVIEW_LINES: usize = 3;
const PREVIEW_SETTLED: Option<Duration> = None;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn work_header_style() -> Style {
    let st = styles::current();
    st.base_style
        .clone()
        .foreground(st.accent)
        .bold(true)
        .italic(true)
}

/// Reserves an inset on both sides of expanded Work rows.
pub fn source_content_width(width: usize) -> usize {
    width.saturating_sub(2 * body_margin(width))
}

pub fn body_margin(width: usize) -> usize {
    if width >= 10 {
        2
    } else if width >= 4 {
        1
    } else {
        0
    }
}

pub type ChildView = Arc<Mutex<Box<dyn LayoutModel>>>;

/// References a source-owned child view; its width follows this composite.
#[derive(Clone)]
pub struct Item {
    pub source_index: usize,
    pub view: ChildView,
}

/// Compact header data without inferring completion semantics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub active: bool,
    pub waiting: String,
    pub tool_count: usize,
    pub elapsed: Duration,
}

/// Block-local line range occupied by one source child; `end` is exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub source_index: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone)]
struct CachedItem {
    item: Item,
    source_width: isize,
    text: String,
    rendered: bool,
    body_start: usize,
    body_height: usize,
    content_start: usize,
}

/// Thin display composite; source views remain owned and updated by the caller.
pub struct WorkBlock {
    owner_id: u64,
    ar: Arc<Runtime>,
    spinner: Spinner,
    disclosure: Disclosure,
    fold: Transition,
    preview_fade: Transition,
    preview_retire: Transition,
    preview_active: bool,
    preview_retired: bool,
    preview_suspended: bool,
    preview_lines: Vec<String>,
    preview_reveal_at: Vec<Option<Duration>>,
    preview_truncated: bool,
    preview_rows: usize,
    items: Vec<CachedItem>,
    status: Status,
    width: usize,
    height: usize,
    expanded: bool,
    selected: bool,
    fold_lines: Vec<String>,
    fold_rows: usize,
    fold_from: usize,
    #[allow(dead_code)] // mirrors Go's write-only fold source record
    fold_source: usize,

    pending_cmd: Cmd,
    captured: bool,
    captured_source: usize,

    body_valid: bool,
    body: String,
    #[allow(dead_code)] // mirrors Go's write-only body row counter
    body_rows: usize,
    rows: Vec<Row>,
    view_valid: bool,
    view: String,
    transcript_lines: Option<Vec<String>>,
    visual_generation: u64,
}

impl WorkBlock {
    pub fn new(ar: Arc<Runtime>) -> Self {
        let spinner = Spinner::new(
            Arc::clone(&ar),
            SpinnerMode::SpinnerOnly,
            styles::current().spinner_dots_accent_style.clone(),
        );
        let disclosure = Disclosure::new(&ar);
        let fold = Transition::new(Arc::clone(&ar));
        let preview_fade = Transition::new(Arc::clone(&ar));
        let preview_retire = Transition::new(Arc::clone(&ar));
        Self {
            owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
            ar,
            spinner,
            disclosure,
            fold,
            preview_fade,
            preview_retire,
            preview_active: false,
            preview_retired: true,
            preview_suspended: false,
            preview_lines: Vec::new(),
            preview_reveal_at: Vec::new(),
            preview_truncated: false,
            preview_rows: 0,
            items: Vec::new(),
            status: Status::default(),
            width: 80,
            height: 0,
            expanded: false,
            selected: false,
            fold_lines: Vec::new(),
            fold_rows: 0,
            fold_from: 0,
            fold_source: 0,
            pending_cmd: Cmd::none(),
            captured: false,
            captured_source: 0,
            body_valid: false,
            body: String::new(),
            body_rows: 0,
            rows: Vec::new(),
            view_valid: false,
            view: String::new(),
            transcript_lines: None,
            visual_generation: 0,
        }
    }

    pub fn set_items(&mut self, items: Vec<Item>) {
        // Snapshot every old child before draining: replaced items at the same
        // source index must still be released.
        let old_items: Vec<Item> = self.items.iter().map(|c| c.item.clone()).collect();
        let mut previous: HashMap<usize, CachedItem> = HashMap::with_capacity(self.items.len());
        for item in self.items.drain(..) {
            previous.insert(item.item.source_index, item);
        }

        let mut next = Vec::with_capacity(items.len());
        for item in items {
            let mut cached = if let Some(mut prev) = previous.remove(&item.source_index) {
                if Arc::ptr_eq(&item.view, &prev.item.view) {
                    prev.item = item;
                    prev
                } else {
                    {
                        let mut v = item.view.lock().unwrap();
                        v.set_hovered(false);
                        v.set_selected(false);
                    }
                    CachedItem {
                        item,
                        source_width: -1,
                        text: String::new(),
                        rendered: false,
                        body_start: 0,
                        body_height: 0,
                        content_start: 0,
                    }
                }
            } else {
                {
                    let mut v = item.view.lock().unwrap();
                    v.set_hovered(false);
                    v.set_selected(false);
                }
                CachedItem {
                    item,
                    source_width: -1,
                    text: String::new(),
                    rendered: false,
                    body_start: 0,
                    body_height: 0,
                    content_start: 0,
                }
            };
            cached
                .item
                .view
                .lock()
                .unwrap()
                .adopt_work_owner(self.owner_id);
            Self::size_source(self.width, &mut cached);
            next.push(cached);
        }

        // Release any old child that is no longer present in `next`.
        for old in old_items {
            let still_present = next.iter().any(|n| Arc::ptr_eq(&n.item.view, &old.view));
            if !still_present {
                old.view.lock().unwrap().release_work_owner(self.owner_id);
            }
        }

        self.items = next;
        self.invalidate_body();
    }

    fn size_source(outer_width: usize, item: &mut CachedItem) {
        let width = source_content_width(outer_width);
        item.item.view.lock().unwrap().set_size(width, 0);
        if item.source_width == width as isize {
            return;
        }
        item.source_width = width as isize;
        item.rendered = false;
        item.text.clear();
        item.body_start = 0;
        item.body_height = 0;
    }

    pub fn invalidate(&mut self) {
        let w = self.width;
        for item in &mut self.items {
            item.rendered = false;
            item.text.clear();
            item.body_start = 0;
            item.body_height = 0;
            Self::size_source(w, item);
        }
        self.invalidate_body();
    }

    pub fn invalidate_source(&mut self, source_index: usize) {
        for item in &mut self.items {
            if item.item.source_index == source_index {
                item.rendered = false;
                item.text.clear();
                item.body_start = 0;
                item.body_height = 0;
                break;
            }
        }
        self.invalidate_body();
    }

    fn invalidate_body(&mut self) {
        self.refresh_preview();
        self.body_valid = false;
        self.body.clear();
        self.body_rows = 0;
        self.rows.clear();
        self.invalidate_view();
    }

    fn invalidate_view(&mut self) {
        self.view_valid = false;
        self.view.clear();
        self.transcript_lines = None;
        self.visual_generation += 1;
    }

    pub fn visual_generation(&self) -> u64 {
        self.visual_generation
    }

    fn clear_body(&mut self) {
        self.invalidate();
    }

    pub fn set_status(&mut self, status: Status) {
        if status == self.status {
            return;
        }
        let was_active = self.spinning();
        self.status = status;
        self.refresh_preview();
        self.invalidate_view();
        if self.spinning() && !was_active && !self.preview_suspended {
            let init_cmd = self.spinner.init();
            let prev = std::mem::replace(&mut self.pending_cmd, Cmd::none());
            self.pending_cmd = tea::batch(vec![prev, init_cmd]);
        }
        if !self.spinning() && was_active {
            self.spinner.stop();
        }
    }

    fn spinning(&self) -> bool {
        self.status.active && self.status.waiting.is_empty()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn set_selected(&mut self, selected: bool) {
        if selected != self.selected {
            self.selected = selected;
            self.invalidate_view();
        }
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    pub fn set_expanded_immediately(&mut self, expanded: bool) {
        if self.expanded == expanded && !self.disclosure.needs_tick() {
            return;
        }
        if self.expanded != expanded {
            let _ = self.disclosure.toggle();
        }
        self.expanded = expanded;
        self.fold.cancel();
        self.fold_lines.clear();
        self.fold_rows = 0;
        self.disclosure.settle();
        self.invalidate();
        self.snap_preview();
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        if self.expanded == expanded {
            return;
        }
        self.expanded = expanded;
        self.fold.cancel();
        self.fold_lines.clear();
        self.fold_rows = 0;
        let cmd = self.disclosure.toggle();
        let prev = std::mem::replace(&mut self.pending_cmd, Cmd::none());
        self.pending_cmd = tea::batch(vec![prev, cmd]);
        self.snap_preview();
    }

    pub fn toggle(&mut self) {
        self.set_expanded(!self.expanded);
    }

    pub fn fold_candidate(&mut self, source_index: usize, excerpt: &str) {
        let lines = bounded_excerpt(excerpt, self.width.saturating_sub(4).max(1));
        self.fold_candidate_lines(source_index, &lines);
    }

    pub fn fold_candidate_lines(&mut self, source_index: usize, lines: &[String]) {
        if self.expanded || lines.is_empty() {
            return;
        }
        self.fold_source = source_index;
        let max_w = self.width.saturating_sub(4).clamp(1, 120);
        self.fold_lines = lines
            .iter()
            .map(|l| ansi::truncate(&ansi::strip(l), max_w, "…"))
            .collect();
        self.fold_from = self.fold_lines.len();
        self.fold_rows = self.fold_from;
        let cmd = self.fold.start(SHORT_DURATION, Some(ease_out_cubic));
        let prev = std::mem::replace(&mut self.pending_cmd, Cmd::none());
        self.pending_cmd = tea::batch(vec![prev, cmd]);
        self.invalidate_view();
    }

    pub fn needs_tick(&self) -> bool {
        (!self.preview_suspended && self.spinning())
            || self.disclosure.needs_tick()
            || self.fold.running()
            || self.preview_fade.running()
            || self.preview_retire.running()
    }

    pub fn resume_animation(&mut self) -> Cmd {
        self.preview_suspended = false;
        self.snap_preview();
        if self.spinning() {
            self.spinner.init()
        } else {
            Cmd::none()
        }
    }

    pub fn take_animation_cmd(&mut self) -> Cmd {
        let mut cmds = Vec::new();
        let pending = std::mem::replace(&mut self.pending_cmd, Cmd::none());
        if !pending.is_none() {
            cmds.push(pending);
        }
        for item in &self.items {
            let cmd = item.item.view.lock().unwrap().take_animation_cmd();
            if !cmd.is_none() {
                cmds.push(cmd);
            }
        }
        tea::batch(cmds)
    }

    pub fn get_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn ensure_body(&mut self) {
        if self.body_valid || (!self.expanded && !self.disclosure.visible()) {
            return;
        }
        let mut parts: Vec<String> = Vec::new();
        let mut line = 0usize;
        let w = self.width;
        for i in 0..self.items.len() {
            Self::size_source(w, &mut self.items[i]);
            if !self.items[i].rendered {
                let txt = self.items[i].item.view.lock().unwrap().view();
                self.items[i].text = txt;
                self.items[i].rendered = true;
            }
            let text = self.items[i].text.clone();
            if text.is_empty() {
                self.items[i].body_height = 0;
                continue;
            }
            if line == 0 {
                parts.push(String::new());
                line += 1;
            }
            if line > 1
                && !blank_line(parts.last().map(String::as_str).unwrap_or(""))
                && !first_line_blank(&text)
            {
                parts.push(String::new());
                line += 1;
            }
            self.items[i].body_start = line;
            self.items[i].content_start = line;
            self.items[i].body_height = text.matches('\n').count() + 1;
            parts.extend(self.inset_body(&text));
            line += self.items[i].body_height;
        }
        self.body = parts.join("\n");
        self.body_rows = self.body.split('\n').count();
        self.body_valid = true;
    }

    fn inset_body(&self, text: &str) -> Vec<String> {
        let (left, right) = self.body_margins();
        let inner_width = self.width.saturating_sub(left + right);
        text.split('\n')
            .map(|l| {
                let mut s = l.to_string();
                if ansi::string_width(&s) > inner_width {
                    s = ansi::truncate(&s, inner_width, "");
                }
                let pad = inner_width.saturating_sub(ansi::string_width(&s));
                format!("{}{s}{}", " ".repeat(left), " ".repeat(pad + right))
            })
            .collect()
    }

    fn body_margins(&self) -> (usize, usize) {
        let m = body_margin(self.width);
        (m, m)
    }

    pub fn transcript_lines(&mut self) -> Vec<String> {
        if let Some(lines) = &self.transcript_lines {
            return lines.clone();
        }
        let v = self.view();
        let lines: Vec<String> = v
            .strip_suffix('\n')
            .unwrap_or(&v)
            .split('\n')
            .map(String::from)
            .collect();
        self.transcript_lines = Some(lines.clone());
        lines
    }

    fn refresh_preview(&mut self) {
        let mut lines = Vec::new();
        let mut truncated = false;
        let mut active = false;
        for item in &self.items {
            let mut v = item.item.view.lock().unwrap();
            if let Some((child_lines, child_trunc)) = v.preview_lines() {
                active = active || (v.reasoning_active() && !child_lines.is_empty());
                lines.extend(child_lines);
                truncated = truncated || child_trunc;
            }
        }
        if lines.len() > WORK_PREVIEW_LINES {
            truncated = true;
            let drop = lines.len() - WORK_PREVIEW_LINES;
            lines.drain(..drop);
        }
        let mut reveal_at = vec![PREVIEW_SETTLED; lines.len()];
        let mut matched = 0usize;
        let max_n = self.preview_lines.len().min(lines.len());
        for n in (1..=max_n).rev() {
            let start = self.preview_lines.len() - n;
            let mut ok = true;
            for (i, line) in lines.iter().enumerate().take(n) {
                let old = &self.preview_lines[start + i];
                if line != old
                    && (start + i != self.preview_lines.len() - 1
                        || !line.starts_with(old.as_str()))
                {
                    ok = false;
                    break;
                }
            }
            if ok {
                matched = n;
                if self.preview_fade.running() {
                    reveal_at[..n].copy_from_slice(&self.preview_reveal_at[start..start + n]);
                }
                break;
            }
        }

        let was_active = self.preview_active;
        self.preview_active = active && self.status.active && !lines.is_empty();
        if !lines.is_empty() {
            self.preview_retire.cancel();
            self.preview_retired = false;
            self.preview_rows = if self.preview_active {
                WORK_PREVIEW_LINES
            } else {
                lines.len()
            };
        } else if (was_active || !self.preview_lines.is_empty()) && !self.preview_retired {
            self.preview_fade.cancel();
            if !self.expanded
                && !self.disclosure.visible()
                && !self.preview_suspended
                && self.preview_rows > 0
            {
                if !self.preview_retire.running() {
                    let cmd = self
                        .preview_retire
                        .start(SHORT_DURATION, Some(ease_out_cubic));
                    let prev = std::mem::replace(&mut self.pending_cmd, Cmd::none());
                    self.pending_cmd = tea::batch(vec![prev, cmd]);
                }
            } else {
                self.preview_retired = true;
                self.preview_rows = 0;
            }
        }

        let live = self.preview_active
            && !self.expanded
            && !self.disclosure.visible()
            && !self.preview_suspended;
        if live && matched < lines.len() {
            let now = self.ar.now();
            for slot in &mut reveal_at[matched..] {
                *slot = Some(now);
            }
            let cmd = self
                .preview_fade
                .start(SHORT_DURATION, Some(ease_out_cubic));
            let prev = std::mem::replace(&mut self.pending_cmd, Cmd::none());
            self.pending_cmd = tea::batch(vec![prev, cmd]);
        } else if !live || lines.is_empty() {
            self.preview_fade.cancel();
        }

        if !self.preview_active && self.preview_retire.running() {
            return;
        }
        self.preview_lines = lines;
        self.preview_reveal_at = reveal_at;
        self.preview_truncated = truncated;
    }

    fn snap_preview(&mut self) {
        self.preview_fade.cancel();
        if self.preview_retire.running() {
            self.preview_retire.cancel();
            self.preview_retired = true;
            self.preview_rows = 0;
            self.preview_lines.clear();
            self.preview_reveal_at.clear();
        }
        for slot in &mut self.preview_reveal_at {
            *slot = PREVIEW_SETTLED;
        }
        self.invalidate_view();
    }

    fn collapsed_preview(&self) -> String {
        if self.preview_retired || (self.preview_lines.is_empty() && self.preview_rows == 0) {
            return String::new();
        }
        let mut rows = self.preview_lines.len();
        if self.preview_active || self.preview_retire.running() {
            rows = rows.max(self.preview_rows);
        }
        let st = styles::current();
        let scw = source_content_width(self.width);
        let mut lines = vec![String::new(); rows];
        for (i, line) in self.preview_lines.iter().enumerate() {
            let mut style = st.muted_style.clone().italic(true);
            if i == 0 && self.preview_truncated {
                style = style.faint(true);
            }
            if self.preview_retire.running() {
                style = fade_preview(style, 1.0 - self.preview_retire.value(), &st);
            } else {
                let opacity = self.preview_opacity(i);
                if opacity < 1.0 {
                    style = fade_preview(style, opacity, &st);
                }
            }
            lines[i] = style.render(&ansi::truncate(line, scw, ""));
        }
        self.inset_body(&lines.join("\n")).join("\n")
    }

    fn preview_opacity(&self, i: usize) -> f64 {
        let Some(at) = self.preview_reveal_at[i] else {
            return 1.0;
        };
        if !self.preview_fade.running() {
            return 1.0;
        }
        let elapsed = self.ar.now().saturating_sub(at);
        let progress = elapsed.as_secs_f64() / SHORT_DURATION.as_secs_f64();
        ease_out_cubic(progress.clamp(0.0, 1.0))
    }

    pub fn height(&mut self) -> usize {
        let v = self.view();
        v.matches('\n').count() + 1
    }

    pub fn rows(&mut self) -> Vec<Row> {
        let _ = self.view();
        self.rows.clone()
    }

    pub fn items(&self) -> Vec<Item> {
        self.items.iter().map(|c| c.item.clone()).collect()
    }

    pub fn source_at(&mut self, line: usize) -> Option<(usize, usize)> {
        let _ = self.view();
        for row in &self.rows {
            if line >= row.start && line < row.end {
                return Some((row.source_index, line - row.start));
            }
        }
        None
    }

    pub fn source_column_at(&mut self, line: usize, col: usize) -> Option<usize> {
        let (left, right) = self.body_margins();
        self.source_at(line)?;
        if col < left || col >= self.width.saturating_sub(right) {
            return None;
        }
        Some(col - left)
    }

    pub fn mouse_at(&mut self, line: usize, col: usize, msg: Msg) -> (bool, Cmd) {
        if self.captured {
            return self.forward_captured(line, col, msg);
        }
        let Some((source, local)) = self.source_at(line) else {
            return (false, Cmd::none());
        };
        let Some(child_col) = self.source_column_at(line, col) else {
            return (false, Cmd::none());
        };
        let Some(view_arc) = self.source_view(source) else {
            return (false, Cmd::none());
        };
        let (handled, cmd, dragging) = {
            let mut v = view_arc.lock().unwrap();
            let (h, c) = v.mouse_at(local, child_col, msg);
            let d = v.is_body_dragging();
            (h, c, d)
        };
        if !handled {
            return (false, cmd);
        }
        self.invalidate_source(source);
        if dragging {
            self.captured = true;
            self.captured_source = source;
        }
        (true, cmd)
    }

    fn forward_captured(&mut self, line: usize, col: usize, msg: Msg) -> (bool, Cmd) {
        let Some(view_arc) = self.source_view(self.captured_source) else {
            self.captured = false;
            return (false, Cmd::none());
        };
        let was_dragging = view_arc.lock().unwrap().is_body_dragging();
        if !was_dragging {
            self.captured = false;
            return (false, Cmd::none());
        }
        let (left, _) = self.body_margins();
        let content_start = self
            .items
            .iter()
            .find(|c| c.item.source_index == self.captured_source)
            .map(|c| c.content_start)
            .unwrap_or(0);
        let local_line = line.saturating_sub(1 + content_start);
        let local_col = col.saturating_sub(left);
        let (cmd, still_dragging) = {
            let mut v = view_arc.lock().unwrap();
            let (_, c) = v.mouse_at(local_line, local_col, msg);
            let d = v.is_body_dragging();
            (c, d)
        };
        self.invalidate_source(self.captured_source);
        if !still_dragging {
            self.captured = false;
        }
        (true, cmd)
    }

    pub fn is_body_dragging(&self) -> bool {
        if !self.captured {
            return false;
        }
        self.source_view(self.captured_source)
            .map(|v| v.lock().unwrap().is_body_dragging())
            .unwrap_or(false)
    }

    pub fn wheel_at(&mut self, line: usize, col: usize, delta: isize) -> bool {
        let Some((source, local)) = self.source_at(line) else {
            return false;
        };
        let Some(child_col) = self.source_column_at(line, col) else {
            return false;
        };
        let Some(view_arc) = self.source_view(source) else {
            return false;
        };
        let handled = view_arc.lock().unwrap().wheel_at(local, child_col, delta);
        handled
    }

    pub fn set_hovered_at(&mut self, line: isize, hovered: bool) -> bool {
        if !hovered {
            let mut changed = false;
            for item in &self.items {
                if item.item.view.lock().unwrap().set_hovered_at(-1, false) {
                    changed = true;
                }
            }
            return changed;
        }
        if line < 0 {
            return false;
        }
        let Some((source, local)) = self.source_at(line as usize) else {
            return false;
        };
        let Some(view_arc) = self.source_view(source) else {
            return false;
        };
        let changed = view_arc
            .lock()
            .unwrap()
            .set_hovered_at(local as isize, true);
        changed
    }

    pub fn set_hovered_position_at(&mut self, line: isize, col: isize, hovered: bool) -> bool {
        if !hovered {
            return self.set_hovered_at(line, false);
        }
        if line < 0 {
            return self.set_hovered_at(-1, false);
        }
        let Some((source, local)) = self.source_at(line as usize) else {
            return self.set_hovered_at(-1, false);
        };
        let child_col = if col < 0 {
            -1
        } else {
            self.source_column_at(line as usize, col as usize)
                .map(|c| c as isize)
                .unwrap_or(-1)
        };
        let mut changed = false;
        for item in &self.items {
            if item.item.source_index == source {
                continue;
            }
            if item.item.view.lock().unwrap().set_hovered_at(-1, false) {
                changed = true;
            }
        }
        let Some(view_arc) = self.source_view(source) else {
            return changed;
        };
        let child_changed =
            view_arc
                .lock()
                .unwrap()
                .set_hovered_position_at(local as isize, child_col, true);
        child_changed || changed
    }

    fn source_view(&self, source: usize) -> Option<ChildView> {
        self.items
            .iter()
            .find(|c| c.item.source_index == source)
            .map(|c| Arc::clone(&c.item.view))
    }

    pub fn is_toggle_line(&self, line: usize) -> bool {
        line == 0
    }

    pub fn is_toggle_at(&mut self, line: usize, col: usize) -> bool {
        if line == 0 {
            return col < self.width;
        }
        let Some((source, local)) = self.source_at(line) else {
            return false;
        };
        let Some(child_col) = self.source_column_at(line, col) else {
            return false;
        };
        let Some(view_arc) = self.source_view(source) else {
            return false;
        };
        let res = view_arc.lock().unwrap().is_toggle_at(local, child_col);
        res
    }

    pub fn toggle_at(&mut self, line: usize, col: usize) {
        if line == 0 && col < self.width {
            self.toggle();
            return;
        }
        let Some((source, local)) = self.source_at(line) else {
            return;
        };
        let Some(child_col) = self.source_column_at(line, col) else {
            return;
        };
        let Some(view_arc) = self.source_view(source) else {
            return;
        };
        view_arc.lock().unwrap().toggle_at(local, child_col);
    }

    pub fn release(&mut self) {
        for item in &self.items {
            item.item
                .view
                .lock()
                .unwrap()
                .release_work_owner(self.owner_id);
        }
    }

    pub fn preview_line_count(&self) -> usize {
        if self.expanded || self.disclosure.visible() || self.preview_retired {
            0
        } else {
            self.preview_lines.len()
        }
    }

    pub fn header_view(&mut self) -> String {
        self.header()
    }

    fn header(&mut self) -> String {
        let st = styles::current();
        let label = if self.status.active {
            if self.status.waiting.is_empty() {
                "Working"
            } else {
                self.status.waiting.as_str()
            }
        } else {
            "Work"
        };
        let indicator = if self.expanded { "[-]" } else { "[+]" };
        let mut prefix = "  ".to_string();
        if self.spinning() {
            prefix.push_str(
                &st.spinner_dots_accent_style
                    .render(self.spinner.raw_frame()),
            );
            prefix.push(' ');
        }
        let mut style = work_header_style();
        if self.selected {
            style = style.foreground(st.success).underline(true);
        }
        let mut parts = vec![format!(
            "{prefix}{}{}",
            style.render(label),
            st.muted_style
                .clone()
                .bold(true)
                .render(&format!(" {indicator}"))
        )];
        if self.status.tool_count > 0 {
            let unit = if self.status.tool_count == 1 {
                "tool"
            } else {
                "tools"
            };
            parts.push(
                st.muted_style
                    .render(&format!("({} {unit})", self.status.tool_count)),
            );
        }
        if !self.status.active && self.status.elapsed >= Duration::from_secs(1) {
            let secs = (self.status.elapsed.as_nanos() + 500_000_000) / 1_000_000_000;
            let elapsed = if secs < 60 {
                format!("{secs}s")
            } else if secs < 3600 {
                format!("{}m{}s", secs / 60, secs % 60)
            } else {
                format!("{}h{}m{}s", secs / 3600, (secs % 3600) / 60, secs % 60)
            };
            parts.push(st.muted_style.render(&format!("· {elapsed}")));
        }
        ansi::truncate(&parts.join(" "), self.width, "")
    }
}

impl Sizeable for WorkBlock {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if width != self.width {
            self.width = width;
            for item in &mut self.items {
                item.source_width = -1;
            }
            self.disclosure.settle();
            self.fold.cancel();
            self.fold_rows = 0;
            self.fold_lines.clear();
            self.invalidate();
            self.snap_preview();
        }
        self.height = height;
        Cmd::none()
    }
}

impl LayoutModel for WorkBlock {
    fn init(&mut self) -> Cmd {
        if self.spinning() && !self.preview_suspended {
            self.spinner.init()
        } else {
            Cmd::none()
        }
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let mut cmds = Vec::new();
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            if self.preview_retire.running() {
                self.preview_retire.tick();
                if !self.preview_retire.running() {
                    self.preview_retired = true;
                    self.preview_rows = 0;
                    self.preview_lines.clear();
                    self.preview_reveal_at.clear();
                }
                tick.mark_dirty();
                self.invalidate_view();
            }
            if self.preview_fade.running() {
                self.preview_fade.tick();
                tick.mark_dirty();
                self.invalidate_view();
            }
            let before = self.fold_rows;
            if self.fold.running() {
                self.fold.tick();
                self.fold_rows =
                    ((self.fold_from as f64) * (1.0 - self.fold.value()) + 0.5) as usize;
                if self.fold_rows != before {
                    tick.mark_dirty();
                    self.invalidate_view();
                }
                if !self.fold.running() {
                    self.fold_rows = 0;
                    self.fold_lines.clear();
                    self.invalidate_view();
                }
            }
            if self.disclosure.needs_tick() {
                self.disclosure.tick(tick);
                self.invalidate_view();
                if !self.disclosure.needs_tick() && !self.expanded {
                    self.clear_body();
                }
            }
        }
        if self.spinning() && !self.preview_suspended {
            let is_tick = msg.is::<TickMsg>();
            let c = self.spinner.update(msg);
            if !c.is_none() {
                cmds.push(c);
            }
            if is_tick {
                self.invalidate_view();
            }
        }
        let take = self.take_animation_cmd();
        if !take.is_none() {
            cmds.push(take);
        }
        tea::batch(cmds)
    }

    fn view(&mut self) -> String {
        if self.view_valid {
            return self.view.clone();
        }
        let st = styles::current();
        let mut parts = vec![self.header()];
        self.rows.clear();
        self.ensure_body();
        if self.disclosure.visible() && !self.body.is_empty() {
            let revealed = self.disclosure.reveal(&self.body);
            let visible_rows = if revealed.is_empty() {
                0
            } else {
                revealed.matches('\n').count() + 1
            };
            if !revealed.is_empty() {
                parts.push(revealed);
            }
            for item in &self.items {
                if item.text.is_empty() || item.body_height == 0 {
                    continue;
                }
                let start = item.body_start;
                let mut end = item.content_start + item.body_height;
                if start >= visible_rows {
                    continue;
                }
                end = end.min(visible_rows);
                if end > start {
                    let content_start = start.max(item.content_start);
                    if end > content_start {
                        self.rows.push(Row {
                            source_index: item.item.source_index,
                            start: 1 + content_start,
                            end: 1 + end,
                        });
                    }
                }
            }
        }
        if !self.expanded && !self.disclosure.visible() {
            let preview = self.collapsed_preview();
            if !preview.is_empty() {
                parts.push(preview);
            }
        }
        if self.fold_rows > 0 && !self.fold_lines.is_empty() {
            let count = self.fold_rows.min(self.fold_lines.len());
            for line in &self.fold_lines[..count] {
                parts.push(st.muted_style.render(line));
            }
        }
        self.view = parts.join("\n");
        self.view_valid = true;
        self.view.clone()
    }

    fn stop_animation(&mut self) {
        self.preview_suspended = true;
        self.snap_preview();
        self.pending_cmd = Cmd::none();
        self.spinner.stop();
        self.disclosure.settle();
        self.fold.cancel();
        self.fold_rows = 0;
        self.fold_lines.clear();
        self.invalidate_view();
    }

    fn is_toggle_at(&self, line: usize, col: usize) -> bool {
        if line == 0 {
            return col < self.width;
        }
        // Fallback for &self trait call: check cached rows.
        for row in &self.rows {
            if line >= row.start && line < row.end {
                let (left, right) = self.body_margins();
                if col < left || col >= self.width.saturating_sub(right) {
                    return false;
                }
                let child_col = col - left;
                let local = line - row.start;
                if let Some(view_arc) = self.source_view(row.source_index) {
                    return view_arc.lock().unwrap().is_toggle_at(local, child_col);
                }
            }
        }
        false
    }

    fn toggle_at(&mut self, line: usize, col: usize) {
        WorkBlock::toggle_at(self, line, col);
    }

    fn take_animation_cmd(&mut self) -> Cmd {
        WorkBlock::take_animation_cmd(self)
    }

    fn wheel_at(&mut self, line: usize, col: usize, delta: isize) -> bool {
        WorkBlock::wheel_at(self, line, col, delta)
    }

    fn set_hovered_at(&mut self, line: isize, hovered: bool) -> bool {
        WorkBlock::set_hovered_at(self, line, hovered)
    }

    fn set_hovered_position_at(&mut self, line: isize, col: isize, hovered: bool) -> bool {
        WorkBlock::set_hovered_position_at(self, line, col, hovered)
    }

    fn mouse_at(&mut self, line: usize, col: usize, msg: Msg) -> (bool, Cmd) {
        WorkBlock::mouse_at(self, line, col, msg)
    }

    fn is_body_dragging(&self) -> bool {
        WorkBlock::is_body_dragging(self)
    }

    fn set_selected(&mut self, selected: bool) {
        WorkBlock::set_selected(self, selected);
    }
}

fn blank_line(line: &str) -> bool {
    ansi::strip(line).trim().is_empty()
}

fn first_line_blank(text: &str) -> bool {
    let first = text.split('\n').next().unwrap_or("");
    blank_line(first)
}

fn bounded_excerpt(excerpt: &str, width: usize) -> Vec<String> {
    const MAX_EXCERPT_BYTES: usize = 4096;
    let bounded: std::borrow::Cow<'_, str> = if excerpt.len() > MAX_EXCERPT_BYTES {
        std::borrow::Cow::Owned(
            String::from_utf8_lossy(&excerpt.as_bytes()[..MAX_EXCERPT_BYTES]).into_owned(),
        )
    } else {
        std::borrow::Cow::Borrowed(excerpt)
    };
    let max_w = width.min(120);
    bounded
        .trim()
        .splitn(FOLD_PREVIEW_LINES + 1, '\n')
        .take(FOLD_PREVIEW_LINES)
        .map(|l| ansi::truncate(&ansi::strip(l), max_w, "…"))
        .collect()
}

fn fade_preview(style: Style, opacity: f64, st: &styles::Styles) -> Style {
    let (r, g, b) = color_to_rgb(style.get_foreground());
    let (br, bg, bb) = color_to_rgb(st.background);
    let blend = |from: f64, to: f64| from * (1.0 - opacity) + to * opacity;
    style.foreground(styles::rgb_to_color(
        blend(br, r),
        blend(bg, g),
        blend(bb, b),
    ))
}
