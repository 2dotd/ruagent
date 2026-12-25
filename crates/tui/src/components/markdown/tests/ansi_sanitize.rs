//! Ports of `ansi_test.go` and `sanitize_test.go`. Raw 8-bit C1 bytes and
//! invalid UTF-8 cannot be written in a Rust `&str`; those rows use the
//! UTF-8 encoded C1 form or are skipped (noted inline).

use super::helpers::*;
use crate::ansi;
use crate::components::markdown::inline::index_outside_escapes;
use crate::components::markdown::sgr::SgrState;
use crate::components::markdown::*;

fn sgr(width: usize, input: &str) -> String {
    let _g = crate::styles::test_lock();
    FastRenderer::new(width).allow_sgr().render(input)
}

#[test]
fn embedded_ansi_styles() {
    for source in [
        "\x1b[32mDone\x1b[0m",
        "**\x1b[32mDone\x1b[0m**",
        "## \x1b[32mDone\x1b[0m",
        "- \x1b[32mDone\x1b[0m",
        "before \x1b[32mDone\x1b[0m after",
    ] {
        let out = sgr(20, source);
        assert!(out.contains("\x1b[32mDone\x1b[0m"), "{source:?}: {out:?}");
        assert!(!ansi::strip(&out).contains("[32m"));
        for l in out.split('\n') {
            assert!(ansi::string_width(l) <= 20);
        }
    }
}

#[test]
fn embedded_ansi_in_link_label() {
    let out = sgr(80, "[see \x1b[32mDone\x1b[0m](https://example.com)");
    assert_eq!(ansi::strip(&out).trim(), "see Done");
    assert!(out.contains("https://example.com"));
}

#[test]
fn embedded_ansi_wrap_replay_stays_bounded() {
    let source = format!("**{}**", "\x1b[31mred\x1b[39m normal ".repeat(2000));
    assert!(sgr(40, &source).len() < source.len() * 5);

    let gradient: String = (0..2000).map(|i| format!("\x1b[38;2;{};0;0mx", i % 256)).collect();
    assert!(sgr(40, &format!("**{gradient}**")).len() < gradient.len() * 5);

    let compound: String = (0..2000)
        .map(|i| format!("\x1b[1;38;2;{};0;0mx\x1b[38:2::0:{}:0my", i % 256, i % 256))
        .collect();
    assert!(sgr(40, &compound).len() < compound.len() * 3);
}

#[test]
fn selective_reset_replay_stays_bounded() {
    let color = format!("\x1b[38:2::{}1:2:3m", "0".repeat(4096));
    let len = |resets: usize| sgr(0, &format!("{color}{}", "x\x1b[24m".repeat(resets))).len();
    let growth = len(1000) - len(500);
    assert!(growth < 500 * 64, "{growth}");
}

#[test]
fn sgr_state_keeps_one_value_per_attribute() {
    for (codes, replay) in [
        ("\x1b[31m\x1b[1m\x1b[44m\x1b[38;2;1;2;3m\x1b[48;5;4m\x1b[39m", "\x1b[1;48;5;4m"),
        ("\x1b[1;38;2;9;9;9m\x1b[38:2::1:2:3m", "\x1b[1;38:2::1:2:3m"),
        ("\x1b[1;2;3;4:3;9m\x1b[22;23;24m", "\x1b[9m"),
        ("\x1b[7;58;5;1m\x1b[0;3m", "\x1b[3m"),
        ("\x1b[31m\x1b[m", ""),
        ("\x1b[32m\x1b[38;5m", "\x1b[32m"),
        ("\x1b]8;;https://example.com\x07\x1b[2J", ""),
    ] {
        let mut st = SgrState::default();
        st.apply_codes(codes);
        let mut out = String::new();
        st.write_line_break(&mut out);
        let want = if replay.is_empty() {
            "\n".to_string()
        } else {
            format!("\x1b[m\n{replay}")
        };
        assert_eq!(out, want, "{codes:?}");
    }
}

#[test]
fn allow_sgr_keeps_only_sgr() {
    for control in ["\x1b[2J", "\x1b]52;c;cHduZWQ=\x07", "\x1b[?25l", "\x1b7", "\x1bPpayload\x1b\\"] {
        let out = sgr(80, &format!("before {control} after"));
        assert_eq!(ansi::strip(&out).trim(), "before  after", "{control:?}");
    }
    assert!(!render(80, "\x1b[32mok\x1b[0m").contains("\x1b[32m"));
    let out = sgr(80, "ring\x07 \x1b[32mbell\x1b[39m");
    assert!(!out.contains('\x07'));
    assert!(out.contains("\x1b[32mbell"));
    // Go also feeds raw 0x9b bytes; only the UTF-8 encoded C1 form exists in Rust.
    let out = sgr(80, "\u{9b}32mraw\u{9b}39m \u{9b}2Jgone");
    assert!(out.contains("\x1b[32mraw"));
    assert_eq!(ansi::strip(&out).trim(), "raw gone");
}

#[test]
fn wrap_style_only_runs_take_no_columns() {
    let pill = "\x1b[32;7m Done \x1b[27;39m";
    let out = sgr(6, &format!("x {pill} y"));
    for l in out.split('\n') {
        assert!(ansi::string_width(l) <= 6, "{out:?}");
        assert!(!ansi::strip(l).trim().is_empty(), "{out:?}");
    }
}

#[test]
fn wrap_no_space_fast_path_replays_styles() {
    let wrapped = wrap_text("\x1b[32mabcdefghi", 3);
    let lines: Vec<&str> = wrapped.split('\n').collect();
    assert_eq!(lines.len(), 3);
    for l in &lines[1..] {
        assert!(l.starts_with("\x1b[32m"), "{l:?}");
    }
}

#[test]
fn wrap_replays_styles_active_before_the_word() {
    for (source, word, want) in [
        ("**foo bar**", "bar", "\x1b[1m"),
        ("~~foo bar~~", "bar", "\x1b[9m"),
        ("\x1b[31mred red\x1b[39m", "red", "\x1b[31m"),
    ] {
        let out = sgr(4, source);
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), 2, "{source:?}: {out:?}");
        let (second, _) = lines[1].split_once(word).expect("word on second line");
        let mut st = SgrState::default();
        st.apply_codes(second);
        let mut replay = String::new();
        st.write_to(&mut replay);
        assert!(replay.contains(&want[2..want.len() - 1]), "{source:?}: {:?}", lines[1]);
    }
    let out = sgr(3, "x abc\x1b[32mdefghi");
    let lines: Vec<&str> = out.split('\n').collect();
    assert_eq!(lines.len(), 4, "{out:?}");
    for l in &lines[2..] {
        assert!(l.starts_with("\x1b[32m"), "{l:?}");
    }
}

#[test]
fn embedded_ansi_has_no_width() {
    assert_eq!(text_width("\x1b[32mDone\x1b[0m"), 4);
    assert_eq!(index_outside_escapes("\x1b[32m*x", "\\`*_~[$"), Some(5));
    assert_eq!(index_outside_escapes("\x1b[32mDone\x1b[0m", "\\`*_~[$"), None);
}

#[test]
fn incremental_allow_sgr_matches_one_shot() {
    let source = "\x1b[32mDone\x1b[39m\x1bPsecret\n\npayload\x1b\\ after\n\n**\x1b[31mred\x1b[39m**";
    let want = sgr(40, source);
    let got = {
        let _g = crate::styles::test_lock();
        IncrementalRenderer::new(40).allow_sgr().render(source)
    };
    assert_eq!(got, want);
    assert!(got.contains("\x1b[32mDone"));
    assert!(!ansi::strip(&got).contains("payload"));
}

#[test]
fn renderer_strips_terminal_controls() {
    for control in [
        "\x1b[2J",
        "\x1b[?25l",
        "\x1b]52;c;cHduZWQ=\x07",
        "\x1b]0;title\x1b\\",
        "\x1b7",
        "\x1b(B",
        "\x1bPpayload\x1b\\",
        "\x1b_apc payload\x1b\\",
        "\x1b[32m",
    ] {
        let out = render(80, &format!("before {control} after"));
        assert_eq!(ansi::strip(&out).trim(), "before  after", "{control:?}");
        assert!(!out.contains(control));
    }
    assert!(render(80, "[link](https://example.com)").contains("\x1b]8;;https://example.com"));
}

#[test]
fn strip_terminal_controls_cases() {
    assert_eq!(strip_terminal_controls("a\x1b[31m \x1b[2Jb\r"), "a b");
    assert_eq!(strip_terminal_controls("a\x07b\u{85}c\x7fd\u{9b}2J\n\te"), "abcd\n\te");
    assert_eq!(strip_terminal_controls("before\x1bPunterminated payload"), "before");
    assert_eq!(strip_terminal_controls("a\x1b]0;title\x07b"), "ab");
    assert_eq!(strip_terminal_controls(""), "");
}

#[test]
fn incremental_renderer_strips_control_strings_across_blocks() {
    let _g = crate::styles::test_lock();
    for source in [
        "before\x1bPsecret\n\npayload\x1b\\after\n\nnext",
        "before\x1bPsecret\n\npayload never terminated\n\nmore",
        "before\x1b]0;title\n\nstill title\x07after",
    ] {
        let want = FastRenderer::new(40).render(source);
        assert_eq!(IncrementalRenderer::new(40).render(source), want, "{source:?}");
        let mut streamed = IncrementalRenderer::new(40);
        let mut got = String::new();
        for i in 1..=source.len() {
            got = streamed.render(&source[..i]);
            assert!(!ansi::strip(&got).contains("payload"), "{source:?} at {i}");
            assert!(!ansi::strip(&got).contains("title"), "{source:?} at {i}");
        }
        assert_eq!(got, want, "streamed {source:?}");
    }
}

#[test]
fn strip_terminal_controls_handles_c1_encodings() {
    // Rows "raw CSI", "raw OSC 52", "raw DCS", "raw NEL" and "other invalid
    // UTF-8" need byte strings that &str cannot hold; skipped.
    for (name, input, want) in [
        ("encoded CSI", "file\u{9b}2J.png", "file.png"),
        ("encoded OSC 52", "a\u{9d}52;c;cHduZWQ=\u{9c}b", "ab"),
        ("mixed terminator", "a\u{9d}0;title\x1b\\b", "ab"),
        ("continuation bytes in valid text", "✓ › \u{a0} é 日本", "✓ › \u{a0} é 日本"),
    ] {
        assert_eq!(strip_terminal_controls(input), want, "{name}");
    }
}
