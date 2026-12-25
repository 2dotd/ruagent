//! Port of `assertions_test.go`.

use super::support::strings;
use crate::evaluation::assertions::run_assertions;
use crate::evaluation::Assertion;

fn a(name: &str, kind: &str, value: &str) -> Assertion {
    Assertion::new(name, kind, value)
}

#[test]
fn test_run_assertions() {
    struct Case {
        name: &'static str,
        assertions: Vec<Assertion>,
        response: &'static str,
        cost: f64,
        tool_calls: Vec<String>,
        want: Vec<bool>,
    }
    let case = |name, assertions, response, cost, tool_calls: &[&str], want: &[bool]| Case {
        name,
        assertions,
        response,
        cost,
        tool_calls: strings(tool_calls),
        want: want.to_vec(),
    };
    let cases = vec![
        case("contains pass", vec![a("has hello", "contains", "hello")], "hello world", 0.0, &[], &[true]),
        case("contains fail", vec![a("has goodbye", "contains", "goodbye")], "hello world", 0.0, &[], &[false]),
        case("not_contains pass", vec![a("no error", "not_contains", "error")], "all good", 0.0, &[], &[true]),
        case("not_contains fail", vec![a("no error", "not_contains", "error")], "there was an error", 0.0, &[], &[false]),
        case("equals pass with whitespace trimming", vec![a("exact", "equals", "hello")], "  hello  ", 0.0, &[], &[true]),
        case("equals fail", vec![a("exact", "equals", "hello")], "hello world", 0.0, &[], &[false]),
        case("starts_with pass", vec![a("prefix", "starts_with", "hello")], "hello world", 0.0, &[], &[true]),
        case("starts_with fail", vec![a("prefix", "starts_with", "world")], "hello world", 0.0, &[], &[false]),
        case("ends_with pass", vec![a("suffix", "ends_with", "world")], "hello world", 0.0, &[], &[true]),
        case("ends_with fail", vec![a("suffix", "ends_with", "hello")], "hello world", 0.0, &[], &[false]),
        case("regex pass", vec![a("pattern", "regex", r"\d+ files")], "found 42 files", 0.0, &[], &[true]),
        case("regex fail", vec![a("pattern", "regex", r"\d+ files")], "no files found", 0.0, &[], &[false]),
        case("regex invalid pattern", vec![a("bad regex", "regex", "[invalid")], "anything", 0.0, &[], &[false]),
        case("cost_threshold pass", vec![a("cheap", "cost_threshold", "0.10")], "", 0.05, &[], &[true]),
        case("cost_threshold fail", vec![a("cheap", "cost_threshold", "0.01")], "", 0.05, &[], &[false]),
        case("cost_threshold invalid value", vec![a("bad cost", "cost_threshold", "not-a-number")], "", 0.05, &[], &[false]),
        case("tool_called pass", vec![a("used search", "tool_called", "search")], "", 0.0, &["read_file", "search", "write_file"], &[true]),
        case("tool_called fail", vec![a("used search", "tool_called", "search")], "", 0.0, &["read_file", "write_file"], &[false]),
        case("unknown type fails", vec![a("unknown", "magic", "xyz")], "", 0.0, &[], &[false]),
        case(
            "multiple assertions mixed results",
            vec![
                a("has hello", "contains", "hello"),
                a("no error", "not_contains", "error"),
                a("used search", "tool_called", "search"),
            ],
            "hello world",
            0.0,
            &["read_file"],
            &[true, true, false],
        ),
        case("empty assertions", vec![], "", 0.0, &[], &[]),
    ];
    for c in cases {
        let results = run_assertions(&c.assertions, c.response, c.cost, &c.tool_calls);
        assert_eq!(results.len(), c.want.len(), "{}", c.name);
        for (i, want) in c.want.iter().enumerate() {
            assert_eq!(
                results[i].passed, *want,
                "{} assertion {i} ({}): reason={}",
                c.name, results[i].name, results[i].reason
            );
            assert_eq!(results[i].reason.is_empty(), *want, "{}: reason iff failed", c.name);
        }
    }
}

#[test]
fn assertion_reasons_match_go_text() {
    let r = run_assertions(
        &[
            a("c", "contains", "x"),
            a("t", "cost_threshold", "0.01"),
            a("k", "tool_called", "search"),
            a("u", "magic", ""),
            a("case", "CONTAINS", "hello"),
        ],
        "hello",
        0.05,
        &[],
    );
    assert_eq!(r[0].reason, r#"response does not contain "x""#);
    assert_eq!(r[1].reason, "cost $0.050000 exceeds threshold $0.010000");
    assert_eq!(r[2].reason, r#"tool "search" was not called"#);
    assert_eq!(r[3].reason, r#"unknown assertion type "magic""#);
    assert!(r[4].passed, "assertion types are case-insensitive");
    assert_eq!(r[4].kind, "CONTAINS", "the declared type is reported verbatim");
}

#[test]
fn assertions_handle_unicode() {
    let r = run_assertions(
        &[a("prefix", "starts_with", "世界"), a("re", "regex", "^世.界$")],
        "世界",
        0.0,
        &[],
    );
    assert!(r[0].passed);
    assert!(!r[1].passed);
}
