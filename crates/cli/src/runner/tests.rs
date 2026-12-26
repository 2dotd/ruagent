//! Tests for the non-TUI runner's printer (Go `printer.go` formatting).

use super::printer::*;
use super::*;

#[test]
fn arguments_empty_and_empty_object() {
    assert_eq!(format_tool_call_arguments("", false), "()");
    assert_eq!(format_tool_call_arguments("{}", false), "()");
}

#[test]
fn arguments_single_string_is_inline() {
    assert_eq!(format_tool_call_arguments(r#"{"path":"a.txt"}"#, false), r#"(path: "a.txt")"#);
}

#[test]
fn arguments_multiple_keys_keep_order_on_separate_lines() {
    assert_eq!(
        format_tool_call_arguments(r#"{"b":1,"a":[1]}"#, false),
        "(\n  b: 1\n  a: [1]\n)"
    );
}

#[test]
fn arguments_invalid_json_shown_raw() {
    assert_eq!(format_tool_call_arguments("not json", false), "(not json)");
}

#[test]
fn response_variants() {
    assert_eq!(format_tool_call_response("", false), " → ()");
    assert_eq!(format_tool_call_response("ok", false), r#" → "ok""#);
    assert_eq!(format_tool_call_response("a\nb", false), r#" → "a\nb""#);
    assert_eq!(format_tool_call_response("a\nb\n\n\nc\nd", false), " → (\na\nb\n\nc\nd\n)");
    assert_eq!(format_tool_call_response(r#"{"x":"y"}"#, false), r#" → (x: "y")"#);
}

#[test]
fn go_quote_escapes_like_strconv_quote() {
    assert_eq!(go_quote("a\"b\\c\n\t"), r#""a\"b\\c\n\t""#);
    assert_eq!(go_quote("\u{1}"), r#""\x01""#);
    assert_eq!(go_quote("xin chào"), "\"xin chào\"");
}

#[test]
fn agent_name_only_on_tty_and_bold_only_on_tty() {
    let mut buf = Vec::new();
    Printer::new(&mut buf, false).print_agent_name("root");
    assert!(buf.is_empty());
    let mut buf = Vec::new();
    Printer::new(&mut buf, true).print_agent_name("root");
    assert_eq!(String::from_utf8(buf).unwrap(), "\n--- Agent: \x1b[1mroot\x1b[0m ---\n");
}

#[test]
fn confirmation_rejects_when_not_a_terminal() {
    let mut buf = Vec::new();
    let call = ruagent_core::tools::ToolCall::default();
    let mut input: &[u8] = b"y\n";
    let res = Printer::new(&mut buf, false).print_tool_call_with_confirmation(&call, &mut input);
    assert_eq!(res, Confirmation::Reject);
}

#[test]
fn confirmation_reads_answers_on_a_terminal() {
    for (line, want) in [
        ("y\n", Confirmation::Approve),
        ("b\n", Confirmation::ApproveBalanced),
        ("a\n", Confirmation::ApproveSession),
        ("n\n", Confirmation::Reject),
        ("maybe\n", Confirmation::Reject),
    ] {
        let mut buf = Vec::new();
        let call = ruagent_core::tools::ToolCall::default();
        let mut input = line.as_bytes();
        let got = Printer::new(&mut buf, true).print_tool_call_with_confirmation(&call, &mut input);
        assert_eq!(got, want, "{line:?}");
    }
}

#[test]
fn max_iterations_auto_approve_extends_five_times_then_stops() {
    let mut n = 0;
    for _ in 0..MAX_AUTO_EXTENSIONS {
        assert!(matches!(handle_max_iterations_auto_approve(true, &mut n), MaxIter::Continue));
    }
    assert!(matches!(handle_max_iterations_auto_approve(true, &mut n), MaxIter::Stop));
    let mut m = 0;
    assert!(matches!(handle_max_iterations_auto_approve(false, &mut m), MaxIter::Prompt));
}
