//! Port of `docker-agent/pkg/leantui/leantui.go` (`Config`, `Run`, window title helpers).

use std::sync::Arc;

use anyhow::Result;
use ruagent_app::app::App;
use ruagent_core::context::Context;

use crate::shims::history::History;

pub const DEFAULT_APP_NAME: &str = "docker agent";

/// Wires the lean TUI to a prepared `App` and the initial run parameters (`Config`).
pub struct Config {
    pub app: Arc<App>,
    pub working_dir: String,
    pub cleanup: Option<Box<dyn FnOnce() + Send>>,
    pub history: Option<History>,

    pub first_message: Option<String>,
    pub first_message_attachment: String,
    pub queued_messages: Vec<String>,

    pub app_name: String,
    pub disabled_commands: Vec<String>,
    pub render_images: Option<bool>,
    /// Displays the ASCII-art welcome banner. Defaults to true when `None`.
    pub show_banner: Option<bool>,
    /// Overrides the ASCII-art welcome banner.
    pub banner: Option<Vec<String>>,
}

/// Formats the terminal window title (`formatWindowTitle`).
pub fn format_window_title(app_name: &str, session_title: &str) -> String {
    let app_name = if app_name.is_empty() {
        DEFAULT_APP_NAME
    } else {
        app_name
    };
    let title = session_title.trim();
    if title.is_empty() {
        app_name.to_string()
    } else {
        format!("{app_name}: {title}")
    }
}

/// Drives the lean TUI until the user exits (`Run`).
///
/// Currently returns an error until `ui/screen.rs`, `ui/transcript.rs`,
/// `ui/autocomplete.rs`, `update.rs`, and `events.rs` are wired.
pub async fn run(_ctx: &Context, cfg: Config) -> Result<()> {
    if let Some(cleanup) = cfg.cleanup {
        cleanup();
    }
    anyhow::bail!("lean TUI event loop is waiting for ui/screen and update/events controller modules")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_window_title_cases() {
        assert_eq!(format_window_title("", ""), "docker agent");
        assert_eq!(format_window_title("my-app", ""), "my-app");
        assert_eq!(
            format_window_title("my-app", "  Fix bug  "),
            "my-app: Fix bug"
        );
    }
}
