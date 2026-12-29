//! Port of `sticky_work.go`: sticky Work header/preview inset and compact
//! Work scroll-anchor preservation.

use std::sync::Arc;

use crate::ansi;
use crate::tea::Cmd;

use super::common::{block_ptr, lock_block, with_message_view, Block, SharedMessage};
use super::work_integration::CompactWorkRange;
use super::Model;

#[derive(Clone, Default)]
pub(crate) struct StickyWorkRows {
    pub anchor: usize,
    pub block: Option<Block>,
    pub inset: usize,
    pub spacer: bool,
}

#[derive(Clone, Default)]
pub(crate) struct CompactWorkAnchor {
    pub source: Option<SharedMessage>,
    pub block: Option<Block>,
    pub local: usize,
    pub index: usize,
    pub gap: bool,
}

pub(crate) fn blank_transcript_line(line: &str) -> bool {
    ansi::strip(line).trim().is_empty()
}

impl Model {
    pub(crate) fn sticky_work_enabled(&self) -> bool {
        self.work.enabled
            && self.height >= 4
            && self.content_width() >= 16
            && self.line_offsets.len() == self.views.len()
    }

    /// Reserves viewport rows without adding transcript rows.
    /// `scroll_offset` remains the first body row.
    pub(crate) fn sticky_work_at_offset(&self, offset: usize) -> Option<StickyWorkRows> {
        if !self.sticky_work_enabled() || offset >= self.total_height {
            return None;
        }
        let position = self.offset_upper_bound(offset as isize);
        if position == 0 {
            return None;
        }
        let mut source = self.display_source(position - 1);
        if offset >= self.work.ends.get(source).copied().unwrap_or(0) {
            let reply = self.work_preview_gap_reply_at(offset as isize);
            if reply < 0 {
                return None;
            }
            source = reply as usize;
        }
        let &exchange_index = self.work.projection.owner.get(&source)?;
        let exchange = self.work.projection.exchanges.get(exchange_index)?;
        if exchange.boundary < 0 || exchange.work.is_empty() {
            return None;
        }
        let anchor = exchange.work[0];
        let block = self.work.blocks.get(&anchor)?.clone();
        let header_end = self.line_offsets[anchor] + 1;
        let mut end = self.work.ends.get(anchor).copied().unwrap_or(0);
        if let Some(&last_resp) = exchange.response.last() {
            end = end.max(self.work.ends.get(last_resp).copied().unwrap_or(0));
        }
        let preview = lock_block(&block).preview_line_count();
        if header_end > offset || (preview == 0 && end.saturating_sub(header_end) < 6) {
            return None;
        }
        // Leave at least one body row and don't duplicate preview rows still in the body.
        let mut inset = 1 + preview
            .min(offset - header_end)
            .min(self.height.saturating_sub(2));
        if end.saturating_sub(offset) < 3usize.min(self.height.saturating_sub(inset + 1).max(1)) {
            return None;
        }
        let mut spacer = false;
        if preview > 0 && offset >= self.work.ends.get(anchor).copied().unwrap_or(0) {
            let local = offset as isize - self.line_offsets[source] as isize;
            let line = self.rendered_line(offset as isize);
            if self.is_work_preview_margin(source, local, &line) {
                inset = inset.min(self.height.saturating_sub(2));
            } else if inset < self.height.saturating_sub(1) {
                inset += 1;
                spacer = true;
            }
        }
        Some(StickyWorkRows {
            anchor,
            block: Some(block),
            inset,
            spacer,
        })
    }

    pub(crate) fn is_work_preview_margin(&self, source: usize, local: isize, line: &str) -> bool {
        if local >= 0 && source < self.views.len() {
            if let Some(row) =
                with_message_view(&self.views[source], |mv| mv.assistant_action_row())
            {
                if row == local {
                    return true;
                }
            }
        }
        blank_transcript_line(line)
    }

    pub(crate) fn sticky_work(&self) -> Option<(usize, Block)> {
        let rows = self.sticky_work_at_offset(self.scroll_offset)?;
        if rows.inset > 0 {
            Some((rows.anchor, rows.block?))
        } else {
            None
        }
    }

    pub(crate) fn sticky_work_at(&self, x: i32, y: i32) -> Option<(usize, Block)> {
        if y != self.y_pos || x < self.x_pos || x >= self.x_pos + self.content_width() as i32 {
            return None;
        }
        self.sticky_work()
    }

    pub(crate) fn sticky_work_inset(&self) -> usize {
        self.sticky_work_at_offset(self.scroll_offset)
            .map_or(0, |r| r.inset)
    }

    pub(crate) fn body_height(&self) -> usize {
        self.height.saturating_sub(self.sticky_work_inset())
    }

    pub(crate) fn sticky_work_bottom_reserve(&self, total: usize) -> usize {
        if total > self.height && self.sticky_work_enabled() {
            let mut fallback = 0usize;
            for reserve in (1..=5usize.min(self.height.saturating_sub(1))).rev() {
                let off = total - self.height + reserve;
                if let Some(rows) = self.sticky_work_at_offset(off) {
                    if rows.inset == reserve {
                        return reserve;
                    } else if rows.inset < reserve {
                        fallback = reserve;
                    }
                } else {
                    fallback = reserve;
                }
            }
            if self
                .sticky_work_at_offset(total - self.height)
                .is_some_and(|r| r.inset > 0)
            {
                return fallback;
            }
        }
        0
    }

    pub(crate) fn activate_sticky_work(&mut self, block: &Block) -> Cmd {
        let anchor = self.sticky_work().map_or(0, |(a, _)| a);
        let in_work = self
            .compact_work_row_at(self.scroll_offset as isize)
            .is_some();
        let expanded = lock_block(block).expanded();
        if !expanded || in_work {
            self.user_has_scrolled = true;
            lock_block(block).set_expanded_immediately(!expanded);
            self.render_dirty = true;
            self.invalidate_view();
            self.update_scroll_state();
            if anchor < self.line_offsets.len() {
                self.set_scroll_offset(self.line_offsets[anchor]);
            }
            return lock_block(block).take_animation_cmd();
        }
        let reader = self.capture_compact_work_anchor();
        lock_block(block).set_expanded_immediately(false);
        self.render_dirty = true;
        self.invalidate_view();
        self.update_scroll_state();
        self.restore_compact_work_anchor(&reader);
        lock_block(block).take_animation_cmd()
    }

    pub(crate) fn selection_mouse_to_line_col(&mut self, x: i32, y: i32) -> (usize, usize) {
        self.update_scroll_state();
        let inset = self.sticky_work_inset() as i32;
        let body_y = y - self.y_pos - inset;
        if inset > 0 && body_y < 0 {
            return (self.scroll_offset, 0);
        }
        let line = self.scroll_offset + body_y.max(0) as usize;
        if self.work_preview_gap_reply_at(line as isize) >= 0 {
            return (line + 1, 0);
        }
        let (l, c) = self.mouse_to_line_col(x, y);
        (l.max(0) as usize, c)
    }

    pub(crate) fn sync_transcript_scrollbar(&mut self) {
        let slack = self
            .total_scrollable_height()
            .saturating_sub(self.total_height);
        self.scrollview.set_content_with_trailing_slack(
            self.rendered_lines.clone(),
            self.total_height,
            slack,
        );
        self.scrollview.set_scroll_offset(self.scroll_offset);
    }

    pub(crate) fn capture_compact_work_anchor(&self) -> CompactWorkAnchor {
        if !self.user_has_scrolled || self.line_offsets.is_empty() {
            return CompactWorkAnchor::default();
        }
        let reply = self.work_preview_gap_reply_at(self.scroll_offset as isize);
        if reply >= 0 {
            let reply = reply as usize;
            let src = self
                .work
                .sig
                .get(reply)
                .map(|s| Arc::clone(&s.msg))
                .or_else(|| self.messages.get(reply).cloned());
            return CompactWorkAnchor {
                source: src,
                block: None,
                local: 0,
                index: reply,
                gap: true,
            };
        }
        let position = self.offset_upper_bound(self.scroll_offset as isize);
        if position == 0 {
            return CompactWorkAnchor::default();
        }
        let mut source = self.display_source(position - 1);
        let mut local = self.scroll_offset.saturating_sub(self.line_offsets[source]);
        let mut block = None;
        if let Some(item) = self.compact_work_range_at(self.scroll_offset) {
            local = self.scroll_offset.saturating_sub(item.start);
            let child_hit = lock_block(&item.block).source_at(local);
            if let Some((child, child_local)) = child_hit {
                source = child;
                local = child_local;
            } else {
                source = item.anchor;
                block = Some(item.block);
            }
        }
        if self.work.enabled && source < self.work.sig.len() {
            return CompactWorkAnchor {
                source: Some(Arc::clone(&self.work.sig[source].msg)),
                block,
                local,
                index: source,
                gap: false,
            };
        }
        if source < self.messages.len() {
            return CompactWorkAnchor {
                source: Some(Arc::clone(&self.messages[source])),
                block: None,
                local,
                index: source,
                gap: false,
            };
        }
        CompactWorkAnchor::default()
    }

    pub(crate) fn restore_compact_work_anchor(&mut self, anchor: &CompactWorkAnchor) {
        let Some(ref target) = anchor.source else {
            return;
        };
        let mut source = anchor.index;
        if source >= self.messages.len() || !Arc::ptr_eq(&self.messages[source], target) {
            let Some(found) = self.messages.iter().position(|m| Arc::ptr_eq(m, target)) else {
                return;
            };
            source = found;
        }
        if source >= self.line_offsets.len() {
            return;
        }
        let mut line = self.line_offsets[source] + anchor.local;
        if anchor.gap && self.work_preview_gap_reply_at(line as isize - 1) == source as isize {
            self.set_scroll_offset(line - 1);
            return;
        }
        if let Some((owner, true)) = self.compact_work_anchor(source) {
            line = self.line_offsets[owner];
            if let Some(block) = self.work.blocks.get(&owner) {
                let is_same_block = anchor
                    .block
                    .as_ref()
                    .is_some_and(|ab| block_ptr(ab) == block_ptr(block));
                if is_same_block {
                    let end = self.work.ends.get(owner).copied().unwrap_or(0);
                    let max_local = end.saturating_sub(line + 1);
                    line += anchor.local.min(max_local);
                } else {
                    for row in lock_block(block).rows() {
                        if row.source_index == source {
                            let max_local = (row.end - row.start).saturating_sub(1);
                            line += row.start + anchor.local.min(max_local);
                            break;
                        }
                    }
                }
            }
        } else {
            let end = self.compact_work_source_end(source);
            if end > self.line_offsets[source] {
                line = line.min(end - 1);
            }
        }
        self.set_scroll_offset(line);
    }

    pub(crate) fn compact_work_source_end(&self, source: usize) -> usize {
        if self.work.enabled {
            return self.work.ends.get(source).copied().unwrap_or(0);
        }
        if source + 1 < self.line_offsets.len() {
            return self.line_offsets[source + 1];
        }
        self.total_height
    }

    pub(crate) fn compact_work_range_at(&self, line: usize) -> Option<CompactWorkRange> {
        let i = self
            .work
            .ranges
            .partition_point(|r| r.start + r.height <= line);
        if i < self.work.ranges.len() && line >= self.work.ranges[i].start {
            Some(self.work.ranges[i].clone())
        } else {
            None
        }
    }
}
