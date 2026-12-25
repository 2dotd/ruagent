//! Port of `pkg/rag/treesitter`. Despite its name the Go package parses Go
//! source with `go/parser`; this port uses `tree-sitter-go` and maps
//! `function_declaration` / `method_declaration` to `*ast.FuncDecl`, the
//! other top-level declarations to `ast.Decl`, and every `comment` node to
//! `ast.File.Comments`. Byte offsets and physical line numbers follow the
//! same rules as the Go code (see docs/port/rag.md, Deviations).

use std::collections::BTreeMap;

use tree_sitter::{Node, Parser};

use crate::chunk::{Chunk, DocumentProcessor, TextDocumentProcessor};
use crate::errors::Result;

/// AST-aware processor for `.go` files; other files use text chunking.
pub struct GoDocumentProcessor {
    chunk_size: usize,
    chunk_overlap: i64,
    text_fallback: TextDocumentProcessor,
}

/// Go `treesitter.NewDocumentProcessor`.
pub fn new_document_processor(chunk_size: i64, chunk_overlap: i64, respect_word_boundaries: bool) -> GoDocumentProcessor {
    GoDocumentProcessor {
        chunk_size: chunk_size.max(0) as usize,
        chunk_overlap,
        text_fallback: TextDocumentProcessor::new(chunk_size, chunk_overlap, respect_word_boundaries),
    }
}

struct ParsedFunction {
    is_method: bool,
    name: String,
    recv: Option<(usize, usize)>,
    start_byte: usize,
    func_start: usize,
    func_end: usize,
    start_line: usize,
    end_line: usize,
}

#[derive(Default)]
struct FunctionMetadata {
    name: String,
    kind: String,
    receiver: String,
    signature: String,
    doc: String,
    package: String,
    start_line: usize,
    end_line: usize,
}

impl DocumentProcessor for GoDocumentProcessor {
    fn process(&self, path: &str, content: &[u8]) -> Result<Vec<Chunk>> {
        tracing::debug!(path, content_size = content.len(), chunk_size = self.chunk_size,
            chunk_overlap = self.chunk_overlap, "[TreeSitter] Starting to process file");
        let ext = std::path::Path::new(path)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if ext != "go" {
            return self.text_fallback.process(path, content);
        }
        let Ok(text) = std::str::from_utf8(content) else {
            return self.text_fallback.process(path, content);
        };
        let mut parser = Parser::new();
        if parser.set_language(&tree_sitter_go::LANGUAGE.into()).is_err() {
            return self.text_fallback.process(path, content);
        }
        let Some(tree) = parser.parse(content, None) else {
            return self.text_fallback.process(path, content);
        };
        let root = tree.root_node();
        if root.has_error() {
            tracing::debug!(path, "[TreeSitter] Parsing failed, falling back to text chunking");
            return self.text_fallback.process(path, content);
        }
        let (package_node_end, mut package_name) = package_clause(root, content);
        let funcs = extract_go_functions(root, content, package_node_end);
        if funcs.is_empty() {
            return self.text_fallback.process(path, content);
        }
        if package_name.is_empty() {
            package_name = scan_package_name(content);
        }

        let mut out = Vec::new();
        let mut index = 0;
        let mut buf = String::new();
        let mut current_len = 0;
        let mut chunk_functions: Vec<FunctionMetadata> = Vec::new();

        let flush = |buf: &mut String,
                         current_len: &mut usize,
                         chunk_functions: &mut Vec<FunctionMetadata>,
                         out: &mut Vec<Chunk>,
                         index: &mut usize| {
            if buf.is_empty() {
                return;
            }
            let c = buf.trim().to_string();
            if c.is_empty() {
                buf.clear();
                *current_len = 0;
                return;
            }
            out.push(Chunk {
                index: *index,
                content: c,
                metadata: build_chunk_metadata(chunk_functions),
            });
            *index += 1;
            buf.clear();
            *current_len = 0;
            chunk_functions.clear();
        };

        for f in &funcs {
            if f.func_end <= f.start_byte || f.func_end > text.len() {
                continue;
            }
            let fn_text = text[f.start_byte..f.func_end].trim();
            if fn_text.is_empty() {
                continue;
            }
            let fn_len = fn_text.chars().count();
            let doc_text = if f.start_byte < f.func_start && f.func_start <= content.len() {
                &text[f.start_byte..f.func_start]
            } else {
                ""
            };
            if self.chunk_size > 0 && fn_len > self.chunk_size {
                flush(&mut buf, &mut current_len, &mut chunk_functions, &mut out, &mut index);
                let meta = build_function_metadata(f, text, &package_name, doc_text);
                out.push(Chunk {
                    index,
                    content: fn_text.to_string(),
                    metadata: build_chunk_metadata(&[meta]),
                });
                index += 1;
                continue;
            }
            if self.chunk_size > 0 && current_len > 0 && current_len + fn_len > self.chunk_size {
                flush(&mut buf, &mut current_len, &mut chunk_functions, &mut out, &mut index);
            }
            if !buf.is_empty() {
                buf.push_str("\n\n");
            }
            buf.push_str(fn_text);
            current_len += fn_len;
            chunk_functions.push(build_function_metadata(f, text, &package_name, doc_text));
        }
        flush(&mut buf, &mut current_len, &mut chunk_functions, &mut out, &mut index);

        if out.is_empty() {
            return self.text_fallback.process(path, content);
        }
        Ok(out)
    }
}

fn package_clause(root: Node<'_>, content: &[u8]) -> (usize, String) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() == "package_clause" {
            let mut c2 = child.walk();
            for n in child.children(&mut c2) {
                if n.kind() == "package_identifier" {
                    let name = n.utf8_text(content).unwrap_or_default().to_string();
                    return (n.end_byte(), name);
                }
            }
            return (child.end_byte(), String::new());
        }
    }
    (0, String::new())
}

fn collect_comments(node: Node<'_>, out: &mut Vec<usize>) {
    if node.kind() == "comment" {
        out.push(node.start_byte());
        return;
    }
    let mut cursor = node.walk();
    for c in node.children(&mut cursor) {
        collect_comments(c, out);
    }
}

fn line_of(content: &[u8], offset: usize) -> usize {
    content[..offset.min(content.len())]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

fn extract_go_functions(root: Node<'_>, content: &[u8], package_end: usize) -> Vec<ParsedFunction> {
    let mut comments = Vec::new();
    collect_comments(root, &mut comments);
    comments.sort_unstable();

    let mut prev_decl_end = package_end;
    let mut result = Vec::new();
    let mut comment_idx = 0;
    let mut cursor = root.walk();
    for decl in root.children(&mut cursor) {
        let kind = decl.kind();
        if matches!(kind, "comment" | "package_clause" | ";" | "\n") || !decl.is_named() {
            continue;
        }
        let decl_start = decl.start_byte();
        let decl_end = decl.end_byte();
        if matches!(kind, "function_declaration" | "method_declaration") {
            while comment_idx < comments.len() && comment_end_offset(comments[comment_idx], content) <= prev_decl_end {
                comment_idx += 1;
            }
            let mut preceding = Vec::new();
            let mut scan = comment_idx;
            while scan < comments.len() {
                let c_end = comment_end_offset(comments[scan], content);
                if c_end > decl_start {
                    break;
                }
                if comments[scan] >= prev_decl_end {
                    preceding.push(comments[scan]);
                }
                scan += 1;
            }
            comment_idx = scan;
            let start_byte = find_preceding_comment_start(&preceding, decl_start, content);
            let end_line = if decl_end > decl_start {
                line_of(content, decl_end - 1)
            } else {
                line_of(content, decl_end)
            };
            let name = decl
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(content).ok())
                .unwrap_or_default()
                .to_string();
            let recv = (kind == "method_declaration")
                .then(|| decl.child_by_field_name("receiver"))
                .flatten()
                .map(|r| (r.start_byte(), r.end_byte()));
            result.push(ParsedFunction {
                is_method: kind == "method_declaration",
                name,
                recv,
                start_byte,
                func_start: decl_start,
                func_end: decl_end,
                start_line: line_of(content, decl_start),
                end_line,
            });
        }
        if decl_end > prev_decl_end {
            prev_decl_end = decl_end;
        }
    }
    result
}

/// Walks preceding comments backward while they stay godoc-adjacent (no more
/// than one blank line, i.e. at most 2 newlines between them).
fn find_preceding_comment_start(comments: &[usize], func_start: usize, content: &[u8]) -> usize {
    let mut start_byte = func_start;
    let mut next_start = func_start;
    for &c_start in comments.iter().rev() {
        let c_end = comment_end_offset(c_start, content);
        if c_end > next_start || c_end > content.len() {
            break;
        }
        if content[c_end..next_start].iter().filter(|b| **b == b'\n').count() > 2 {
            break;
        }
        start_byte = c_start;
        next_start = c_start;
    }
    start_byte
}

/// Physical end offset of the comment starting at `start`.
fn comment_end_offset(start: usize, content: &[u8]) -> usize {
    let rest = &content[start..];
    if rest.starts_with(b"/*") {
        if let Some(i) = rest[2..].windows(2).position(|w| w == b"*/") {
            return start + 2 + i + 2;
        }
        return content.len();
    }
    match rest.iter().position(|b| *b == b'\n') {
        Some(i) => start + i,
        None => content.len(),
    }
}

fn build_chunk_metadata(functions: &[FunctionMetadata]) -> BTreeMap<String, String> {
    let mut meta = BTreeMap::new();
    let Some(primary) = functions.first() else {
        return meta;
    };
    meta.insert("symbol_count".into(), functions.len().to_string());
    let mut put = |k: &str, v: &str| {
        if !v.is_empty() {
            meta.insert(k.into(), v.into());
        }
    };
    put("symbol_name", &primary.name);
    put("symbol_kind", &primary.kind);
    put("receiver", &primary.receiver);
    put("signature", &primary.signature);
    put("doc", &primary.doc);
    put("package", &primary.package);
    if primary.start_line > 0 {
        meta.insert("start_line".into(), primary.start_line.to_string());
    }
    if primary.end_line > 0 {
        meta.insert("end_line".into(), primary.end_line.to_string());
    }
    let names: Vec<&str> = functions[1..]
        .iter()
        .filter(|f| !f.name.is_empty())
        .map(|f| f.name.as_str())
        .collect();
    if !names.is_empty() {
        meta.insert("additional_symbols".into(), names.join(", "));
    }
    meta
}

fn build_function_metadata(f: &ParsedFunction, text: &str, package: &str, doc_text: &str) -> FunctionMetadata {
    let (kind, receiver) = if f.is_method {
        let r = f
            .recv
            .filter(|(s, e)| e > s && *e <= text.len())
            .map(|(s, e)| text[s..e].trim().to_string())
            .unwrap_or_default();
        ("method", r)
    } else {
        ("function", String::new())
    };
    FunctionMetadata {
        name: f.name.clone(),
        kind: kind.into(),
        receiver,
        signature: build_go_signature(text, f.func_start, f.func_end),
        doc: truncate_metadata_value(doc_text.trim(), 400),
        package: package.into(),
        start_line: f.start_line,
        end_line: f.end_line,
    }
}

fn build_go_signature(text: &str, start: usize, end: usize) -> String {
    if end <= start || end > text.len() {
        return String::new();
    }
    let mut t = text[start..end].trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some((sig, _)) = t.split_once('{') {
        t = sig.trim();
    }
    if let Some((first, _)) = t.split_once('\n') {
        t = first.trim();
    }
    truncate_metadata_value(t, 240)
}

fn truncate_metadata_value(value: &str, limit: usize) -> String {
    if limit == 0 || value.chars().count() <= limit {
        return value.to_string();
    }
    let mut s: String = value.chars().take(limit).collect();
    s.push('…');
    s
}

/// Go `scanPackageName`: first `package <name>` line, no length limit.
pub(crate) fn scan_package_name(content: &[u8]) -> String {
    for line in content.split(|b| *b == b'\n') {
        let trimmed = String::from_utf8_lossy(line);
        if let Some(after) = trimmed.trim().strip_prefix("package ") {
            return after.trim().to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(size: i64, path: &str, src: &str) -> Vec<Chunk> {
        new_document_processor(size, 0, false)
            .process(path, src.as_bytes())
            .unwrap()
    }

    #[test]
    fn metadata_captured() {
        let c = run(1000, "calc.go", "package main\n\n// Add adds two numbers.\nfunc (c *Calculator) Add(a, b int) int {\n\treturn a + b\n}\n");
        assert_eq!(c.len(), 1);
        let m = &c[0].metadata;
        assert_eq!(m["symbol_name"], "Add");
        assert_eq!(m["symbol_kind"], "method");
        assert_eq!(m["package"], "main");
        assert_eq!(m["receiver"], "(c *Calculator)");
        assert!(m["signature"].contains("func (c *Calculator) Add(a, b int) int"));
        assert!(m["doc"].contains("Add adds two numbers."));
        assert!(!m["start_line"].is_empty() && !m["end_line"].is_empty());
    }

    #[test]
    fn includes_godoc_comments() {
        let c = run(80, "test.go", "package main\n\n// Add returns the sum of two integers.\n// This is a godoc comment.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n\n// Subtract returns the difference between two integers.\nfunc Subtract(a, b int) int {\n\treturn a - b\n}\n");
        assert_eq!(c.len(), 2);
        assert!(c[0].content.contains("// Add returns the sum of two integers."));
        assert!(c[0].content.contains("// This is a godoc comment."));
        assert!(c[0].content.contains("func Add(a, b int) int {"));
        assert!(c[1].content.contains("// Subtract returns the difference between two integers."));
        assert!(c[1].content.contains("func Subtract(a, b int) int {"));
    }

    #[test]
    fn function_without_comment() {
        let c = run(1000, "test.go", "package main\n\nfunc Multiply(a, b int) int {\n\treturn a * b\n}\n");
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("func Multiply(a, b int) int {"));
        assert!(!c[0].content.contains("//"));
    }

    #[test]
    fn method_with_comment() {
        let c = run(1000, "test.go", "package main\n\ntype Calculator struct{}\n\n// Calculate performs a calculation.\nfunc (c Calculator) Calculate(a, b int) int {\n\treturn a + b\n}\n");
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("// Calculate performs a calculation."));
        assert!(c[0].content.contains("func (c Calculator) Calculate(a, b int) int {"));
    }

    #[test]
    fn multiline_comment() {
        let c = run(1000, "test.go", "package main\n\n// Divide divides two numbers.\n// It returns an error if the divisor is zero.\n// This is a multi-line comment.\nfunc Divide(a, b int) (int, error) {\n\tif b == 0 {\n\t\treturn 0, fmt.Errorf(\"division by zero\")\n\t}\n\treturn a / b, nil\n}\n");
        assert_eq!(c.len(), 1);
        for s in ["// Divide divides two numbers.", "// It returns an error if the divisor is zero.", "// This is a multi-line comment.", "func Divide(a, b int) (int, error) {"] {
            assert!(c[0].content.contains(s), "{s}");
        }
    }

    #[test]
    fn blank_lines_between_comment_and_function() {
        let c = run(1000, "test.go", "package main\n\n// This is a detached comment.\n\n\nfunc Process() {\n\t// implementation\n}\n");
        assert_eq!(c.len(), 1);
        assert!(!c[0].content.contains("This is a detached comment"));
        assert!(c[0].content.contains("func Process() {"));
    }

    #[test]
    fn adjacent_comment() {
        let c = run(1000, "test.go", "package main\n\n// Handler handles requests.\nfunc Handler() {\n\t// implementation\n}\n");
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("// Handler handles requests."));
        assert!(c[0].content.contains("func Handler() {"));
    }

    #[test]
    fn mixed_comments_and_functions() {
        let c = run(80, "test.go", "package main\n\nimport \"fmt\"\n\n// First function with comment.\nfunc First() {\n\tfmt.Println(\"first\")\n}\n\nfunc Second() {\n\tfmt.Println(\"second\")\n}\n\n// Third function with a detailed comment.\n// It has multiple lines.\nfunc Third() {\n\tfmt.Println(\"third\")\n}\n");
        assert_eq!(c.len(), 3);
        assert!(c[0].content.contains("// First function with comment.") && c[0].content.contains("func First() {"));
        assert!(!c[1].content.contains("//") && c[1].content.contains("func Second() {"));
        assert!(c[2].content.contains("// Third function with a detailed comment."));
        assert!(c[2].content.contains("// It has multiple lines.") && c[2].content.contains("func Third() {"));
    }

    #[test]
    fn chunk_size_respected() {
        let c = run(50, "test.go", "package main\n\n// Small adds two numbers.\nfunc Small(a, b int) int {\n\treturn a + b\n}\n\n// Another small function.\nfunc Another(x int) int {\n\treturn x * 2\n}\n");
        assert!(c.len() > 1);
    }

    #[test]
    fn large_function_exceeds_chunk_size() {
        let body: String = (1..=10).map(|i| format!("\t// Line {i}\n")).collect();
        let src = format!("package main\n\n// ProcessData processes a large amount of data.\n// This function is intentionally large.\nfunc ProcessData() {{\n{body}}}\n");
        let c = run(50, "test.go", &src);
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("// ProcessData processes a large amount of data."));
        assert!(c[0].content.contains("func ProcessData() {"));
    }

    #[test]
    fn unsupported_extension() {
        let c = run(1000, "test.js", "console.log(\"hello\");");
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn empty_file() {
        assert!(!run(1000, "test.go", "package main").is_empty());
    }

    #[test]
    fn block_comment_style() {
        let c = run(1000, "test.go", "package main\n\n/*\nBlock comment style.\nMultiple lines.\n*/\nfunc BlockCommented() {\n\treturn\n}\n");
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("/*") && c[0].content.contains("Block comment style."));
        assert!(c[0].content.contains("func BlockCommented() {"));
    }

    #[test]
    fn functions_grouped_in_chunk() {
        let c = run(10000, "test.go", "package main\n\n// A is small.\nfunc A() int {\n\treturn 1\n}\n\n// B is small.\nfunc B() int {\n\treturn 2\n}\n\n// C is small.\nfunc C() int {\n\treturn 3\n}\n");
        assert_eq!(c.len(), 1);
        for s in ["// A is small.", "func A() int {", "// B is small.", "func B() int {", "// C is small.", "func C() int {"] {
            assert!(c[0].content.contains(s), "{s}");
        }
        assert_eq!(c[0].metadata["additional_symbols"], "B, C");
        assert_eq!(c[0].metadata["symbol_count"], "3");
    }

    #[test]
    fn line_directive_uses_physical_lines() {
        let c = run(1000, "generated.go", "package main\n\n//line original.go:1000\nfunc Physical() int {\n\treturn 42\n}\n");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].metadata["start_line"], "4");
        assert_eq!(c[0].metadata["end_line"], "6");
    }

    #[test]
    fn crlf_block_comment() {
        let c = run(1000, "crlf.go", "package main\r\n\r\n/*\r\nLine 1.\r\nLine 2.\r\nLine 3.\r\n*/\r\nfunc WithCRLF() int {\r\n\treturn 1\r\n}\r\n");
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("Line 1.") && c[0].content.contains("Line 3."));
        assert!(c[0].metadata["doc"].contains("Line 1."));
    }

    #[test]
    fn parse_error_falls_back_to_text() {
        let c = run(1000, "bad.go", "package main\nfunc ( {");
        assert_eq!(c.len(), 1);
        assert!(c[0].metadata.is_empty());
    }

    #[test]
    fn truncation_uses_ellipsis() {
        assert_eq!(truncate_metadata_value("abcdef", 3), "abc…");
        assert_eq!(truncate_metadata_value("abc", 3), "abc");
    }

    // treesitter_scan_test.go
    #[test]
    fn scan_package_name_long_line() {
        let content = format!("{}\npackage main\n", "x".repeat(70_000));
        assert_eq!(scan_package_name(content.as_bytes()), "main");
    }

    #[test]
    fn scan_package_name_across_buffer_boundary() {
        let content = format!("{}package main\nfunc F() {{}}\n", " ".repeat(5_000));
        assert_eq!(scan_package_name(content.as_bytes()), "main");
        let name = "x".repeat(5_000);
        assert_eq!(scan_package_name(format!("package {name}\n").as_bytes()), name);
    }
}
