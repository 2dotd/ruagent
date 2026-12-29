//! Port of `work_order.go`: display ordering and separator/gap rules for the
//! compact Work projection.

use crate::types::MessageType;

use super::common::{lock_block, lock_msg};
use super::Model;

impl Model {
    /// Work moves as a display slot; source indices and source-owned state stay put.
    pub(crate) fn sync_work_order(&mut self) {
        self.work.order.clear();
        self.work.positions.clear();
        let exchanges = self.work.projection.exchanges.clone();
        let view_count = self.views.len();
        for exchange in &exchanges {
            if exchange.work.is_empty() {
                continue;
            }
            let anchor = exchange.work[0];
            if anchor >= view_count {
                continue;
            }
            let mut first = anchor;
            for &source in &exchange.response {
                if source >= self.messages.len() {
                    continue;
                }
                let kind = lock_msg(&self.messages[source]).kind;
                if kind == MessageType::Assistant {
                    first = first.min(source);
                }
            }
            if first == anchor {
                continue;
            }
            if self.work.order.is_empty() {
                self.work.order = (0..view_count).collect();
            }
            if first < anchor && anchor < self.work.order.len() {
                let segment = self.work.order[first..anchor].to_vec();
                self.work.order[first + 1..=anchor].copy_from_slice(&segment);
                self.work.order[first] = anchor;
            }
        }
        if !self.work.order.is_empty() {
            self.work.positions = vec![0; self.work.order.len()];
            for (i, &source) in self.work.order.iter().enumerate() {
                if source < self.work.positions.len() {
                    self.work.positions[source] = i;
                }
            }
        }
    }

    pub(crate) fn display_source(&self, position: usize) -> usize {
        if !self.work.order.is_empty() && position < self.work.order.len() {
            self.work.order[position]
        } else {
            position
        }
    }

    pub(crate) fn display_position(&self, source: usize) -> usize {
        if !self.work.positions.is_empty() && source < self.work.positions.len() {
            self.work.positions[source]
        } else {
            source
        }
    }

    pub(crate) fn offset_upper_bound(&self, line: isize) -> usize {
        let offsets: &[usize] = if !self.work.order.is_empty() {
            &self.work.offsets
        } else {
            &self.line_offsets
        };
        offsets.partition_point(|&offset| offset as isize <= line)
    }

    pub(crate) fn display_offsets(&self) -> &[usize] {
        if !self.work.order.is_empty() {
            &self.work.offsets
        } else {
            &self.line_offsets
        }
    }

    pub(crate) fn display_needs_separator(&mut self, position: usize) -> bool {
        let source = self.display_source(position);
        if !self.work.enabled {
            return self.needs_separator(source);
        }
        for next_position in position + 1..self.views.len() {
            let next = self.display_source(next_position);
            if self.hidden_work_source(next) {
                continue;
            }
            if let Some((anchor, true)) = self.compact_work_anchor(next) {
                if anchor != next {
                    continue;
                }
            }
            if self.work.blocks.contains_key(&next)
                || (self.work.transient.is_some() && next as isize == self.work.transient_source)
            {
                return true;
            }
            if next < self.messages.len() {
                let msg = lock_msg(&self.messages[next]);
                if msg.kind == MessageType::Assistant
                    && (!msg.content.is_empty() || !msg.assistant_media.is_empty())
                {
                    // The reply already owns a normally invisible action row.
                    return false;
                }
            }
            let source_kind = if source < self.messages.len() {
                lock_msg(&self.messages[source]).kind
            } else {
                MessageType::default()
            };
            let next_kind = if next < self.messages.len() {
                lock_msg(&self.messages[next]).kind
            } else {
                MessageType::default()
            };
            return self.work.blocks.contains_key(&source)
                || source_kind != MessageType::ToolCall
                || next_kind != MessageType::ToolCall
                || (self.needs_separator(source) && next == source + 1);
        }
        false
    }

    /// `workBeforeReply` finds the preceding visible Work preview, ignoring
    /// the sources whose rows have moved inside it.
    pub(crate) fn work_before_reply(&self, position: usize) -> isize {
        if !self.work.enabled || self.messages.is_empty() {
            return -1;
        }
        let source = self.display_source(position);
        if source >= self.messages.len()
            || lock_msg(&self.messages[source]).kind != MessageType::Assistant
        {
            return -1;
        }
        let mut p = position as isize - 1;
        while p >= 0 {
            let source = self.display_source(p as usize);
            if self.hidden_work_source(source) {
                p -= 1;
                continue;
            }
            if let Some((anchor, true)) = self.compact_work_anchor(source) {
                if anchor != source {
                    p -= 1;
                    continue;
                }
            }
            if let Some(block) = self.work.blocks.get(&source) {
                if lock_block(block).preview_line_count() > 0 {
                    return source as isize;
                }
            }
            break;
        }
        -1
    }

    pub(crate) fn work_preview_gap_reply_at(&self, line: isize) -> isize {
        if !self.work.enabled || line < 0 {
            return -1;
        }
        if !self.rendered_line(line).is_empty() {
            return -1;
        }
        let position = self.offset_upper_bound(line);
        if position < self.line_offsets.len() {
            let reply = self.display_source(position);
            if reply < self.line_offsets.len() && self.line_offsets[reply] == line as usize + 1 {
                let work = self.work_before_reply(position);
                if work >= 0 {
                    let work = work as usize;
                    if work < self.work.ends.len() && self.work.ends[work] == line as usize {
                        return reply as isize;
                    }
                }
            }
        }
        -1
    }
}
