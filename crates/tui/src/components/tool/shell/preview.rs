//! Port of `pkg/tui/components/tool/shell` (`preview.go`): recognizes
//! script-shaped shell commands (heredocs and `-c`/`-e`/`--eval` inline
//! scripts), syntax-highlights them and hard-wraps the result into the
//! tool-call-result box.
//!
//! Deviations (ledgered in docs/port/tui.md):
//! - Highlighting uses syntect (Sublime syntaxes) with the same
//!   scope→chroma-token mapping the markdown code block uses, instead of
//!   chroma lexers (the tree-wide precedent in
//!   `components/markdown/codeblock.rs`). The mapping table is duplicated
//!   here because `markdown/` is outside this wave's file scope; every
//!   interpreter language (python, javascript, bash, ruby, perl) resolves
//!   in syntect's default set.
//! - Go's `lipgloss.NewStyle().TabWidth(-1)` has no Rust counterpart;
//!   token styling goes through `markdown::build_ansi_style`, whose
//!   prefix/suffix wrap preserves tabs exactly like TabWidth(-1)
//!   (`command_preview` expands tabs to four spaces afterwards, as Go
//!   does). Caveat: lipgloss renders underlined text unstyled (the
//!   NUL-marker extraction), so chroma entries with underline render as
//!   color-only — chroma themes rarely set it.
//! - `hardwrap` is a port of the `x/ansi` shim in
//!   `crates/leantui/src/shims/ansi.rs` (itself a port of `x/ansi`
//!   `wrap.go`): `tui` cannot depend on `leantui`, so the shell module
//!   carries its own copy.

use std::sync::OnceLock;

use regex::Regex;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use crate::chroma::{self, TokenType, Trilean};
use crate::lipgloss::{self, color, Style};
use crate::styles;

/// Go's `heredocWrapper`. Deviation: Go's `\w` is ASCII-only
/// (`[0-9A-Za-z_]`); the explicit class keeps the Rust regex crate from
/// matching non-ASCII word characters.
fn heredoc_wrapper() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^([0-9A-Za-z_/.-]+)(?:[ \t]+-[0-9A-Za-z_-]*)*[ \t]*<<(-?)[ \t]*(?:'([0-9A-Za-z_]+)'|"([0-9A-Za-z_]+)"|([0-9A-Za-z_]+))[ \t]*\n"#,
        )
        .expect("heredoc regex compiles")
    })
}

/// Go's `inlineWrapper` (same ASCII `\w` note as above).
fn inline_wrapper() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"^([0-9A-Za-z_/.-]+)[ \t]+(-c|-e|--eval)[ \t]+(['"])"#)
            .expect("inline regex compiles")
    })
}

/// Go's `scriptRange`: identifies source without removing shell quotes or
/// trailing commands. Returns the source span, its language and whether
/// a script was recognized.
pub(crate) fn script_range(command: &str) -> (usize, usize, String, bool) {
    if let Some(caps) = heredoc_wrapper().captures(command) {
        let whole = caps.get(0).expect("full match");
        let executable = caps.get(1).expect("group 1");
        let language = interpreter_language(&command[executable.start()..executable.end()]);
        if language.is_empty() {
            return (0, 0, String::new(), false);
        }
        let mut delimiter = String::new();
        for group in 3..=5 {
            if let Some(g) = caps.get(group) {
                delimiter = command[g.start()..g.end()].to_string();
            }
        }
        // Go's `start = match[1]`: the full match ends right after the
        // heredoc header newline, i.e. at the first script-body line.
        let start = whole.end();
        let mut end = start;
        let strip_tabs = command[caps.get(2).expect("group 2").range()] == *"-";
        for line in command[start..].split('\n') {
            let candidate = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if candidate == delimiter {
                return (start, end, language, true);
            }
            end += line.len() + 1;
        }
        // Streaming arguments may not contain the closing delimiter yet.
        return (start, command.len(), language, true);
    }
    if let Some(caps) = inline_wrapper().captures(command) {
        let whole = caps.get(0).expect("full match");
        let executable = caps.get(1).expect("group 1");
        let language = interpreter_language(&command[executable.start()..executable.end()]);
        let flag = &command[caps.get(2).expect("group 2 flag").range()];
        if language.is_empty() || !interpreter_flag(&language, flag) {
            return (0, 0, String::new(), false);
        }
        // Go reads the quote as a single byte; the group is one of ' or ".
        let quote = command[caps.get(3).expect("group 3 quote").range()].as_bytes()[0];
        let start = whole.end();
        let bytes = command.as_bytes();
        let mut i = start;
        while i < bytes.len() {
            if quote == b'"' && bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == quote {
                // Concatenated shell words are not a single quoted script.
                if i + 1 < bytes.len() && !" \t\n;|&".contains(bytes[i + 1] as char) {
                    return (0, 0, String::new(), false);
                }
                return (start, i, language, true);
            }
            i += 1;
        }
    }
    (0, 0, String::new(), false)
}

/// Go's `interpreterLanguage` (Go's `path.Base` on the executable).
fn interpreter_language(executable: &str) -> String {
    let name = executable.rsplit('/').next().unwrap_or(executable);
    match name {
        "python" | "python2" | "python3" => "python".to_string(),
        "node" | "nodejs" => "javascript".to_string(),
        "ruby" | "perl" => name.to_string(),
        "sh" | "bash" | "zsh" => "bash".to_string(),
        _ => String::new(),
    }
}

/// Go's `interpreterFlag`.
fn interpreter_flag(language: &str, flag: &str) -> bool {
    match language {
        "python" | "bash" => flag == "-c",
        "javascript" => flag == "-e" || flag == "--eval",
        _ => flag == "-e",
    }
}

/// Go's `highlightSource`: tokenize `source` with the lexer for
/// `language` and render every coalesced token with the theme's chroma
/// style. Unknown language or lexer failure returns the source unchanged.
pub(crate) fn highlight_source(source: &str, language: &str) -> String {
    if source.is_empty() {
        return String::new();
    }
    let Some(syntax) = find_syntax(language) else {
        return source.to_string();
    };
    let ss = syntax_set();
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut raw: Vec<(TokenType, &str)> = Vec::new();
    for line in syntect::util::LinesWithEndings::from(source) {
        let Ok(ops) = state.parse_line(line, ss) else {
            return source.to_string();
        };
        let mut pos = 0;
        for (at, op) in ops {
            if at > pos {
                raw.push((token_type(&stack), &line[pos..at]));
                pos = at;
            }
            if stack.apply(&op).is_err() {
                return source.to_string();
            }
        }
        if pos < line.len() {
            raw.push((token_type(&stack), &line[pos..]));
        }
    }

    // chroma.Coalesce: merge adjacent tokens of the same type.
    let mut merged: Vec<(TokenType, String)> = Vec::new();
    for (t, text) in raw {
        if text.is_empty() {
            continue;
        }
        match merged.last_mut() {
            Some((lt, lv)) if *lt == t => lv.push_str(text),
            _ => merged.push((t, text.to_string())),
        }
    }

    let chroma_style = styles::chroma_style();
    let mut result = String::new();
    for (t, text) in merged {
        // TabWidth(-1) equivalent: prefix/suffix wrapping leaves the
        // token text (tabs included) untouched.
        let ansi =
            crate::components::markdown::build_ansi_style(&chroma_to_lipgloss(t, &chroma_style));
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                result.push('\n');
            }
            ansi.render_to(&mut result, line);
        }
    }
    result
}

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// Syntect resolution for the interpreter languages; mirrors
/// `markdown/codeblock.rs`'s `find_syntax` (minus the fence aliases, the
/// languages here are already canonical).
fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
    if lang.is_empty() {
        return None;
    }
    let ss = syntax_set();
    let lower = lang.to_lowercase();
    ss.find_syntax_by_token(&lower)
        .or_else(|| ss.find_syntax_by_extension(&lower))
        .filter(|s| s.name != "Plain Text")
}

/// Duplicated from `markdown/codeblock.rs`'s private `token_type` (same
/// RULES table); kept local because `markdown/` is outside this wave's
/// file scope.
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
    let rules = COMPILED.get_or_init(|| {
        RULES
            .iter()
            .map(|(p, t)| (Scope::new(p).unwrap(), *t))
            .collect()
    });
    for scope in stack.as_slice().iter().rev() {
        if let Some((_, t)) = rules.iter().find(|(p, _)| p.is_prefix_of(*scope)) {
            return *t;
        }
    }
    TokenType::Text
}

/// Duplicated from `markdown/codeblock.rs`'s private `chroma_to_lipgloss`.
fn chroma_to_lipgloss(t: TokenType, style: &chroma::Style) -> Style {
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

/// Go's `commandPreview`: syntax-highlighted, hard-wrapped command
/// preview inside the tool-call-result box.
pub(crate) fn command_preview(command: &str, width: isize) -> (String, bool) {
    let (start, end, language, recognized) = script_range(command);
    if !recognized && !command.contains('\n') {
        return (String::new(), false);
    }
    let highlighted = if recognized {
        let mut highlighted = highlight_source(&command[..start], "bash");
        highlighted.push_str(&highlight_source(&command[start..end], &language));
        highlighted.push_str(&highlight_source(&command[end..], "bash"));
        highlighted
    } else {
        highlight_source(command, "bash")
    };
    let available_width = std::cmp::max(
        width
            - styles::current()
                .tool_call_result
                .get_horizontal_frame_size() as isize,
        1,
    );
    let highlighted = highlighted.replace('\t', "    ");
    let preview = styles::current().tool_call_result.render(&hardwrap(
        &highlighted,
        available_width as usize,
        true,
    ));
    (preview, true)
}

// ---------------------------------------------------------------------------
// `x/ansi` hardwrap — port of the `crates/leantui/src/shims/ansi.rs` shim
// (`tui` cannot depend on `leantui`), itself a port of `x/ansi@v0.12.0`
// `wrap.go` with `GraphemeWidth`.

/// `unicode.IsSpace` as Go's `x/ansi` hardwrap uses it (the Go unicode
/// table, not Rust's broader `char::is_whitespace`).
fn is_space_go(r: char) -> bool {
    matches!(
        r,
        ' ' | '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}' | '\u{00A0}'
    )
}

/// Length in bytes of the escape sequence starting at `b[i]` (which must be
/// `0x1b`), or `None` when `b[i]` is not an escape. Unterminated sequences
/// consume the rest of the input.
fn skip_escape(b: &[u8], i: usize) -> Option<usize> {
    debug_assert_eq!(b.get(i), Some(&0x1b));
    let Some(&kind) = b.get(i + 1) else {
        return Some(1); // lone ESC
    };
    match kind {
        b'[' => {
            // CSI: parameter/intermediate bytes, then a final byte 0x40-0x7e.
            let mut j = i + 2;
            while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
                j += 1;
            }
            Some(if j >= b.len() { b.len() - i } else { j + 1 - i })
        }
        b']' => {
            // OSC: terminated by BEL or ST (ESC \).
            let mut j = i + 2;
            while j < b.len() {
                if b[j] == 0x07 {
                    return Some(j + 1 - i);
                }
                if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
                    return Some(j + 2 - i);
                }
                j += 1;
            }
            Some(b.len() - i)
        }
        b'P' | b'X' | b'^' | b'_' => {
            // DCS/SOS/PM/APC: terminated by ST (ESC \).
            let mut j = i + 2;
            while j + 1 < b.len() {
                if b[j] == 0x1b && b[j + 1] == b'\\' {
                    return Some(j + 2 - i);
                }
                j += 1;
            }
            Some(b.len() - i)
        }
        // Charset designators and other intermediate-byte escapes take one
        // following byte.
        0x20..=0x2f => {
            if i + 2 < b.len() {
                Some(3)
            } else {
                Some(b.len() - i)
            }
        }
        _ => Some(2),
    }
}

/// `ansi.Hardwrap(s, limit, preserveSpace)`: wraps to `limit` cells breaking
/// word boundaries, preserving ANSI escape codes and wide characters.
/// Newlines in the input start new rows.
pub(crate) fn hardwrap(s: &str, limit: usize, preserve_space: bool) -> String {
    if limit < 1 {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut cur_width = 0usize;
    let mut force_newline = false;
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            // Escape sequences pass through without consuming width.
            let n = skip_escape(b, i).unwrap_or(1);
            out.push_str(&s[i..i + n]);
            i += n;
            continue;
        }
        if b[i] >= 0x80 {
            let (cluster, width) = crate::ansi::first_grapheme_cluster(&s[i..]);
            if cur_width + width > limit {
                out.push('\n');
                cur_width = 0;
            }
            if !preserve_space && cur_width == 0 && cluster.len() <= 4 {
                if let Some(r) = cluster.chars().next() {
                    if is_space_go(r) {
                        i += cluster.len();
                        continue;
                    }
                }
            }
            out.push_str(cluster);
            cur_width += width;
            i += cluster.len();
            continue;
        }
        // ASCII control and print bytes.
        if b[i] == b'\n' {
            out.push('\n');
            cur_width = 0;
            force_newline = false;
            i += 1;
            continue;
        }
        if cur_width + 1 > limit {
            out.push('\n');
            cur_width = 0;
            force_newline = true;
        }
        // Skip spaces at the beginning of a line.
        if cur_width == 0 {
            if !preserve_space && force_newline && is_space_go(b[i] as char) {
                i += 1;
                continue;
            }
            force_newline = false;
        }
        out.push(b[i] as char);
        if (0x20..0x7f).contains(&b[i]) {
            cur_width += 1;
        }
        i += 1;
    }
    out
}
