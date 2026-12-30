//! Port of `docker-agent/pkg/tui/visibility.go`: pauses animations while the
//! tmux pane showing the TUI is hidden.

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crate::page::chat;
use crate::tea::{self, Cmd};

use super::model::AppModel;

const TMUX_VISIBILITY_INTERVAL: Duration = Duration::from_secs(1);
const TMUX_VISIBILITY_FORMAT: &str =
    "#{window_active_clients} #{window_zoomed_flag} #{pane_active} #{pane_tty}";
const TMUX_CLIENT_FORMAT: &str = "#{client_control_mode} #{P:#{pane_mode} }";

/// Go `tmuxVisibilityPollMsg`.
pub(crate) struct TmuxVisibilityPollMsg;

/// Go `tmuxVisibilityMsg`.
pub(crate) struct TmuxVisibilityMsg {
    pub(crate) hidden: bool,
    pub(crate) generation: u64,
}

/// Probes whether the pane is hidden (Go `tmuxVisibilityProbe`).
pub(crate) type VisibilityProbe = Arc<dyn Fn() -> bool + Send + Sync>;

impl AppModel {
    /// Go `initTmuxVisibilityCmd`.
    pub(crate) fn init_tmux_visibility_cmd(&mut self) -> Cmd {
        let pane = std::env::var("TMUX_PANE").unwrap_or_default();
        if std::env::var("TMUX").unwrap_or_default().is_empty()
            || pane.is_empty()
            || self.tmux_visibility_probe.is_some()
        {
            return Cmd::none();
        }
        self.tmux_visibility_probe = Some(Arc::new(move || tmux_pane_hidden(&pane)));
        self.check_tmux_visibility_cmd()
    }

    /// Go `checkTmuxVisibilityCmd`: the probe is bounded by a 1s timeout.
    pub(crate) fn check_tmux_visibility_cmd(&self) -> Cmd {
        let Some(probe) = self.tmux_visibility_probe.clone() else {
            return Cmd::none();
        };
        let generation = self.visibility_generation;
        Cmd::new(async move {
            let hidden = tokio::time::timeout(
                Duration::from_secs(1),
                tokio::task::spawn_blocking(move || probe()),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false);
            Some(tea::msg(TmuxVisibilityMsg { hidden, generation }))
        })
    }

    /// Go `handleTmuxVisibility`.
    pub(crate) fn handle_tmux_visibility(&mut self, msg: &TmuxVisibilityMsg) -> Cmd {
        let mut cmds = Vec::new();
        if msg.generation == self.visibility_generation {
            cmds.push(self.set_pane_hidden(msg.hidden));
        }
        if self.tmux_visibility_probe.is_some() {
            // Poll independently of focus events: an unfocused split can become visible.
            cmds.push(tea::tick(TMUX_VISIBILITY_INTERVAL, |_| {
                tea::msg(TmuxVisibilityPollMsg)
            }));
        }
        tea::batch(cmds)
    }

    /// Go `setPaneHidden`.
    pub(crate) fn set_pane_hidden(&mut self, hidden: bool) -> Cmd {
        if self.pane_hidden == hidden {
            return Cmd::none();
        }
        self.pane_hidden = hidden;
        if !hidden {
            return self.ar.resume();
        }
        self.reset_resize_grips();
        self.tab_bar.cancel_hover();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            tab.editor.banner_mut().clear_hover();
            chat::cancel_startup_banner(tab.chat_page.as_mut());
        }
        self.context_bar.cancel();
        self.ar.pause();
        if self.composer.motion.running() {
            self.composer.motion.cancel();
            self.composer.history_value.clear();
            self.composer.rows = self.composer.target;
            return self.layout_composer();
        }
        Cmd::none()
    }
}

/// Go `tmuxPaneHidden`.
fn tmux_pane_hidden(pane: &str) -> bool {
    let out = Command::new("tmux")
        .args([
            "display-message",
            "-p",
            "-t",
            pane,
            TMUX_VISIBILITY_FORMAT,
            ";",
            "list-clients",
            "-F",
            TMUX_CLIENT_FORMAT,
        ])
        .output();
    match out {
        Ok(out) if out.status.success() => {
            tmux_visibility_hidden(&String::from_utf8_lossy(&out.stdout), &stdout_tty())
        }
        _ => false,
    }
}

/// The device of our stdout (Go `os.Stdout.Stat()`).
fn stdout_tty() -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/dev/stdout")
            .ok()
            .map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn path_identity(path: &str) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Go `tmuxVisibilityHidden`.
pub(crate) fn tmux_visibility_hidden(out: &str, our_tty: &Option<(u64, u64)>) -> bool {
    let out = out.strip_suffix('\n').unwrap_or(out);
    let lines: Vec<&str> = out.split('\n').collect();
    // Control frontends and chooser previews can display otherwise hidden panes.
    for client in &lines[1..] {
        let fields: Vec<&str> = client.split_whitespace().collect();
        if fields.first() != Some(&"0") {
            return false;
        }
        for mode in &fields[1..] {
            if !matches!(*mode, "copy-mode" | "view-mode" | "buffer-mode") {
                return false;
            }
        }
    }
    let fields: Vec<&str> = lines[0].split_whitespace().collect();
    if fields.len() != 4 || !matches!(fields[1], "0" | "1") || !matches!(fields[2], "0" | "1") {
        return false;
    }
    let Ok(clients) = fields[0].parse::<i64>() else {
        return false;
    };
    if clients < 0 {
        return false;
    }
    // Inactive split panes are visible unless another pane is zoomed.
    if clients > 0 && (fields[1] == "0" || fields[2] == "1") {
        return false;
    }
    // GUI terminals can inherit TMUX from an unrelated pane.
    match (path_identity(fields[3]), our_tty) {
        (Some(pane), Some(ours)) => pane == *ours,
        _ => false,
    }
}
