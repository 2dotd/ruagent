//! Port of `incremental.go`: streaming renderer that re-renders only the
//! input after the last stable block boundary.

use super::sanitize::sanitize_for_terminal;
use super::{closing_fence, indentation_width, is_list_start, list_source_width, opening_fence, remove_indentation};
use super::{CodeBlock, FastRenderer};

/// Remembers the rendered stable prefix of the previous input and, when the
/// next input extends it, renders only the new trailing region. Not safe
/// for concurrent use.
#[derive(Debug, Clone)]
pub struct IncrementalRenderer {
    width: usize,
    input_prefix: String,
    output_prefix: String,
    code_blocks_prefix: Vec<CodeBlock>,
    fallback: FastRenderer,
    hide_copy_icon: bool,
    allow_sgr: bool,
}

/// The reusable rendered prefix and the still-mutable trailing block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderedParts {
    pub stable_prefix: String,
    pub mutable_tail: String,
    pub code_blocks: Vec<CodeBlock>,
}

/// Lines `join_prefix_and_tail` inserts between prefix and tail.
const JOIN_SEPARATOR_LINES: usize = 2;

impl IncrementalRenderer {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            input_prefix: String::new(),
            output_prefix: String::new(),
            code_blocks_prefix: Vec::new(),
            fallback: FastRenderer::new(width),
            hide_copy_icon: false,
            allow_sgr: false,
        }
    }

    pub fn render(&mut self, input: &str) -> String {
        self.render_with_code_blocks(input).0
    }

    pub fn render_parts(&mut self, input: &str) -> RenderedParts {
        let (stable_prefix, mutable_tail, code_blocks) = self.parts(input);
        RenderedParts {
            stable_prefix,
            mutable_tail,
            code_blocks,
        }
    }

    pub fn render_with_code_blocks(&mut self, input: &str) -> (String, Vec<CodeBlock>) {
        let (stable, tail, blocks) = self.parts(input);
        (self.join_prefix_and_tail(&stable, &tail), blocks)
    }

    fn parts(&mut self, input: &str) -> (String, String, Vec<CodeBlock>) {
        if input.is_empty() {
            self.reset();
            return (String::new(), String::new(), Vec::new());
        }
        // Sanitize before choosing boundaries: a control string can span a blank line.
        let input = sanitize_for_terminal(input, self.allow_sgr);
        if self.input_prefix.is_empty() || !input.starts_with(&self.input_prefix) {
            return self.full_render_parts(&input);
        }
        let tail = &input[self.input_prefix.len()..];
        let boundary = stable_boundary(tail);
        if boundary == 0 {
            let (rendered_tail, tail_blocks) = self.fallback.render_with_code_blocks(tail);
            let blocks = merge_code_blocks(&self.output_prefix, &self.code_blocks_prefix, &tail_blocks);
            return (self.output_prefix.clone(), rendered_tail, blocks);
        }
        let new_stable_tail = &tail[..boundary];
        let (rendered_stable, stable_blocks) = self.fallback.render_with_code_blocks(new_stable_tail);
        let new_blocks = merge_code_blocks(&self.output_prefix, &self.code_blocks_prefix, &stable_blocks);
        self.input_prefix.push_str(new_stable_tail);
        self.output_prefix = self.join_prefix_and_tail(&self.output_prefix, &rendered_stable);
        self.code_blocks_prefix = new_blocks;

        let rest = &tail[boundary..];
        if rest.is_empty() {
            return (self.output_prefix.clone(), String::new(), self.code_blocks_prefix.clone());
        }
        let (rendered_rest, rest_blocks) = self.fallback.render_with_code_blocks(rest);
        let blocks = merge_code_blocks(&self.output_prefix, &self.code_blocks_prefix, &rest_blocks);
        (self.output_prefix.clone(), rendered_rest, blocks)
    }

    /// Width changes invalidate the cache because output is width-dependent.
    pub fn set_width(&mut self, width: usize) {
        if width == self.width {
            return;
        }
        self.width = width;
        self.fallback = FastRenderer::new(width);
        self.fallback.set_flags(self.hide_copy_icon, self.allow_sgr);
        self.reset();
    }

    pub fn hide_copy_icon(mut self) -> Self {
        self.hide_copy_icon = true;
        self.fallback.set_flags(true, self.allow_sgr);
        self.reset();
        self
    }

    pub fn allow_sgr(mut self) -> Self {
        self.allow_sgr = true;
        self.fallback.set_flags(self.hide_copy_icon, true);
        self.reset();
        self
    }

    /// Drops the cached prefix without changing the width.
    pub fn reset(&mut self) {
        self.input_prefix.clear();
        self.output_prefix.clear();
        self.code_blocks_prefix.clear();
    }

    #[cfg(test)]
    pub(crate) fn cached_input_prefix_len(&self) -> usize {
        self.input_prefix.len()
    }

    #[cfg(test)]
    pub(crate) fn cached_output_prefix(&self) -> &str {
        &self.output_prefix
    }

    #[cfg(test)]
    pub(crate) fn join(&self, prefix: &str, tail: &str) -> String {
        self.join_prefix_and_tail(prefix, tail)
    }

    fn full_render_parts(&mut self, input: &str) -> (String, String, Vec<CodeBlock>) {
        let boundary = stable_boundary(input);
        if boundary == 0 {
            let (out, blocks) = self.fallback.render_with_code_blocks(input);
            self.reset();
            return (String::new(), out, blocks);
        }
        let (prefix, rest) = input.split_at(boundary);
        let (rendered_prefix, prefix_blocks) = self.fallback.render_with_code_blocks(prefix);
        self.input_prefix = prefix.to_string();
        self.output_prefix = rendered_prefix.clone();
        self.code_blocks_prefix = prefix_blocks.clone();
        if rest.is_empty() {
            return (rendered_prefix, String::new(), prefix_blocks);
        }
        let (rendered_rest, rest_blocks) = self.fallback.render_with_code_blocks(rest);
        let blocks = merge_code_blocks(&rendered_prefix, &prefix_blocks, &rest_blocks);
        (rendered_prefix, rendered_rest, blocks)
    }

    /// Equivalent of rendering prefix + "\n\n" + tail in one shot: the
    /// renderer trims trailing newlines and pads blank lines to the width.
    fn join_prefix_and_tail(&self, prefix: &str, tail: &str) -> String {
        if prefix.is_empty() {
            return tail.to_string();
        }
        if tail.is_empty() {
            return prefix.to_string();
        }
        if self.width == 0 {
            return format!("{prefix}\n\n{tail}");
        }
        format!("{prefix}\n{}\n{tail}", " ".repeat(self.width))
    }
}

fn merge_code_blocks(prefix_out: &str, prefix_blocks: &[CodeBlock], tail_blocks: &[CodeBlock]) -> Vec<CodeBlock> {
    let mut out = prefix_blocks.to_vec();
    if tail_blocks.is_empty() {
        return out;
    }
    let offset = if prefix_out.is_empty() {
        0
    } else {
        prefix_out.matches('\n').count() + JOIN_SEPARATOR_LINES
    };
    out.extend(tail_blocks.iter().map(|b| CodeBlock {
        content: b.content.clone(),
        line: b.line + offset,
    }));
    out
}

/// Byte index just after the last blank line that is outside fences and
/// not flanked by list/blockquote lines, or 0.
pub(crate) fn stable_boundary(input: &str) -> usize {
    if input.is_empty() {
        return 0;
    }
    let (in_fence, list_fence) = classify_fence_lines(input);
    let list_like = classify_list_like_lines(input, &in_fence);
    let line_ends: Vec<usize> = input.bytes().enumerate().filter(|(_, c)| *c == b'\n').map(|(i, _)| i).collect();
    let b = input.as_bytes();
    let at = |v: &[bool], k: isize| k >= 0 && (k as usize) < v.len() && v[k as usize];
    for k in (1..line_ends.len()).rev() {
        let i = line_ends[k];
        if b[i - 1] != b'\n' {
            continue;
        }
        let k = k as isize;
        // List-owned and empty fences need their surrounding spacing intact.
        if at(&in_fence, k) || at(&list_fence, k - 1) {
            continue;
        }
        let boundary = i + 1;
        if boundary >= input.len() || at(&in_fence, k + 1) {
            continue;
        }
        if at(&list_like, k - 1) || at(&list_like, k + 1) {
            continue;
        }
        return boundary;
    }
    0
}

fn classify_list_like_lines(input: &str, in_fence: &[bool]) -> Vec<bool> {
    input
        .split('\n')
        .enumerate()
        .map(|(idx, line)| {
            if idx >= in_fence.len() || in_fence[idx] {
                return false;
            }
            let trimmed = line.trim_start_matches([' ', '\t']);
            if trimmed.starts_with('>') || is_list_start(trimmed) {
                true
            } else if line.starts_with([' ', '\t']) {
                // Possibly a list continuation; treat as list-like to stay safe.
                !trimmed.is_empty()
            } else {
                false
            }
        })
        .collect()
}

/// Marks fenced lines and those unsafe to split after.
fn classify_fence_lines(input: &str) -> (Vec<bool>, Vec<bool>) {
    let mut lines = Vec::new();
    let mut list_lines = Vec::new();
    let mut open_fence = String::new();
    let (mut list_width, mut fence_list_width, mut fence_indent) = (0usize, 0usize, 0usize);
    let (mut fence_in_list, mut blank_in_list, mut fence_has_content) = (false, false, false);
    for line in input.split('\n') {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if !open_fence.is_empty() {
            lines.push(true);
            list_lines.push(fence_in_list || !fence_has_content);
            if closing_fence(&remove_indentation(line, fence_list_width), &open_fence, fence_indent) {
                open_fence.clear();
            } else if !line.is_empty() {
                fence_has_content = true;
            }
            continue;
        }
        if blank_in_list && line.len() == trimmed.len() && !is_list_start(trimmed) {
            list_width = 0;
        }
        let fence = opening_fence(trimmed).0;
        lines.push(!fence.is_empty());
        fence_in_list = !fence.is_empty() && list_width > 0;
        list_lines.push(fence_in_list);
        open_fence = fence.to_string();
        fence_has_content = false;
        if !fence.is_empty() {
            let indent = indentation_width(&line[..line.len() - trimmed.len()]);
            fence_list_width = list_width.min(indent);
            fence_indent = indent - fence_list_width;
        } else if is_list_start(trimmed) {
            list_width = list_source_width(line);
        } else if !line.trim().is_empty() && !trimmed.starts_with('>') {
            list_width = 0;
        }
        blank_in_list = line.trim().is_empty() && list_width > 0;
    }
    (lines, list_lines)
}
