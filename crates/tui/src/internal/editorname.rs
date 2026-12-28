//! Port of `docker-agent/pkg/tui/internal/editorname/editorname.go`.

use std::path::Path;
use std::process::{Command, Stdio};

const EDITOR_PREFIXES: &[(&str, &str)] = &[
    ("code", "VSCode"),
    ("cursor", "Cursor"),
    ("nvim", "Neovim"),
    ("vim", "Vim"),
    ("vi", "Vi"),
    ("nano", "Nano"),
    ("emacs", "Emacs"),
    ("subl", "Sublime Text"),
    ("sublime", "Sublime Text"),
    ("atom", "Atom"),
    ("gedit", "gedit"),
    ("kate", "Kate"),
    ("notepad++", "Notepad++"),
    ("notepad", "Notepad"),
    ("textmate", "TextMate"),
    ("mate", "TextMate"),
    ("zed", "Zed"),
];

/// Returns a friendly display name for the configured external editor (`FromEnv`).
pub fn from_env(visual: &str, editor_env: &str) -> String {
    let editor_cmd = if !visual.is_empty() {
        visual
    } else {
        editor_env
    };
    if editor_cmd.is_empty() {
        if cfg!(windows) {
            return "Notepad".to_string();
        }
        return "Vi".to_string();
    }

    let Some(executable) = editor_cmd.split_whitespace().next() else {
        return "$EDITOR".to_string();
    };

    let base_name = Path::new(executable)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(executable);

    for &(prefix, name) in EDITOR_PREFIXES {
        if base_name.starts_with(prefix) {
            return name.to_string();
        }
    }

    let mut chars = base_name.chars();
    if let Some(first) = chars.next() {
        let upper: String = first.to_uppercase().collect();
        return format!("{upper}{}", chars.as_str());
    }

    "$EDITOR".to_string()
}

/// Builds the `Command` that opens `path` in the configured external editor (`Command`).
pub fn command(path: &str) -> Command {
    let visual = std::env::var("VISUAL").unwrap_or_default();
    let editor = std::env::var("EDITOR").unwrap_or_default();
    command_from_env(&visual, &editor, path)
}

/// Builds the editor command from raw environment values (`CommandFromEnv`).
pub fn command_from_env(visual: &str, editor_env: &str, path: &str) -> Command {
    let raw = if !visual.is_empty() {
        visual
    } else {
        editor_env
    };
    let mut parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.is_empty() {
        if cfg!(windows) {
            parts.push("notepad");
        } else {
            parts.push("vi");
        }
    }
    let mut cmd = Command::new(parts[0]);
    cmd.args(&parts[1..]);
    cmd.arg(path);
    cmd.stdin(Stdio::inherit());
    cmd.stdout(Stdio::inherit());
    cmd.stderr(Stdio::inherit());
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd_args(cmd: &Command) -> Vec<String> {
        let mut out = vec![cmd.get_program().to_string_lossy().into_owned()];
        out.extend(cmd.get_args().map(|a| a.to_string_lossy().into_owned()));
        out
    }

    // TestFromEnv (adapted: Rust &str cannot hold invalid UTF-8 `\xff`)
    #[test]
    fn test_from_env() {
        let platform_default = if cfg!(windows) { "Notepad" } else { "Vi" };
        let cases = [
            ("VSCode", "", "code", "VSCode"),
            ("VSCode with args", "", "code --wait", "VSCode"),
            ("VSCode with full path", "", "/usr/local/bin/code --wait", "VSCode"),
            ("Vim", "", "vim", "Vim"),
            ("Neovim", "", "nvim", "Neovim"),
            ("Cursor", "", "cursor", "Cursor"),
            ("Unknown editor", "", "myeditor", "Myeditor"),
            ("Unknown editor with full path", "", "/opt/bin/myeditor", "Myeditor"),
            ("Empty (uses platform default)", "", "", platform_default),
            ("VSCode Insiders", "", "code-insiders", "VSCode"),
            ("Neovim Qt", "", "nvim-qt", "Neovim"),
            ("Vim GTK", "", "vim-gtk3", "Vim"),
            ("VISUAL takes precedence over EDITOR", "code", "vim", "VSCode"),
            ("VISUAL with args takes precedence", "code --wait", "vim", "VSCode"),
            ("Whitespace-only command falls back to $EDITOR", "", "   ", "$EDITOR"),
            ("Unicode whitespace around command", "", "\u{2003}/usr/bin/vim\u{00a0}--clean", "Vim"),
            ("Whitespace-only VISUAL masks EDITOR", "\u{2003}\t\n", "vim", "$EDITOR"),
            ("Nano", "", "nano", "Nano"),
            ("Emacs", "", "emacs -nw", "Emacs"),
            ("Sublime Text via subl", "", "subl --wait", "Sublime Text"),
            ("Zed", "", "zed --wait", "Zed"),
            ("Unknown editor with multi-byte first rune", "", "édit", "Édit"),
        ];

        for (name, visual, editor_env, want) in cases {
            assert_eq!(from_env(visual, editor_env), want, "{name}");
        }
    }

    // TestCommandFromEnv
    #[test]
    fn test_command_from_env() {
        let fallback = if cfg!(windows) { "notepad" } else { "vi" };
        let cases: [(&str, &str, &str, Vec<&str>); 6] = [
            ("EDITOR only", "", "nano", vec!["nano", "/tmp/draft.md"]),
            (
                "VISUAL takes precedence over EDITOR",
                "code --wait",
                "vim",
                vec!["code", "--wait", "/tmp/draft.md"],
            ),
            (
                "extra tokens stay ordered before the path",
                "",
                "emacs -nw -q",
                vec!["emacs", "-nw", "-q", "/tmp/draft.md"],
            ),
            (
                "neither set falls back to the platform editor",
                "",
                "",
                vec![fallback, "/tmp/draft.md"],
            ),
            (
                "whitespace-only VISUAL masks EDITOR",
                "   ",
                "vim",
                vec![fallback, "/tmp/draft.md"],
            ),
            (
                "no shell evaluation",
                "",
                r#"vim -c "set ft""#,
                vec!["vim", "-c", r#""set"#, r#"ft""#, "/tmp/draft.md"],
            ),
        ];

        for (name, visual, editor_env, want) in cases {
            let cmd = command_from_env(visual, editor_env, "/tmp/draft.md");
            let want_vec: Vec<String> = want.into_iter().map(String::from).collect();
            assert_eq!(cmd_args(&cmd), want_vec, "{name}");
        }
    }

    // TestCommandReadsEnvironment
    #[test]
    fn test_command_reads_environment() {
        let prev_visual = std::env::var_os("VISUAL");
        let prev_editor = std::env::var_os("EDITOR");
        std::env::set_var("VISUAL", "code --wait");
        std::env::set_var("EDITOR", "vim");

        let cmd = command("/tmp/draft.md");
        assert_eq!(
            cmd_args(&cmd),
            vec!["code", "--wait", "/tmp/draft.md"]
        );

        match prev_visual {
            Some(v) => std::env::set_var("VISUAL", v),
            None => std::env::remove_var("VISUAL"),
        }
        match prev_editor {
            Some(v) => std::env::set_var("EDITOR", v),
            None => std::env::remove_var("EDITOR"),
        }
    }
}
