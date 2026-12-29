//! Port of `pkg/tui/components/tool/editfile/render.go`: unified and split
//! diff views with syntax highlighting and word-level emphasis.
//!
//! Deviations: highlighting uses the markdown renderer's syntect-based
//! tokenizer (`highlight_token_types`) instead of chroma lexers, so token
//! boundaries differ from Go; the render cache is keyed by tool call ID and
//! bounded by clearing when full (Go: 64-entry LRU).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use ruagent_tools::builtin::filesystem::types::{
    apply_edits, decode_edit_file_meta, new_edit_file_meta, EditFileArgs, EditFileMeta, Hunk,
    HunkLine, OpKind,
};

use crate::ansi;
use crate::chroma::TokenType;
use crate::components::markdown::codeblock::{chroma_to_lipgloss, highlight_token_types};
use crate::components::toolcommon;
use crate::lipgloss::{self, Style};
use crate::styles;
use crate::types::{Message, ToolStatus};

use super::wordiff::{diff_words_for_display, WordSegment};

const TAB_WIDTH: usize = 4;
const MIN_LINE_NUM_WIDTH: usize = 4;
const SIGN_WIDTH: usize = 2;
const UNIFIED_DUAL_MIN_WIDTH: usize = 60;
const MIN_WIDTH: usize = 80;
const RENDER_CACHE_SIZE: usize = 64;

#[derive(Clone)]
struct CacheEntry {
    width: usize,
    split: bool,
    status: ToolStatus,
    result_key: String,
    rendered: String,
}

static CACHE: Mutex<Option<HashMap<String, CacheEntry>>> = Mutex::new(None);

/// Go `InvalidateCaches`: call on theme change.
pub fn invalidate_caches() {
    *CACHE.lock().unwrap() = None;
}

#[derive(Clone)]
struct Tok {
    text: String,
    style: Style,
    emphasized: bool,
}

/// Go `parseEditFileArgs`: lenient JSON first, then the tolerant parser.
pub(crate) fn parse_edit_file_args(args: &str) -> Option<EditFileArgs> {
    toolcommon::parse_args::<EditFileArgs>(args)
        .ok()
        .or_else(|| {
            ruagent_tools::builtin::filesystem::types::parse_edit_file_args(args.as_bytes()).ok()
        })
}

/// Go `editFileDiff`: the persisted result metadata, or — while awaiting
/// confirmation — a preview computed by applying the edits to the file.
pub(crate) fn edit_file_diff(msg: &Message) -> Option<EditFileMeta> {
    if let Some(result) = &msg.tool_result {
        return decode_edit_file_meta(result.meta.as_ref());
    }
    if msg.tool_status != ToolStatus::Confirmation {
        return None;
    }
    let args = parse_edit_file_args(&msg.tool_call.function.arguments)?;
    let before = std::fs::read_to_string(&args.path).ok()?;
    let after = apply_edits(&before, &args.edits).ok()?;
    new_edit_file_meta(&args.path, &before, &after).ok()
}

/// Go `countDiffLines`.
pub(crate) fn count_diff_lines(msg: &Message) -> (usize, usize) {
    let Some(meta) = edit_file_diff(msg) else {
        return (0, 0);
    };
    if meta.truncated {
        return (meta.added, meta.removed);
    }
    let mut added = 0;
    let mut removed = 0;
    for line in meta.hunks.iter().flatten().flat_map(|h| &h.lines) {
        match line.kind {
            OpKind::Insert => added += 1,
            OpKind::Delete => removed += 1,
            OpKind::Equal => {}
        }
    }
    (added, removed)
}

/// Go `renderEditFile` (cached per tool call).
pub(crate) fn render_edit_file(msg: &Message, width: usize, split: bool) -> String {
    let result_key = msg
        .tool_result
        .as_ref()
        .map(|r| format!("{}{:?}", r.output, r.meta))
        .unwrap_or_default();
    let id = msg.tool_call.id.clone();
    if let Some(e) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&id)) {
        if e.width == width
            && e.split == split
            && e.status == msg.tool_status
            && e.result_key == result_key
        {
            return e.rendered.clone();
        }
    }
    let rendered = render_edit_file_uncached(msg, width, split);
    let mut guard = CACHE.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= RENDER_CACHE_SIZE && !map.contains_key(&id) {
        map.clear();
    }
    map.insert(
        id,
        CacheEntry {
            width,
            split,
            status: msg.tool_status,
            result_key,
            rendered: rendered.clone(),
        },
    );
    rendered
}

fn render_edit_file_uncached(msg: &Message, width: usize, split: bool) -> String {
    let Some(meta) = edit_file_diff(msg) else {
        return String::new();
    };
    let hunks = meta.hunks.as_deref().unwrap_or(&[]);
    let mut result = if split {
        render_split_diff(hunks, &meta.path, width)
    } else {
        render_unified_diff(hunks, &meta.path, width)
    };
    if meta.truncated {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(
            &styles::current()
                .tool_message_style
                .render("Diff truncated"),
        );
    }
    result
}

/// Go `syntaxHighlight`: lexer chosen from the file extension (or name).
fn syntax_highlight(code: &str, file_path: &str) -> Vec<Tok> {
    let p = Path::new(file_path);
    let lang = p
        .extension()
        .or_else(|| p.file_name())
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let chroma = styles::chroma_style();
    match highlight_token_types(code, lang) {
        None => vec![Tok {
            text: code.to_string(),
            style: lipgloss::new_style(),
            emphasized: false,
        }],
        Some(tokens) => tokens
            .into_iter()
            .filter_map(|(t, text)| {
                let text = text.strip_suffix('\n').unwrap_or(&text).to_string();
                (!text.is_empty()).then(|| Tok {
                    style: if t == TokenType::None {
                        lipgloss::new_style()
                    } else {
                        chroma_to_lipgloss(t, &chroma)
                    },
                    text,
                    emphasized: false,
                })
            })
            .collect(),
    }
}

/// Go `applyWordEmphasis`: splits tokens at word-diff boundaries and marks
/// the changed parts.
fn apply_word_emphasis(tokens: Vec<Tok>, segs: &[WordSegment]) -> Vec<Tok> {
    if segs.is_empty() {
        return tokens;
    }
    let mut ranges = Vec::with_capacity(segs.len());
    let mut pos = 0;
    for s in segs {
        ranges.push((pos, pos + s.text.len(), s.changed));
        pos += s.text.len();
    }
    let mut out = Vec::with_capacity(tokens.len());
    let mut byte_pos = 0;
    for tok in tokens {
        let (start, end) = (byte_pos, byte_pos + tok.text.len());
        let mut cursor = start;
        while cursor < end {
            let Some(&(_, r_end, changed)) =
                ranges.iter().find(|(s, e, _)| cursor >= *s && cursor < *e)
            else {
                out.push(Tok {
                    text: tok.text[cursor - start..].to_string(),
                    ..tok.clone()
                });
                break;
            };
            let stop = end.min(r_end);
            // Segment boundaries are token boundaries of the same line, so
            // they always fall on char boundaries.
            let sub = &tok.text[cursor - start..stop - start];
            if !sub.is_empty() {
                out.push(Tok {
                    text: sub.to_string(),
                    style: tok.style.clone(),
                    emphasized: changed,
                });
            }
            cursor = stop;
        }
        byte_pos = end;
    }
    out
}

fn line_style(kind: OpKind) -> Style {
    let st = styles::current();
    match kind {
        OpKind::Delete => st.diff_remove_style.clone(),
        OpKind::Insert => st.diff_add_style.clone(),
        OpKind::Equal => st.diff_unchanged_style.clone(),
    }
}

fn gutter_style(kind: OpKind) -> Style {
    let st = styles::current();
    match kind {
        OpKind::Delete => st.diff_remove_gutter_style.clone(),
        OpKind::Insert => st.diff_add_gutter_style.clone(),
        OpKind::Equal => st.line_number_style.clone(),
    }
}

fn emphasis_style(kind: OpKind) -> Style {
    let st = styles::current();
    match kind {
        OpKind::Delete => st.diff_remove_emph_style.clone(),
        OpKind::Insert => st.diff_add_emph_style.clone(),
        OpKind::Equal => st.diff_unchanged_style.clone(),
    }
}

fn diff_sign(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Delete => "- ",
        OpKind::Insert => "+ ",
        OpKind::Equal => "  ",
    }
}

/// Go `prepareContent`.
fn prepare_content(content: &str) -> String {
    content
        .replace('\t', &" ".repeat(TAB_WIDTH))
        .trim_end_matches(['\r', '\n'])
        .to_string()
}

/// Go `maxLineNumWidth`.
fn max_line_num_width(hunks: &[Hunk]) -> usize {
    let mut max_num = 0;
    for h in hunks {
        let (mut old, mut new) = (h.from_line, h.to_line);
        for l in &h.lines {
            match l.kind {
                OpKind::Delete => {
                    max_num = max_num.max(old);
                    old += 1;
                }
                OpKind::Insert => {
                    max_num = max_num.max(new);
                    new += 1;
                }
                OpKind::Equal => {
                    max_num = max_num.max(old).max(new);
                    old += 1;
                    new += 1;
                }
            }
        }
    }
    let mut width = MIN_LINE_NUM_WIDTH;
    let mut n = max_num;
    while n >= 10000 {
        width += 1;
        n /= 10;
    }
    width
}

/// Go `renderHunkHeader`.
fn render_hunk_header(h: &Hunk, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let (mut from, mut to) = (0, 0);
    for l in &h.lines {
        match l.kind {
            OpKind::Delete => from += 1,
            OpKind::Insert => to += 1,
            OpKind::Equal => {
                from += 1;
                to += 1;
            }
        }
    }
    let header = format!(" @@ -{},{from} +{},{to} @@", h.from_line, h.to_line);
    let header = ansi::truncate(&header, width, "…");
    let st = styles::current().diff_hunk_header_style.clone();
    pad_to_width(&st.render(&header), width, &st)
}

fn render_unified_gutter(
    kind: OpKind,
    old: usize,
    new: usize,
    num_width: usize,
    continuation: bool,
    dual: bool,
) -> String {
    let num = |n: usize| format!("{n:>num_width$} ");
    let part = match (continuation, dual) {
        (true, true) => format!("{}↪ ", " ".repeat(2 * num_width)),
        (true, false) => format!("{}↪ ", " ".repeat(num_width - 1)),
        (false, true) => {
            let blank = " ".repeat(num_width + 1);
            let o = if old > 0 { num(old) } else { blank.clone() };
            let n = if new > 0 { num(new) } else { blank };
            o + &n
        }
        (false, false) => num(if kind == OpKind::Delete { old } else { new }),
    };
    let sign = if continuation { "  " } else { diff_sign(kind) };
    gutter_style(kind).render(&part) + &line_style(kind).render(sign)
}

fn render_split_gutter(
    kind: OpKind,
    line_num: usize,
    num_width: usize,
    continuation: bool,
) -> String {
    if continuation {
        return gutter_style(kind).render(&format!("{}↪ ", " ".repeat(num_width - 1)))
            + &line_style(kind).render("  ");
    }
    gutter_style(kind).render(&format!("{line_num:>num_width$} "))
        + &line_style(kind).render(diff_sign(kind))
}

/// Go `wrapTokens`: wraps by display width, keeping token styles.
fn wrap_tokens(tokens: Vec<Tok>, max_width: usize) -> Vec<Vec<Tok>> {
    if max_width == 0 || tokens.is_empty() {
        return vec![tokens];
    }
    let mut lines = Vec::new();
    let mut cur: Vec<Tok> = Vec::new();
    let mut cur_w = 0;
    for tok in tokens {
        let mut text = tok.text.as_str();
        while !text.is_empty() {
            if cur_w >= max_width {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            let space = max_width - cur_w;
            let (mut fit_len, mut fit_w) = (0, 0);
            for c in text.chars() {
                let w = crate::components::markdown::rune_width(c);
                if fit_w + w > space {
                    break;
                }
                fit_len += c.len_utf8();
                fit_w += w;
            }
            if fit_len == 0 {
                if cur_w > 0 {
                    lines.push(std::mem::take(&mut cur));
                    cur_w = 0;
                    continue;
                }
                let c = text.chars().next().unwrap();
                fit_len = c.len_utf8();
                fit_w = crate::components::markdown::rune_width(c);
            }
            cur.push(Tok {
                text: text[..fit_len].to_string(),
                style: tok.style.clone(),
                emphasized: tok.emphasized,
            });
            cur_w += fit_w;
            text = &text[fit_len..];
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

/// Go `renderTokensWithStyle`: line background, or the stronger emphasis
/// background for changed words.
fn render_tokens(tokens: &[Tok], line: &Style, kind: OpKind) -> String {
    let emph_bg = emphasis_style(kind).get_background();
    let line_bg = line.get_background();
    tokens
        .iter()
        .map(|t| {
            let bg = if t.emphasized && kind != OpKind::Equal {
                emph_bg
            } else {
                line_bg
            };
            t.style.clone().background(bg).render(&t.text)
        })
        .collect()
}

fn pad_to_width(content: &str, width: usize, style: &Style) -> String {
    let w = lipgloss::width(content);
    if w < width {
        return format!("{content}{}", style.render(&" ".repeat(width - w)));
    }
    content.to_string()
}

fn ensure_width(line: &str, width: usize) -> String {
    let w = lipgloss::width(line);
    if w < width {
        let st = styles::current().diff_unchanged_style.clone();
        return format!("{line}{}", st.render(&" ".repeat(width - w)));
    }
    line.to_string()
}

/// Go `linePair`.
struct LinePair<'a> {
    old: Option<&'a HunkLine>,
    new: Option<&'a HunkLine>,
    old_num: usize,
    new_num: usize,
}

/// Go `pairDiffLines`: aligns delete runs with the insert runs after them.
fn pair_diff_lines(lines: &[HunkLine], from: usize, to: usize) -> Vec<LinePair<'_>> {
    let mut pairs = Vec::new();
    let (mut old_num, mut new_num) = (from, to);
    let mut i = 0;
    while i < lines.len() {
        match lines[i].kind {
            OpKind::Equal => {
                pairs.push(LinePair {
                    old: Some(&lines[i]),
                    new: Some(&lines[i]),
                    old_num,
                    new_num,
                });
                old_num += 1;
                new_num += 1;
                i += 1;
            }
            OpKind::Delete => {
                let del_end = (i..lines.len())
                    .find(|&j| lines[j].kind != OpKind::Delete)
                    .unwrap_or(lines.len());
                let ins_end = (del_end..lines.len())
                    .find(|&j| lines[j].kind != OpKind::Insert)
                    .unwrap_or(lines.len());
                for off in 0..(del_end - i).max(ins_end - del_end) {
                    let mut p = LinePair {
                        old: None,
                        new: None,
                        old_num: 0,
                        new_num: 0,
                    };
                    if i + off < del_end {
                        p.old = Some(&lines[i + off]);
                        p.old_num = old_num;
                        old_num += 1;
                    }
                    if del_end + off < ins_end {
                        p.new = Some(&lines[del_end + off]);
                        p.new_num = new_num;
                        new_num += 1;
                    }
                    pairs.push(p);
                }
                i = ins_end;
            }
            OpKind::Insert => {
                pairs.push(LinePair {
                    old: None,
                    new: Some(&lines[i]),
                    old_num: 0,
                    new_num,
                });
                new_num += 1;
                i += 1;
            }
        }
    }
    pairs
}

/// Word-diff segments for paired replacement lines, keyed by line index
/// (Go `buildLineWordDiffs`).
fn line_word_diffs(lines: &[HunkLine]) -> HashMap<usize, Vec<WordSegment>> {
    let index = |l: &HunkLine| lines.iter().position(|x| std::ptr::eq(x, l)).unwrap();
    let mut out = HashMap::new();
    for p in pair_diff_lines(lines, 0, 0) {
        let (Some(o), Some(n)) = (p.old, p.new) else {
            continue;
        };
        if o.kind != OpKind::Delete || n.kind != OpKind::Insert {
            continue;
        }
        let (os, ns) =
            diff_words_for_display(&prepare_content(&o.content), &prepare_content(&n.content));
        if os.is_empty() && ns.is_empty() {
            continue;
        }
        out.insert(index(o), os);
        out.insert(index(n), ns);
    }
    out
}

/// Go `renderDiffWithSyntaxHighlight`.
fn render_unified_diff(hunks: &[Hunk], path: &str, width: usize) -> String {
    let num_width = max_line_num_width(hunks);
    let dual = width >= UNIFIED_DUAL_MIN_WIDTH;
    let gutter = if dual {
        2 * (num_width + 1) + SIGN_WIDTH
    } else {
        num_width + 1 + SIGN_WIDTH
    };
    let content_width = width.saturating_sub(gutter).max(1);
    let mut out = Vec::new();
    for (hi, h) in hunks.iter().enumerate() {
        if hi > 0 {
            out.push(render_hunk_header(h, width));
        }
        let word_diffs = line_word_diffs(&h.lines);
        let (mut old_num, mut new_num) = (h.from_line, h.to_line);
        for (li, line) in h.lines.iter().enumerate() {
            let (o, n) = match line.kind {
                OpKind::Delete => {
                    old_num += 1;
                    (old_num - 1, 0)
                }
                OpKind::Insert => {
                    new_num += 1;
                    (0, new_num - 1)
                }
                OpKind::Equal => {
                    old_num += 1;
                    new_num += 1;
                    (old_num - 1, new_num - 1)
                }
            };
            let mut tokens = syntax_highlight(&prepare_content(&line.content), path);
            if let Some(segs) = word_diffs.get(&li) {
                tokens = apply_word_emphasis(tokens, segs);
            }
            let ls = line_style(line.kind);
            for (i, tl) in wrap_tokens(tokens, content_width).iter().enumerate() {
                let g = render_unified_gutter(line.kind, o, n, num_width, i > 0, dual);
                let body = pad_to_width(&render_tokens(tl, &ls, line.kind), content_width, &ls);
                out.push(g + &body);
            }
        }
    }
    out.join("\n")
}

fn render_split_side(
    line: Option<&HunkLine>,
    num: usize,
    num_width: usize,
    path: &str,
    width: usize,
    segs: &[WordSegment],
) -> Vec<String> {
    let Some(line) = line else {
        return vec![render_empty_split_side(num_width, width)];
    };
    let mut tokens = syntax_highlight(&prepare_content(&line.content), path);
    if !segs.is_empty() {
        tokens = apply_word_emphasis(tokens, segs);
    }
    let ls = line_style(line.kind);
    wrap_tokens(tokens, width)
        .iter()
        .enumerate()
        .map(|(i, tl)| {
            render_split_gutter(line.kind, num, num_width, i > 0)
                + &pad_to_width(&render_tokens(tl, &ls, line.kind), width, &ls)
        })
        .collect()
}

fn render_empty_split_side(num_width: usize, width: usize) -> String {
    let st = styles::current();
    st.line_number_style
        .render(&" ".repeat(num_width + 1 + SIGN_WIDTH))
        + &st.diff_unchanged_style.render(&" ".repeat(width))
}

/// Go `renderSplitDiffWithSyntaxHighlight`: falls back to unified when
/// the terminal is too narrow.
fn render_split_diff(hunks: &[Hunk], path: &str, width: usize) -> String {
    let num_width = max_line_num_width(hunks);
    let gutter = num_width + 1 + SIGN_WIDTH;
    let separator = styles::current().separator_style.render("│");
    let content_width =
        (width as isize - lipgloss::width(&separator) as isize - 2 * gutter as isize) / 2;
    if width < MIN_WIDTH || content_width < 10 {
        return render_unified_diff(hunks, path, width);
    }
    let content_width = content_width as usize;
    let mut out = Vec::new();
    for (hi, h) in hunks.iter().enumerate() {
        if hi > 0 {
            out.push(render_hunk_header(h, width));
        }
        for p in pair_diff_lines(&h.lines, h.from_line, h.to_line) {
            let (old_segs, new_segs) = match (p.old, p.new) {
                (Some(o), Some(n)) if o.kind == OpKind::Delete && n.kind == OpKind::Insert => {
                    diff_words_for_display(
                        &prepare_content(&o.content),
                        &prepare_content(&n.content),
                    )
                }
                _ => (Vec::new(), Vec::new()),
            };
            let mut left =
                render_split_side(p.old, p.old_num, num_width, path, content_width, &old_segs);
            let mut right =
                render_split_side(p.new, p.new_num, num_width, path, content_width, &new_segs);
            let rows = left.len().max(right.len());
            left.resize_with(rows, || render_empty_split_side(num_width, content_width));
            right.resize_with(rows, || render_empty_split_side(num_width, content_width));
            for (l, r) in left.iter().zip(&right) {
                out.push(ensure_width(&format!("{l}{separator}{r}"), width));
            }
        }
    }
    out.join("\n")
}
