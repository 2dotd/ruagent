//! Port of `docker-agent/pkg/tui/commands/commands.go`.

use std::sync::Arc;

use crate::tea::Cmd;

/// Function that executes a command with an optional argument (`ExecuteFunc`).
pub type ExecuteFunc = Arc<dyn Fn(&str) -> Cmd + Send + Sync>;

/// Callback returning argument candidates for a command (`CompleteArgument`).
pub type CompleteArgumentFn = Arc<dyn Fn() -> Vec<ArgumentCandidate> + Send + Sync>;

/// Category of commands (`commands.Category`).
#[derive(Clone, Default)]
pub struct Category {
    pub name: String,
    pub commands: Vec<Item>,
}

/// One completable value for a command's argument (`ArgumentCandidate`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArgumentCandidate {
    pub label: String,
    pub description: String,
    pub disabled: bool,
}

/// Single command in the palette (`commands.Item`).
#[derive(Clone, Default)]
pub struct Item {
    pub id: String,
    pub label: String,
    pub description: String,
    pub category: String,
    pub slash_command: String,
    pub execute: Option<ExecuteFunc>,
    pub hidden: bool,
    pub immediate: bool,
    pub message_only: bool,
    pub complete_argument: Option<CompleteArgumentFn>,
}

/// Slash-command parser over command categories (`commands.Parser`).
#[derive(Clone, Default)]
pub struct Parser {
    categories: Vec<Category>,
}

impl Parser {
    pub fn new(categories: Vec<Category>) -> Self {
        Self { categories }
    }

    pub fn parse(&self, input: &str) -> Cmd {
        self.resolve(input).0
    }

    /// Resolves `input` and reports whether the result can be dispatched synchronously (`Resolve`).
    pub fn resolve(&self, input: &str) -> (Cmd, bool) {
        let Some((item, arg)) = self.lookup(input) else {
            return (Cmd::none(), false);
        };
        let cmd = item
            .execute
            .as_ref()
            .map_or_else(Cmd::none, |f| f(arg));
        (cmd, item.message_only)
    }

    /// Finds an immediate command without invoking its handler (`Lookup`).
    pub fn lookup<'a>(&self, input: &'a str) -> Option<(&Item, &'a str)> {
        if !input.starts_with('/') {
            return None;
        }
        let (name, arg) = match input.split_once(' ') {
            Some((n, a)) => (n, a),
            None => (input, ""),
        };
        for cat in &self.categories {
            for item in &cat.commands {
                if item.slash_command == name && item.immediate {
                    return Some((item, arg));
                }
            }
        }
        None
    }
}
