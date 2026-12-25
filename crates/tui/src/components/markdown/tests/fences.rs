//! Ports of `copysource_test.go`, `fence_regression_test.go` and
//! `review_fence_regression_test.go`.

use crate::ansi;
use crate::components::markdown::*;

fn source_blocks(width: usize, input: &str, sgr: bool) -> (String, Vec<CodeBlock>) {
    let _g = crate::styles::test_lock();
    let mut r = FastRenderer::new(width);
    if sgr {
        r = r.allow_sgr();
    }
    r.render_with_source_code_blocks(input)
}

fn assert_incremental_matches(input: &str, width: usize, char_boundaries_only: bool) {
    let _g = crate::styles::test_lock();
    let mut r = IncrementalRenderer::new(width);
    for end in 0..=input.len() {
        if !input.is_char_boundary(end) {
            assert!(char_boundaries_only);
            continue;
        }
        let (got, blocks) = r.render_with_code_blocks(&input[..end]);
        let (want, want_blocks) = FastRenderer::new(width).render_with_code_blocks(&input[..end]);
        assert_eq!(got, want, "input {input:?} width {width} byte {end}");
        assert_eq!(blocks, want_blocks, "blocks: input {input:?} width {width} byte {end}");
    }
}

#[test]
fn long_fences_and_source_code() {
    for (name, message, want) in [
        ("backticks", "````sh\none\n```\ntwo\n````", "one\n```\ntwo"),
        ("tildes", "~~~~sh\none\n~~~\ntwo\n~~~~", "one\n~~~\ntwo"),
        ("quote", "> ````\n> one\n> ```\n> two\n> ````", "one\n```\ntwo"),
        ("list", "- commands\n  ````\n  one\n  ```\n  two\n  ````", "one\n```\ntwo"),
        ("crlf", "```\r\none\r\ntwo\r\n```", "one\r\ntwo"),
        ("crlf after prose", "some prose\r\n\r\n```sh\r\none\r\ntwo\r\n```", "one\r\ntwo"),
        ("crlf blank last line", "```\r\none\r\n\r\n```", "one\r\n"),
        ("crlf quote", "> > ```\r\n> > a  \r\n> > b\r\n> > ```", "a  \r\nb"),
        ("crlf list", "- step\r\n    ~~~\r\n  echo hello\r\n  echo bye\r\n    ~~~", "echo hello\r\necho bye"),
        ("crlf unclosed", "```\r\none\r\n", "one\r\n"),
        ("mixed line endings", "prose\r\n\n```\nfirst\r\nsecond\nthird\r\n```", "first\r\nsecond\nthird"),
        ("list short indent", "- step\n    ~~~\n  echo hello\n    ~~~", "echo hello"),
        ("list tabs", "- step\n\t~~~\n\techo hello\n\t~~~", "echo hello"),
        ("list tab crossing boundary", "- step\n  ~~~\n\techo hello\n  ~~~", "  echo hello"),
        ("list spaces for tab", "- step\n\t~~~\n    echo hello\n\t~~~", "echo hello"),
        ("nested quote whitespace", "> > ```\n> >   one  \n> > two\t \n> > ```", "  one  \ntwo\t "),
    ] {
        let (view, blocks) = source_blocks(60, message, false);
        assert_eq!(blocks.len(), 1, "{name}");
        assert_eq!(blocks[0].content, want, "{name}");
        assert!(!ansi::strip(&view).contains('\x1b'), "{name}");
    }
}

#[test]
fn source_copy_hides_ambiguous_blocks() {
    for input in [
        "```\nsafe\n```\n\n\x1b]0;\n```\nhidden\n```\x07",
        "```\necho hi\x1b]0;\rid\r\x07\n```",
        "```\necho hi\x1bPpayload\x1b\\\n```",
        "```\nprintf '%s' sa\x1b[31mfe\n```",
        "```\nfoo\rbar\n```",
        "```\nfoo\r",
        "```\nfoo\r\nbar\r",
        "```\na\n```\n\n```\nb\x1b[0m\n```",
        "\x1b[31mprose\x1b[0m\n\n```\nsafe\n```",
    ] {
        for trusted in [false, true] {
            let (view, blocks) = source_blocks(60, input, trusted);
            assert!(blocks.is_empty(), "trusted={trusted} input={input:?}");
            assert!(!view.contains(CODE_BLOCK_COPY_ICON));
            assert!(!ansi::strip(&view).contains("hidden"));
        }
    }
}

#[test]
fn contains_hidden_control_table() {
    // "raw c1" and "invalid utf8" rows cannot be expressed in a &str.
    for (name, input, want) in [
        ("unicode", "日本語🙂", false),
        ("crlf", "a\r\nb", false),
        ("sgr", "a\x1b[31mb", true),
        ("encoded c1", "a\u{9b}b", true),
        ("standalone cr", "a\rb", true),
        ("trailing cr", "a\r", true),
        ("nul", "a\0b", true),
    ] {
        assert_eq!(super::super::contains_hidden_control(input), want, "{name}");
    }
}

#[test]
fn long_fence_incremental_matches_full_render() {
    assert_incremental_matches("````\nfirst\n```\n\nsecond\n````\n\nafter", 60, false);
}

#[test]
fn source_copy_trusted_sgr_display_safety() {
    // Go's raw "\x9b32m" row is represented by its encoded form only.
    for control in ["\x1b[32m", "\u{9b}32m", "\x1b]52;c;cHduZWQ=\x07", "\x1b[2J"] {
        for input in [
            format!("{control}prose\n\n```\nsafe\n```"),
            format!("```\n{control}safe\n```"),
            format!("```\nsafe\n```\n\n{control}prose"),
        ] {
            let want = {
                let _g = crate::styles::test_lock();
                FastRenderer::new(60).allow_sgr().hide_copy_icon().render(&input)
            };
            let (view, blocks) = source_blocks(60, &input, true);
            assert_eq!(view, want, "{input:?}");
            assert!(blocks.is_empty());
            assert!(!view.contains(CODE_BLOCK_COPY_ICON));
            assert!(!view.contains("\x1b]52;"));
            assert!(!view.contains("\x1b[2J"));

            let (view, blocks) = source_blocks(60, "```\r\none\r\ntwo\r\n```", true);
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0].content, "one\r\ntwo");
            assert!(view.contains(CODE_BLOCK_COPY_ICON));
        }
    }
    let (view, _) = source_blocks(60, "\x1b[32mprose\x1b[0m\n\n```\nsafe\n```", true);
    assert!(view.contains("\x1b[32mprose\x1b[0m"));
}

#[test]
fn closing_fence_requires_contiguous_characters() {
    for (line, fence, want) in [
        ("~~~", "~~~", true),
        ("  ~~~~~ \t", "~~~", true),
        ("   ~~~", "~~~", true),
        ("    ~~~", "~~~", false),
        ("\t~~~", "~~~", false),
        (" \t```", "```", false),
        ("~~", "~~~", false),
        ("~~~ ~~~", "~~~", false),
        ("~~~\t~", "~~~", false),
        ("~~~ text", "~~~", false),
        ("```` \t", "```", true),
        ("``` `", "```", false),
    ] {
        assert_eq!(closing_fence(line, fence, 0), want, "{line:?}");
    }
}

#[test]
fn fence_copy_regression() {
    for (name, input, want) in [
        ("zero indent list", "- step\n~~~\necho hi\n  spaced\n\n~~~", "echo hi\n  spaced\n"),
        (
            "unicode nested quote",
            "> \u{a0}> ~~~\n> \u{2003}> echo  \n> \u{a0}> next\t \n> \u{a0}> ~~~",
            "echo  \nnext\t ",
        ),
        ("separated fence", "~~~\none\n~~~ ~~~\ntwo\n~~~~", "one\n~~~ ~~~\ntwo"),
        ("separated quote fence", "> ~~~\n> one\n> ~~~ ~~~\n> two\n> ~~~~", "one\n~~~ ~~~\ntwo"),
        ("separated list fence", "- step\n  ```\n  one\n  ``` `\n  two\n  ````", "one\n``` `\ntwo"),
        ("indented fence", "~~~\nfirst\n    ~~~\nsecond\n~~~", "first\n    ~~~\nsecond"),
        ("tab fence", "```\nfirst\n\t```\nsecond\n```", "first\n\t```\nsecond"),
        ("indented quote fence", "> ~~~\n> first\n>     ~~~\n> second\n> ~~~", "first\n    ~~~\nsecond"),
        ("indented list fence", "- step\n  ~~~\n  first\n      ~~~\n  second\n  ~~~", "first\n    ~~~\nsecond"),
        (
            "ordered list fence",
            "123. step\n     ~~~\n     first\n         ~~~\n     second\n     ~~~",
            "first\n    ~~~\nsecond",
        ),
        (
            "list fence with extra opener indent",
            "- step\n     ~~~\n     first\n      ~~~\n     second\n  ~~~",
            "first\n ~~~\nsecond",
        ),
        (
            "list quote fence",
            "- step\n  > ~~~\n  > first\n  >     ~~~\n  > second\n  > ~~~",
            "first\n    ~~~\nsecond",
        ),
        (
            "deep top-level opener",
            "    ~~~\n    first\n     ~~~\n    second\n    ~~~\n\nafter",
            "    first\n     ~~~\n    second",
        ),
        (
            "deep quote opener",
            ">     ~~~\n>     first\n>      ~~~\n>     second\n>     ~~~\n>\n> after",
            "    first\n     ~~~\n    second",
        ),
        (
            "deep list opener",
            "- step\n      ~~~\n      first\n       ~~~\n      second\n      ~~~\n\nafter",
            "first\n ~~~\nsecond",
        ),
    ] {
        let (view, blocks) = source_blocks(60, input, false);
        assert_eq!(blocks.len(), 1, "{name}");
        assert_eq!(blocks[0].content, want, "{name}");
        let first = want.split('\n').next().unwrap().trim();
        assert!(ansi::strip(&view).contains(first), "{name}");
    }
}

#[test]
fn unicode_fence_incremental_matches_full_render() {
    for input in [
        "intro\n\u{a0}~~~\ninside\n~~~\n\nafter",
        "intro\n\n\u{2003}````\none\n``` `\n\ntwo\n````\n\nafter",
        "\u{a0}~~~\none\n\ntwo\n~~~\n\nafter",
        "~~~\nfirst\n    ~~~\n\nsecond\n~~~\n\nafter",
        "- step\n  ~~~\n  first\n      ~~~\n\n  second\n  ~~~\n\nafter",
        "    ~~~\n    first\n     ~~~\n\n    second\n    ~~~\n\nafter",
        "- step\n      ~~~\n      first\n       ~~~\n\n      second\n      ~~~\n\nafter",
    ] {
        assert_incremental_matches(input, 60, true);
    }
}

#[test]
fn list_marker_whitespace_preserves_fence_and_following_prose() {
    for input in [
        "-   step\n    ~~~\n    echo hi\n      ~~~\nafter",
        "12.   step\n      ~~~\n      echo hi\n        ~~~\nafter",
        "  - \tstep\n    ~~~\n    echo hi\n      ~~~\nafter",
    ] {
        let (view, blocks) = source_blocks(60, input, false);
        assert_eq!(blocks.len(), 1, "{input:?}");
        assert_eq!(blocks[0].content, "echo hi", "{input:?}");
        assert!(ansi::strip(&view).contains("after"));
    }
}

#[test]
fn fence_streaming_review_regressions() {
    for input in [
        "-   step\n    ~~~\n    echo hi\n      ~~~\nafter\n\nend",
        "- item\n  paragraph\n  ~~~\nfirst\n    ~~~\nhello\n\nsecond\n  ~~~\n\nafter",
        "- item\n  > quote\n  > next\n  ~~~\n  first\n      ~~~\n\n  second\n  ~~~\n\nafter",
        "- item\n\n~~~\nx\n~~~\n\nafter",
        "- item\n\n\n  ~~~\n  x\n    ~~~\n\nmid\n\nend",
        "- item\n\n  \n  ~~~\n  x\n    ~~~\n\nmid\n\n~~~\ncode1\n\ncode2\n~~~\n\nend",
        "- item\n\n\t\n  ~~~\n  x\n    ~~~\n\nmid\n\n~~~\ncode1\n\ncode2\n~~~\n\nend",
        "intro\n\n```go\n```\n\nafter",
        "~~~\n\n~~~\n\nafter",
        "~~~\nx\n~~~\n\nexplanation\n\n~~~\ny\n~~~\n\nend",
    ] {
        for width in [24, 60] {
            {
                let _g = crate::styles::test_lock();
                let one_shot = IncrementalRenderer::new(width).render_with_code_blocks(input);
                let full = FastRenderer::new(width).render_with_code_blocks(input);
                assert_eq!(one_shot, full, "one-shot {input:?} width {width}");
            }
            assert_incremental_matches(input, width, false);
        }
    }
}

#[test]
fn top_level_fence_streaming_advances_prefix() {
    let _g = crate::styles::test_lock();
    let chunk = "~~~\nx\n~~~\n\nexplanation\n\n";
    let mut r = IncrementalRenderer::new(60);
    let mut input = String::new();
    for _ in 0..30 {
        input.push_str(chunk);
        let parts = r.render_parts(&input);
        let rendered_prefix_input = r.cached_input_prefix_len();
        assert!(input.len() - rendered_prefix_input <= chunk.len());
        assert!(!parts.stable_prefix.is_empty());
    }
}
