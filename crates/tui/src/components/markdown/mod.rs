//! Port of `pkg/tui/components/markdown`: a fast, line-oriented markdown
//! renderer for terminal output (no intermediate AST), plus the streaming
//! [`IncrementalRenderer`].
//!
//! Layout follows the Go files: block parsing here (`fast_renderer.go`),
//! inline rendering in `inline`, code blocks/highlighting/finalization in
//! `codeblock`, SGR replay in `sgr`, sanitization in `sanitize`.

mod codeblock;
mod incremental;
mod inline;
mod sanitize;
mod sgr;

use std::sync::{Arc, Mutex, Once};

pub use codeblock::{CodeBlock, CODE_BLOCK_COPY_ICON};
pub use incremental::{IncrementalRenderer, RenderedParts};
pub use sanitize::strip_terminal_controls;

use crate::chroma;
use crate::components::latex;
use crate::glamour::StylePrimitive;
use crate::lipgloss::{self, color, Style};
use crate::styles;
use codeblock::finalize_output;
use sanitize::{has_encoded_c1, is_control_byte, sanitize_for_terminal};
use sgr::SgrState;

/// Pre-computed ANSI sequences for fast rendering (Go `ansiStyle`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AnsiStyle {
    pub prefix: String,
    pub suffix: String,
    pub has_bold: bool,
    pub has_strike: bool,
}

impl AnsiStyle {
    pub(crate) fn render(&self, text: &str) -> String {
        if self.prefix.is_empty() {
            return text.to_string();
        }
        format!("{}{text}{}", self.prefix, self.suffix)
    }

    pub(crate) fn render_to(&self, b: &mut String, text: &str) {
        if self.prefix.is_empty() {
            b.push_str(text);
            return;
        }
        b.push_str(&self.prefix);
        b.push_str(text);
        b.push_str(&self.suffix);
    }

    /// Layers an attribute on top while preserving colors; format codes go
    /// before the parent's colors so auto-brightening terminals keep them.
    fn with_attribute(&self, on: &str, off: &str) -> AnsiStyle {
        let mut r = self.clone();
        if self.prefix.is_empty() {
            r.prefix = on.to_string();
            r.suffix = "\x1b[m".to_string();
        } else {
            r.prefix = format!("{on}{}", self.prefix);
            r.suffix = format!("{off}{}", self.prefix);
        }
        r
    }

    pub(crate) fn with_bold(&self) -> AnsiStyle {
        let mut r = self.with_attribute("\x1b[1m", "\x1b[22m");
        r.has_bold = true;
        r
    }

    pub(crate) fn with_italic(&self) -> AnsiStyle {
        self.with_attribute("\x1b[3m", "\x1b[23m")
    }

    pub(crate) fn with_bold_italic(&self) -> AnsiStyle {
        let mut r = self.with_attribute("\x1b[1;3m", "\x1b[22;23m");
        r.has_bold = true;
        r
    }

    pub(crate) fn with_strikethrough(&self) -> AnsiStyle {
        let mut r = self.with_attribute("\x1b[9m", "\x1b[29m");
        r.has_strike = true;
        r
    }
}

/// Extracts the ANSI prefix/suffix of a lipgloss style by rendering a NUL
/// marker. Underlined styles render the marker unstyled (lipgloss styles
/// each grapheme separately and passes controls through), so they yield an
/// empty style, exactly as in Go.
pub(crate) fn build_ansi_style(style: &Style) -> AnsiStyle {
    let rendered = style.render("\0");
    match rendered.split_once('\0') {
        Some((before, after)) => AnsiStyle {
            prefix: before.to_string(),
            suffix: after.to_string(),
            ..Default::default()
        },
        None => AnsiStyle::default(),
    }
}

/// `ansi.StylePrimitive` → lipgloss style.
pub(crate) fn build_style_primitive(sp: &StylePrimitive) -> Style {
    let mut style = lipgloss::new_style();
    if let Some(c) = &sp.color {
        style = style.foreground(color(c));
    }
    if let Some(c) = &sp.background_color {
        style = style.background(color(c));
    }
    if sp.bold == Some(true) {
        style = style.bold(true);
    }
    if sp.italic == Some(true) {
        style = style.italic(true);
    }
    if sp.underline == Some(true) {
        style = style.underline(true);
    }
    if sp.crossed_out == Some(true) {
        style = style.strikethrough(true);
    }
    style
}

/// Styles baked once per theme so the hot path never touches lipgloss.
#[derive(Debug, Clone)]
pub(crate) struct CachedStyles {
    pub style_code_bg: Style,
    pub ansi_bold: AnsiStyle,
    pub ansi_code: AnsiStyle,
    pub ansi_link: AnsiStyle,
    pub ansi_link_text: AnsiStyle,
    pub ansi_text: AnsiStyle,
    pub ansi_headings: [AnsiStyle; 6],
    pub ansi_blockquote: AnsiStyle,
    pub ansi_footnote: AnsiStyle,
    pub ansi_code_bg: AnsiStyle,
    pub ansi_code_block_copy_icon: AnsiStyle,
    pub heading_prefixes: [&'static str; 6],
    pub styled_heading_prefixes: [String; 6],
    pub styled_heading_cont_indent: [String; 6],
    pub styled_hr: String,
    pub style_task_ticked: String,
    pub style_task_untick: String,
    pub list_indent: usize,
    pub blockquote_indent: usize,
    pub chroma_style: chroma::Style,
}

static GLOBAL_STYLES: Mutex<Option<Arc<CachedStyles>>> = Mutex::new(None);
static HOOK: Once = Once::new();

/// Drops the cached styles and highlighting caches (runs on theme change).
pub fn reset_styles() {
    *GLOBAL_STYLES.lock().unwrap() = None;
    codeblock::clear_caches();
}

pub(crate) fn global_styles() -> Arc<CachedStyles> {
    HOOK.call_once(|| styles::on_theme_change(reset_styles));
    if let Some(s) = GLOBAL_STYLES.lock().unwrap().as_ref() {
        return s.clone();
    }
    // Built without holding the lock: the first styles::current() applies
    // the default theme, whose hooks call eset_styles.
    let s = Arc::new(build_cached_styles());
    GLOBAL_STYLES.lock().unwrap().get_or_insert(s).clone()
}

fn build_cached_styles() -> CachedStyles {
    let md = styles::markdown_style();
    let current = styles::current();
    let style_bold = build_style_primitive(&md.strong);
    let text_style = build_style_primitive(&md.document.primitive);
    let heading_lip = [&md.h1, &md.h2, &md.h3, &md.h4, &md.h5, &md.h6]
        .map(|h| build_style_primitive(&h.primitive).bold(true));
    let blockquote_lip = build_style_primitive(&md.block_quote.primitive);

    // H1 uses a single hash so the continuation indent is two spaces.
    let heading_prefixes = ["# ", "## ", "### ", "#### ", "##### ", "###### "];
    let mut ansi_headings = heading_lip.clone().map(|s| build_ansi_style(&s));
    for h in ansi_headings.iter_mut() {
        h.has_bold = true;
    }
    let styled_heading_prefixes = std::array::from_fn(|i| ansi_headings[i].render(heading_prefixes[i]));
    let styled_heading_cont_indent =
        std::array::from_fn(|i| ansi_headings[i].render(&spaces(heading_prefixes[i].len())));

    let mut code_bg = lipgloss::new_style();
    if let Some(bg) = &md.code_block.block.primitive.background_color {
        code_bg = code_bg.background(color(bg));
    }
    CachedStyles {
        ansi_bold: build_ansi_style(&style_bold),
        ansi_code: build_ansi_style(&build_style_primitive(&md.code.primitive)),
        ansi_link: build_ansi_style(&build_style_primitive(&md.link)),
        ansi_link_text: build_ansi_style(&build_style_primitive(&md.link_text)),
        ansi_text: build_ansi_style(&text_style),
        ansi_headings,
        ansi_blockquote: build_ansi_style(&blockquote_lip),
        ansi_footnote: build_ansi_style(
            &lipgloss::new_style()
                .foreground(current.text_secondary)
                .italic(true),
        ),
        ansi_code_bg: build_ansi_style(&code_bg),
        ansi_code_block_copy_icon: build_ansi_style(&code_bg.clone().foreground(current.text_muted_gray)),
        heading_prefixes,
        styled_heading_prefixes,
        styled_heading_cont_indent,
        styled_hr: build_ansi_style(&build_style_primitive(&md.horizontal_rule)).render("--------") + "\n\n",
        style_task_ticked: md.task.ticked.clone(),
        style_task_untick: md.task.unticked.clone(),
        list_indent: md.list.level_indent as usize,
        blockquote_indent: md.block_quote.indent.unwrap_or(1) as usize,
        chroma_style: styles::chroma_style(),
        style_code_bg: code_bg,
    }
}

/// `markdown.Renderer`.
pub trait Renderer {
    fn render(&self, input: &str) -> String;
}

/// High-performance markdown renderer for terminal output.
#[derive(Debug, Clone, Default)]
pub struct FastRenderer {
    width: usize,
    /// Suppresses the per-code-block copy affordance.
    hide_copy_icon: bool,
    /// Keeps embedded SGR styling (trusted transformer output only).
    allow_sgr: bool,
}

impl Renderer for FastRenderer {
    fn render(&self, input: &str) -> String {
        FastRenderer::render(self, input)
    }
}

/// A renderer that never draws the code block copy icon.
pub fn new_renderer_without_copy_icon(width: usize) -> FastRenderer {
    FastRenderer::new(width).hide_copy_icon()
}

impl FastRenderer {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            ..Default::default()
        }
    }

    pub fn hide_copy_icon(mut self) -> Self {
        self.hide_copy_icon = true;
        self
    }

    pub fn allow_sgr(mut self) -> Self {
        self.allow_sgr = true;
        self
    }

    pub(crate) fn set_flags(&mut self, hide_copy_icon: bool, allow_sgr: bool) {
        self.hide_copy_icon = hide_copy_icon;
        self.allow_sgr = allow_sgr;
    }

    pub fn render(&self, input: &str) -> String {
        self.render_with_code_blocks(input).0
    }

    /// Renders literal code without interpreting Markdown fences.
    pub fn render_code_block(&self, code: &str, language: &str) -> String {
        let mut p = Parser::new("", self.width);
        p.hide_copy_icon = true;
        p.render_code_block(&sanitize_for_terminal(code, false), language);
        finalize_output(&p.out, self.width)
    }

    /// Renders markdown and returns the fenced code blocks in document order.
    pub fn render_with_code_blocks(&self, input: &str) -> (String, Vec<CodeBlock>) {
        if input.is_empty() {
            return (String::new(), Vec::new());
        }
        let input = sanitize_for_terminal(input, self.allow_sgr);
        let mut p = Parser::new(&input, self.width);
        p.hide_copy_icon = self.hide_copy_icon;
        let result = p.parse();
        (finalize_output(&result, self.width), p.code_blocks)
    }

    /// Keeps source bytes in code blocks when the raw and safe parses agree;
    /// otherwise hides the copy labels rather than pair a block with the
    /// wrong source.
    pub fn render_with_source_code_blocks(&self, input: &str) -> (String, Vec<CodeBlock>) {
        if contains_hidden_control(input) {
            return self.clone().hide_copy_icon().render_with_code_blocks(input);
        }
        let (out, mut blocks) = self.render_with_code_blocks(input);
        if blocks.is_empty() || sanitize_for_terminal(input, false) == input {
            return (out, blocks);
        }
        let raw_parse = |src: &str| {
            let mut p = Parser::new(src, self.width);
            p.hide_copy_icon = self.hide_copy_icon;
            let result = p.parse();
            (finalize_output(&result, self.width), p.code_blocks)
        };
        let (mut raw_output, mut raw_blocks) = raw_parse(input);
        let mut normalized_blocks = raw_blocks.clone();
        if input.contains("\r\n") {
            let (o, b) = raw_parse(&input.replace("\r\n", "\n"));
            raw_output = o;
            normalized_blocks = b;
        }
        let mut compatible = raw_blocks.len() == blocks.len()
            && normalized_blocks.len() == blocks.len()
            && sanitize_for_terminal(&raw_output, false) == sanitize_for_terminal(&out, false);
        if compatible {
            for i in 0..blocks.len() {
                let trimmed = raw_blocks[i]
                    .content
                    .strip_suffix('\r')
                    .unwrap_or(&raw_blocks[i].content)
                    .to_string();
                if trimmed.replace("\r\n", "\n") == normalized_blocks[i].content {
                    raw_blocks[i].content = trimmed;
                }
                if raw_blocks[i].content.replace("\r\n", "\n") != normalized_blocks[i].content
                    || blocks[i].line != normalized_blocks[i].line
                    || blocks[i].content != sanitize_for_terminal(&raw_blocks[i].content, false)
                    || contains_hidden_control(&raw_blocks[i].content)
                {
                    compatible = false;
                    break;
                }
            }
        }
        if !compatible {
            return self.clone().hide_copy_icon().render_with_code_blocks(input);
        }
        for (b, raw) in blocks.iter_mut().zip(raw_blocks) {
            b.content = raw.content;
        }
        (out, blocks)
    }
}

/// Invisible controls can make pasted code differ from what was displayed.
fn contains_hidden_control(s: &str) -> bool {
    if has_encoded_c1(s) {
        return true;
    }
    let b = s.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'\r' => {
                if b.get(i + 1) != Some(&b'\n') {
                    return true;
                }
            }
            0x1b => return true,
            c if is_control_byte(c) => return true,
            _ => {}
        }
    }
    false
}

/// Parsing state (Go `parser`).
pub(crate) struct Parser<'a> {
    pub width: usize,
    pub styles: Arc<CachedStyles>,
    pub out: String,
    pub lines: Vec<&'a str>,
    pub line_idx: usize,
    pub code_blocks: Vec<CodeBlock>,
    pub hide_copy_icon: bool,
    /// The input's own styling while rendering inline text.
    pub inline_sgr: SgrState,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(input: &'a str, width: usize) -> Self {
        Self {
            width,
            styles: global_styles(),
            out: String::with_capacity(input.len() * 2),
            lines: input.split('\n').collect(),
            line_idx: 0,
            code_blocks: Vec::new(),
            hide_copy_icon: false,
            inline_sgr: SgrState::default(),
        }
    }

    fn w(&self) -> i64 {
        self.width as i64
    }

    pub(crate) fn parse(&mut self) -> String {
        while self.line_idx < self.lines.len() {
            let line = self.lines[self.line_idx];
            if self.try_code_block(line)
                || self.try_latex_block(line)
                || self.try_heading(line)
                || self.try_horizontal_rule(line)
                || self.try_blockquote(line)
                || self.try_table(line)
                || self.try_list(line)
                || self.try_footnote_definition(line)
            {
                continue;
            }
            self.render_paragraph();
        }
        self.out.trim_end_matches('\n').to_string()
    }

    fn try_code_block(&mut self, line: &str) -> bool {
        let (fence, lang) = opening_fence(line);
        if fence.is_empty() {
            return false;
        }
        let indent = indentation_width(leading_ws(line));
        self.line_idx += 1;
        let mut code = String::new();
        let mut first = true;
        while self.line_idx < self.lines.len() {
            let code_line = self.lines[self.line_idx];
            if closing_fence(code_line, fence, indent) {
                self.line_idx += 1;
                break;
            }
            if !first {
                code.push('\n');
            }
            code.push_str(code_line);
            first = false;
            self.line_idx += 1;
        }
        self.render_code_block(&code, lang);
        true
    }

    fn try_latex_block(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let (opening, closing) = if trimmed.starts_with("$$") {
            ("$$", "$$")
        } else if trimmed.starts_with("\\[") {
            ("\\[", "\\]")
        } else {
            return false;
        };
        let start_line = self.line_idx;
        let mut first: &str = trimmed[opening.len()..].trim();
        let mut source = String::new();
        let mut closed = false;
        loop {
            if let Some(end) = first.find(closing) {
                source.push_str(&first[..end]);
                closed = true;
                self.line_idx += 1;
                break;
            }
            if !source.is_empty() {
                source.push('\n');
            }
            source.push_str(first);
            self.line_idx += 1;
            if self.line_idx >= self.lines.len() {
                break;
            }
            first = self.lines[self.line_idx];
        }
        if closed {
            if let Some(rendered) = latex::render(source.trim(), true) {
                for l in rendered.split('\n') {
                    self.styles.ansi_text.render_to(&mut self.out, l);
                    self.out.push('\n');
                }
                self.out.push('\n');
                return true;
            }
        }
        for i in start_line..self.line_idx {
            let l = self.lines[i];
            self.styles.ansi_text.render_to(&mut self.out, l);
            self.out.push('\n');
        }
        self.out.push('\n');
        true
    }

    fn try_heading(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let level = heading_level(trimmed);
        if level == 0 {
            return false;
        }
        let content = trimmed[level..].trim();
        let mut content = content.trim_end_matches(['#', ' ', '\t']);

        let mut style = self.styles.ansi_headings[level - 1].clone();
        let prefix = self.styles.heading_prefixes[level - 1];
        let styled_prefix = self.styles.styled_heading_prefixes[level - 1].clone();
        let styled_cont = self.styles.styled_heading_cont_indent[level - 1].clone();

        let mut italic = false;
        let n = content.len();
        if content.starts_with("***") && content.ends_with("***") && n > 6 {
            content = &content[3..n - 3];
            italic = true;
        } else if (content.starts_with("**") && content.ends_with("**") && n > 4)
            || (content.starts_with("__") && content.ends_with("__") && n > 4)
        {
            content = &content[2..n - 2];
        } else if (content.starts_with('*') && content.ends_with('*') && n > 2)
            || (content.starts_with('_') && content.ends_with('_') && n > 2)
        {
            content = &content[1..n - 1];
            italic = true;
        }
        if italic {
            style = style.with_italic();
        }

        let rendered = self.render_inline_with_style(content, &style);
        let mut content_width = self.w() - prefix.len() as i64;
        if content_width < 10 {
            content_width = self.w();
        }
        let wrapped = wrap_text(&rendered, content_width);
        for (i, l) in wrapped.split('\n').enumerate() {
            self.out.push_str(if i == 0 { &styled_prefix } else { &styled_cont });
            self.out.push_str(l);
            self.out.push('\n');
        }
        self.out.push('\n');
        self.line_idx += 1;
        true
    }

    fn try_horizontal_rule(&mut self, line: &str) -> bool {
        if !is_horizontal_rule(line) {
            return false;
        }
        let hr = self.styles.styled_hr.clone();
        self.out.push_str(&hr);
        self.line_idx += 1;
        true
    }

    fn try_blockquote(&mut self, line: &str) -> bool {
        if !line.trim_start_matches([' ', '\t']).starts_with('>') {
            return false;
        }
        let mut quote_lines: Vec<String> = Vec::new();
        while self.line_idx < self.lines.len() {
            let l = self.lines[self.line_idx].trim_start_matches([' ', '\t']);
            let Some(content) = l.strip_prefix('>') else {
                break;
            };
            quote_lines.push(content.strip_prefix(' ').unwrap_or(content).to_string());
            self.line_idx += 1;
        }
        let indent = spaces(self.styles.blockquote_indent);
        let available = self.w() - self.styles.blockquote_indent as i64;
        self.render_blockquote_content(&quote_lines, &indent, available);
        self.out.push('\n');
        true
    }

    fn render_blockquote_content(&mut self, lines: &[String], indent: &str, available: i64) {
        let mut i = 0;
        while i < lines.len() {
            let line = &lines[i];
            let trimmed = line.trim();
            if trimmed.starts_with('>') {
                let mut nested: Vec<String> = Vec::new();
                while i < lines.len() {
                    let l = lines[i].trim_start();
                    let Some(content) = l.strip_prefix('>') else {
                        break;
                    };
                    nested.push(content.strip_prefix(' ').unwrap_or(content).to_string());
                    i += 1;
                }
                let nested_indent = format!("{indent}{}", spaces(self.styles.blockquote_indent));
                let nested_width = (available - self.styles.blockquote_indent as i64).max(10);
                self.render_blockquote_content(&nested, &nested_indent, nested_width);
                continue;
            }
            let (fence, lang) = opening_fence(trimmed);
            if !fence.is_empty() {
                let fence_indent = indentation_width(leading_ws(line));
                i += 1;
                let mut code_lines: Vec<&str> = Vec::new();
                while i < lines.len() {
                    if closing_fence(&lines[i], fence, fence_indent) {
                        i += 1;
                        break;
                    }
                    code_lines.push(&lines[i]);
                    i += 1;
                }
                let code = code_lines.join("\n");
                self.out.push('\n');
                if !code.is_empty() {
                    self.render_code_block_with_indent(&code, lang, indent, available);
                }
                continue;
            }
            let bq = self.styles.ansi_blockquote.clone();
            let rendered = self.render_inline_with_style(line, &bq);
            let wrapped = wrap_text(&rendered, available);
            for wl in wrapped.split('\n') {
                self.out.push_str(indent);
                bq.render_to(&mut self.out, wl);
                self.out.push('\n');
            }
            i += 1;
        }
    }

    fn try_table(&mut self, line: &str) -> bool {
        if !line.contains('|') {
            return false;
        }
        let start_idx = self.line_idx;
        let num_lines = self.lines[start_idx..]
            .iter()
            .take_while(|l| l.contains('|'))
            .count();
        if num_lines < 2 {
            return false;
        }
        let separator = self.lines[start_idx + 1];
        if !separator.chars().all(|c| matches!(c, '-' | '|' | ':' | ' ' | '\t')) {
            return false;
        }
        let mut rows: Vec<Vec<TableCell>> = Vec::with_capacity(num_lines - 1);
        let mut num_cols = 0;
        for i in 0..num_lines {
            if i == 1 {
                continue;
            }
            let cells = self.parse_and_render_table_row(self.lines[start_idx + i]);
            num_cols = num_cols.max(cells.len());
            rows.push(cells);
        }
        if rows.is_empty() || num_cols == 0 {
            return false;
        }
        self.line_idx = start_idx + num_lines;

        let mut desired = vec![0i64; num_cols];
        let mut min_widths = vec![0i64; num_cols];
        for row in &rows {
            for (i, cell) in row.iter().enumerate() {
                desired[i] = desired[i].max(cell.width);
                min_widths[i] = min_widths[i].max(cell.longest_word);
            }
        }
        let layout = compute_table_layout(&desired, &min_widths, self.w());
        let sep_line = build_table_separator_line(&layout.col_widths, layout.divider_sep);
        let text = self.styles.ansi_text.clone();
        let styled_sep_line = text.render(&sep_line);
        let styled_sep = text.render(layout.sep);
        if layout.needs_wrap {
            self.render_table_rows(&rows, &layout.col_widths, &styled_sep, &styled_sep_line, true);
        } else {
            self.render_table_rows(&rows, &layout.col_widths, &styled_sep, &styled_sep_line, false);
        }
        self.out.push('\n');
        true
    }

    fn render_table_rows(
        &mut self,
        rows: &[Vec<TableCell>],
        col_widths: &[i64],
        styled_sep: &str,
        styled_sep_line: &str,
        wrap: bool,
    ) {
        let num_cols = col_widths.len();
        let blank_row = build_table_blank_row(col_widths, styled_sep);
        let bold = self.styles.ansi_bold.clone();
        let empty = TableCell::default();
        for (row_idx, row) in rows.iter().enumerate() {
            if row_idx > 1 {
                self.out.push_str(&blank_row);
                self.out.push('\n');
            }
            if !wrap {
                for (i, &cw) in col_widths.iter().enumerate() {
                    let cell = row.get(i).unwrap_or(&empty);
                    if row_idx == 0 {
                        bold.render_to(&mut self.out, &cell.rendered);
                    } else {
                        self.out.push_str(&cell.rendered);
                    }
                    let padding = cw - cell.width;
                    if padding > 0 {
                        self.out.push_str(&spaces(padding as usize));
                    }
                    if i < num_cols - 1 {
                        self.out.push_str(styled_sep);
                    }
                }
                self.out.push('\n');
            } else {
                let mut wrapped_cells: Vec<Vec<String>> = Vec::with_capacity(num_cols);
                let mut max_lines = 1;
                for (i, &cw) in col_widths.iter().enumerate() {
                    let cell = row.get(i).unwrap_or(&empty);
                    let lines = if cell.width <= cw {
                        vec![cell.rendered.clone()]
                    } else {
                        wrap_text(&cell.rendered, cw)
                            .split('\n')
                            .map(str::to_string)
                            .collect()
                    };
                    max_lines = max_lines.max(lines.len());
                    wrapped_cells.push(lines);
                }
                for line_idx in 0..max_lines {
                    for (col, &cw) in col_widths.iter().enumerate() {
                        let content = wrapped_cells[col].get(line_idx).map(String::as_str).unwrap_or("");
                        if row_idx == 0 {
                            bold.render_to(&mut self.out, content);
                        } else {
                            self.out.push_str(content);
                        }
                        let padding = cw - ansi_string_width(content) as i64;
                        if padding > 0 {
                            self.out.push_str(&spaces(padding as usize));
                        }
                        if col < num_cols - 1 {
                            self.out.push_str(styled_sep);
                        }
                    }
                    self.out.push('\n');
                }
            }
            if row_idx == 0 {
                self.out.push_str(styled_sep_line);
                self.out.push('\n');
            }
        }
    }

    fn parse_and_render_table_row(&mut self, line: &str) -> Vec<TableCell> {
        let mut line = line.trim();
        if let Some(l) = line.strip_prefix('|') {
            line = l;
        }
        if let Some(l) = line.strip_suffix('|') {
            line = l;
        }
        let text = self.styles.ansi_text.clone();
        line.split('|')
            .map(|cell_text| {
                let cell_text = cell_text.trim();
                let (rendered, width) = if !has_inline_markdown(cell_text) {
                    (text.render(cell_text), text_width(cell_text) as i64)
                } else {
                    let (r, w) = self.render_inline_with_width(cell_text);
                    (r, w as i64)
                };
                TableCell {
                    rendered,
                    width,
                    longest_word: longest_word_width(cell_text) as i64,
                }
            })
            .collect()
    }

    fn try_list(&mut self, line: &str) -> bool {
        if parse_list_item(line.trim_start_matches([' ', '\t'])).is_none() {
            return false;
        }
        let mut current_bullet_width = 0usize;
        let mut current_source_width = 0usize;
        while self.line_idx < self.lines.len() {
            let l = self.lines[self.line_idx];
            let ltrimmed = l.trim_start_matches([' ', '\t']);
            let lindent = l.len() - ltrimmed.len();
            let item = parse_list_item(ltrimmed);

            if item.is_none() && (ltrimmed.starts_with("```") || ltrimmed.starts_with("~~~")) {
                if lindent > 0 || current_bullet_width > 0 {
                    self.render_list_code_block(lindent, current_bullet_width, current_source_width);
                    continue;
                }
                break;
            }
            if item.is_none() && ltrimmed.starts_with('>') {
                if lindent > 0 || current_bullet_width > 0 {
                    self.render_list_blockquote(current_bullet_width);
                    continue;
                }
                break;
            }
            if item.is_none() && l.trim().is_empty() {
                match self.lines.get(self.line_idx + 1) {
                    Some(next) => {
                        let next_trimmed = next.trim_start_matches([' ', '\t']);
                        let next_indent = next.len() - next_trimmed.len();
                        if !is_list_start(next_trimmed) && next_indent == 0 {
                            break;
                        }
                    }
                    None => break,
                }
                self.line_idx += 1;
                continue;
            }
            let Some(item) = item else {
                break;
            };

            let level = lindent / self.styles.list_indent.max(1);
            let bullet_indent = spaces(level * self.styles.list_indent);
            let bullet = if item.task && item.checked {
                self.styles.style_task_ticked.clone()
            } else if item.task {
                self.styles.style_task_untick.clone()
            } else {
                "- ".to_string()
            };
            let bullet_width = bullet_indent.len() + text_width(&bullet);
            let content_width = (self.w() - bullet_width as i64).max(10);
            current_bullet_width = bullet_width;
            current_source_width = list_source_width(l);

            let rendered = self.render_inline(item.content);
            let wrapped = wrap_text(&rendered, content_width);
            let continuation = spaces(bullet_width);
            for (i, wl) in wrapped.split('\n').enumerate() {
                if i == 0 {
                    self.out.push_str(&bullet_indent);
                    self.out.push_str(&bullet);
                } else {
                    self.out.push_str(&continuation);
                }
                self.out.push_str(wl);
                self.out.push('\n');
            }
            self.line_idx += 1;
        }
        self.out.push('\n');
        true
    }

    fn try_footnote_definition(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if !trimmed.starts_with("[^") {
            return false;
        }
        let Some(close) = trimmed.find(']') else {
            return false;
        };
        if close < 3 || trimmed.as_bytes().get(close + 1) != Some(&b':') {
            return false;
        }
        let footnote_id = &trimmed[1..close];
        let content = trimmed[close + 2..].trim();
        self.line_idx += 1;

        let mut content_lines: Vec<&str> = Vec::new();
        if !content.is_empty() {
            content_lines.push(content);
        }
        while self.line_idx < self.lines.len() {
            let next = self.lines[self.line_idx];
            if next.trim().is_empty() {
                if let Some(following) = self.lines.get(self.line_idx + 1) {
                    if following.starts_with([' ', '\t']) {
                        content_lines.push("");
                        self.line_idx += 1;
                        continue;
                    }
                }
                break;
            }
            if !next.starts_with([' ', '\t']) {
                break;
            }
            content_lines.push(next.trim());
            self.line_idx += 1;
        }

        let full = content_lines.join(" ");
        let rendered = self.render_inline(&full);
        let wrapped = wrap_text(&rendered, self.w() - footnote_id.len() as i64 - 3);
        let marker = self.styles.ansi_footnote.render(&format!("[{footnote_id}]:"));
        let indent = spaces(footnote_id.len() + 3);
        for (i, wl) in wrapped.split('\n').enumerate() {
            if i == 0 {
                self.out.push_str(&marker);
                self.out.push(' ');
            } else {
                self.out.push_str(&indent);
            }
            self.out.push_str(wl);
            self.out.push('\n');
        }
        self.out.push('\n');
        true
    }

    fn render_list_code_block(&mut self, code_indent: usize, bullet_width: usize, source_width: usize) {
        self.out.push('\n');
        let line = self.lines[self.line_idx];
        let ltrimmed = line.trim_start_matches([' ', '\t']);
        let code_indent = indentation_width(&line[..code_indent]);
        let (fence, lang) = opening_fence(ltrimmed);
        self.line_idx += 1;

        let mut code_lines: Vec<String> = Vec::new();
        while self.line_idx < self.lines.len() {
            let code_line = self.lines[self.line_idx];
            let container = source_width.min(code_indent);
            if closing_fence(
                &remove_indentation(code_line, container),
                fence,
                code_indent - container,
            ) {
                self.line_idx += 1;
                break;
            }
            code_lines.push(remove_indentation(code_line, code_indent));
            self.line_idx += 1;
        }
        let code = code_lines.join("\n");
        if code.is_empty() {
            return;
        }
        let indent = spaces(bullet_width);
        let available = self.w() - bullet_width as i64;
        self.render_code_block_with_indent(&code, lang, &indent, available);
    }

    fn render_list_blockquote(&mut self, bullet_width: usize) {
        let mut quote_lines: Vec<String> = Vec::new();
        while self.line_idx < self.lines.len() {
            let ltrimmed = self.lines[self.line_idx].trim_start_matches([' ', '\t']);
            let Some(content) = ltrimmed.strip_prefix('>') else {
                break;
            };
            quote_lines.push(content.strip_prefix(' ').unwrap_or(content).to_string());
            self.line_idx += 1;
        }
        if quote_lines.is_empty() {
            return;
        }
        let available = (self.w() - bullet_width as i64 - self.styles.blockquote_indent as i64).max(10);
        let full_indent = format!("{}{}", spaces(bullet_width), spaces(self.styles.blockquote_indent));
        self.render_blockquote_content(&quote_lines, &full_indent, available);
    }

    /// Collects consecutive non-empty lines into a paragraph. The first line
    /// is always consumed so inputs like "####### foo" cannot loop forever.
    fn render_paragraph(&mut self) {
        let mut para: Vec<&str> = Vec::new();
        while self.line_idx < self.lines.len() {
            let line = self.lines[self.line_idx];
            if line.trim().is_empty() {
                self.line_idx += 1;
                break;
            }
            if !para.is_empty() && is_block_start(line) {
                break;
            }
            para.push(line);
            self.line_idx += 1;
        }
        if para.is_empty() {
            return;
        }
        let text = para.join(" ");
        let rendered = self.render_inline(&text);
        let wrapped = wrap_text(&rendered, self.w());
        self.out.push_str(&wrapped);
        self.out.push_str("\n\n");
    }
}

#[derive(Debug, Clone, Default)]
struct TableCell {
    rendered: String,
    width: i64,
    longest_word: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TableLayout {
    pub col_widths: Vec<i64>,
    pub sep_width: i64,
    pub sep: &'static str,
    pub divider_sep: &'static str,
    pub needs_wrap: bool,
}

/// Viewport-fit column widths using proportional distribution.
pub(crate) fn compute_table_layout(desired: &[i64], header_widths: &[i64], viewport: i64) -> TableLayout {
    let num_cols = desired.len() as i64;
    if num_cols == 0 {
        return TableLayout::default();
    }
    const WIDE: i64 = 3;
    const COMPACT: i64 = 1;
    let total: i64 = desired.iter().sum();
    if total + (num_cols - 1) * WIDE <= viewport {
        return TableLayout {
            col_widths: desired.to_vec(),
            sep_width: WIDE,
            sep: " │ ",
            divider_sep: "─┼─",
            needs_wrap: false,
        };
    }
    let (mut sep_width, mut sep, mut divider) = (WIDE, " │ ", "─┼─");
    let mut available = viewport - (num_cols - 1) * sep_width;
    if available < num_cols {
        sep_width = COMPACT;
        sep = "│";
        divider = "┼";
        available = viewport - (num_cols - 1) * sep_width;
    }
    if available < num_cols {
        available = num_cols;
    }
    TableLayout {
        col_widths: distribute_width(desired, header_widths, available),
        sep_width,
        sep,
        divider_sep: divider,
        needs_wrap: true,
    }
}

/// Distributes `available` proportionally; columns start at their minimum
/// (longest word, capped at desired) and leftovers go by largest remainder.
pub(crate) fn distribute_width(desired: &[i64], min_widths: &[i64], available: i64) -> Vec<i64> {
    let n = desired.len();
    if n == 0 {
        return Vec::new();
    }
    let total: i64 = desired.iter().sum();
    if total <= available {
        return desired.to_vec();
    }
    let mut cols = vec![0i64; n];
    let mut remaining = available;
    for (i, &d) in desired.iter().enumerate() {
        let min_w = min_widths.get(i).copied().unwrap_or(1).max(1);
        cols[i] = d.min(min_w);
        remaining -= cols[i];
    }
    while remaining > 0 {
        let total_need: i64 = desired
            .iter()
            .enumerate()
            .filter(|(i, &d)| cols[*i] < d)
            .map(|(i, &d)| d - cols[i])
            .sum();
        if total_need == 0 {
            break;
        }
        let mut distributed = 0;
        let mut remainders: Vec<(usize, f64)> = Vec::with_capacity(n);
        for (i, &d) in desired.iter().enumerate() {
            let need = d - cols[i];
            if need <= 0 {
                continue;
            }
            let share = remaining as f64 * need as f64 / total_need as f64;
            let mut int_part = share as i64;
            let frac = share - int_part as f64;
            if int_part > need {
                int_part = need;
            }
            cols[i] += int_part;
            distributed += int_part;
            if cols[i] < d {
                remainders.push((i, frac));
            }
        }
        remaining -= distributed;
        // Stable sort matches Go's insertion sort for the small slices here.
        remainders.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        for (idx, _) in remainders {
            if remaining <= 0 {
                break;
            }
            if cols[idx] < desired[idx] {
                cols[idx] += 1;
                remaining -= 1;
            }
        }
    }
    for c in cols.iter_mut() {
        if *c < 1 {
            *c = 1;
        }
    }
    cols
}

fn build_table_separator_line(col_widths: &[i64], divider: &str) -> String {
    let mut s = String::new();
    for (i, &w) in col_widths.iter().enumerate() {
        s.push_str(&"─".repeat(w.max(0) as usize));
        if i < col_widths.len() - 1 {
            s.push_str(divider);
        }
    }
    s
}

fn build_table_blank_row(col_widths: &[i64], styled_sep: &str) -> String {
    let mut s = String::new();
    for (i, &w) in col_widths.iter().enumerate() {
        s.push_str(&spaces(w.max(0) as usize));
        if i < col_widths.len() - 1 {
            s.push_str(styled_sep);
        }
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListItem<'a> {
    pub content: &'a str,
    pub ordered: bool,
    pub task: bool,
    pub checked: bool,
}

/// Parses a list item from a left-trimmed line.
pub(crate) fn parse_list_item(line: &str) -> Option<ListItem<'_>> {
    let b = line.as_bytes();
    if b.len() < 2 {
        return None;
    }
    if matches!(b[0], b'-' | b'*' | b'+') && b[1] == b' ' {
        let content = &line[2..];
        let mut item = ListItem {
            content,
            ordered: false,
            task: false,
            checked: false,
        };
        if let Some(rest) = content.strip_prefix("[ ] ") {
            item.task = true;
            item.content = rest;
        } else if let Some(rest) = content.strip_prefix("[x] ").or_else(|| content.strip_prefix("[X] ")) {
            item.task = true;
            item.checked = true;
            item.content = rest;
        }
        return Some(item);
    }
    let dot = line.find('.')?;
    if dot > 0 && dot < 10 && b.len() > dot + 1 && b[dot + 1] == b' ' {
        if !b[..dot].iter().all(u8::is_ascii_digit) {
            return None;
        }
        return Some(ListItem {
            content: &line[dot + 2..],
            ordered: true,
            task: false,
            checked: false,
        });
    }
    None
}

/// Source columns through the marker's trailing whitespace.
pub(crate) fn list_source_width(line: &str) -> usize {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let marker_end = if matches!(trimmed.as_bytes()[0], b'-' | b'*' | b'+') {
        1
    } else {
        trimmed.find('.').map_or(0, |i| i + 1)
    };
    let after = &trimmed[marker_end..];
    let ws = after.len() - after.trim_start_matches([' ', '\t']).len();
    indentation_width(&line[..line.len() - trimmed.len() + marker_end + ws])
}

pub(crate) fn is_list_start(line: &str) -> bool {
    parse_list_item(line).is_some()
}

/// The fence run and its info string, or ("", "") when not a fence.
pub(crate) fn opening_fence(line: &str) -> (&str, &str) {
    let line = line.trim();
    let b = line.as_bytes();
    if b.len() < 3 || (b[0] != b'`' && b[0] != b'~') {
        return ("", "");
    }
    let i = b.iter().take_while(|&&c| c == b[0]).count();
    if i < 3 {
        return ("", "");
    }
    (&line[..i], line[i..].trim())
}

pub(crate) fn closing_fence(line: &str, fence: &str, opener_indent: usize) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    // Keep permissive deeply-indented openers usable without closing on deeper code.
    if indentation_width(&line[..line.len() - trimmed.len()]) >= 4.max(opener_indent + 1) {
        return false;
    }
    let Some(rest) = trimmed.trim().strip_prefix(fence) else {
        return false;
    };
    let fc = fence.chars().next().unwrap_or('`');
    rest.trim_start_matches(fc).trim().is_empty()
}

fn leading_ws(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// ATX heading level (1-6), or 0.
pub(crate) fn heading_level(line: &str) -> usize {
    let b = line.as_bytes();
    let level = b.iter().take_while(|&&c| c == b'#').count();
    if level == 0 || level > 6 {
        return 0;
    }
    if level == b.len() || matches!(b[level], b' ' | b'\t') {
        return level;
    }
    0
}

pub(crate) fn indentation_width(indent: &str) -> usize {
    let mut column = 0;
    for ch in indent.chars() {
        if ch == '\t' {
            column += 4 - column % 4;
        } else {
            column += 1;
        }
    }
    column
}

/// Removes `width` columns of indentation; a tab crossing the boundary
/// leaves spaces in the code.
pub(crate) fn remove_indentation(line: &str, width: usize) -> String {
    if width == 0 {
        return line.to_string();
    }
    let b = line.as_bytes();
    let mut column = 0;
    let mut i = 0;
    while i < b.len() && column < width {
        match b[i] {
            b' ' => column += 1,
            b'\t' => column += 4 - column % 4,
            _ => return line[i..].to_string(),
        }
        if column >= width {
            return " ".repeat(column - width) + &line[i + 1..];
        }
        i += 1;
    }
    String::new()
}

/// Whether `line` could begin a new block inside a paragraph.
pub(crate) fn is_block_start(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if !opening_fence(line).0.is_empty() {
        return true;
    }
    heading_level(trimmed) > 0
        || trimmed.starts_with("$$")
        || trimmed.starts_with("\\[")
        || trimmed.starts_with('>')
        || is_list_start(trimmed)
        || is_horizontal_rule(trimmed)
}

pub(crate) fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    let ch = trimmed.as_bytes()[0] as char;
    if !matches!(ch, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0;
    for c in trimmed.chars() {
        if c == ch {
            count += 1;
        } else if !c.is_whitespace() {
            return false;
        }
    }
    count >= 3
}

pub(crate) fn spaces(n: usize) -> String {
    " ".repeat(n)
}

/// `runewidth.RuneWidth`.
pub(crate) fn rune_width(c: char) -> usize {
    unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Display width skipping ANSI escapes, summing per-rune widths.
pub(crate) fn ansi_string_width(s: &str) -> usize {
    let b = s.as_bytes();
    let mut width = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            i = scan_ansi_sequence(s, i).0;
            continue;
        }
        if b[i] < 0x80 {
            width += 1;
            i += 1;
            continue;
        }
        let c = s[i..].chars().next().unwrap();
        width += rune_width(c);
        i += c.len_utf8();
    }
    width
}

/// Visual width of text (ASCII fast path; per-rune widths otherwise).
pub(crate) fn text_width(s: &str) -> usize {
    if s.contains('\x1b') {
        return ansi_string_width(s);
    }
    if s.is_ascii() {
        return s.len();
    }
    s.chars().map(rune_width).sum()
}

/// Parses an escape sequence at `s[i]` (an ESC). Returns the end index and
/// `b'['` for CSI, `b']'` for OSC, 0 for a bare ESC. Unterminated
/// sequences run to the end of `s`.
pub(crate) fn scan_ansi_sequence(s: &str, i: usize) -> (usize, u8) {
    let b = s.as_bytes();
    let n = b.len();
    if i + 1 >= n {
        return (i + 1, 0);
    }
    match b[i + 1] {
        b'[' => {
            let mut end = i + 2;
            while end < n && !(b'@'..=b'~').contains(&b[end]) {
                end += 1;
            }
            if end < n {
                end += 1;
            }
            (end, b'[')
        }
        b']' => {
            let mut end = i + 2;
            while end < n {
                if b[end] == 0x07 {
                    return (end + 1, b']');
                }
                if b[end] == 0x1b && end + 1 < n && b[end + 1] == b'\\' {
                    return (end + 2, b']');
                }
                end += 1;
            }
            (end, b']')
        }
        _ => (i + 1, 0),
    }
}

/// Wraps text to `width`, re-applying active CSI styles on continuation lines.
pub(crate) fn wrap_text(text: &str, width: i64) -> String {
    if width <= 0 || text.is_empty() {
        return text.to_string();
    }
    let width = width as usize;
    if ansi_string_width(text) <= width {
        return text.to_string();
    }
    if !text.contains([' ', '\t']) {
        let broken = break_word(text, width);
        if broken.len() == 1 {
            return broken.into_iter().next().unwrap();
        }
        let mut out = String::new();
        let mut style = SgrState::default();
        for (j, part) in broken.iter().enumerate() {
            if j > 0 {
                style.write_line_break(&mut out);
            }
            out.push_str(part);
            style.apply_codes(part);
        }
        return out;
    }

    let mut out = String::with_capacity(text.len() + text.len() / 40);
    let mut style = SgrState::default();
    let mut line_width = 0;
    let b = text.as_bytes();
    let n = b.len();
    let mut i = 0;
    while i < n {
        while i < n && (b[i] == b' ' || b[i] == b'\t') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let word_start = i;
        let mut word_width = 0;
        let mut style_only = true;
        while i < n && b[i] != b' ' && b[i] != b'\t' {
            if b[i] == 0x1b {
                i = scan_ansi_sequence(text, i).0;
                continue;
            }
            style_only = false;
            if b[i] < 0x80 {
                word_width += 1;
                i += 1;
                continue;
            }
            let c = text[i..].chars().next().unwrap();
            word_width += rune_width(c);
            i += c.len_utf8();
        }
        let word = &text[word_start..i];
        if style_only {
            out.push_str(word);
            style.apply_codes(word);
            continue;
        }
        let have_line = line_width > 0;
        let needs_wrap = have_line && (line_width + 1 + word_width > width || word_width > width);
        if needs_wrap {
            style.write_line_break(&mut out);
            line_width = 0;
        } else if have_line {
            out.push(' ');
            line_width += 1;
        }
        if word_width > width {
            for (j, part) in break_word(word, width).iter().enumerate() {
                if j > 0 {
                    style.write_line_break(&mut out);
                }
                out.push_str(part);
                style.apply_codes(part);
            }
            style.write_line_break(&mut out);
            line_width = 0;
        } else {
            out.push_str(word);
            style.apply_codes(word);
            line_width += word_width;
        }
    }
    out
}

pub(crate) fn break_word(word: &str, max_width: usize) -> Vec<String> {
    if max_width == 0 {
        return vec![word.to_string()];
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;
    let mut i = 0;
    while i < word.len() {
        if word.as_bytes()[i] == 0x1b {
            let end = scan_ansi_sequence(word, i).0;
            current.push_str(&word[i..end]);
            i = end;
            continue;
        }
        let c = word[i..].chars().next().unwrap();
        let rw = rune_width(c);
        if current_width + rw > max_width && current_width > 0 {
            parts.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push(c);
        current_width += rw;
        i += c.len_utf8();
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

pub(crate) fn has_inline_markdown(text: &str) -> bool {
    text.contains(['\\', '`', '*', '_', '~', '[', '$'])
}

/// Width of the longest whitespace-separated word.
pub(crate) fn longest_word_width(s: &str) -> usize {
    s.split([' ', '\t', '\n']).map(text_width).max().unwrap_or(0)
}

#[cfg(test)]
mod tests;
