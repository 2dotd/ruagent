//! Port of `docker-agent/pkg/tui/components/editor/completions/completion.go`.

pub mod command;
pub mod file;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::components::completion::{Item, MatchMode};

pub use command::NewCommandCompletion;
pub use file::{load_file_items, NewFileCompletion, NewFileCompletionAt};

pub trait Completion: Send + Sync {
    fn trigger(&self) -> &str;
    fn items(&self) -> Vec<Item>;
    fn requires_empty_editor(&self) -> bool;
    fn match_mode(&self) -> MatchMode;

    fn as_async_loader(&self) -> Option<&dyn AsyncLoader> {
        None
    }

    fn as_argument_completer(&self) -> Option<&dyn ArgumentCompleter> {
        None
    }
}

/// Optional interface for completions that support async loading (`AsyncLoader`).
pub trait AsyncLoader: Send + Sync {
    fn load_initial_items_async(&self, cancel: &CancellationToken) -> mpsc::Receiver<Vec<Item>>;
    fn load_items_async(&self, cancel: &CancellationToken) -> mpsc::Receiver<Vec<Item>>;
}

/// Optional interface for a completion source that can complete a command's argument (`ArgumentCompleter`).
pub trait ArgumentCompleter: Send + Sync {
    fn argument_items(&self, line: &str) -> Option<Vec<Item>>;
}
