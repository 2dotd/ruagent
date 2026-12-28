//! Port of `pkg/leantui/ui/writefile.go`: streaming `write_file` tool preview
//! with syntax highlighting.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use ruagent_tools::builtin::filesystem::types::WriteFileArgs;
use ruagent_tui::animation::Runtime;
use ruagent_tui::chroma::{Style as ChromaStyle, TokenType, Trilean};
use ruagent_tui::components::spinner::{Mode as SpinnerMode, Spinner};
use ruagent_tui::components::toolcommon::{parse_args, render_tool as render_tool_header};
use ruagent_tui::lipgloss::{self, new_style, Color};
use ruagent_tui::service::SessionStateReader;
use ruagent_tui::styles;
use ruagent_tui::types::{Message, ToolStatus};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use super::text::wrap_ansi;
use super::tool::ToolView;

impl ToolView {
    pub(crate) fn render_write_file(
        &mut self,
        msg: &Message,
        ar: Arc<Runtime>,
        state: &dyn SessionStateReader,
        width: usize,
    ) -> String {
        if let Ok(args) = parse_write_file_args(&msg.tool_call.function.arguments) {
            self.write_args = args;
        }
        let cur_styles = styles::current();
        let mut s = Spinner::new(
            ar,
            SpinnerMode::SpinnerOnly,
            cur_styles.spinner_dots_accent_style.clone(),
        );
        let header = render_tool_header(
            msg,
            &mut s,
            &self.write_args.path,
            "",
            width as isize,
            state.hide_tool_results(),
        );
        if state.hide_tool_results() {
            return header;
        }
        if msg.tool_status == ToolStatus::Error {
            return format!(
                "{header}\n{}",
                cur_styles.tool_error_message_style.render(&msg.content)
            );
        }
        let content = self.write_args.content.replace("\r\n", "\n");
        if content.is_empty() {
            return header;
        }
        let mut lines = highlight_file_lines(&content, &self.write_args.path);
        if !self.full_file_preview && lines.len() > 10 {
            let tail = lines[lines.len() - 10..].to_vec();
            lines = Vec::with_capacity(11);
            lines.push("…".to_string());
            lines.extend(tail);
        }
        let available_width = width
            .saturating_sub(cur_styles.tool_call_result.get_horizontal_frame_size())
            .max(1);
        let preview = wrap_ansi(&lines.join("\n"), available_width).join("\n");
        format!("{header}\n{}", cur_styles.tool_call_result.render(&preview))
    }
}

fn parse_write_file_args(raw: &str) -> Result<WriteFileArgs, serde_json::Error> {
    match parse_args::<WriteFileArgs>(raw) {
        Ok(args) => Ok(args),
        Err(err) => {
            // A streaming fragment may stop inside an escape sequence, including a Unicode escape.
            let bytes = raw.as_bytes();
            let mut in_string = false;
            let mut escaped = false;
            let mut escape_start = 0usize;
            for (i, &c) in bytes.iter().enumerate() {
                if escaped {
                    escaped = false;
                    if c == b'u' && bytes.len() - i < 5 {
                        return parse_args::<WriteFileArgs>(&raw[..escape_start]);
                    }
                    continue;
                }
                if c == b'\\' && in_string {
                    escaped = true;
                    escape_start = i;
                } else if c == b'"' {
                    in_string = !in_string;
                }
            }
            if escaped {
                return parse_args::<WriteFileArgs>(&raw[..escape_start]);
            }
            Err(err)
        }
    }
}

pub(crate) fn highlight_file_lines(content: &str, path: &str) -> Vec<String> {
    let content = content.strip_suffix('\n').unwrap_or(content);
    let ss = syntax_set();
    let Some(syntax) = find_syntax_for_path(ss, path) else {
        return content.split('\n').map(str::to_string).collect();
    };

    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut raw_tokens: Vec<(TokenType, &str)> = Vec::new();
    for line in content.split_inclusive('\n') {
        let Ok(ops) = state.parse_line(line, ss) else {
            return content.split('\n').map(str::to_string).collect();
        };
        let mut pos = 0usize;
        for (offset, op) in ops {
            if offset > pos {
                raw_tokens.push((token_type(&stack), &line[pos..offset]));
                pos = offset;
            }
            let _ = stack.apply(&op);
        }
        if pos < line.len() {
            raw_tokens.push((token_type(&stack), &line[pos..]));
        }
    }

    let mut merged: Vec<(TokenType, String)> = Vec::new();
    for (t, text) in raw_tokens {
        if text.is_empty() {
            continue;
        }
        match merged.last_mut() {
            Some((lt, lv)) if *lt == t => lv.push_str(text),
            _ => merged.push((t, text.to_string())),
        }
    }

    let theme = styles::chroma_style();
    let mut highlighted = String::new();
    for (t, text) in merged {
        let entry = theme.get(t);
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                highlighted.push('\n');
            }
            render_ansi_token(&mut highlighted, &entry, line);
        }
    }
    let lines: Vec<String> = highlighted.split('\n').map(str::to_string).collect();
    let max_lines = content.matches('\n').count() + 1;
    lines.into_iter().take(max_lines).collect()
}

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn find_syntax_for_path<'a>(ss: &'a SyntaxSet, path: &str) -> Option<&'a SyntaxReference> {
    let p = Path::new(path);
    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
        if let Some(s) = ss.find_syntax_by_extension(ext) {
            if s.name != "Plain Text" {
                return Some(s);
            }
        }
    }
    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
        if let Some(s) = ss.find_syntax_by_extension(name) {
            if s.name != "Plain Text" {
                return Some(s);
            }
        }
        if let Some(s) = ss.find_syntax_by_token(&name.to_lowercase()) {
            if s.name != "Plain Text" {
                return Some(s);
            }
        }
        if name.eq_ignore_ascii_case("Dockerfile") {
            return ss.find_syntax_by_extension("sh");
        }
    }
    None
}

fn token_type(stack: &ScopeStack) -> TokenType {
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
        ("entity.name.function", TokenType::NameFunction),
        ("entity.name.class", TokenType::NameClass),
        ("entity.name.tag", TokenType::NameTag),
        ("entity.other.attribute-name", TokenType::NameAttribute),
        ("support.function", TokenType::NameBuiltin),
        ("variable.language", TokenType::NameBuiltinPseudo),
        ("variable.parameter", TokenType::NameVariable),
        ("variable", TokenType::NameVariable),
        ("punctuation", TokenType::Punctuation),
    ];
    for scope in stack.as_slice().iter().rev() {
        for (prefix, tt) in RULES {
            if Scope::new(prefix).is_ok_and(|p| p.is_prefix_of(*scope)) {
                return *tt;
            }
        }
    }
    TokenType::Text
}

fn render_ansi_token(out: &mut String, entry: &ruagent_tui::chroma::StyleEntry, text: &str) {
    if text.is_empty() {
        return;
    }
    let mut codes: Vec<String> = Vec::new();
    if entry.bold == Trilean::Yes {
        codes.push("1".to_string());
    }
    if entry.italic == Trilean::Yes {
        codes.push("3".to_string());
    }
    if entry.underline == Trilean::Yes {
        codes.push("4".to_string());
    }
    if let Some((r, g, b)) = entry.colour {
        codes.push(format!("38;2;{r};{g};{b}"));
    }
    if codes.is_empty() {
        out.push_str(text);
    } else {
        out.push_str("\x1b[");
        out.push_str(&codes.join(";"));
        out.push('m');
        out.push_str(text);
        out.push_str("\x1b[0m");
    }
}

#[allow(dead_code)]
fn chroma_to_lipgloss(t: TokenType, theme: &ChromaStyle) -> lipgloss::Style {
    let entry = theme.get(t);
    let mut style = new_style()
        .bold(entry.bold == Trilean::Yes)
        .italic(entry.italic == Trilean::Yes)
        .underline(entry.underline == Trilean::Yes);
    if let Some((r, g, b)) = entry.colour {
        style = style.foreground(Color::Rgb(r, g, b));
    }
    style
}

#[cfg(test)]
mod tests {
    use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
    use ruagent_tui::ansi::strip;
    use serde_json::json;

    use super::*;
    use crate::ui::text::display_width;
    use crate::ui::tool::render_tool_with_state;

    // TestHighlightFileLines
    #[test]
    fn highlight_file_lines_cases() {
        for (path, content, colored) in [
            (
                "main.go",
                "package main\n\nfunc main() {\n\tprintln(\"hello\")\n}",
                true,
            ),
            ("script.py", "def greet():\n    return \"hello\"", true),
            ("config.json", "{\"enabled\": true}", true),
            ("Dockerfile", "FROM alpine\nRUN echo hello", true),
            ("partial.go", "package main\nvar text = \"incomplete", true),
            ("file.unknown-extension", "plain text\n  stays plain", false),
            ("empty.go", "", false),
        ] {
            let highlighted = highlight_file_lines(content, path).join("\n");
            assert_eq!(strip(&highlighted), content, "path {path}");
            assert_eq!(highlighted.contains("\x1b["), colored, "path {path}");
        }
    }

    // TestWriteFileHighlightedTailPreservesMultilineContext
    #[test]
    fn write_file_highlighted_tail_preserves_multiline_context() {
        let content = format!("package main\n/*\n{}*/", "comment line\n".repeat(12));
        let raw = json!({"path": "main.go", "content": content}).to_string();
        let mut view = ToolView::new(
            "root",
            ToolCall {
                function: FunctionCall {
                    name: "write_file".to_string(),
                    arguments: raw,
                },
                ..Default::default()
            },
            Tool {
                name: "write_file".to_string(),
                ..Default::default()
            },
            ToolStatus::Pending,
        );
        let highlighted = highlight_file_lines(&content, "main.go").join("\n");
        let rendered = render_tool_with_state(&mut view, 80, Default::default(), None).join("\n");
        let entry = styles::chroma_style().get(TokenType::Comment);
        let mut colored_comment = String::new();
        render_ansi_token(&mut colored_comment, &entry, "comment line");
        assert!(highlighted.contains(&colored_comment));
        assert_eq!(strip(&rendered).matches("comment line").count(), 9);
        assert!(!strip(&rendered).contains("package main"));
    }

    // TestWriteFileHighlightedPreviewWraps
    #[test]
    fn write_file_highlighted_preview_wraps() {
        let raw = json!({
            "path": "main.go",
            "content": "package main\nvar message = \"a long string that wraps across several rows\""
        })
        .to_string();
        let mut view = ToolView::new(
            "root",
            ToolCall {
                function: FunctionCall {
                    name: "write_file".to_string(),
                    arguments: raw,
                },
                ..Default::default()
            },
            Tool {
                name: "write_file".to_string(),
                ..Default::default()
            },
            ToolStatus::Pending,
        );
        let lines = render_tool_with_state(&mut view, 24, Default::default(), None);
        for line in &lines {
            assert!(display_width(line) <= 24);
            assert!(!strip(line).contains('\x1b'));
        }
        assert!(strip(&lines.join("\n")).contains("package main"));
    }
}
