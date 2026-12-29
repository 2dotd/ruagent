//! Port of `copyfeedback.go`: transient "copied" confirmation overlay on the
//! clicked copy label, plus the local SGR background lookup that keeps the
//! label's background band intact.

use std::time::Duration;

use crate::ansi;
use crate::components::markdown;
use crate::lipgloss::Color;
use crate::styles;
use crate::tea::{self, Cmd};
use crate::types::{COPIED_FEEDBACK_LABEL, MESSAGE_COPY_LABEL};

use super::common::lock_block;
use super::Model;

pub(crate) const COPIED_FLASH_DURATION: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopiedFlash {
    pub msg_idx: usize,
    pub local_line: usize,
    pub code_block: bool,
    pub seq: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CopiedFlashExpiredMsg {
    pub seq: usize,
}

impl Model {
    pub(crate) fn flash_copied_label(&mut self, msg_idx: usize, local_line: usize, code_block: bool) -> Cmd {
        self.copied_flash_seq += 1;
        let seq = self.copied_flash_seq;
        self.copied_flash = Some(CopiedFlash {
            msg_idx,
            local_line,
            code_block,
            seq,
        });
        tea::tick(COPIED_FLASH_DURATION, move |_| {
            tea::msg(CopiedFlashExpiredMsg { seq })
        })
    }

    pub(crate) fn handle_copied_flash_expired(&mut self, msg: CopiedFlashExpiredMsg) {
        if self
            .copied_flash
            .as_ref()
            .is_some_and(|f| f.seq == msg.seq)
        {
            self.copied_flash = None;
        }
    }

    pub(crate) fn apply_copied_flash(&mut self, lines: Vec<String>, viewport_start_line: usize) -> Vec<String> {
        let Some(f) = self.copied_flash.clone() else {
            return lines;
        };
        if f.msg_idx >= self.line_offsets.len() {
            return lines;
        }
        let mut line_index = self.line_offsets[f.msg_idx] + f.local_line;
        if let Some((owner, true)) = self.compact_work_anchor(f.msg_idx) {
            let mut found = false;
            if let Some(block) = self.work.blocks.get(&owner) {
                for row in lock_block(block).rows() {
                    if row.source_index == f.msg_idx && f.local_line < row.end - row.start {
                        line_index = self.line_offsets[owner] + row.start + f.local_line;
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                return lines;
            }
        }
        if line_index < viewport_start_line {
            return lines;
        }
        let idx = line_index - viewport_start_line;
        if idx >= lines.len() {
            return lines;
        }

        let label = if f.code_block {
            markdown::CODE_BLOCK_COPY_ICON
        } else {
            MESSAGE_COPY_LABEL
        };
        let line = lines[idx].clone();
        let plain = ansi::strip(&line);
        let Some(pos) = plain.find(label) else {
            return lines;
        };
        let start = ansi::string_width(&plain[..pos]);
        let end = start + ansi::string_width(label);
        let mut style = styles::current().success_style.clone().bold(true);
        if let Some(bg) = background_at(&line, start) {
            style = style.background(bg);
        }
        let mut result = lines;
        let width = ansi::string_width(&plain);
        result[idx] = format!(
            "{}{}{}",
            ansi::cut(&line, 0, start),
            style.render(COPIED_FEEDBACK_LABEL),
            ansi::cut(&line, end, width)
        );
        result
    }
}

fn decode_char(s: &str) -> Option<(char, usize)> {
    s.chars().next().map(|c| (c, c.len_utf8()))
}

fn char_width(c: char) -> usize {
    let mut buf = [0u8; 4];
    let s = c.encode_utf8(&mut buf);
    ansi::string_width(s)
}

pub(crate) fn background_at(line: &str, col: usize) -> Option<Color> {
    let mut bg: Option<Color> = None;
    let mut width = 0usize;
    let mut rest = line;
    while !rest.is_empty() && width <= col {
        let bytes = rest.as_bytes();
        if bytes[0] == 0x1b {
            let Some(n) = ansi::escape_len(bytes, 0) else {
                break;
            };
            let seq = &rest[..n];
            if seq.starts_with("\x1b[") && seq.ends_with('m') {
                let params = sgr_params(&seq[2..seq.len() - 1]);
                bg = apply_sgr_background(bg, &params);
            }
            rest = &rest[n..];
            continue;
        }
        let Some((c, n)) = decode_char(rest) else {
            break;
        };
        width += char_width(c);
        rest = &rest[n..];
    }
    bg
}

fn sgr_params(raw: &str) -> Vec<&str> {
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split(';').collect()
}

fn param_value(p: &str) -> i32 {
    let first = p.split(':').next().unwrap_or("");
    if first.is_empty() {
        0
    } else {
        first.parse::<i32>().unwrap_or(0)
    }
}

pub(crate) fn apply_sgr_background(mut bg: Option<Color>, params: &[&str]) -> Option<Color> {
    if params.is_empty() {
        return None;
    }
    let mut i = 0usize;
    while i < params.len() {
        let param = param_value(params[i]);
        match param {
            0 | 49 => bg = None,
            40..=47 => bg = Some(Color::Basic((param - 40) as u8)),
            100..=107 => bg = Some(Color::Basic((8 + param - 100) as u8)),
            48 => {
                if i + 1 >= params.len() {
                    return bg;
                }
                match param_value(params[i + 1]) {
                    5 => {
                        if i + 2 >= params.len() {
                            return bg;
                        }
                        let n = param_value(params[i + 2]);
                        if !(0..=255).contains(&n) {
                            return bg;
                        }
                        bg = Some(Color::Indexed(n as u8));
                        i += 2;
                    }
                    2 => {
                        if i + 4 >= params.len() {
                            return bg;
                        }
                        let r = param_value(params[i + 2]);
                        let g = param_value(params[i + 3]);
                        let b = param_value(params[i + 4]);
                        if !(0..=255).contains(&r)
                            || !(0..=255).contains(&g)
                            || !(0..=255).contains(&b)
                        {
                            return bg;
                        }
                        bg = Some(Color::Rgb(r as u8, g as u8, b as u8));
                        i += 4;
                    }
                    _ => return bg,
                }
            }
            _ => {}
        }
        i += 1;
    }
    bg
}
