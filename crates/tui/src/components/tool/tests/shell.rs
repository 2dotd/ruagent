//! Ports of `shell/preview_test.go` and `shell/theme_refresh_test.go`.
//!
//! The theme test mutates the global theme; Go runs it sequentially
//! (no `t.Parallel`), so it holds [`styles::test_lock`] here.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::shell::{RunShellArgs, TOOL_NAME_SHELL};

use crate::ansi;
use crate::animation::Runtime;
use crate::components::spinner::{Mode, Spinner};
use crate::components::tool::shell::{self, command_preview, highlight_source, script_range};
use crate::components::toolcommon;
use crate::lipgloss::{self, Color};
use crate::service::{EmbeddedSessionState, SessionStateReader, StaticSessionState};
use crate::styles;
use crate::types::{tool_call_message, Message, ToolStatus};

/// `TestScriptRange`.
#[test]
fn test_script_range() {
    let cases: [(&str, &str, &str, &str); 16] = [
        (
            "python heredoc",
            "python3 - <<'PY'\nprint('hello')\nPY\necho done",
            "print('hello')\n",
            "python",
        ),
        (
            "node heredoc",
            "node <<\"JS\"\nconsole.log('hello');\nJS",
            "console.log('hello');\n",
            "javascript",
        ),
        (
            "ruby heredoc",
            "ruby <<RUBY\nputs 'hello'\nRUBY",
            "puts 'hello'\n",
            "ruby",
        ),
        (
            "perl heredoc",
            "perl <<'PL'\nprint 1;\nPL",
            "print 1;\n",
            "perl",
        ),
        (
            "shell heredoc",
            "bash <<'SH'\necho hello\nSH",
            "echo hello\n",
            "bash",
        ),
        (
            "tab stripped heredoc",
            "python3 <<-'PY'\n\tprint(1)\n\tPY",
            "\tprint(1)\n",
            "python",
        ),
        (
            "streaming heredoc",
            "python3 <<'PY'\nprint(1)",
            "print(1)",
            "python",
        ),
        (
            "delimiter in source",
            "python3 <<'PY'\nprint('PY')\nPY",
            "print('PY')\n",
            "python",
        ),
        ("python inline", "python3 -c 'print(1)'", "print(1)", "python"),
        (
            "absolute executable",
            "/usr/bin/python3 -c 'print(1)'",
            "print(1)",
            "python",
        ),
        (
            "node inline",
            "node -e 'console.log(1)' && echo done",
            "console.log(1)",
            "javascript",
        ),
        (
            "node eval",
            "node --eval \"console.log(1)\"",
            "console.log(1)",
            "javascript",
        ),
        ("ruby inline", "ruby -e 'puts 1'", "puts 1", "ruby"),
        ("perl inline", "perl -e 'print 1'", "print 1", "perl"),
        ("shell inline", "sh -c 'echo hello'", "echo hello", "bash"),
        (
            "escaped quote",
            "python3 -c \"print(\\\"hello\\\")\"",
            "print(\\\"hello\\\")",
            "python",
        ),
    ];
    for (name, command, source, language) in cases {
        let (start, end, got_language, ok) = script_range(command);
        assert!(ok, "{name}");
        assert_eq!(&command[start..end], source, "{name}");
        assert_eq!(got_language, language, "{name}");
        let (preview, ok) = command_preview(command, 200);
        assert!(ok, "{name}");
        assert!(preview.contains("\x1b["), "{name}");
        let stripped = ansi::strip(&preview);
        let plain = stripped.strip_prefix("  ").unwrap_or(&stripped);
        let lines: Vec<String> = plain
            .replace("\n  ", "\n")
            .split('\n')
            .map(|l| l.trim_end_matches(' ').to_string())
            .collect();
        assert_eq!(
            lines.join("\n"),
            command.replace('\t', "    "),
            "{name}"
        );
        assert_eq!(
            ansi::strip(&highlight_source(source, language)),
            source,
            "{name}"
        );
    }
}

/// `TestScriptRangeFallback`.
#[test]
fn test_script_range_fallback() {
    let commands = [
        "ls -la",
        "cat <<'EOF'\nhello\nEOF",
        "python3 script.py",
        "python3 -c 'unfinished",
        "python3 -c 'print(''hi'')'",
        "node -c 'console.log(1)'",
        "python3 -e 'print(1)'",
        "echo python3 <<'PY'\nprint(1)\nPY",
    ];
    for command in commands {
        let (_, _, _, ok) = script_range(command);
        assert!(!ok, "{command}");
    }
}

/// `TestCommandPreviewFallback`.
#[test]
fn test_command_preview_fallback() {
    let (preview, ok) = command_preview("ls -la", 80);
    assert!(!ok);
    assert!(preview.is_empty());
    for command in ["echo hello\necho world", "python3 -c 'unfinished\nscript"] {
        let (preview, ok) = command_preview(command, 80);
        assert!(ok, "{command}");
        let plain = ansi::strip(&preview);
        for line in command.split('\n') {
            assert!(plain.contains(line), "{command}");
        }
    }
}

/// `TestCommandPreviewWrapsANSI`.
#[test]
fn test_command_preview_wraps_ansi() {
    let command = "python3 <<'PY'\nprint('a long string with unicode: 界界界')\nPY";
    let (preview, ok) = command_preview(command, 22);
    assert!(ok);
    for line in preview.split('\n') {
        assert!(lipgloss::width(line) <= 22, "{line:?}");
        assert!(!ansi::strip(line).contains('\x1b'), "{line:?}");
    }
}

/// `TestRenderShellScript`.
#[test]
fn test_render_shell_script() {
    let command = "python3 <<'PY'\nprint(123)\nPY";
    let raw = serde_json::to_string(&serde_json::json!({ "cmd": command })).unwrap();
    let mut msg = tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: TOOL_NAME_SHELL.into(),
                arguments: raw,
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_SHELL.into(),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    msg.content = "123".into();
    let mut s = Spinner::new(
        Runtime::new_snapshot_runtime(Duration::ZERO),
        Mode::SpinnerOnly,
        styles::current().spinner_dots_accent_style.clone(),
    );
    let extract = toolcommon::extract_field::<RunShellArgs, _>(|a: RunShellArgs| a.cmd);
    let view = shell::render_shell(&msg, &mut s, &StaticSessionState::default(), 80, 0, &extract);
    let plain = ansi::strip(&view);
    assert!(plain.contains("print(123)"), "{plain}");
    assert!(plain.contains("123"));
    assert!(plain.contains("shell"));
    assert!(
        plain.find("shell").expect("shell") < plain.find("python3").expect("python3"),
        "{plain}"
    );
    let lines: Vec<&str> = plain.split('\n').collect();
    assert!(lines[lines.len() - 1].contains("123"), "{plain}");

    let state = EmbeddedSessionState::default();
    state.toggle_hide_tool_results();
    let hidden = ansi::strip(&shell::render_shell(
        &msg,
        &mut s,
        &state,
        80,
        0,
        &extract,
    ));
    assert!(hidden.contains("shell"), "{hidden}");
    assert!(!hidden.contains("print(123)"), "{hidden}");
}

/// `TestShellSpinnerDotsRefreshOnThemeChange` (theme_refresh_test.go).
///
/// Deviation: Go drives the refresh through `messages.ThemeChangedMsg`;
/// the tree has no theme-changed message — the themed spinner re-renders
/// its frames inside `view()` when the palette changes — so the test
/// applies the theme directly and re-renders.
#[test]
fn test_shell_spinner_dots_refresh_on_theme_change() {
    let _guard = styles::test_lock();
    let original = styles::current_theme();
    // Go's `t.Cleanup`: restore the ambient theme even on panic, so a
    // failed assertion cannot leak the light theme into later tests
    // (declared after `_guard`, so it drops first — still under the lock).
    struct ThemeRestorer(Arc<styles::Theme>);
    impl Drop for ThemeRestorer {
        fn drop(&mut self) {
            styles::apply_theme(Some(Arc::clone(&self.0)));
        }
    }
    let _restorer = ThemeRestorer(Arc::clone(&original));

    let dark = styles::default_theme();
    let light = styles::load_theme(styles::DEFAULT_LIGHT_THEME_REF)
        .expect("default light theme loads");
    styles::apply_theme(Some(Arc::new(dark.clone())));
    let old_accent = styles::current().accent;

    let ar = Runtime::new();
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(Message {
        tool_call: ToolCall {
            function: FunctionCall {
                name: TOOL_NAME_SHELL.into(),
                arguments: r#"{"cmd":"ls -la"}"#.into(),
            },
            ..Default::default()
        },
        tool_status: ToolStatus::Running,
        ..Default::default()
    }));
    let mut view = shell::new(
        ar,
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    view.set_size(80, 1);

    let frames = crate::animation::CHAT.frames();
    assert!(
        contains_dots(&view.view(), old_accent, &frames),
        "spinner dots must use the dark theme's color"
    );

    styles::apply_theme(Some(Arc::clone(&light)));
    let new_accent = styles::current().accent;
    assert_ne!(old_accent, new_accent, "test themes must differ in accent color");

    let out = view.view();
    assert!(
        contains_dots(&out, new_accent, &frames),
        "spinner dots must use the new theme's color, got {out:?}"
    );
    assert!(
        !contains_dots(&out, old_accent, &frames),
        "spinner dots must not keep the previous theme's color, got {out:?}"
    );
}

/// The tool box rewrites ANSI styling around the glyph.
fn contains_dots(out: &str, fg: Color, frames: &crate::animation::Frames) -> bool {
    let prefix = color_prefix(fg);
    (0..frames.len()).any(|i| {
        let frame = frames.get(i).unwrap_or("");
        out.contains(&format!("{prefix}{frame}"))
    })
}

fn color_prefix(c: Color) -> String {
    let (r, g, b) = c.rgb();
    format!("\x1b[38;2;{r};{g};{b}m")
}
