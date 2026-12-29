//! Port of `pkg/board/tui`: the full-screen Kanban TUI for
//! `docker agent board`.
//!
//! | Go file | Rust module |
//! |---|---|
//! | `tui.go` | this module (model, messages, key bindings, update) |
//! | `view.go` | [`view`] |
//! | `dialogs.go` | [`dialogs`] |
//! | `dirpicker.go` | [`dirpicker`] |
//! | bubbles `viewport` subset | [`viewport`] |
//! | bubbletea program + `tea.ExecProcess`/`tea.Suspend` | [`terminal`] |
//!
//! Go's model holds `*board.Card` pointers; the Rust model owns card
//! copies (the engine hands out copies either way and `reload` replaces
//! them wholesale).

mod dialogs;
mod dirpicker;
mod terminal;
mod view;
mod viewport;

#[cfg(test)]
mod tests;

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use ruagent_core::Context;
use ruagent_tui::animation::{self, Runtime, Subscription};
use ruagent_tui::bubbles::key::{self, Binding};
use ruagent_tui::core as tuicore;
use ruagent_tui::lipgloss::Color;
use ruagent_tui::styles;
use ruagent_tui::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    MouseWheelMsg, Msg, WindowSizeMsg,
};
use tokio::sync::mpsc;

use crate::app::{App, Project};
use crate::model::{Card, Column};

pub(crate) use dialogs::*;
pub(crate) use dirpicker::*;
pub(crate) use view::*;

/// Starts the board TUI and blocks until the user quits (Go `Run`).
pub async fn run(ctx: Context) -> anyhow::Result<()> {
    // The engine notifies changes from watcher tasks; a bounded channel
    // coalesces bursts and the model turns receives into refreshes.
    let (tx, rx) = mpsc::channel::<()>(16);
    let app = App::new(
        ctx,
        Arc::new(move || {
            let _ = tx.try_send(());
        }),
    )?;
    let m = BoardModel::new(Arc::new(app), rx);
    terminal::run(m).await
}

// --- messages ---

/// The engine changed: re-snapshot the cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RefreshMsg;

/// Shows a transient message in the footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlashMsg {
    pub text: String,
    pub is_err: bool,
}

/// Hides an expired footer message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClearFlashMsg {
    pub id: i32,
}

/// Carries the tmux attach command for a card whose agent answered its
/// readiness probe.
pub(crate) struct AttachReadyMsg {
    pub cmd: tokio::process::Command,
}

/// The readiness probe failed; the attach guard is released and the error
/// shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachFailedMsg {
    pub err: String,
}

/// The user detached from a card's tmux session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachDoneMsg {
    pub err: Option<String>,
}

/// The shell returned the terminal to the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellDoneMsg {
    pub err: Option<String>,
}

/// Carries a card's worktree diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiffLoadedMsg {
    pub card_id: String,
    pub title: String,
    pub diff: String,
    pub offset: i32,
}

/// Re-reads an open diff dialog's worktree diff, keeping the scroll
/// position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReloadDiffMsg {
    pub card_id: String,
    pub title: String,
    pub offset: i32,
}

/// A new card landed in the first column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CardCreatedMsg;

/// The selected card landed in another column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CardMovedMsg {
    pub col_idx: i32,
}

/// Closes the active dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CloseDialogMsg;

/// Creates a card from the new-card dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubmitNewCardMsg {
    pub project: Project,
    pub prompt: String,
}

/// Adds a project from the projects dialog, or updates the one named
/// `old_name` when set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubmitProjectMsg {
    pub project: Project,
    pub old_name: String,
}

/// An add/update was validated and persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectSavedMsg {
    pub name: String,
    pub old_name: String,
}

/// Removes a project from the projects dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeleteProjectMsg {
    pub name: String,
}

/// Reorders a project; `delta` < 0 moves it up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MoveProjectMsg {
    pub name: String,
    pub delta: i32,
}

/// Saves a column prompt from the prompt editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubmitPromptMsg {
    pub col_id: String,
    pub prompt: String,
}

/// Adds a column, or updates the one with id `old_id` when set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubmitColumnMsg {
    pub column: Column,
    pub old_id: String,
}

/// Removes a column from the columns dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeleteColumnMsg {
    pub id: String,
}

/// Reorders a column; `delta` < 0 moves it left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MoveColumnMsg {
    pub id: String,
    pub delta: i32,
}

/// Opens the prompt editor for a column, from the columns dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditColumnPromptMsg {
    pub column: Column,
}

/// Deletes a card after confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmDeleteMsg {
    pub card_id: String,
}

/// `tea.SuspendMsg`: requests a terminal suspend (ctrl+z). The driver
/// suspends between [`BoardModel::before_terminal_suspend`] and `update`,
/// then delivers the message back, like Bubble Tea.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SuspendMsg;

/// `tea.ResumeMsg`: the program resumed after a suspend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResumeMsg;

/// `tea.ExecProcess`: hands the terminal to `cmd` until it exits, then
/// delivers `on_exit(err)`.
pub(crate) struct ExecProcessMsg {
    pub cmd: tokio::process::Command,
    pub on_exit: Box<dyn FnOnce(Option<String>) -> Msg + Send>,
}

fn exec_process(
    cmd: tokio::process::Command,
    on_exit: impl FnOnce(Option<String>) -> Msg + Send + 'static,
) -> Cmd {
    let msg = ExecProcessMsg {
        cmd,
        on_exit: Box::new(on_exit),
    };
    Cmd::from_fn(move || Some(tea::msg(msg)))
}

/// A modal overlay. Dialogs emit model-level messages (via commands) to
/// request actions; the model owns all engine calls. Go returns the next
/// dialog from `Update`; every board dialog returns itself, so the Rust
/// trait updates in place.
pub(crate) trait Dialog: Send + Any {
    fn init(&mut self) -> Cmd;
    fn update(&mut self, msg: &Msg) -> Cmd;
    fn view(&mut self, width: i32, height: i32) -> String;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

// --- key bindings ---

/// The board's key bindings (Go `keyMap`).
pub(crate) struct KeyMap {
    pub left: Binding,
    pub right: Binding,
    pub up: Binding,
    pub down: Binding,
    pub first: Binding,
    pub last: Binding,
    pub new: Binding,
    pub attach: Binding,
    pub diff: Binding,
    pub move_fwd: Binding,
    pub move_back: Binding,
    pub move_to: Binding,
    pub delete: Binding,
    pub projects: Binding,
    pub columns: Binding,
    pub prompt: Binding,
    pub editor: Binding,
    pub shell: Binding,
    pub help: Binding,
    pub quit: Binding,
}

fn bind(keys: &[&str], help_key: &str, desc: &str) -> Binding {
    Binding::new().with_keys(keys).with_help(help_key, desc)
}

/// The board keys. The quit binding merges the user's remapped global quit
/// keys (Go `resolveKeys`), so a remapped quit works here too.
pub(crate) static KEYS: LazyLock<KeyMap> = LazyLock::new(|| {
    let mut quit_keys = vec!["q".to_string()];
    quit_keys.extend(tuicore::get_keys().quit.keys().iter().cloned());
    KeyMap {
        left: bind(&["left", "h"], "←/h", "previous column"),
        right: bind(&["right", "l"], "→/l", "next column"),
        up: bind(&["up", "k"], "↑/k", "previous card"),
        down: bind(&["down", "j"], "↓/j", "next card"),
        first: bind(&["g", "home"], "g", "first card"),
        last: bind(&["G", "end"], "G", "last card"),
        new: bind(&["n"], "n", "new card"),
        attach: bind(&["enter"], "enter", "attach to agent (ctrl+q detaches)"),
        diff: bind(&["d"], "d", "view diff"),
        move_fwd: bind(&["]", "shift+right", "L"], "]", "move card forward"),
        move_back: bind(&["[", "shift+left", "H"], "[", "move card back"),
        move_to: bind(
            &["1", "2", "3", "4", "5", "6", "7", "8", "9"],
            "1-9",
            "move card to column N",
        ),
        delete: bind(&["x", "backspace", "delete"], "x", "delete card"),
        projects: bind(&["p"], "p", "manage projects"),
        columns: bind(&["c"], "c", "manage columns"),
        prompt: bind(&["e"], "e", "edit column prompt"),
        editor: bind(&["o"], "o", "open worktree in editor"),
        shell: bind(&["s"], "s", "open shell in worktree"),
        help: bind(&["?", "f1", "ctrl+h"], "?", "help"),
        quit: Binding::new().with_keys(&quit_keys).with_help("q", "quit"),
    }
});

fn matches(msg: &KeyPressMsg, b: &Binding) -> bool {
    key::matches(msg, &[b])
}

/// The flash display time (Go `4*time.Second`).
const FLASH_DURATION: Duration = Duration::from_secs(4);

// --- model ---

/// The top-level model of the board (Go `model`).
#[derive(Default)]
pub(crate) struct BoardModel {
    pub app: Option<Arc<App>>,
    refresh: Option<Arc<tokio::sync::Mutex<mpsc::Receiver<()>>>>,

    pub width: i32,
    pub height: i32,

    pub columns: Vec<Column>,
    /// Each column's cards in board order, keyed by column ID.
    pub cards: HashMap<String, Vec<Card>>,
    /// The configured projects, cached so `view` never takes the engine's
    /// config lock.
    pub projects: Vec<Project>,
    /// Each configured project's accent color, keyed by name.
    pub project_colors: HashMap<String, Color>,

    /// The cursor; `sel_row` is clamped per column.
    pub sel_col: i32,
    pub sel_row: i32,
    /// Each column's first visible card index.
    pub scroll: HashMap<String, i32>,
    /// The first visible column when the terminal is too narrow to fit the
    /// whole pipeline (see `column_window`).
    pub col_scroll: i32,

    /// Clickable hitboxes recorded by `render_header` / `render_footer`.
    pub proj_start_x: i32,
    pub proj_end_x: i32,
    pub wt_start_x: i32,
    pub wt_end_x: i32,

    pub animation_runtime: Option<Arc<Runtime>>,
    pub spinner_animation: Option<Subscription>,
    /// Handoffs can overlap while their messages are pending.
    pub terminal_handoffs: i32,

    pub flash: String,
    pub flash_id: i32,
    pub is_err: bool,

    pub dialog: Option<Box<dyn Dialog>>,

    /// Guards against queueing a second attach while one is being probed
    /// or is on screen.
    pub attaching: bool,

    /// The project of the most recently created card; the new-card dialog
    /// starts there.
    pub last_project: String,

    /// Back double-click-to-attach on cards.
    pub last_click_card: String,
    pub last_click_time: Option<Instant>,

    /// Drag-and-drop state: `drag_card_id` is the pressed card (a drag
    /// candidate), `dragging` turns true on the first motion event, and
    /// `drag_col` is the drop target column under the pointer (-1: none).
    pub drag_card_id: String,
    pub dragging: bool,
    pub drag_col: i32,
}

fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

/// The board's `len` as `i32` (layout math is signed, like Go's `int`).
fn ilen<T>(v: &[T]) -> i32 {
    v.len() as i32
}

impl BoardModel {
    pub(crate) fn new(app: Arc<App>, refresh: mpsc::Receiver<()>) -> Self {
        LazyLock::force(&KEYS);
        let mut m = BoardModel {
            app: Some(app),
            refresh: Some(Arc::new(tokio::sync::Mutex::new(refresh))),
            ..Default::default()
        };
        m.reload();
        m
    }

    /// Installs a dialog and runs its init command.
    pub(crate) fn open_dialog(&mut self, mut d: Box<dyn Dialog>) -> Cmd {
        self.reset_drag(); // the dialog captures the release: the drag cannot finish
        let cmd = d.init();
        self.dialog = Some(d);
        cmd
    }

    /// Re-snapshots columns and cards from the engine and clamps the
    /// selection.
    fn reload(&mut self) {
        let Some(app) = self.app.clone() else {
            return;
        };
        self.columns = app.columns();
        self.cards = group_cards(&self.columns, app.cards());
        self.projects = app.projects();
        self.project_colors = self
            .projects
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), project_color_at(i as i32)))
            .collect();
        self.clamp_selection();
        // A refresh can remove the dragged card or shrink the column list;
        // re-validate so a drop cannot act on stale state.
        if !self.drag_card_id.is_empty() {
            if self.card_by_id(&self.drag_card_id.clone()).is_none() {
                self.reset_drag();
            } else if self.drag_col >= ilen(&self.columns) {
                self.drag_col = -1;
            }
        }
    }

    fn clamp_selection(&mut self) {
        if self.columns.is_empty() {
            return;
        }
        self.sel_col = clamp(self.sel_col, 0, ilen(&self.columns) - 1);
        let n = ilen(self.selected_column_cards());
        self.sel_row = clamp(self.sel_row, 0, (n - 1).max(0));
    }

    fn selected_column_cards(&self) -> &[Card] {
        if self.columns.is_empty() {
            return &[];
        }
        self.cards
            .get(&self.columns[self.sel_col as usize].id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn selected_card(&self) -> Option<&Card> {
        self.selected_column_cards()
            .get(self.sel_row.max(0) as usize)
    }

    /// Finds a card anywhere on the board.
    fn card_by_id(&self, id: &str) -> Option<&Card> {
        self.cards.values().flatten().find(|c| c.id == id)
    }

    /// Turns engine change notifications into refresh messages.
    fn wait_refresh(&self) -> Cmd {
        let Some(rx) = self.refresh.clone() else {
            return Cmd::none();
        };
        Cmd::new(async move {
            rx.lock().await.recv().await?;
            Some(tea::msg(RefreshMsg))
        })
    }

    /// Whether any card is animating (starting or running).
    fn any_busy(&self) -> bool {
        self.cards.values().flatten().any(|c| c.status.busy())
    }

    fn stop_spinner(&mut self) {
        if let Some(s) = self.spinner_animation.as_mut() {
            s.stop();
        }
    }

    /// Keeps the clock running only while a busy card can render it.
    pub(crate) fn sync_spinner(&mut self) -> Cmd {
        if !self.any_busy() {
            self.stop_spinner();
            return Cmd::none();
        }
        if self.animation_runtime.is_none() {
            let ar = Runtime::new();
            self.spinner_animation = Some(Runtime::subscribe(&ar));
            if self.terminal_handoffs > 0 {
                ar.pause();
            }
            self.animation_runtime = Some(ar);
        }
        if self.spinner_animation.is_none() {
            let ar = self.animation_runtime.as_ref().unwrap();
            self.spinner_animation = Some(Runtime::subscribe(ar));
        }
        self.spinner_animation.as_mut().unwrap().start()
    }

    /// Bubble Tea handles `SuspendMsg` between the filter and `update`. The
    /// Windows implementation does not suspend; its clock must keep
    /// running uninterrupted (Go `beforeTerminalSuspend`).
    pub(crate) fn before_terminal_suspend(&mut self, msg: Msg) -> Msg {
        if msg.is::<SuspendMsg>() && !cfg!(windows) {
            self.pause_spinner();
        }
        msg
    }

    fn pause_spinner(&mut self) {
        self.terminal_handoffs += 1;
        if self.terminal_handoffs == 1 {
            if let Some(ar) = &self.animation_runtime {
                ar.pause();
            }
        }
    }

    fn resume_spinner(&mut self) -> Cmd {
        if self.terminal_handoffs == 0 {
            return Cmd::none();
        }
        self.terminal_handoffs -= 1;
        if self.terminal_handoffs == 0 {
            if let Some(ar) = &self.animation_runtime {
                return ar.resume();
            }
        }
        Cmd::none()
    }

    pub(crate) fn spinner_glyph(&self) -> String {
        let elapsed = self
            .animation_runtime
            .as_ref()
            .map(|ar| ar.now())
            .unwrap_or_default();
        animation::CHAT
            .frame_every_at(elapsed, animation::BOARD_SPINNER_FRAME_DURATION)
            .to_string()
    }

    pub(crate) fn update(&mut self, msg: Msg) -> Cmd {
        if msg.is::<SuspendMsg>() {
            // Bubble Tea has returned from suspend (even if releasing the
            // terminal failed and it will not send a ResumeMsg).
            if !cfg!(windows) {
                return self.resume_spinner();
            }
            return Cmd::none();
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            self.width = ws.width as i32;
            self.height = ws.height as i32;
            return Cmd::none();
        }
        if msg.is::<RefreshMsg>() {
            self.reload();
            return tea::batch(vec![self.wait_refresh(), self.sync_spinner()]);
        }
        if let Some(t) = msg.downcast_ref::<animation::TickMsg>() {
            let Some(ar) = self.animation_runtime.clone() else {
                self.stop_spinner();
                return Cmd::none();
            };
            if !self.any_busy() {
                self.stop_spinner();
                return Cmd::none();
            }
            if !ar.accept(t.clone()).1 {
                return Cmd::none();
            }
            return ar.continue_();
        }
        if let Some(f) = msg.downcast_ref::<FlashMsg>() {
            return self.set_flash(&f.text, f.is_err);
        }
        if let Some(c) = msg.downcast_ref::<ClearFlashMsg>() {
            if c.id == self.flash_id {
                self.flash.clear();
            }
            return Cmd::none();
        }
        if msg.is::<CardCreatedMsg>() {
            // Follow the new card: it lands at the end of the first column.
            self.dialog = None;
            self.reload();
            self.sel_col = 0;
            self.sel_row = (ilen(self.selected_column_cards()) - 1).max(0);
            return self.sync_spinner();
        }
        if let Some(mv) = msg.downcast_ref::<CardMovedMsg>() {
            // Follow the moved card: it lands at the end of its new column.
            self.reload();
            self.sel_col = clamp(mv.col_idx, 0, (ilen(&self.columns) - 1).max(0));
            self.sel_row = (ilen(self.selected_column_cards()) - 1).max(0);
            return self.sync_spinner();
        }
        let msg = match msg.downcast::<AttachReadyMsg>() {
            Ok(ready) => {
                // Exec leaves mouse mode: a drag in flight loses its release
                // and must not leak into the gestures after detach.
                self.reset_drag();
                self.pause_spinner();
                return exec_process(ready.cmd, |err| tea::msg(AttachDoneMsg { err }));
            }
            Err(m) => m,
        };
        if let Some(f) = msg.downcast_ref::<AttachFailedMsg>() {
            self.attaching = false;
            return self.set_flash(&f.err, true);
        }
        if let Some(d) = msg.downcast_ref::<AttachDoneMsg>() {
            self.attaching = false;
            let resume = self.resume_spinner();
            if let Some(err) = &d.err {
                let flash = self.set_flash(&format!("attach: {err}"), true);
                return tea::batch(vec![resume, flash]);
            }
            return resume;
        }
        if let Some(d) = msg.downcast_ref::<ShellDoneMsg>() {
            let resume = self.resume_spinner();
            if let Some(err) = &d.err {
                let flash = self.set_flash(&format!("shell: {err}"), true);
                return tea::batch(vec![resume, flash]);
            }
            return resume;
        }
        if let Some(d) = msg.downcast_ref::<DiffLoadedMsg>() {
            return self.open_dialog(Box::new(DiffDialog::new(
                &d.card_id, &d.title, &d.diff, d.offset,
            )));
        }
        if let Some(r) = msg.downcast_ref::<ReloadDiffMsg>() {
            return self.load_diff(&r.card_id, &r.title, r.offset);
        }
        if msg.is::<CloseDialogMsg>() {
            self.dialog = None;
            return Cmd::none();
        }
        if let Some(s) = msg.downcast_ref::<SubmitNewCardMsg>() {
            self.dialog = None;
            self.last_project = s.project.name.clone();
            return self.create_card(s.project.clone(), s.prompt.clone());
        }
        if let Some(s) = msg.downcast_ref::<SubmitProjectMsg>() {
            return self.save_project(s.project.clone(), s.old_name.clone());
        }
        if let Some(s) = msg.downcast_ref::<ProjectSavedMsg>() {
            self.reload();
            // A rename keeps the new-card dialog starting on the same project.
            if !s.old_name.is_empty() && self.last_project == s.old_name {
                self.last_project = s.name.clone();
            }
            let projects = self.projects.clone();
            if let Some(d) = self.projects_dialog() {
                if d.mode == ProjectsMode::Editing {
                    d.set_projects(projects);
                } else {
                    // The save is asynchronous and the user may have moved
                    // on: refresh without leaving the dialog's current view.
                    d.refresh_projects(projects);
                }
                d.select_project(&s.name); // the cursor follows the saved project
            }
            let action = if s.old_name.is_empty() {
                "added to"
            } else {
                "updated in"
            };
            return self.set_flash(&format!("Project {action} the global config"), false);
        }
        if let Some(s) = msg.downcast_ref::<DeleteProjectMsg>() {
            if let Some(app) = self.app.clone() {
                if let Err(e) = app.remove_project(&s.name) {
                    return self.set_flash(&e.to_string(), true);
                }
            }
            self.reload();
            let projects = self.projects.clone();
            if let Some(d) = self.projects_dialog() {
                d.set_projects(projects);
            }
            return Cmd::none();
        }
        if let Some(s) = msg.downcast_ref::<MoveProjectMsg>() {
            if let Some(app) = self.app.clone() {
                if let Err(e) = app.move_project(&s.name, s.delta as isize) {
                    return self.set_flash(&e.to_string(), true);
                }
            }
            self.reload();
            // Refresh without leaving the dialog's current view: the user
            // may already have opened the edit form or the confirmation.
            let projects = self.projects.clone();
            if let Some(d) = self.projects_dialog() {
                d.refresh_projects(projects);
                d.select_project(&s.name);
            }
            return Cmd::none();
        }
        if let Some(s) = msg.downcast_ref::<SubmitPromptMsg>() {
            self.dialog = None;
            if let Some(app) = self.app.clone() {
                if let Err(e) = app.set_column_prompt(&s.col_id, &s.prompt) {
                    return self.set_flash(&e.to_string(), true);
                }
            }
            self.reload();
            return self.set_flash("Prompt saved to the global config", false);
        }
        if let Some(s) = msg.downcast_ref::<SubmitColumnMsg>() {
            let saved = match self.app.clone() {
                Some(app) if s.old_id.is_empty() => app.add_column(s.column.clone()),
                Some(app) => app.update_column(&s.old_id, s.column.clone()),
                None => Ok(s.column.clone()),
            };
            let saved = match saved {
                Ok(c) => c,
                Err(e) => return self.set_flash(&e.to_string(), true),
            };
            self.reload();
            let columns = self.columns.clone();
            if let Some(d) = self.columns_dialog() {
                if d.mode == ColumnsMode::Editing {
                    d.set_columns(columns);
                } else {
                    d.refresh_columns(columns);
                }
                d.select_column(&saved.id);
            }
            let action = if s.old_id.is_empty() {
                "added to"
            } else {
                "updated in"
            };
            return self.set_flash(&format!("Column {action} the global config"), false);
        }
        if let Some(s) = msg.downcast_ref::<DeleteColumnMsg>() {
            if let Some(app) = self.app.clone() {
                if let Err(e) = app.remove_column(&s.id) {
                    return self.set_flash(&e.to_string(), true);
                }
            }
            self.reload();
            let columns = self.columns.clone();
            if let Some(d) = self.columns_dialog() {
                d.set_columns(columns);
            }
            return Cmd::none();
        }
        if let Some(s) = msg.downcast_ref::<MoveColumnMsg>() {
            if let Some(app) = self.app.clone() {
                if let Err(e) = app.move_column(&s.id, s.delta as isize) {
                    return self.set_flash(&e.to_string(), true);
                }
            }
            self.reload();
            let columns = self.columns.clone();
            if let Some(d) = self.columns_dialog() {
                d.refresh_columns(columns);
                d.select_column(&s.id);
            }
            return Cmd::none();
        }
        if let Some(s) = msg.downcast_ref::<EditColumnPromptMsg>() {
            return self.open_dialog(Box::new(PromptDialog::new(s.column.clone())));
        }
        if let Some(s) = msg.downcast_ref::<ConfirmDeleteMsg>() {
            self.dialog = None;
            return self.delete_card(s.card_id.clone());
        }

        if let Some(d) = self.dialog.as_mut() {
            // The global quit binding (ctrl+c by default, user-remappable)
            // always quits, even while a dialog captures the keyboard. Plain
            // q stays with the dialog: it may be typed text.
            if let Some(press) = msg.downcast_ref::<KeyPressMsg>() {
                if matches(press, &tuicore::get_keys().quit) {
                    return tea::quit();
                }
            }
            return d.update(&msg);
        }

        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key(k);
        }
        if let Some(c) = msg.downcast_ref::<MouseClickMsg>() {
            return self.handle_click(c);
        }
        if let Some(mm) = msg.downcast_ref::<MouseMotionMsg>() {
            self.handle_motion(mm);
            return Cmd::none();
        }
        if let Some(r) = msg.downcast_ref::<MouseReleaseMsg>() {
            return self.handle_release(r);
        }
        if let Some(w) = msg.downcast_ref::<MouseWheelMsg>() {
            self.handle_wheel(w);
        }
        Cmd::none()
    }

    fn projects_dialog(&mut self) -> Option<&mut ProjectsDialog> {
        self.dialog
            .as_mut()
            .and_then(|d| d.as_any_mut().downcast_mut::<ProjectsDialog>())
    }

    fn columns_dialog(&mut self) -> Option<&mut ColumnsDialog> {
        self.dialog
            .as_mut()
            .and_then(|d| d.as_any_mut().downcast_mut::<ColumnsDialog>())
    }

    pub(crate) fn handle_key(&mut self, msg: &KeyPressMsg) -> Cmd {
        // A key press cancels any drag in progress (esc cancels a drag) and
        // keeps the state clean across paths that lose the release event.
        self.reset_drag();
        let keys = &*KEYS;
        if matches(msg, &keys.quit) {
            return tea::quit();
        }
        if matches(msg, &tuicore::get_keys().suspend) {
            return Cmd::msg(SuspendMsg);
        }
        if matches(msg, &keys.left) {
            self.move_selection(-1, 0);
        } else if matches(msg, &keys.right) {
            self.move_selection(1, 0);
        } else if matches(msg, &keys.up) {
            self.move_selection(0, -1);
        } else if matches(msg, &keys.down) {
            self.move_selection(0, 1);
        } else if matches(msg, &keys.first) {
            self.sel_row = 0;
        } else if matches(msg, &keys.last) {
            self.sel_row = (ilen(self.selected_column_cards()) - 1).max(0);
        } else if matches(msg, &keys.new) {
            return self.open_new_card();
        } else if matches(msg, &keys.attach) {
            if let Some(id) = self.selected_card().map(|c| c.id.clone()) {
                return self.attach(id);
            }
        } else if matches(msg, &keys.diff) {
            if let Some((id, title)) = self
                .selected_card()
                .map(|c| (c.id.clone(), c.title.clone()))
            {
                return self.load_diff(&id, &title, 0);
            }
        } else if matches(msg, &keys.move_fwd) {
            return self.move_card_to(self.sel_col + 1);
        } else if matches(msg, &keys.move_back) {
            return self.move_card_to(self.sel_col - 1);
        } else if matches(msg, &keys.move_to) {
            let digit = msg.to_string().as_bytes()[0] as i32 - '1' as i32;
            return self.move_card_to(digit);
        } else if matches(msg, &keys.delete) {
            if let Some(card) = self.selected_card().cloned() {
                return self.open_dialog(Box::new(ConfirmDialog::new(card)));
            }
        } else if matches(msg, &keys.projects) {
            let projects = self.projects.clone();
            return self.open_dialog(Box::new(ProjectsDialog::new(projects)));
        } else if matches(msg, &keys.columns) {
            let columns = self.columns.clone();
            return self.open_dialog(Box::new(ColumnsDialog::new(columns)));
        } else if matches(msg, &keys.prompt) {
            if !self.columns.is_empty() {
                let col = self.columns[self.sel_col as usize].clone();
                return self.open_dialog(Box::new(PromptDialog::new(col)));
            }
        } else if matches(msg, &keys.editor) {
            if let Some(card) = self.selected_card().cloned() {
                return self.open_editor(card);
            }
        } else if matches(msg, &keys.shell) {
            if let Some(card) = self.selected_card().cloned() {
                return self.open_shell(&card);
            }
        } else if matches(msg, &keys.help) {
            return self.open_dialog(Box::new(HelpDialog));
        }
        Cmd::none()
    }

    /// Opens the card's worktree in the editor. Go runs this inline; the
    /// Rust engine call is async, so it runs as a command and reports
    /// through a flash.
    fn open_editor(&mut self, card: Card) -> Cmd {
        let Some(app) = self.app.clone() else {
            return Cmd::none();
        };
        Cmd::new(async move {
            let flash = match app.open_editor(&card.id).await {
                Ok(()) => FlashMsg {
                    text: format!("Opened {} in the editor", card.worktree),
                    is_err: false,
                },
                Err(e) => FlashMsg {
                    text: e.to_string(),
                    is_err: true,
                },
            };
            Some(tea::msg(flash))
        })
    }

    /// Launches an interactive shell in the card's worktree, like the main
    /// TUI's /shell command. Exec suspends the board and wires the terminal
    /// to the shell until it exits.
    fn open_shell(&mut self, card: &Card) -> Cmd {
        // The worktree is created by the agent launch; a card that is still
        // starting (or a stale state-file entry) has nothing to open yet.
        if card.worktree.is_empty() || std::fs::metadata(&card.worktree).is_err() {
            return self.set_flash(
                "Worktree not available yet — the agent may still be starting",
                true,
            );
        }
        let (prog, args, (env_key, env_val)) =
            ruagent_support::shellpath::interactive_shell_cmd("Type 'exit' to return to the board");
        let mut cmd = tokio::process::Command::new(prog);
        cmd.args(args)
            .env(env_key, env_val)
            .current_dir(&card.worktree);
        self.pause_spinner();
        exec_process(cmd, |err| tea::msg(ShellDoneMsg { err }))
    }

    /// Opens the new-card dialog, or the projects dialog first when no
    /// project is configured yet.
    fn open_new_card(&mut self) -> Cmd {
        if self.projects.is_empty() {
            let open = self.open_dialog(Box::new(ProjectsDialog::new(Vec::new())));
            let flash = self.set_flash(
                "Add a project first: cards are created against a project",
                false,
            );
            return tea::batch(vec![open, flash]);
        }
        let d = CardDialog::new(self.projects.clone(), &self.last_project);
        self.open_dialog(Box::new(d))
    }

    /// Moves the cursor by column (dx) or row (dy).
    fn move_selection(&mut self, dx: i32, dy: i32) {
        if self.columns.is_empty() {
            return;
        }
        if dx != 0 {
            self.sel_col = clamp(self.sel_col + dx, 0, ilen(&self.columns) - 1);
        }
        if dy != 0 {
            self.sel_row += dy;
        }
        self.clamp_selection();
    }

    /// Selects the clicked card; a double-click attaches to it. A click on
    /// the first column's + button starts a new card.
    pub(crate) fn handle_click(&mut self, msg: &MouseClickMsg) -> Cmd {
        let (x, y) = (msg.0.x, msg.0.y);
        if msg.0.button != MouseButton::Left {
            return Cmd::none();
        }
        // A fresh press while a drag is still armed means the release was
        // lost: clear the stale drag before interpreting the click.
        self.reset_drag();
        if self.plus_button_at(x, y) {
            return self.open_new_card();
        }
        if self.projects_button_at(x, y) {
            let projects = self.projects.clone();
            return self.open_dialog(Box::new(ProjectsDialog::new(projects)));
        }
        // A click on a column's title row opens that column's prompt editor.
        if let Some(col) = self.column_at(x, y) {
            if y == BOARD_TOP + 1 {
                self.sel_col = col;
                self.clamp_selection();
                let c = self.columns[col as usize].clone();
                return self.open_dialog(Box::new(PromptDialog::new(c)));
            }
        }
        // A click on the footer's card details copies the worktree path.
        if self.worktree_button_at(x, y) {
            if let Some(worktree) = self.selected_card().map(|c| c.worktree.clone()) {
                let flash = self.set_flash(&format!("Worktree path copied: {worktree}"), false);
                let wt = worktree.clone();
                return tea::batch(vec![
                    tea::set_clipboard(worktree),
                    Cmd::from_fn(move || {
                        let _ = ruagent_tui::clipboard::write(&wt);
                        None
                    }),
                    flash,
                ]);
            }
        }
        let Some((col, row)) = self.card_at(x, y) else {
            self.last_click_card.clear();
            return Cmd::none();
        };
        self.sel_col = col;
        self.sel_row = row;
        self.clamp_selection();

        let Some(card_id) = self.selected_card().map(|c| c.id.clone()) else {
            return Cmd::none();
        };
        let recent = self
            .last_click_time
            .is_some_and(|t| t.elapsed() < styles::DOUBLE_CLICK_THRESHOLD);
        if self.last_click_card == card_id && recent {
            self.last_click_card.clear();
            return self.attach(card_id);
        }
        self.last_click_card = card_id.clone();
        self.last_click_time = Some(Instant::now());
        // The pressed card is a drag candidate: motion before the release
        // turns the click into a drag.
        self.drag_card_id = card_id;
        self.drag_col = col;
        Cmd::none()
    }

    /// Tracks a pressed card being dragged. Cell-motion mode only reports
    /// motion while a button is held, so any motion after a card press
    /// starts the drag; the column under the pointer becomes the target.
    pub(crate) fn handle_motion(&mut self, msg: &MouseMotionMsg) {
        if self.drag_card_id.is_empty() || msg.0.button != MouseButton::Left {
            return;
        }
        self.dragging = true;
        self.drag_col = self.column_at(msg.0.x, msg.0.y).unwrap_or(-1);
    }

    /// Completes a drag-and-drop: dropping a card on another column moves
    /// it there. A release without prior motion, or back on the pressed
    /// card itself, is a plain click.
    pub(crate) fn handle_release(&mut self, msg: &MouseReleaseMsg) -> Cmd {
        if msg.0.button != MouseButton::Left {
            return Cmd::none();
        }
        let (card_id, was_dragging, mut dst) =
            (self.drag_card_id.clone(), self.dragging, self.drag_col);
        self.reset_drag();
        if !was_dragging {
            return Cmd::none();
        }
        if let Some((col, row)) = self.card_at(msg.0.x, msg.0.y) {
            let col_id = &self.columns[col as usize].id;
            if self.cards[col_id][row as usize].id == card_id {
                return Cmd::none(); // dropped where it was picked up: a click
            }
        }
        self.last_click_card.clear(); // a completed drag must not arm double-click
        if let Some(col) = self.column_at(msg.0.x, msg.0.y) {
            dst = col;
        } // else: keep the last motion's target — the release landed in a gutter
        self.move_card(&card_id, dst)
    }

    /// Abandons any drag in progress.
    pub(crate) fn reset_drag(&mut self) {
        self.drag_card_id.clear();
        self.dragging = false;
        self.drag_col = -1;
    }

    /// Moves the selection through the column under the cursor. Wheel
    /// events outside the columns area, or during a drag, are ignored.
    pub(crate) fn handle_wheel(&mut self, msg: &MouseWheelMsg) {
        if !self.drag_card_id.is_empty() {
            return;
        }
        let Some(col) = self.column_at(msg.0.x, msg.0.y) else {
            return;
        };
        if col != self.sel_col {
            self.sel_col = col;
            self.clamp_selection();
        }
        match msg.0.button {
            MouseButton::WheelUp => self.move_selection(0, -1),
            MouseButton::WheelDown => self.move_selection(0, 1),
            _ => {}
        }
    }

    /// Shows a transient footer message for a few seconds. The text is
    /// sanitized and collapsed to one line: errors can embed untrusted
    /// content.
    pub(crate) fn set_flash(&mut self, text: &str, is_err: bool) -> Cmd {
        self.flash = sanitize(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        self.is_err = is_err;
        self.flash_id += 1;
        let id = self.flash_id;
        tea::tick(FLASH_DURATION, move |_| tea::msg(ClearFlashMsg { id }))
    }

    // --- engine commands (calls that can block — git, tmux, readiness
    // probes — run in commands; plain config-file mutations run inline) ---

    fn create_card(&self, project: Project, prompt: String) -> Cmd {
        let app = self.app.clone();
        Cmd::new(async move {
            let app = app?;
            Some(match app.create_card(project, &prompt).await {
                Ok(_) => tea::msg(CardCreatedMsg),
                Err(e) => tea::msg(FlashMsg {
                    text: e.to_string(),
                    is_err: true,
                }),
            })
        })
    }

    /// Moves the selected card to the column at index `dst`.
    fn move_card_to(&self, dst: i32) -> Cmd {
        match self.selected_card() {
            Some(card) => self.move_card(&card.id.clone(), dst),
            None => Cmd::none(),
        }
    }

    /// Moves a card — by ID, so a refresh mid-drag cannot redirect the move
    /// to another card — to the column at index `dst`. Moving a card to the
    /// column it already occupies is a no-op.
    pub(crate) fn move_card(&self, card_id: &str, dst: i32) -> Cmd {
        if dst < 0 || dst >= ilen(&self.columns) {
            return Cmd::none();
        }
        let col_id = self.columns[dst as usize].id.clone();
        if contains_card(
            self.cards.get(&col_id).map(Vec::as_slice).unwrap_or(&[]),
            card_id,
        ) {
            return Cmd::none();
        }
        let app = self.app.clone();
        let card_id = card_id.to_string();
        Cmd::new(async move {
            let app = app?;
            Some(match app.move_card(&card_id, &col_id).await {
                Ok(()) => tea::msg(CardMovedMsg { col_idx: dst }),
                Err(e) => tea::msg(FlashMsg {
                    text: e.to_string(),
                    is_err: true,
                }),
            })
        })
    }

    fn delete_card(&self, card_id: String) -> Cmd {
        let app = self.app.clone();
        Cmd::new(async move {
            let app = app?;
            Some(tea::msg(match app.delete_card(&card_id).await {
                Ok(()) => FlashMsg {
                    text: "Card deleted, worktree and session cleaned up".into(),
                    is_err: false,
                },
                Err(e) => FlashMsg {
                    text: e.to_string(),
                    is_err: true,
                },
            }))
        })
    }

    /// Adds or updates a project off the UI loop: validation spawns a git
    /// subprocess and the config write hits the filesystem.
    fn save_project(&self, project: Project, old_name: String) -> Cmd {
        let app = self.app.clone();
        Cmd::new(async move {
            let app = app?;
            let res = if old_name.is_empty() {
                app.add_project(project.clone()).await
            } else {
                app.update_project(&old_name, project.clone()).await
            };
            Some(match res {
                Ok(()) => tea::msg(ProjectSavedMsg {
                    name: project.name,
                    old_name,
                }),
                Err(e) => tea::msg(FlashMsg {
                    text: e.to_string(),
                    is_err: true,
                }),
            })
        })
    }

    /// Probes the card's agent readiness off the UI loop, then hands the
    /// tmux attach command back to the update loop to exec. The attaching
    /// guard stays set until the session detaches (or the probe fails).
    fn attach(&mut self, card_id: String) -> Cmd {
        if self.attaching {
            return Cmd::none();
        }
        self.attaching = true;
        let app = self.app.clone();
        Cmd::new(async move {
            let app = app?;
            Some(match app.attach_command(&card_id).await {
                Ok(cmd) => tea::msg(AttachReadyMsg { cmd }),
                Err(e) => tea::msg(AttachFailedMsg { err: e.to_string() }),
            })
        })
    }

    fn load_diff(&self, card_id: &str, title: &str, offset: i32) -> Cmd {
        let app = self.app.clone();
        let (card_id, title) = (card_id.to_string(), title.to_string());
        Cmd::new(async move {
            let app = app?;
            Some(match app.diff(&card_id).await {
                Ok(diff) => tea::msg(DiffLoadedMsg {
                    card_id,
                    title,
                    diff,
                    offset,
                }),
                Err(e) => tea::msg(FlashMsg {
                    text: e.to_string(),
                    is_err: true,
                }),
            })
        })
    }
}

/// Buckets cards by column, in board order. A card whose column is no
/// longer configured lands in the first column instead of silently
/// disappearing from the board.
pub(crate) fn group_cards(columns: &[Column], cards: Vec<Card>) -> HashMap<String, Vec<Card>> {
    let mut grouped: HashMap<String, Vec<Card>> = HashMap::new();
    for card in cards {
        let col = if columns.iter().any(|c| c.id == card.column) {
            card.column.clone()
        } else {
            match columns.first() {
                Some(c) => c.id.clone(),
                None => continue,
            }
        };
        grouped.entry(col).or_default().push(card);
    }
    grouped
}

/// Whether one of the cards has the given ID.
pub(crate) fn contains_card(cards: &[Card], id: &str) -> bool {
    cards.iter().any(|c| c.id == id)
}
