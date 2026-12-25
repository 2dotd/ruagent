//! Port of `pkg/leantui/commands.go` (root package): the slash commands
//! the lean TUI handles itself.
//!
//! No Go test file exists for this module; one sanity test is added (the
//! usage/settings precedent, ledger deviation 13).

use crate::ui::commands::{Command, CommandKind};

/// `builtinCommands`: the built-in slash commands. Go's struct literals
/// leave `Value` and `MatchScore` at their zero values, so every command
/// here has an empty value and no matcher.
pub fn builtin_commands() -> Vec<Command> {
    vec![
        Command::new("new", "Start a new session", "", CommandKind::Builtin),
        Command::new(
            "sessions",
            "Resume a session from the current directory",
            "",
            CommandKind::Builtin,
        ),
        Command::new(
            "compact",
            "Summarize and compact the conversation",
            "",
            CommandKind::Builtin,
        ),
        Command::new(
            "model",
            "Change the model for the current agent",
            "",
            CommandKind::Builtin,
        ),
        Command::new(
            "effort",
            "Set the model's reasoning effort (usage: /effort <level>)",
            "",
            CommandKind::Builtin,
        ),
        Command::new(
            "btw",
            "Ask a side question without affecting the conversation (usage: /btw <question>)",
            "",
            CommandKind::Builtin,
        ),
        Command::new("copy", "Copy the last assistant response", "", CommandKind::Builtin),
        Command::new("clear", "Clear the screen", "", CommandKind::Builtin),
        Command::new(
            "settings",
            "Change lean TUI settings",
            "",
            CommandKind::Builtin,
        ),
        Command::new(
            "help",
            "Show keyboard shortcuts and commands",
            "",
            CommandKind::Builtin,
        ),
        Command::new("exit", "Exit", "", CommandKind::Builtin),
        Command::new("quit", "Exit", "", CommandKind::Builtin),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sanity check (no Go test file): 12 builtins, Go order, all Builtin,
    // empty value + no matcher (Go zero values).
    #[test]
    fn builtin_commands_goldens() {
        let cmds = builtin_commands();
        assert_eq!(12, cmds.len());
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            vec![
                "new",
                "sessions",
                "compact",
                "model",
                "effort",
                "btw",
                "copy",
                "clear",
                "settings",
                "help",
                "exit",
                "quit"
            ],
            names
        );
        for c in &cmds {
            assert_eq!(CommandKind::Builtin, c.kind);
            assert!(c.value.is_empty());
            assert!(c.match_score.is_none());
        }
    }
}
