//! Code block rendering, syntax highlighting and output finalization from
//! `fast_renderer.go` and `codeblock.go`.
//!
//! Highlighting uses syntect (Sublime syntaxes) instead of chroma lexers;
//! scopes are mapped onto chroma token types so the theme's chroma colors
//! apply. Token boundaries therefore differ from Go (see docs/port/tui.md).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use super::inline::{find_first_url, find_url_end, write_hyperlink_end, write_hyperlink_start};
use super::sgr::SgrState;
use super::{build_ansi_style, rune_width, scan_ansi_sequence, spaces, AnsiStyle, Parser};
use crate::chroma::{self, TokenType, Trilean};
use crate::components::mermaid;
use crate::lipgloss::{self, color, Style};

/// Label drawn at the top-right corner of every fenced code block.
pub const CODE_BLOCK_COPY_ICON: &str = "\u{2398} copy";

/// A fenced code block emitted by the renderer. `line` is the 0-indexed
/// output line carrying the copy icon; `content` is the raw code.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodeBlock {
    pub content: String,
    pub line: usize,
}

#[derive(Debug, Clone)]
struct Token {
    text: String,
    style: AnsiStyle,
}

const SYNTAX_CACHE_SIZE: usize = 128;

type SyntaxCache = HashMap<(String, String), Vec<Token>>;

static STYLE_CACHE: Mutex<Option<HashMap<TokenType, AnsiStyle>>> = Mutex::new(None);
/// Bounded like Go's 128-entry LRU; cleared wholesale when full.
static SYNTAX_CACHE: Mutex<Option<SyntaxCache>> = Mutex::new(None);

pub(crate) fn clear_caches() {
    *STYLE_CACHE.lock().unwrap() = None;
    *SYNTAX_CACHE.lock().unwrap() = None;
}

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// `lexers.Get(lang)` then `lexers.Match("file." + lang)`.
pub(crate) fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
    if lang.is_empty() {
        return None;
    }
    let ss = syntax_set();
    let lower = lang.to_lowercase();
    let alias = match lower.as_str() {
        "golang" => "go",
        "shell" | "zsh" | "console" => "bash",
        "js" | "jsx" | "node" => "javascript",
        "ts" | "tsx" | "typescript" => "javascript",
        "py" | "python3" => "python",
        "rs" => "rust",
        "yml" => "yaml",
        "c++" => "cpp",
        "dockerfile" => "Dockerfile",
        _ => lower.as_str(),
    };
    ss.find_syntax_by_token(alias)
        .or_else(|| ss.find_syntax_by_token(lang))
        .or_else(|| ss.find_syntax_by_extension(alias))
        .filter(|s| s.name != "Plain Text")
}

/// Maps a Sublime scope stack (innermost last) onto a chroma token type.
fn token_type(stack: &ScopeStack) -> TokenType {
    // chroma keeps delimiters inside string/comment tokens, so map their
    // punctuation scopes to the enclosing token type.
    const RULES: &[(&str, TokenType)] = &[
        ("punctuation.definition.string", TokenType::LiteralString),
        ("punctuation.definition.comment", TokenType::Comment),
        ("comment", TokenType::Comment),
        ("meta.preprocessor", TokenType::CommentPreproc),
        ("constant.character.escape", TokenType::LiteralStringEscape),
        ("string.regexp", TokenType::LiteralStringRegex),
        ("string", TokenType::LiteralString),
        ("constant.numeric", TokenType::LiteralNumber),
        ("constant.language", TokenType::KeywordConstant),
        ("keyword.operator", TokenType::Operator),
        ("keyword.control.import", TokenType::KeywordNamespace),
        ("keyword", TokenType::Keyword),
        ("storage.modifier", TokenType::Keyword),
        ("storage.type", TokenType::KeywordDeclaration),
        ("support.type", TokenType::KeywordType),
        ("entity.name.type", TokenType::KeywordType),
        ("entity.name.class", TokenType::NameClass),
        ("entity.name.function", TokenType::NameFunction),
        ("variable.function", TokenType::NameFunction),
        ("support.function", TokenType::NameBuiltin),
        ("variable.language", TokenType::NameBuiltinPseudo),
        ("entity.name.tag", TokenType::NameTag),
        ("entity.other.attribute-name", TokenType::NameAttribute),
        ("meta.annotation", TokenType::NameDecorator),
        ("variable", TokenType::NameVariable),
        ("markup.deleted", TokenType::GenericDeleted),
        ("markup.inserted", TokenType::GenericInserted),
        ("markup.heading", TokenType::GenericHeading),
        ("markup.bold", TokenType::GenericStrong),
        ("markup.italic", TokenType::GenericEmph),
        ("punctuation", TokenType::Punctuation),
    ];
    static COMPILED: OnceLock<Vec<(Scope, TokenType)>> = OnceLock::new();
    let rules = COMPILED.get_or_init(|| RULES.iter().map(|(p, t)| (Scope::new(p).unwrap(), *t)).collect());
    for scope in stack.as_slice().iter().rev() {
        if let Some((_, t)) = rules.iter().find(|(p, _)| p.is_prefix_of(*scope)) {
            return *t;
        }
    }
    TokenType::Text
}

/// The token stream behind code-block highlighting: `None` means render the
/// code plain (unknown language, embedded SGR, or a parse failure). Shared
/// with the edit_file diff view.
pub(crate) fn highlight_token_types(code: &str, lang: &str) -> Option<Vec<(TokenType, String)>> {
    let plain = || None;
    // Lexers would split trusted SGR across tokens; its styling replaces highlighting.
    let Some(syntax) = find_syntax(lang) else {
        return plain();
    };
    if code.contains('\x1b') {
        return plain();
    }
    let ss = syntax_set();
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut raw: Vec<(TokenType, &str)> = Vec::new();
    for line in syntect::util::LinesWithEndings::from(code) {
        let Ok(ops) = state.parse_line(line, ss) else {
            return plain();
        };
        let mut pos = 0;
        for (at, op) in ops {
            if at > pos {
                raw.push((token_type(&stack), &line[pos..at]));
                pos = at;
            }
            if stack.apply(&op).is_err() {
                return plain();
            }
        }
        if pos < line.len() {
            raw.push((token_type(&stack), &line[pos..]));
        }
    }
    // chroma lexers emit whitespace between code tokens as Text, except
    // inside strings and comments; split it out so wrapping (which
    // breaks per token) matches.
    let mut split: Vec<(TokenType, &str)> = Vec::with_capacity(raw.len());
    for (t, text) in raw {
        let keeps_ws = t.category() == TokenType::Comment || t.sub_category() == TokenType::LiteralString;
        if keeps_ws {
            split.push((t, text));
            continue;
        }
        // Text and names: whitespace becomes Text and ASCII punctuation
        // Punctuation, as chroma's lexers tokenize them.
        let plainish = t == TokenType::Text || t.category() == TokenType::Name;
        let class = |c: char| -> TokenType {
            if c.is_whitespace() {
                TokenType::Text
            } else if plainish && c.is_ascii_punctuation() && c != '_' {
                TokenType::Punctuation
            } else {
                t
            }
        };
        let mut start = 0;
        let mut cur: Option<TokenType> = None;
        let mut url_end = 0;
        for (i, c) in text.char_indices() {
            if i < url_end {
                continue;
            }
            // Keep auto-link URLs in one piece so they stay detectable.
            let rest = &text[i..];
            let k = if rest.starts_with("https://") || rest.starts_with("http://") {
                url_end = i + find_url_end(rest).max(1);
                TokenType(i32::MIN)
            } else {
                class(c)
            };
            if cur.is_some_and(|w| w != k) || k == TokenType(i32::MIN) {
                if i > start {
                    split.push((cur.unwrap(), &text[start..i]));
                }
                start = i;
            }
            if k == TokenType(i32::MIN) {
                split.push((t, &text[i..url_end]));
                start = url_end;
                cur = None;
                continue;
            }
            cur = Some(k);
        }
        if let Some(k) = cur {
            if start < text.len() {
                split.push((k, &text[start..]));
            }
        }
    }
    // chroma.Coalesce: merge adjacent tokens of the same type.
    let mut merged: Vec<(TokenType, String)> = Vec::new();
    for (t, text) in split {
        if text.is_empty() {
            continue;
        }
        match merged.last_mut() {
            Some((lt, lv)) if *lt == t => lv.push_str(text),
            _ => merged.push((t, text.to_string())),
        }
    }
    Some(merged)
}


impl Parser<'_> {
    fn syntax_highlight(&self, code: &str, lang: &str) -> Vec<Token> {
        let key = (lang.to_string(), code.to_string());
        if let Some(tokens) = SYNTAX_CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
            return tokens.clone();
        }
        let tokens = self.do_syntax_highlight(code, lang);
        let mut guard = SYNTAX_CACHE.lock().unwrap();
        let map = guard.get_or_insert_with(HashMap::new);
        if map.len() >= SYNTAX_CACHE_SIZE {
            map.clear();
        }
        map.insert(key, tokens.clone());
        tokens
    }

    fn do_syntax_highlight(&self, code: &str, lang: &str) -> Vec<Token> {
        match highlight_token_types(code, lang) {
            None => vec![Token {
                text: code.to_string(),
                style: self.get_code_style(TokenType::None),
            }],
            Some(tokens) => tokens
                .into_iter()
                .map(|(t, text)| Token {
                    text,
                    style: self.get_code_style(t),
                })
                .collect(),
        }
    }

    fn get_code_style(&self, t: TokenType) -> AnsiStyle {
        if let Some(s) = STYLE_CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&t)) {
            return s.clone();
        }
        let lip = chroma_to_lipgloss(t, &self.styles.chroma_style).inherit(&self.styles.style_code_bg);
        let style = build_ansi_style(&lip);
        STYLE_CACHE
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(t, style.clone());
        style
    }

    pub(crate) fn render_code_block(&mut self, code: &str, lang: &str) {
        if code.is_empty() {
            self.out.push('\n');
            return;
        }
        let w = self.width as i64;
        self.render_code_block_with_indent(code, lang, "", w);
    }

    pub(crate) fn render_code_block_with_indent(&mut self, code: &str, lang: &str, indent: &str, available: i64) {
        if lang.trim().eq_ignore_ascii_case("mermaid") {
            if let Some(diagram) = mermaid::render(code, available.max(0) as usize) {
                for line in diagram.split('\n') {
                    self.out.push_str(indent);
                    self.styles.ansi_text.render_to(&mut self.out, line);
                    self.out.push('\n');
                }
                self.out.push('\n');
                return;
            }
        }

        let tokens = self.syntax_highlight(code, lang);
        let (pad_left, pad_right) = if available < 24 { (0i64, 0i64) } else { (2, 2) };
        let content_width = (available - pad_left - pad_right).max(1);
        let pad_left_str = spaces(pad_left as usize);
        let full_width_pad = spaces(available.max(0) as usize);
        let bg = self.styles.ansi_code_bg.clone();

        let top_line = self.out.matches('\n').count();
        self.out.push_str(indent);
        let icon_width = crate::ansi::string_width(CODE_BLOCK_COPY_ICON) as i64;
        let left_fill = (available - pad_right - icon_width).max(0);
        if !self.hide_copy_icon && available >= icon_width + pad_right {
            bg.render_to(&mut self.out, &spaces(left_fill as usize));
            self.styles.ansi_code_block_copy_icon.render_to(&mut self.out, CODE_BLOCK_COPY_ICON);
            if pad_right > 0 {
                bg.render_to(&mut self.out, &spaces(pad_right as usize));
            }
            self.code_blocks.push(CodeBlock {
                content: code.to_string(),
                line: top_line,
            });
        } else {
            bg.render_to(&mut self.out, &full_width_pad);
        }
        self.out.push('\n');

        let mut w = CodeWriter {
            out: &mut self.out,
            indent,
            bg: &bg,
            pad_left_str: &pad_left_str,
            pad_right,
            content_width,
            line: String::new(),
            line_width: 0,
            sgr: SgrState::default(),
        };
        for tok in &tokens {
            let text = tok.text.as_str();
            let mut start = 0;
            for (i, c) in text.bytes().enumerate() {
                if c == b'\n' {
                    if i > start {
                        let seg = expand_tabs(&text[start..i], w.line_width);
                        w.write_with_auto_links(&seg, &tok.style);
                    }
                    w.flush_line();
                    start = i + 1;
                }
            }
            if start < text.len() {
                let seg = expand_tabs(&text[start..], w.line_width);
                w.write_with_auto_links(&seg, &tok.style);
            }
        }
        if !w.line.is_empty() {
            w.flush_line();
        }
        self.out.push_str(indent);
        bg.render_to(&mut self.out, &full_width_pad);
        self.out.push('\n');
        self.out.push('\n');
    }
}

struct CodeWriter<'a> {
    out: &'a mut String,
    indent: &'a str,
    bg: &'a AnsiStyle,
    pad_left_str: &'a str,
    pad_right: i64,
    content_width: i64,
    line: String,
    line_width: i64,
    /// Styling embedded in the code, replayed on each wrapped part.
    sgr: SgrState,
}

impl CodeWriter<'_> {
    fn flush_line(&mut self) {
        self.out.push_str(self.indent);
        self.bg.render_to(self.out, self.pad_left_str);
        self.out.push_str(&self.line);
        let pad = self.content_width - self.line_width + self.pad_right;
        if pad > 0 {
            self.bg.render_to(self.out, &spaces(pad as usize));
        }
        self.out.push('\n');
        self.line.clear();
        self.line_width = 0;
    }

    fn styled(&mut self, style: &AnsiStyle, text: &str) {
        self.sgr.render_styled(&mut self.line, style, text);
    }

    /// Wraps at whitespace when possible, falling back to character breaks.
    fn write_segment_wrapped(&mut self, mut segment: &str, style: &AnsiStyle) {
        while !segment.is_empty() {
            let mut remaining = self.content_width - self.line_width;
            if remaining <= 0 {
                self.flush_line();
                remaining = self.content_width;
            }
            let b = segment.as_bytes();
            let mut last_space: Option<(usize, usize, i64)> = None;
            let mut pos = 0;
            let mut width = 0i64;
            let mut exceeded = false;
            while pos < b.len() {
                if b[pos] == 0x1b {
                    pos = scan_ansi_sequence(segment, pos).0;
                    continue;
                }
                let c = segment[pos..].chars().next().unwrap();
                let rw = rune_width(c) as i64;
                if width + rw > remaining {
                    exceeded = true;
                    break;
                }
                if c == ' ' || c == '\t' {
                    last_space = Some((pos, pos + c.len_utf8(), width + rw));
                }
                width += rw;
                pos += c.len_utf8();
            }
            if !exceeded {
                self.styled(style, segment);
                self.line_width += width;
                return;
            }
            if let Some((space_pos, space_end, space_width)) = last_space {
                self.styled(style, &segment[..space_pos + 1]);
                self.line_width += space_width;
                segment = &segment[space_end..];
                self.flush_line();
            } else if self.line_width > 0 {
                self.flush_line();
            } else if width > 0 {
                self.styled(style, &segment[..pos]);
                self.line_width += width;
                segment = &segment[pos..];
                self.flush_line();
            } else {
                // Nothing visible fits: write the next rune with the zero-width
                // bytes around it so no row holds only escapes.
                let c = segment[pos..].chars().next().unwrap();
                let mut end = pos + c.len_utf8();
                while end < b.len() && b[end] == 0x1b {
                    end = scan_ansi_sequence(segment, end).0;
                }
                self.styled(style, &segment[..end]);
                self.line_width += rune_width(c) as i64;
                segment = &segment[end..];
                self.flush_line();
            }
        }
    }

    /// Wraps URLs in OSC 8 so they are clickable; `finalize_output` keeps
    /// the hyperlink open across wrapped lines.
    fn write_with_auto_links(&mut self, mut segment: &str, style: &AnsiStyle) {
        while !segment.is_empty() {
            let Some(idx) = find_first_url(segment) else {
                self.write_segment_wrapped(segment, style);
                return;
            };
            if idx > 0 {
                self.write_segment_wrapped(&segment[..idx], style);
            }
            let url_len = find_url_end(&segment[idx..]);
            let url = &segment[idx..idx + url_len];
            write_hyperlink_start(&mut self.line, url);
            self.write_segment_wrapped(url, style);
            write_hyperlink_end(&mut self.line);
            segment = &segment[idx + url_len..];
        }
    }
}

pub(crate) fn chroma_to_lipgloss(t: TokenType, style: &chroma::Style) -> Style {
    let entry = style.get(t);
    let mut s = lipgloss::new_style();
    if let Some((r, g, b)) = entry.colour {
        s = s.foreground(color(&format!("#{r:02x}{g:02x}{b:02x}")));
    }
    if entry.bold == Trilean::Yes {
        s = s.bold(true);
    }
    if entry.italic == Trilean::Yes {
        s = s.italic(true);
    }
    if entry.underline == Trilean::Yes {
        s = s.underline(true);
    }
    s
}

/// Replaces tabs with spaces based on the current column.
pub(crate) fn expand_tabs(s: &str, current_width: i64) -> String {
    if !s.contains('\t') {
        return s.to_string();
    }
    let mut result = String::with_capacity(s.len() + 8);
    let mut width = current_width;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            0x1b => {
                let end = scan_ansi_sequence(s, i).0;
                result.push_str(&s[i..end]);
                i = end;
            }
            b'\t' => {
                let n = 4 - width.rem_euclid(4);
                result.push_str(&spaces(n as usize));
                width += n;
                i += 1;
            }
            _ => {
                let c = s[i..].chars().next().unwrap();
                result.push(c);
                width += rune_width(c) as i64;
                i += c.len_utf8();
            }
        }
    }
    result
}

const OSC8_CLOSE: &str = "\x1b]8;;\x07";

/// Reports whether a complete OSC sequence opens (non-empty URI) or closes
/// (empty URI) an OSC 8 hyperlink.
pub(crate) fn classify_osc8(seq: &str) -> (bool, bool) {
    let b = seq.as_bytes();
    if b.len() < 6 || !seq.starts_with("\x1b]8;") {
        return (false, false);
    }
    let Some(semi) = seq[4..].find(';') else {
        return (false, false);
    };
    let uri_start = 4 + semi + 1;
    let term = if seq.ends_with('\x07') {
        1
    } else if seq.ends_with("\x1b\\") {
        2
    } else {
        return (false, false);
    };
    if uri_start + term > b.len() {
        return (false, false);
    }
    if b.len() - uri_start - term == 0 {
        return (false, true);
    }
    (true, false)
}

/// Closes/reopens OSC 8 links around each newline and pads every line to `width`.
pub(crate) fn finalize_output(s: &str, width: usize) -> String {
    if s.is_empty() {
        return String::new();
    }
    let need_pad = width > 0;
    let need_link = s.contains("\x1b]8;");
    if !need_pad && !need_link {
        return s.to_string();
    }
    let mut buf = String::with_capacity(s.len() + 64);
    let mut active_open = String::new();
    let mut line_width = 0;
    let b = s.as_bytes();
    let n = b.len();
    let mut i = 0;
    let flush = |buf: &mut String, active: &str, lw: usize| {
        if !active.is_empty() {
            buf.push_str(OSC8_CLOSE);
        }
        if need_pad && lw < width {
            buf.push_str(&spaces(width - lw));
        }
        buf.push('\n');
        if !active.is_empty() {
            buf.push_str(active);
        }
    };
    while i < n {
        let c = b[i];
        if c == b'\n' {
            flush(&mut buf, &active_open, line_width);
            line_width = 0;
            i += 1;
            continue;
        }
        if c == 0x1b {
            let (end, kind) = scan_ansi_sequence(s, i);
            if kind == 0 {
                buf.push('\x1b');
                i = end;
                continue;
            }
            let seq = &s[i..end];
            buf.push_str(seq);
            if kind == b']' {
                match classify_osc8(seq) {
                    (true, _) => active_open = seq.to_string(),
                    (_, true) => active_open.clear(),
                    _ => {}
                }
            }
            i = end;
            continue;
        }
        if c < 0x80 {
            let start = i;
            while i < n && b[i] != 0x1b && b[i] != b'\n' && b[i] < 0x80 {
                i += 1;
            }
            buf.push_str(&s[start..i]);
            line_width += i - start;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        buf.push(ch);
        line_width += rune_width(ch);
        i += ch.len_utf8();
    }
    if need_pad && line_width < width {
        buf.push_str(&spaces(width - line_width));
    }
    buf
}
