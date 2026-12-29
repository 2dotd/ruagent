//! Port of `work_integration.go`: compact Work projection integration,
//! block lifecycle, status updates, and pointer/tick routing.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::animation::{self, Subscription, TickMsg};
use crate::ansi;
use crate::components::workblock::{self, WorkBlock};
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::messages::VisibleReplies;
use crate::tea::{self, Cmd, Msg};
use crate::types::{MessageType, ToolStatus};

use super::clipboard::copy_text_to_clipboard_silent;
use super::common::{
    block_ptr, lock_block, lock_msg, view_ptr, view_set_size, with_message_view,
    with_reasoning_block, Block, ChildView, MsgKey, SharedMessage,
};
use super::model::code_block_copy_at;
use super::work_projection::{
    has_visible_work_prose, project_work_with_visible_replies, resolve_session_opener,
    WorkExchange, WorkProjection,
};
use super::Model;

/// Display-only Work projection state.
pub(crate) struct CompactWork {
    pub enabled: bool,
    pub projection: WorkProjection,
    pub blocks: HashMap<usize, Block>,
    pub anchor_of: HashMap<usize, usize>,
    pub identities: HashMap<MsgKey, Block>,
    pub transient: Option<Block>,
    pub transient_source: isize,
    pub live_reasoning: HashMap<usize, usize>,
    pub order: Vec<usize>,
    pub positions: Vec<usize>,
    pub offsets: Vec<usize>,
    pub ends: Vec<usize>,
    pub ranges: Vec<CompactWorkRange>,
    pub active: bool,
    pub activity: Subscription,
    pub durations: HashMap<MsgKey, Duration>,
    pub hover_block: Option<Block>,
    pub drag: Option<Block>,
    pub sig: Vec<CompactWorkSig>,
    pub projection_valid: bool,
    pub replies: Option<VisibleReplies>,
    pub opener: Option<SharedMessage>,
    pub rebuilds: usize,
}

impl CompactWork {
    pub(crate) fn new(ar: Arc<animation::Runtime>) -> Self {
        Self {
            enabled: false,
            projection: WorkProjection::default(),
            blocks: HashMap::new(),
            anchor_of: HashMap::new(),
            identities: HashMap::new(),
            transient: None,
            transient_source: -1,
            live_reasoning: HashMap::new(),
            order: Vec::new(),
            positions: Vec::new(),
            offsets: Vec::new(),
            ends: Vec::new(),
            ranges: Vec::new(),
            active: false,
            activity: Subscription::new(Arc::clone(&ar)),
            durations: HashMap::new(),
            hover_block: None,
            drag: None,
            sig: Vec::new(),
            projection_valid: false,
            replies: None,
            opener: None,
            rebuilds: 0,
        }
    }
}

#[derive(Clone)]
pub(crate) struct CompactWorkRange {
    pub anchor: usize,
    pub start: usize,
    pub height: usize,
    pub block: Block,
}

#[derive(Clone)]
pub(crate) struct CompactWorkRow {
    pub block: Block,
    #[allow(dead_code)]
    pub anchor: usize,
    pub local: usize,
    pub source: isize,
    pub child_local: usize,
}

#[derive(Clone)]
pub(crate) struct CompactWorkSig {
    pub msg: SharedMessage,
    pub kind: MessageType,
    pub status: ToolStatus,
    pub prose: bool,
    pub session_id: String,
    pub message_id: String,
    pub sender: String,
    pub view_ptr: usize,
}

impl PartialEq for CompactWorkSig {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.msg, &other.msg)
            && self.kind == other.kind
            && self.status == other.status
            && self.prose == other.prose
            && self.session_id == other.session_id
            && self.message_id == other.message_id
            && self.sender == other.sender
            && self.view_ptr == other.view_ptr
    }
}

impl Eq for CompactWorkSig {}

pub(crate) fn compact_work_sig_of(msg: &SharedMessage, view: Option<&ChildView>) -> CompactWorkSig {
    let guard = lock_msg(msg);
    CompactWorkSig {
        msg: Arc::clone(msg),
        kind: guard.kind,
        status: guard.tool_status,
        prose: has_visible_work_prose(&guard.content),
        session_id: guard.session_id.clone(),
        message_id: guard.message_id.clone(),
        sender: guard.sender.clone(),
        view_ptr: view.map_or(0, view_ptr),
    }
}

pub(crate) fn compact_work_identity(
    messages: &[SharedMessage],
    exchange: &WorkExchange,
) -> Option<SharedMessage> {
    if exchange.boundary >= 0 && (exchange.boundary as usize) < messages.len() {
        return Some(Arc::clone(&messages[exchange.boundary as usize]));
    }
    if let Some(&first) = exchange.work.first() {
        if first < messages.len() {
            return Some(Arc::clone(&messages[first]));
        }
    }
    None
}

impl Model {
    /// Turns the compact Work projection on or off.
    #[allow(clippy::mutable_key_type)]
    pub fn set_compact_work_log(&mut self, enabled: bool) -> Cmd {
        if self.work.enabled == enabled {
            return Cmd::none();
        }
        let was_bottom = self.is_at_bottom();
        self.clear_selection();
        self.hovered_message_index = -1;
        self.hovered_url = None;
        let anchor = self.capture_compact_work_anchor();
        let active = self.work.active;
        let replies = self.work.replies;
        let durations = std::mem::take(&mut self.work.durations);
        let live_reasoning = std::mem::take(&mut self.work.live_reasoning);
        let mut cmd = Cmd::none();
        if enabled {
            self.work.enabled = true;
            self.work.durations = durations;
            self.work.live_reasoning = live_reasoning;
            self.work.activity = Subscription::new(Arc::clone(&self.ar));
            if active {
                cmd = self.work.activity.start();
            }
        } else {
            self.release_compact_work();
            let mut reset = CompactWork::new(Arc::clone(&self.ar));
            reset.replies = replies;
            reset.active = active;
            reset.durations = durations;
            reset.live_reasoning = live_reasoning;
            self.work = reset;
            let width = self.content_width();
            for view in &self.views {
                let _ = view_set_size(view, width, 0);
            }
        }
        for msg in &self.messages {
            let mut guard = lock_msg(msg);
            if guard.kind == MessageType::ToolCall {
                guard.compact_work_tool = enabled;
            }
        }
        self.invalidate_all_items();
        self.update_scroll_state();
        if was_bottom && !self.user_has_scrolled {
            self.scroll_offset = self.total_scrollable_height().saturating_sub(self.height);
        } else {
            self.restore_compact_work_anchor(&anchor);
        }
        self.sync_transcript_scrollbar();
        cmd
    }

    pub(crate) fn release_compact_work(&mut self) {
        self.work.activity.stop();
        for block in self.work.identities.values() {
            let mut b = lock_block(block);
            b.stop_animation();
            b.release();
        }
    }

    /// Sets how many prose answers per exchange stay visible.
    pub fn set_visible_replies(&mut self, policy: VisibleReplies) -> Cmd {
        let policy = VisibleReplies::parse(policy.as_str());
        if self.work.replies == Some(policy) {
            return Cmd::none();
        }
        self.work.replies = Some(policy);
        if self.work.enabled {
            let reader = self.capture_compact_work_anchor();
            self.clear_selection();
            self.hovered_message_index = -1;
            self.hovered_url = None;
            self.work.projection_valid = false;
            self.invalidate_all_items();
            if reader.source.is_some() {
                self.update_scroll_state();
                self.restore_compact_work_anchor(&reader);
            }
        }
        Cmd::none()
    }

    pub fn visible_replies(&self) -> VisibleReplies {
        self.work
            .replies
            .unwrap_or_else(|| VisibleReplies::parse(""))
    }

    pub fn compact_work_log(&self) -> bool {
        self.work.enabled
    }

    /// Records whether the latest exchange is still working.
    pub fn set_work_status(&mut self, active: bool, elapsed: Duration) -> Cmd {
        if !active {
            self.finish_reasoning_preview("", "", "");
        }
        if self.work.active != active {
            self.work.projection_valid = false;
        }
        self.work.active = active;
        if !self.work.enabled {
            return Cmd::none();
        }
        let mut cmd = Cmd::none();
        if active {
            cmd = self.work.activity.start();
        }
        self.render_dirty = true;
        self.update_scroll_state();
        if !active
            && elapsed >= Duration::from_secs(1)
            && !self.work.projection.exchanges.is_empty()
        {
            let last_idx = self.work.projection.exchanges.len() - 1;
            let exchange = &self.work.projection.exchanges[last_idx];
            if !exchange.work.is_empty() {
                if let Some(id) = compact_work_identity(&self.messages, exchange) {
                    self.work.durations.insert(MsgKey::new(&id), elapsed);
                }
            }
        }
        self.refresh_compact_work_status();
        self.render_dirty = true;
        self.invalidate_view();
        if !active {
            self.work.activity.stop();
        }
        tea::batch(vec![cmd, self.compact_work_cmd()])
    }

    pub(crate) fn compact_work_signature(&self) -> Vec<CompactWorkSig> {
        self.messages
            .iter()
            .enumerate()
            .map(|(i, msg)| compact_work_sig_of(msg, self.views.get(i)))
            .collect()
    }

    pub(crate) fn compact_work_signature_matches(&self) -> bool {
        if self.work.sig.len() != self.messages.len() || self.work.sig.len() != self.views.len() {
            return false;
        }
        self.messages
            .iter()
            .enumerate()
            .all(|(i, msg)| self.work.sig[i] == compact_work_sig_of(msg, Some(&self.views[i])))
    }

    #[allow(clippy::mutable_key_type)]
    pub(crate) fn sync_compact_work(&mut self) {
        if !self.work.enabled {
            return;
        }
        if self.work.projection_valid && self.compact_work_signature_matches() {
            self.refresh_compact_work_status();
            return;
        }
        self.work.opener = resolve_session_opener(&self.messages, self.work.opener.as_ref());
        let projection = project_work_with_visible_replies(
            &self.messages,
            self.visible_replies(),
            self.work.opener.as_ref(),
            &self.ordinary_only,
        );
        self.work.rebuilds += 1;
        let mut blocks: HashMap<usize, Block> = HashMap::with_capacity(projection.exchanges.len());
        let mut anchor_of: HashMap<usize, usize> = HashMap::new();
        let mut identities: HashMap<MsgKey, Block> =
            HashMap::with_capacity(projection.exchanges.len());
        let mut transient: Option<Block> = None;
        let mut transient_source: isize = -1;

        let content_width = self.content_width();
        let expand_thinking = self.session_state.expand_thinking();

        for (exchange_index, exchange) in projection.exchanges.iter().enumerate() {
            let mut anchor: isize = -1;
            if let Some(&first) = exchange.work.first() {
                anchor = first as isize;
            } else if self.work.active && exchange_index + 1 == projection.exchanges.len() {
                for &source in &exchange.response {
                    let guard = lock_msg(&self.messages[source]);
                    if guard.kind == MessageType::Assistant
                        && has_visible_work_prose(&guard.content)
                    {
                        anchor = source as isize;
                        break;
                    }
                }
            }
            if anchor < 0 {
                continue;
            }
            let anchor_u = anchor as usize;
            let identity = compact_work_identity(&self.messages, exchange)
                .unwrap_or_else(|| Arc::clone(&self.messages[anchor_u]));
            let id_key = MsgKey::new(&identity);
            let block = if let Some(existing) = self.work.identities.get(&id_key) {
                Arc::clone(existing)
            } else {
                let mut wb = WorkBlock::new(Arc::clone(&self.ar));
                wb.set_expanded_immediately(expand_thinking);
                Arc::new(Mutex::new(wb))
            };
            for &source in &exchange.work {
                anchor_of.insert(source, anchor_u);
            }
            {
                let mut b = lock_block(&block);
                b.set_size(content_width, 0);
            }
            if !self.same_compact_work_items(&block, &exchange.work) {
                let items: Vec<workblock::Item> = exchange
                    .work
                    .iter()
                    .map(|&source| workblock::Item {
                        source_index: source,
                        view: Arc::clone(&self.views[source]),
                    })
                    .collect();
                lock_block(&block).set_items(items);
            }
            identities.insert(id_key, Arc::clone(&block));
            if exchange.work.is_empty() {
                transient = Some(block);
                transient_source = anchor;
            } else {
                blocks.insert(anchor_u, block);
            }
        }

        for (id_key, old) in &self.work.identities {
            if !identities.contains_key(id_key) {
                {
                    let mut b = lock_block(old);
                    b.stop_animation();
                    b.release();
                }
                if self
                    .work
                    .hover_block
                    .as_ref()
                    .is_some_and(|hb| block_ptr(hb) == block_ptr(old))
                {
                    self.work.hover_block = None;
                }
                if self
                    .work
                    .drag
                    .as_ref()
                    .is_some_and(|db| block_ptr(db) == block_ptr(old))
                {
                    self.work.drag = None;
                }
            }
        }

        let mut regrouped: HashSet<usize> = HashSet::with_capacity(anchor_of.len());
        for &source in anchor_of.keys() {
            if source < self.views.len() {
                regrouped.insert(view_ptr(&self.views[source]));
            }
        }
        for &source in self.work.anchor_of.keys() {
            if source >= self.work.sig.len() {
                continue;
            }
            let vp = self.work.sig[source].view_ptr;
            if vp != 0 && !regrouped.contains(&vp) && source < self.views.len() {
                let _ = view_set_size(&self.views[source], content_width, 0);
            }
        }

        self.work.projection = projection;
        self.work.blocks = blocks;
        self.work.identities = identities;
        self.work.transient = transient;
        self.work.transient_source = transient_source;
        self.sync_work_order();
        self.work.anchor_of = anchor_of;
        self.work.sig = self.compact_work_signature();
        self.work.projection_valid = true;
        self.refresh_compact_work_status();
    }

    pub(crate) fn same_compact_work_items(&self, block: &Block, sources: &[usize]) -> bool {
        if sources.is_empty() {
            return self
                .work
                .transient
                .as_ref()
                .is_some_and(|t| block_ptr(t) == block_ptr(block));
        }
        let anchor = sources[0];
        let Some(&previous) = self.work.projection.by_source.get(&anchor) else {
            return false;
        };
        let Some(prev_block) = self.work.blocks.get(&anchor) else {
            return false;
        };
        if block_ptr(prev_block) != block_ptr(block)
            || self.work.projection.exchanges[previous].work != sources
        {
            return false;
        }
        for &source in sources {
            if source >= self.views.len()
                || source >= self.work.sig.len()
                || view_ptr(&self.views[source]) != self.work.sig[source].view_ptr
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn refresh_compact_work_status(&mut self) {
        let content_width = self.content_width();
        if let Some(ref transient) = self.work.transient {
            let mut b = lock_block(transient);
            b.set_size(content_width, 0);
            b.set_status(workblock::Status {
                active: true,
                ..Default::default()
            });
        }
        let exchange_count = self.work.projection.exchanges.len();
        for exchange_index in 0..exchange_count {
            let exchange = &self.work.projection.exchanges[exchange_index];
            if exchange.work.is_empty() {
                continue;
            }
            let Some(block) = self.work.blocks.get(&exchange.work[0]) else {
                continue;
            };
            let mut status = self.compact_work_status(&exchange.work);
            let last = exchange_index + 1 == exchange_count;
            status.active = self.work.active && last;
            if !status.active {
                if let Some(id) = compact_work_identity(&self.messages, exchange) {
                    status.elapsed = self
                        .work
                        .durations
                        .get(&MsgKey::new(&id))
                        .copied()
                        .unwrap_or_default();
                }
            }
            let mut b = lock_block(block);
            b.set_size(content_width, 0);
            b.set_status(status);
        }
    }

    pub(crate) fn compact_work_status(&self, sources: &[usize]) -> workblock::Status {
        let mut status = workblock::Status::default();
        for &source in sources {
            let guard = lock_msg(&self.messages[source]);
            match guard.kind {
                MessageType::ToolCall => {
                    if matches!(guard.tool_status, ToolStatus::Completed | ToolStatus::Error) {
                        status.tool_count += 1;
                    }
                }
                MessageType::AssistantReasoningBlock => {
                    drop(guard);
                    if let Some(tc) = with_reasoning_block(&self.views[source], |b| b.tool_count())
                    {
                        status.tool_count += tc;
                    }
                }
                _ => {}
            }
        }
        status
    }

    pub(crate) fn compact_work_anchor(&self, index: usize) -> Option<(usize, bool)> {
        self.work
            .anchor_of
            .get(&index)
            .map(|&anchor| (anchor, true))
    }

    pub(crate) fn compact_work_row_at(&self, global_line: isize) -> Option<CompactWorkRow> {
        if global_line < 0 {
            return None;
        }
        let global_line = global_line as usize;
        let item = self.compact_work_range_at(global_line)?;
        let local = global_line - item.start;
        let mut row = CompactWorkRow {
            block: Arc::clone(&item.block),
            anchor: item.anchor,
            local,
            source: -1,
            child_local: 0,
        };
        if let Some((source, child_local)) = lock_block(&item.block).source_at(local) {
            row.source = source as isize;
            row.child_local = child_local;
        }
        Some(row)
    }

    pub(crate) fn invalidate_compact_work_source(&mut self, index: usize) {
        if let Some((anchor, true)) = self.compact_work_anchor(index) {
            if let Some(block) = self.work.blocks.get(&anchor) {
                lock_block(block).invalidate_source(index);
            }
        }
    }

    pub(crate) fn compact_work_source_animating(&self, index: usize) -> bool {
        let Some((anchor, true)) = self.compact_work_anchor(index) else {
            return false;
        };
        let Some(block) = self.work.blocks.get(&anchor) else {
            return false;
        };
        if !lock_block(block).is_expanded() {
            return false;
        }
        let guard = lock_msg(&self.messages[index]);
        match guard.kind {
            MessageType::ToolCall => {
                matches!(guard.tool_status, ToolStatus::Pending | ToolStatus::Running)
            }
            MessageType::AssistantReasoningBlock => {
                drop(guard);
                with_reasoning_block(&self.views[index], |b| b.needs_tick()).unwrap_or(false)
            }
            _ => false,
        }
    }

    pub(crate) fn update_compact_work(&mut self, tick: &TickMsg) -> Cmd {
        let mut cmds = Vec::new();
        let blocks: Vec<Block> = self.work.identities.values().cloned().collect();
        for block in blocks {
            let mut b = lock_block(&block);
            let before = b.visual_generation();
            let cmd = b.update(tea::msg(tick.clone()));
            if !cmd.is_none() {
                cmds.push(cmd);
            }
            if b.visual_generation() != before {
                self.render_dirty = true;
                self.invalidate_view();
            }
        }
        tea::batch(cmds)
    }

    pub(crate) fn compact_work_cmd(&self) -> Cmd {
        let cmds: Vec<Cmd> = self
            .work
            .identities
            .values()
            .map(|block| lock_block(block).take_animation_cmd())
            .collect();
        tea::batch(cmds)
    }

    pub(crate) fn handle_compact_work_click(
        &mut self,
        row: &CompactWorkRow,
        col: usize,
    ) -> Option<Cmd> {
        let is_toggle = lock_block(&row.block).is_toggle_at(row.local, col);
        if !is_toggle {
            if row.source < 0 {
                return None;
            }
            let src = row.source as usize;
            let code_blocks = with_message_view(&self.views[src], |mv| mv.code_blocks().to_vec())?;
            if code_blocks.is_empty() {
                return None;
            }
            let child_col = lock_block(&row.block).source_column_at(row.local, col)?;
            let left = col.saturating_sub(child_col);
            let lines = lock_block(&row.block).transcript_lines();
            let raw_line = lines.get(row.local).map(String::as_str).unwrap_or("");
            let line = ansi::cut(
                raw_line,
                left,
                left + workblock::source_content_width(self.content_width()),
            );
            if let Some(content) =
                code_block_copy_at(&code_blocks, row.child_local, child_col, &line)
            {
                self.invalidate_item(src);
                return Some(tea::batch(vec![
                    copy_text_to_clipboard_silent(&content),
                    self.flash_copied_label(src, row.child_local, true),
                ]));
            }
            return None;
        }
        if row.local == 0 {
            return Some(self.handle_compact_work_toggle(&row.block));
        }
        {
            let mut b = lock_block(&row.block);
            b.toggle_at(row.local, col);
            if row.source >= 0 {
                b.invalidate_source(row.source as usize);
            }
        }
        self.bottom_slack = 0;
        self.render_dirty = true;
        self.invalidate_view();
        Some(lock_block(&row.block).take_animation_cmd())
    }

    pub(crate) fn update_compact_work_hover(
        &mut self,
        row: Option<&CompactWorkRow>,
        col: usize,
    ) -> Cmd {
        let Some(row) = row else {
            if let Some(prev) = self.work.hover_block.take() {
                let mut b = lock_block(&prev);
                if b.set_hovered_position_at(-1, -1, false) {
                    b.invalidate();
                    self.render_dirty = true;
                    self.invalidate_view();
                }
            }
            return Cmd::none();
        };
        if let Some(prev) = self.work.hover_block.clone() {
            if block_ptr(&prev) != block_ptr(&row.block) {
                let changed = {
                    let mut b = lock_block(&prev);
                    b.set_hovered_position_at(-1, -1, false)
                };
                if changed {
                    lock_block(&prev).invalidate();
                    self.render_dirty = true;
                    self.invalidate_view();
                }
            }
        }
        self.work.hover_block = Some(Arc::clone(&row.block));
        let changed =
            lock_block(&row.block).set_hovered_position_at(row.local as isize, col as isize, true);
        if changed {
            if row.source >= 0 {
                self.invalidate_compact_work_source(row.source as usize);
            }
            self.render_dirty = true;
            self.invalidate_view();
        }
        lock_block(&row.block).take_animation_cmd()
    }

    pub(crate) fn route_compact_work_drag(
        &mut self,
        msg: Msg,
        mouse_x: i32,
        mouse_y: i32,
    ) -> (bool, Cmd) {
        let Some(block) = self.work.drag.clone() else {
            return (false, Cmd::none());
        };
        let Some(start) = self.compact_work_start(&block) else {
            self.work.drag = None;
            return (false, Cmd::none());
        };
        self.update_scroll_state();
        let line = self.scroll_offset as isize + mouse_y as isize
            - self.y_pos as isize
            - self.sticky_work_inset() as isize
            - start as isize;
        let col = (mouse_x - self.x_pos).max(0) as usize;
        let cmd = {
            let mut b = lock_block(&block);
            let (_, cmd) = if line >= 0 {
                b.mouse_at(line as usize, col, msg)
            } else {
                (false, Cmd::none())
            };
            if !b.is_body_dragging() {
                self.work.drag = None;
            }
            cmd
        };
        self.render_dirty = true;
        self.invalidate_view();
        (true, cmd)
    }

    pub(crate) fn compact_work_start(&self, block: &Block) -> Option<usize> {
        let target = block_ptr(block);
        self.work
            .ranges
            .iter()
            .find(|item| block_ptr(&item.block) == target)
            .map(|item| item.start)
    }

    pub(crate) fn handle_compact_work_toggle(&mut self, block: &Block) -> Cmd {
        let reader = self.capture_compact_work_anchor();
        lock_block(block).toggle();
        self.bottom_slack = 0;
        self.render_dirty = true;
        self.invalidate_view();
        self.update_scroll_state();
        self.restore_compact_work_anchor(&reader);
        lock_block(block).take_animation_cmd()
    }

    pub(crate) fn mark_live_reasoning(&mut self, view: &ChildView) {
        with_reasoning_block(view, |b| b.set_reasoning_active(true));
        self.work
            .live_reasoning
            .insert(view_ptr(view), self.views.len().saturating_sub(1));
    }

    pub(crate) fn finish_reasoning_preview(
        &mut self,
        agent_name: &str,
        session_id: &str,
        message_id: &str,
    ) {
        let keys: Vec<(usize, usize)> = self
            .work
            .live_reasoning
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        for (vp, mut i) in keys {
            if i >= self.views.len() || view_ptr(&self.views[i]) != vp {
                if let Some(found) = self.views.iter().position(|v| view_ptr(v) == vp) {
                    i = found;
                    self.work.live_reasoning.insert(vp, i);
                } else {
                    self.work.live_reasoning.remove(&vp);
                    continue;
                }
            }
            let matches = {
                let guard = lock_msg(&self.messages[i]);
                let agent_ok = agent_name.is_empty() || guard.sender == agent_name;
                let session_ok = session_id.is_empty()
                    || guard.session_id.is_empty()
                    || guard.session_id == session_id;
                let msg_ok = message_id.is_empty()
                    || guard.message_id.is_empty()
                    || guard.message_id == message_id;
                agent_ok && session_ok && msg_ok
            };
            if !matches {
                continue;
            }
            self.work.live_reasoning.remove(&vp);
            with_reasoning_block(&self.views[i], |b| b.set_reasoning_active(false));
            self.invalidate_compact_work_source(i);
            if self.work.enabled {
                self.render_dirty = true;
                self.invalidate_view();
            }
        }
    }
}
