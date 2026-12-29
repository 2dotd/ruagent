//! Ports of `editfile/wordiff_test.go` and
//! `editfile/wordiff_invalid_utf8_test.go`.

use crate::components::tool::editfile::wordiff::tokenize_for_word_diff;

/// `TestTokenizeForWordDiff`.
#[test]
fn test_tokenize_for_word_diff() {
    struct Case {
        name: &'static str,
        input: &'static str,
        expected: Vec<&'static str>,
    }
    let cases = [
        Case {
            name: "empty",
            input: "",
            expected: vec![],
        },
        Case {
            name: "single word",
            input: "foo",
            expected: vec!["foo"],
        },
        Case {
            name: "two words",
            input: "foo bar",
            expected: vec!["foo", " ", "bar"],
        },
        Case {
            name: "function call",
            input: "fmt.Printf(\"hello\")",
            expected: vec!["fmt", ".", "Printf", "(", "\"", "hello", "\"", ")"],
        },
        Case {
            name: "preserves whitespace runs",
            input: "  foo   bar",
            expected: vec!["  ", "foo", "   ", "bar"],
        },
        Case {
            name: "punctuation runs split into individual tokens",
            input: "x++",
            expected: vec!["x", "+", "+"],
        },
    ];

    for tc in cases {
        let expected: Vec<String> = tc.expected.into_iter().map(String::from).collect();
        assert_eq!(tokenize_for_word_diff(tc.input), expected, "{}", tc.name);
    }
}

/// `TestTokenizeForWordDiffPreservesInvalidUTF8Bytes`.
///
/// Deviation: the Go test feeds a raw `0xff` byte, which Rust's `&str`
/// cannot carry; U+FFFD — what Go's decoder yields for an invalid byte —
/// stands in for it. The pinned invariant is the same one the Go test
/// guards (the wrapTokens bug of #4956): tokens are sliced from the
/// source, so concatenating them must reproduce the input byte for byte
/// instead of drifting through re-encoding.
#[test]
fn test_tokenize_for_word_diff_preserves_every_source_byte() {
    let input = "a\u{fffd}b";
    let tokens = tokenize_for_word_diff(input);
    assert_eq!(
        tokens.concat(),
        input,
        "tokenizing must preserve every source byte"
    );
}
// --- edit_file view (important paths of editfile/render.go) ---

mod view {
    use std::sync::{Arc, Mutex};

    use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
    use ruagent_tools::builtin::filesystem::types::new_edit_file_meta;
    use ruagent_tools::builtin::filesystem::TOOL_NAME_EDIT_FILE;

    use crate::ansi;
    use crate::animation::Runtime;
    use crate::components::tool::editfile::render::{count_diff_lines, render_edit_file};
    use crate::components::tool::editfile::wordiff::{diff_words_for_display, WordSegment};
    use crate::components::tool::editfile;
    use crate::service::{SessionStateReader, StaticSessionState};
    use crate::types::{tool_call_message, Message, ToolStatus};

    fn edit_msg(id: &str, args: String, status: ToolStatus) -> Message {
        tool_call_message(
            "agent",
            ToolCall {
                id: id.into(),
                function: FunctionCall {
                    name: TOOL_NAME_EDIT_FILE.into(),
                    arguments: args,
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_EDIT_FILE.into(),
                ..Default::default()
            },
            status,
        )
    }

    fn completed(id: &str, before: &str, after: &str) -> Message {
        let mut m = edit_msg(id, r#"{"path":"main.go","edits":[]}"#.into(), ToolStatus::Completed);
        let meta = new_edit_file_meta("main.go", before, after).unwrap();
        m.tool_result = Some(ToolCallResult {
            meta: Some(serde_json::to_value(meta).unwrap()),
            ..Default::default()
        });
        m
    }

    fn changed(segs: &[WordSegment]) -> Vec<&str> {
        segs.iter().filter(|s| s.changed).map(|s| s.text.as_str()).collect()
    }

    /// Word emphasis only for similar lines; indentation is never emphasized.
    #[test]
    fn word_diff_emphasizes_only_the_edit() {
        let (old, new) = diff_words_for_display("    let total = a + b;", "    let total = a + c;");
        assert_eq!(vec!["b"], changed(&old));
        assert_eq!(vec!["c"], changed(&new));
        assert_eq!(
            "    let total = a + c;",
            new.iter().map(|s| s.text.as_str()).collect::<String>(),
            "segments reconstruct the line"
        );

        let (old, new) = diff_words_for_display("fn alpha() {}", "struct Beta;");
        assert!(old.is_empty() && new.is_empty(), "unrelated rewrites get no emphasis");
    }

    #[test]
    fn unified_diff_shows_numbers_signs_and_counts() {
        let _g = crate::styles::test_lock();
        let m = completed("u1", "a\nb\nc\n", "a\nB\nc\nd\n");
        let out = ansi::strip(&render_edit_file(&m, 100, false));
        assert!(out.contains("- b"), "{out}");
        assert!(out.contains("+ B"), "{out}");
        assert!(out.contains("+ d"), "{out}");
        assert!(out.lines().any(|l| l.trim_start().starts_with("1    1")), "dual line numbers: {out}");
        assert_eq!((2, 1), count_diff_lines(&m));

        // Too narrow for split view: falls back to unified.
        assert_eq!(render_edit_file(&m, 50, false), render_edit_file(&m, 50, true));
        let split = ansi::strip(&render_edit_file(&m, 120, true));
        assert!(split.contains('│'), "split view has a separator: {split}");
    }

    #[test]
    fn collapsed_view_summarizes_and_confirmation_previews_from_disk() {
        let _g = crate::styles::test_lock();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.txt");
        std::fs::write(&file, "hello world\n").unwrap();
        let args = serde_json::json!({
            "path": file.to_string_lossy(),
            "edits": [{"oldText": "world", "newText": "there"}],
        })
        .to_string();
        let m = edit_msg("c1", args, ToolStatus::Confirmation);
        let out = ansi::strip(&render_edit_file(&m, 100, false));
        assert!(out.contains("- hello world") && out.contains("+ hello there"), "{out}");

        let msg = Arc::new(Mutex::new(completed("c2", "x\n", "y\n")));
        let mut view = editfile::new(
            Runtime::new(),
            msg,
            Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
        );
        view.set_size(100, 0);
        let full = ansi::strip(&view.view());
        assert!(full.contains("main.go") && full.contains("+ y"), "{full}");
    }
}
