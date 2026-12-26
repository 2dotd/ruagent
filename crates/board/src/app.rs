//! Port of `pkg/board/app.go`: the board engine — it owns the cards, the
//! per-card agent sessions, and the configuration (projects and columns)
//! stored in the user's global config file.

use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{anyhow, bail, Result};
use anyhow::Context as _; // trait methods only; `Context` the type comes from ruagent_core below
use ruagent_core::Context;
use ruagent_platform::userconfig::{self, Board, BoardColumn, BoardProject, Config};

use crate::controller::Controller;
use crate::git::{is_git_repo, remove_worktree, upstream_base, worktree_diff};
use crate::lock::acquire_lock;
use crate::model::{
    collapse_space, column_id, columns_from_config, fallback_column_id, new_id,
    new_session_name, new_worktree_name, placeholder_title, socket_path, worktree_branch,
    worktree_dir, Card, CardStatus, Column,
};
use crate::paths::{contract_home, expand_home};
use crate::store::{self, Store};
use crate::tmux::{self, SessionLaunch, SessionManager, TmuxSessions};

/// The agent ref used for projects that do not set one (Go `DefaultAgent`).
pub const DEFAULT_AGENT: &str = "default";

/// A repository cards can be created against, configured in the user's
/// global config file (or through the TUI, which persists there).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Project {
    pub name: String,
    pub path: String,
    pub agent: String,
}

/// The board engine: it owns the cards, the per-card agent sessions, and
/// the configuration (projects and columns) stored in the user's global
/// config file.
pub struct App {
    /// The board-lifetime context used by engine operations that outlive a
    /// single UI interaction (git commands, tmux attach).
    ctx: Context,
    store: Arc<Store>,
    sessions: Arc<dyn SessionManager>,
    controller: Arc<Controller>,

    /// Guards the config (the mutable projects/columns section of the
    /// user's global config file).
    mu: StdMutex<ConfigState>,

    on_changed: Arc<dyn Fn() + Send + Sync>,
}

/// The mutable config section of an [`App`], guarded by [`App::mu`].
struct ConfigState {
    config: Config,
    columns: Vec<Column>,
}

impl App {
    /// Loads the board state and reattaches to any sessions still running
    /// in tmux. `on_changed` is called (from arbitrary tasks) whenever a
    /// card changes, so the UI can refresh (Go `NewApp`).
    pub fn new(ctx: Context, on_changed: Arc<dyn Fn() + Send + Sync>) -> Result<App> {
        if !tmux_on_path() {
            bail!("the board runs each agent in a tmux session: please install tmux first");
        }

        // One board per state file: a second instance would run its own
        // watchers and race this one relaunching agents.
        let mut lock_path = store::state_path().into_os_string();
        lock_path.push(".lock");
        acquire_lock(Path::new(&lock_path))?;

        let config = userconfig::load().map_err(|e| anyhow!("load user config: {e}"))?;
        let store = store::open_store(store::state_path())?;

        let configured: &[BoardColumn] = match &config.board {
            Some(b) => &b.columns,
            None => &[],
        };
        let columns = columns_from_config(configured);

        let sessions: Arc<dyn SessionManager> = Arc::new(TmuxSessions::new(ctx.clone()));
        let controller = Controller::new(
            ctx.clone(),
            Arc::clone(&store),
            Arc::clone(&sessions),
            Arc::clone(&on_changed),
        );
        let app = App {
            ctx,
            store,
            sessions,
            controller,
            mu: StdMutex::new(ConfigState { config, columns }),
            on_changed,
        };
        app.controller.reconcile_all();
        Ok(app)
    }

    // --------------------------------------------------------------
    // Columns
    // --------------------------------------------------------------

    /// Returns the board's pipeline.
    pub fn columns(&self) -> Vec<Column> {
        self.lock_state().columns.clone()
    }

    /// Updates a column's prompt and persists it to the user's global
    /// config file (Go `SetColumnPrompt`).
    pub fn set_column_prompt(&self, col_id: &str, prompt: &str) -> Result<()> {
        let mut st = self.lock_state();
        let i = column_index(&st.columns, col_id)
            .ok_or_else(|| anyhow!("unknown column {col_id:?}"))?;
        st.columns[i].prompt = prompt.to_string();
        self.save_config_locked(&mut st)
    }

    /// Validates and appends a column to the pipeline, persisting it to the
    /// user's global config file. The column's id is derived from its name
    /// and kept unique; the saved column (with its id) is returned so the
    /// UI can select it (Go `AddColumn`).
    pub fn add_column(&self, col: Column) -> Result<Column> {
        let mut col = normalize_column(col)?;
        let mut st = self.lock_state();
        col.id = unique_column_id(&st.columns, &col.name);
        st.columns.push(col.clone());
        self.save_config_locked(&mut st)?;
        Ok(col)
    }

    /// Replaces the column with the given id, applying the same validation
    /// as [`App::add_column`] and persisting the change. The id never
    /// changes on an update, so existing cards stay attached to the column
    /// across a rename (Go `UpdateColumn`).
    pub fn update_column(&self, id: &str, col: Column) -> Result<Column> {
        let mut col = normalize_column(col)?;
        let mut st = self.lock_state();
        let idx = column_index(&st.columns, id).ok_or_else(|| anyhow!("unknown column {id:?}"))?;
        col.id = id.to_string();
        st.columns[idx] = col.clone();
        self.save_config_locked(&mut st)?;
        Ok(col)
    }

    /// Moves the column with the given id `delta` positions in the pipeline
    /// (negative moves it left) and persists the new order. The destination
    /// is clamped, so moves past either end are safe no-ops (Go
    /// `MoveColumn`).
    pub fn move_column(&self, id: &str, delta: isize) -> Result<()> {
        let mut st = self.lock_state();
        let idx =
            column_index(&st.columns, id).ok_or_else(|| anyhow!("unknown column {id:?}"))?;
        let dst = (idx as isize + delta).clamp(0, st.columns.len() as isize - 1) as usize;
        if dst == idx {
            return Ok(());
        }
        let col = st.columns.remove(idx);
        st.columns.insert(dst, col);
        self.save_config_locked(&mut st)
    }

    /// Deletes a column by id and persists the change. A column that still
    /// holds cards cannot be removed (its cards would silently pile up in
    /// the first column), and neither can the last remaining column. The
    /// cards check is advisory: a card creation or move in flight can still
    /// land in the removed column, where the UI rescues it into the first
    /// one (Go `RemoveColumn`).
    pub fn remove_column(&self, id: &str) -> Result<()> {
        let mut st = self.lock_state();
        let idx =
            column_index(&st.columns, id).ok_or_else(|| anyhow!("unknown column {id:?}"))?;
        if st.columns.len() == 1 {
            bail!("the board needs at least one column");
        }
        for card in self.store.list_cards() {
            if card.column == id {
                bail!(
                    "column {:?} still has cards; move or delete them first",
                    st.columns[idx].name
                );
            }
        }
        st.columns.remove(idx);
        self.save_config_locked(&mut st)
    }

    // --------------------------------------------------------------
    // Projects
    // --------------------------------------------------------------

    /// Returns the configured projects (Go `Projects`). Go returns a nil
    /// slice when the board section does not exist; Rust returns an empty
    /// Vec — callers only ever iterate or length-check.
    pub fn projects(&self) -> Vec<Project> {
        let st = self.lock_state();
        st.config
            .board
            .as_ref()
            .map(|b| {
                b.projects
                    .iter()
                    .map(|p| Project {
                        name: p.name.clone(),
                        path: expand_home(&p.path),
                        agent: p.agent.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Validates and appends a project, persisting it to the user's global
    /// config file. The path is normalized to an absolute path (expanding a
    /// leading ~) so cards never depend on the board's working directory
    /// (Go `AddProject`).
    pub async fn add_project(&self, p: Project) -> Result<()> {
        let stored = self.validate_project(&p).await?;
        let mut st = self.lock_state();
        if st
            .config
            .board
            .as_ref()
            .is_some_and(|b| b.projects.iter().any(|e| e.name == stored.name))
        {
            bail!("project {:?} already exists", stored.name);
        }
        st.config.board.get_or_insert_with(Board::default).projects.push(stored);
        self.save_config_locked(&mut st)
    }

    /// Replaces the project named `old_name` with `p`, applying the same
    /// validation as [`App::add_project`] and persisting the change. Cards
    /// created against the old name follow a rename; they keep the repo
    /// path and agent they were created with (Go `UpdateProject`).
    pub async fn update_project(&self, old_name: &str, p: Project) -> Result<()> {
        let stored = self.validate_project(&p).await?;
        let mut st = self.lock_state();
        let (idx, renamed) = {
            let board = st
                .config
                .board
                .as_ref()
                .ok_or_else(|| anyhow!("unknown project {old_name:?}"))?;
            let idx = board
                .projects
                .iter()
                .position(|bp| bp.name == old_name)
                .ok_or_else(|| anyhow!("unknown project {old_name:?}"))?;
            if stored.name != old_name
                && board.projects.iter().any(|e| e.name == stored.name)
            {
                bail!("project {:?} already exists", stored.name);
            }
            (idx, stored.name != old_name)
        };
        st.config.board.as_mut().unwrap().projects[idx] = stored.clone();
        self.save_config_locked(&mut st)?;
        if renamed {
            // Keep existing cards attached to their project across the
            // rename (their accent color and header stay consistent).
            self.store.rename_project(old_name, &stored.name)?;
            (self.on_changed)();
        }
        Ok(())
    }

    /// Moves the named project `delta` positions in the list (negative moves
    /// it up) and persists the new order. The destination is clamped to the
    /// list, so moves past either end are safe no-ops. Project order drives
    /// the accent colors and the new-card selector (Go `MoveProject`).
    pub fn move_project(&self, name: &str, delta: isize) -> Result<()> {
        let mut st = self.lock_state();
        let board = st
            .config
            .board
            .as_mut()
            .ok_or_else(|| anyhow!("unknown project {name:?}"))?;
        let idx = board
            .projects
            .iter()
            .position(|p| p.name == name)
            .ok_or_else(|| anyhow!("unknown project {name:?}"))?;
        let dst = (idx as isize + delta).clamp(0, board.projects.len() as isize - 1) as usize;
        if dst == idx {
            return Ok(());
        }
        let p = board.projects.remove(idx);
        board.projects.insert(dst, p);
        self.save_config_locked(&mut st)
    }

    /// Deletes a project by name and persists the change. Existing cards
    /// keep the repo path and agent they were created with (Go
    /// `RemoveProject`).
    pub fn remove_project(&self, name: &str) -> Result<()> {
        let mut st = self.lock_state();
        let Some(board) = st.config.board.as_mut() else {
            return Ok(());
        };
        board.projects.retain(|p| p.name != name);
        self.save_config_locked(&mut st)
    }

    // --------------------------------------------------------------
    // Cards
    // --------------------------------------------------------------

    /// Returns all cards in board order (Go `Cards`).
    pub fn cards(&self) -> Vec<Card> {
        self.store.list_cards()
    }

    /// Creates a card in the first column and launches its agent session.
    /// The agent creates the isolated git worktree (named after the card) on
    /// first launch and exposes its control plane on a per-card unix socket;
    /// the board records where the worktree lives and starts watching the
    /// session. The title is a placeholder derived from the prompt, replaced
    /// when the agent emits its session_title event, so card creation is
    /// instant (Go `CreateCard`).
    pub async fn create_card(&self, project: Project, prompt: &str) -> Result<Card> {
        if prompt.trim().is_empty() {
            bail!("prompt is required");
        }
        let agent = if project.agent.is_empty() {
            DEFAULT_AGENT.to_string()
        } else {
            project.agent.clone()
        };

        // Checked before launch because tmux silently falls back to $HOME
        // when its start directory is missing, which would surface as a
        // confusing worktree error from the agent instead of this one.
        if !is_git_repo(&self.ctx, &project.path).await {
            bail!(
                "project path {} is not a git repository in this environment; re-add the project here",
                project.path
            );
        }

        let worktree_name = new_worktree_name();
        let branch = worktree_branch(&worktree_name);
        let wt_path = worktree_dir(&worktree_name);
        let session_name = new_session_name();
        let agent_session = new_id();

        // Launch from the repository: --worktree branches the new worktree
        // from the repo's upstream base (detected, not assumed). On any
        // failure the deferred cleanup (Go's `defer`) kills the session and
        // removes the half-created worktree.
        let base = upstream_base(&self.ctx, &project.path).await;
        let card = async {
            self.sessions
                .new_session(SessionLaunch {
                    name: session_name.clone(),
                    work_dir: project.path.clone(),
                    agent: agent.clone(),
                    agent_session: agent_session.clone(),
                    listen_socket: socket_path(&agent_session)
                        .to_string_lossy()
                        .into_owned(),
                    worktree_name: worktree_name.clone(),
                    worktree_base: base,
                    prompt: prompt.to_string(),
                })
                .await
                .context("tmux session")?;

            let first_column = self.columns()[0].id.clone();
            let card = Card {
                id: new_id(),
                title: placeholder_title(prompt),
                column: first_column,
                status: CardStatus::starting(),
                project: project.name.clone(),
                agent,
                repo_path: project.path.clone(),
                branch: branch.clone(),
                worktree: wt_path.to_string_lossy().into_owned(),
                session: session_name.clone(),
                agent_session,
            };
            self.store.insert_card(&card).context("insert card")?;
            Ok(card)
        }
        .await;

        let card = match card {
            Ok(card) => card,
            Err(e) => {
                let _ = self.sessions.kill_session(&session_name).await;
                remove_worktree(
                    &self.ctx,
                    &project.path,
                    &wt_path.to_string_lossy(),
                    &branch,
                )
                .await;
                return Err(e);
            }
        };

        self.controller.expect_turn(&card.id);
        self.controller.start(&card);
        (self.on_changed)();
        Ok(card)
    }

    /// Moves a card to the given column. A move never changes the card's
    /// status: the status tracks the agent's activity, not the move. A busy
    /// card cannot move forward; the check is enforced atomically by the
    /// store so a watcher flipping the status concurrently cannot slip past
    /// it. Moving forward sends the destination column's prompt to the
    /// card's agent; the move stays observable even when the prompt cannot
    /// be delivered (Go `MoveCard`).
    pub async fn move_card(&self, card_id: &str, col_id: &str) -> Result<()> {
        let card = self.store.get_card(card_id)?;

        // One pipeline snapshot for the whole move: columns can be edited
        // concurrently from the UI, and re-indexing a fresh snapshot later
        // could deliver another column's prompt (or panic on a removed one).
        let columns = self.columns();
        let dst_idx = columns
            .iter()
            .position(|c| c.id == col_id)
            .ok_or_else(|| anyhow!("unknown column {col_id:?}"))?;
        // Go's srcIdx is -1 for an unknown column, which makes any
        // destination count as forward.
        let moved_forward = match columns.iter().position(|c| c.id == card.column) {
            None => true,
            Some(src_idx) => dst_idx > src_idx,
        };

        let moved = self.store.move_card(card_id, col_id, moved_forward)?;
        self.controller.start(&moved); // no-op if already watching
        (self.on_changed)();

        if moved_forward {
            return self
                .controller
                .send_prompt(&moved, &columns[dst_idx].prompt)
                .await;
        }
        Ok(())
    }

    /// Removes a card, kills its session, and cleans up its worktree (Go
    /// `DeleteCard`).
    pub async fn delete_card(&self, card_id: &str) -> Result<()> {
        let card = self.store.get_card(card_id)?;
        // Remove from the store first: combined with the controller's
        // relaunch lock (Teardown), this guarantees no in-flight relaunch
        // resurrects the session after it is killed here.
        self.store.delete_card(card_id)?;
        self.controller.stop(card_id).await;
        self.controller.teardown(&card).await;
        remove_worktree(&self.ctx, &card.repo_path, &card.worktree, &card.branch).await;
        // The agent is gone for good: drop its control-plane socket file too.
        let _ = std::fs::remove_file(socket_path(&card.agent_session));
        (self.on_changed)();
        Ok(())
    }

    /// Returns the card's full worktree diff against the upstream base (Go
    /// `Diff`).
    pub async fn diff(&self, card_id: &str) -> Result<String> {
        let card = self.store.get_card(card_id)?;
        worktree_diff(&self.ctx, &card.worktree).await
    }

    /// Opens the card's worktree in the user's GUI editor: the command named
    /// by $DOCKER_AGENT_BOARD_EDITOR, defaulting to VS Code's `code`. The
    /// editor is started detached and reaped in the background (Go
    /// `OpenEditor`).
    pub async fn open_editor(&self, card_id: &str) -> Result<()> {
        let card = self.store.get_card(card_id)?;
        // BOARD_EDITOR is the legacy name, kept as a fallback for one
        // release. Go's cmp.Or skips empty values, so an empty override
        // falls through instead of selecting the empty string.
        let editor = std::env::var("DOCKER_AGENT_BOARD_EDITOR")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("BOARD_EDITOR").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "code".to_string());
        let mut cmd = tokio::process::Command::new(&editor);
        cmd.arg(&card.worktree).kill_on_drop(false);
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow!("open editor ({editor}): {e}"))?;
        // Reap the editor when it exits so it does not linger as a zombie;
        // kill it if the board shuts down (Go's CommandContext).
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {}
                _ = ctx.cancelled() => {
                    let _ = child.start_kill();
                }
            }
        });
        Ok(())
    }

    /// Returns the command that attaches the caller's terminal to the
    /// card's agent session. It fails with [`crate::BoardError::AgentStarting`]
    /// until the agent's control plane answers, so the user never lands on a
    /// bare launch command. An errored card is attachable regardless: its
    /// agent may have died at startup, and the dead pane holds the error
    /// output the user needs to read — unless the session is gone entirely
    /// (its recreation failed), in which case the recorded relaunch failure,
    /// when known, beats tmux's raw "can't find session". Before attaching,
    /// the session's header row is refreshed with the card's current title
    /// and project (Go `AttachCommand`).
    pub async fn attach_command(&self, card_id: &str) -> Result<tokio::process::Command> {
        let card = self.store.get_card(card_id)?;
        if card.status == CardStatus::error() {
            // An Exists error falls through: attach anyway rather than
            // block on a tmux hiccup (Go checks `err == nil && !exists`).
            if let Ok(false) = self.sessions.exists(&card.session).await {
                if let Some(lerr) = self.controller.launch_error(card_id) {
                    bail!(
                        "the agent could not be relaunched ({lerr}); move the card forward to retry, or delete it"
                    );
                }
                bail!("the agent's session is gone; move the card forward to relaunch it, or delete it");
            }
        } else if !self.controller.ready(&card).await {
            return Err(anyhow!(crate::BoardError::AgentStarting));
        }
        let socket = tmux::tmux_socket_path()?;
        tmux::set_session_header(
            &self.ctx,
            &card.session,
            &card.title,
            &card.project,
            &card.worktree,
        )
        .await;
        let mut cmd = tokio::process::Command::new("tmux");
        cmd.arg("-S")
            .arg(socket)
            .arg("attach")
            .arg("-t")
            .arg(format!("={}", card.session));
        Ok(cmd)
    }

    // --------------------------------------------------------------
    // Internals
    // --------------------------------------------------------------

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ConfigState> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Checks a project's name and path and returns its stored form. The
    /// name is trimmed and the path is stored ~-contracted so the shared
    /// config works across environments whose home differs (host vs. docker
    /// sandbox) (Go `validateProject`).
    async fn validate_project(&self, p: &Project) -> Result<BoardProject> {
        let name = p.name.trim();
        if name.is_empty() {
            bail!("project name is required");
        }
        let path = normalize_project_path(&p.path)?;
        if !is_git_repo(&self.ctx, &path).await {
            bail!("{path} is not a git repository");
        }
        Ok(BoardProject {
            name: name.to_string(),
            path: contract_home(&path),
            agent: p.agent.trim().to_string(),
        })
    }

    /// Persists the projects and columns to the global config file. The
    /// board section is written from the board's in-memory view
    /// (authoritative for projects and columns) onto the freshest on-disk
    /// config, so changes other processes made to unrelated sections while
    /// the board was open are never overwritten; the in-memory config is
    /// then swapped to that fresh copy (Go `saveConfigLocked`).
    fn save_config_locked(&self, st: &mut ConfigState) -> Result<()> {
        let mut board = st.config.board.clone().unwrap_or_default();
        if st.columns == crate::model::default_columns() {
            // Keep the config free of the built-in pipeline so future
            // changes to the defaults reach users who never customized
            // their columns.
            board.columns = Vec::new();
        } else {
            board.columns = st
                .columns
                .iter()
                .map(|c| BoardColumn {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    emoji: c.emoji.clone(),
                    prompt: c.prompt.clone(),
                })
                .collect();
        }
        let mut fresh: Option<Config> = None;
        userconfig::update(|cfg| {
            cfg.board = Some(board.clone());
            fresh = Some(cfg.clone());
            Ok(())
        })
        .map_err(|e| anyhow!("save user config: {e}"))?;
        if let Some(cfg) = fresh {
            st.config = cfg;
        }
        Ok(())
    }
}

/// Checks a column's name and normalizes its fields: name and emoji are
/// single-line display strings (inner whitespace collapses to spaces), the
/// prompt keeps inner newlines — multi-line prompts are the norm (Go
/// `normalizeColumn`).
fn normalize_column(mut col: Column) -> Result<Column> {
    col.name = collapse_space(&col.name);
    if col.name.is_empty() {
        bail!("column name is required");
    }
    col.emoji = collapse_space(&col.emoji);
    col.prompt = col.prompt.trim().to_string();
    Ok(col)
}

/// Returns the position of the column with the given id, if any.
fn column_index(columns: &[Column], id: &str) -> Option<usize> {
    columns.iter().position(|c| c.id == id)
}

/// Derives an id from a column name, suffixing it until it collides with no
/// existing column (Go `uniqueColumnIDLocked`).
fn unique_column_id(columns: &[Column], name: &str) -> String {
    let mut base = column_id(name);
    if base.is_empty() {
        base = fallback_column_id(name);
    }
    let mut id = base.clone();
    let mut n = 2;
    while columns.iter().any(|c| c.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Expands a leading ~ and makes the path absolute. An empty path is
/// rejected: it would silently validate against the board's working
/// directory (Go `normalizeProjectPath`).
fn normalize_project_path(path: &str) -> Result<String> {
    let path = path.trim();
    if path.is_empty() {
        bail!("project path is required");
    }
    let expanded = expand_home(path);
    let p = Path::new(&expanded);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().context("resolve project path")?.join(p)
    };
    // filepath.Abs cleans the joined path.
    Ok(ruagent_support::paths::clean(&abs)
        .to_string_lossy()
        .into_owned())
}

/// Mirrors Go's `exec.LookPath("tmux")`: scans PATH for an executable tmux
/// binary.
fn tmux_on_path() -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable(&dir.join("tmux")))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::default_columns;

    /// Serialises the tests that mutate the process-global config dir
    /// across awaits (Go relies on its serial test phase for the same).
    struct ConfigDirGuard {
        _dir: tempfile::TempDir,
        _g: tokio::sync::MutexGuard<'static, ()>,
    }

    impl Drop for ConfigDirGuard {
        fn drop(&mut self) {
            ruagent_support::paths::set_config_dir("");
        }
    }

    /// Points the global config dir at a fresh temp dir until the guard is
    /// dropped (Go's `paths.SetConfigDir(t.TempDir())` + cleanup).
    async fn config_dir() -> ConfigDirGuard {
        // The shared testutil lock: these tests must serialise against
        // every other test that mutates the process-global path
        // overrides, not just each other (a private mutex let the tmux
        // override test blank the dir mid-test and persist fixtures
        // into the real ~/.config/cagent).
        let g = crate::testutil::lock().await;
        let dir = tempfile::tempdir().unwrap();
        ruagent_support::paths::set_config_dir(dir.path());
        ConfigDirGuard { _dir: dir, _g: g }
    }

    /// Creates a git repository with no remotes (port of git_test.go's
    /// `newLocalRepo`).
    fn new_local_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.email=test@test",
                "-c",
                "user.name=test",
                "-c",
                "commit.gpgsign=false",
                "init",
                "-q",
                "-b",
                "main",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git init: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        dir
    }

    /// Opens a store in a fresh temp dir; the caller must keep the returned
    /// TempDir alive for the store's lifetime (saves write to the path).
    fn test_store() -> (tempfile::TempDir, Arc<Store>) {
        let dir = tempfile::tempdir().unwrap();
        let store = store::open_store(dir.path().join("cards.json")).unwrap();
        (dir, store)
    }

    /// Builds an App the way the Go tests do: a struct literal with the
    /// config, columns, store and callback injected (Go `&App{...}`).
    fn app_for_test(config: Config, columns: Vec<Column>, store: Arc<Store>) -> App {
        let sessions: Arc<dyn SessionManager> =
            Arc::new(TmuxSessions::new(Context::background()));
        let controller = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions),
            Arc::new(|| {}),
        );
        App {
            ctx: Context::background(),
            store,
            sessions,
            controller,
            mu: StdMutex::new(ConfigState { config, columns }),
            on_changed: Arc::new(|| {}),
        }
    }

    /// Mirrors controller_test.go's `crashingSessions`: the session can
    /// never be created and never exists afterwards.
    struct CrashingSessions {
        new_err: String,
    }

    #[async_trait::async_trait]
    impl SessionManager for CrashingSessions {
        async fn new_session(&self, _launch: SessionLaunch) -> Result<()> {
            Err(anyhow!(self.new_err.clone()))
        }
        async fn kill_session(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn alive(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
        async fn exists(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
    }

    // Go TestNormalizeProjectPath.
    #[tokio::test]
    async fn normalize_project_path_cases() {
        // Observes the process-global home (other tests blank it under
        // the test lock).
        let _g = crate::testutil::lock().await;
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("repo");
        let input = input.to_string_lossy().into_owned();
        let abs = normalize_project_path(&input).unwrap();
        assert_eq!(abs, input);

        // Empty and blank paths are rejected: they would silently validate
        // against the board's working directory.
        assert!(normalize_project_path("").is_err());
        assert!(normalize_project_path("   ").is_err());

        // A leading ~ expands to the home directory.
        let abs = normalize_project_path("~/src/repo").unwrap();
        let home = ruagent_support::paths::get_home_dir();
        assert_eq!(abs, home.join("src").join("repo").to_string_lossy().into_owned());

        // Relative paths are anchored to the current directory.
        let abs = normalize_project_path("repo").unwrap();
        assert!(Path::new(&abs).is_absolute());
    }

    // Go TestUpdateProject.
    #[tokio::test]
    async fn update_project_follows_rename() {
        let _cd = config_dir().await;
        let repo1 = new_local_repo();
        let repo2 = new_local_repo();
        let repo1 = repo1.path().to_string_lossy().into_owned();
        let repo2 = repo2.path().to_string_lossy().into_owned();

        let config = userconfig::load().unwrap();
        let (_store_dir, store) = test_store();
        let app = app_for_test(config, default_columns(), Arc::clone(&store));

        app.add_project(Project {
            name: "one".into(),
            path: repo1.clone(),
            agent: String::new(),
        })
        .await
        .unwrap();
        app.add_project(Project {
            name: "two".into(),
            path: repo2.clone(),
            agent: String::new(),
        })
        .await
        .unwrap();
        store
            .insert_card(&Card {
                id: "card1".into(),
                project: "one".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .insert_card(&Card {
                id: "card2".into(),
                project: "two".into(),
                ..Default::default()
            })
            .unwrap();

        // Rename, repoint, and set the agent in one update; order is
        // preserved and existing cards follow the rename.
        app.update_project(
            "one",
            Project {
                name: "renamed".into(),
                path: repo2.clone(),
                agent: "coder".into(),
            },
        )
        .await
        .unwrap();
        let projects = app.projects();
        assert_eq!(projects.len(), 2);
        assert_eq!(
            projects[0],
            Project {
                name: "renamed".into(),
                path: repo2.clone(),
                agent: "coder".into(),
            }
        );
        let card = store.get_card("card1").unwrap();
        assert_eq!(card.project, "renamed");
        let card = store.get_card("card2").unwrap();
        assert_eq!(card.project, "two");

        // Unknown project, duplicate name, and AddProject-style validation.
        assert!(app
            .update_project(
                "one",
                Project {
                    name: "x".into(),
                    path: repo1.clone(),
                    agent: String::new()
                },
            )
            .await
            .is_err());
        assert!(app
            .update_project(
                "renamed",
                Project {
                    name: "two".into(),
                    path: repo1.clone(),
                    agent: String::new()
                },
            )
            .await
            .is_err());
        assert!(app
            .update_project(
                "renamed",
                Project {
                    name: "".into(),
                    path: repo1.clone(),
                    agent: String::new()
                },
            )
            .await
            .is_err());
        assert!(app
            .update_project(
                "renamed",
                Project {
                    name: "renamed".into(),
                    path: "".into(),
                    agent: String::new()
                },
            )
            .await
            .is_err());
        let plain_dir = tempfile::tempdir().unwrap();
        assert!(app
            .update_project(
                "renamed",
                Project {
                    name: "renamed".into(),
                    path: plain_dir.path().to_string_lossy().into_owned(),
                    agent: String::new()
                },
            )
            .await
            .is_err()); // not a git repo

        // Keeping the name while changing other fields is not a duplicate.
        app.update_project(
            "two",
            Project {
                name: "two".into(),
                path: repo1.clone(),
                agent: String::new(),
            },
        )
        .await
        .unwrap();

        // The update is persisted to the config file.
        let reloaded = userconfig::load().unwrap();
        let board = reloaded.board.unwrap();
        assert_eq!(board.projects.len(), 2);
        assert_eq!(board.projects[0].name, "renamed");
        assert_eq!(board.projects[0].agent, "coder");
    }

    // Go TestMoveProject.
    #[tokio::test]
    async fn move_project_clamps_and_persists() {
        let _cd = config_dir().await;
        let mut config = userconfig::load().unwrap();
        config.board = Some(Board {
            projects: vec![
                BoardProject {
                    name: "a".into(),
                    path: "/a".into(),
                    ..Default::default()
                },
                BoardProject {
                    name: "b".into(),
                    path: "/b".into(),
                    ..Default::default()
                },
                BoardProject {
                    name: "c".into(),
                    path: "/c".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let (_store_dir, store) = test_store();
        let app = app_for_test(config, default_columns(), store);

        let names = || app.projects().iter().map(|p| p.name.clone()).collect::<Vec<_>>();

        app.move_project("c", -1).unwrap();
        assert_eq!(names(), ["a", "c", "b"]);

        // Moves past either end clamp to a no-op.
        app.move_project("a", -1).unwrap();
        app.move_project("b", 5).unwrap();
        assert_eq!(names(), ["a", "c", "b"]);

        assert!(app.move_project("nope", 1).is_err());

        // The new order is persisted to the config file.
        let reloaded = userconfig::load().unwrap();
        assert_eq!(reloaded.board.unwrap().projects[1].name, "c");
    }

    // Go TestColumnCRUD.
    #[tokio::test]
    async fn column_crud() {
        let _cd = config_dir().await;
        let config = userconfig::load().unwrap();
        let (_store_dir, store) = test_store();
        let app = app_for_test(config, columns_from_config(&[]), Arc::clone(&store));

        let ids = || app.columns().iter().map(|c| c.id.clone()).collect::<Vec<_>>();

        // Add derives the id from the name and keeps it unique.
        let col = app
            .add_column(Column {
                id: String::new(),
                name: "  QA Check ".into(),
                emoji: " \u{1f9ea} ".into(),
                prompt: "run the tests".into(),
            })
            .unwrap();
        assert_eq!(
            col,
            Column {
                id: "qa-check".into(),
                name: "QA Check".into(),
                emoji: "\u{1f9ea}".into(),
                prompt: "run the tests".into(),
            }
        );
        let dup = app
            .add_column(Column {
                name: "QA Check".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(dup.id, "qa-check-2");
        assert!(app
            .add_column(Column {
                name: "   ".into(),
                ..Default::default()
            })
            .is_err());

        // Update keeps the id stable across a rename.
        let updated = app
            .update_column(
                "qa-check",
                Column {
                    name: "Verify".into(),
                    prompt: "run the tests".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            updated,
            Column {
                id: "qa-check".into(),
                name: "Verify".into(),
                prompt: "run the tests".into(),
                ..Default::default()
            }
        );
        assert!(app
            .update_column(
                "nope",
                Column {
                    name: "x".into(),
                    ..Default::default()
                },
            )
            .is_err());
        assert!(app
            .update_column(
                "qa-check",
                Column {
                    name: "".into(),
                    ..Default::default()
                },
            )
            .is_err());

        // Move clamps at both ends.
        app.move_column("qa-check", -2).unwrap();
        assert_eq!(
            ids(),
            ["dev", "review", "qa-check", "push", "done", "qa-check-2"]
        );
        app.move_column("dev", -1).unwrap();
        app.move_column("qa-check-2", 5).unwrap();
        assert_eq!(
            ids(),
            ["dev", "review", "qa-check", "push", "done", "qa-check-2"]
        );
        assert!(app.move_column("nope", 1).is_err());

        // A column that still has cards cannot be removed.
        store
            .insert_card(&Card {
                id: "c1".into(),
                column: "qa-check".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(app.remove_column("qa-check").is_err());
        app.remove_column("qa-check-2").unwrap();
        assert!(app.remove_column("nope").is_err());
        assert_eq!(ids(), ["dev", "review", "qa-check", "push", "done"]);

        // The customized pipeline is persisted to the config file.
        let reloaded = userconfig::load().unwrap();
        let board = reloaded.board.unwrap();
        let reloaded_ids: Vec<String> = board.columns.iter().map(|c| c.id.clone()).collect();
        assert_eq!(ids(), reloaded_ids);

        // Restoring the defaults drops the columns section from the config,
        // so future default-pipeline changes reach the user again.
        store.delete_card("c1").unwrap();
        app.remove_column("qa-check").unwrap();
        let reloaded = userconfig::load().unwrap();
        assert!(reloaded.board.unwrap().columns.is_empty());
    }

    // Go TestRemoveColumnKeepsAtLeastOne.
    #[tokio::test]
    async fn remove_column_keeps_at_least_one() {
        let _cd = config_dir().await;
        let config = userconfig::load().unwrap();
        let (_store_dir, store) = test_store();
        let app = app_for_test(
            config,
            vec![Column {
                id: "only".into(),
                name: "Only".into(),
                ..Default::default()
            }],
            store,
        );

        assert!(app.remove_column("only").is_err());
        assert_eq!(app.columns().len(), 1);
    }

    // Go TestAttachCommandExplainsFailedRelaunch.
    #[tokio::test]
    async fn attach_command_explains_failed_relaunch() {
        let (_store_dir, store) = test_store();
        let wt = tempfile::tempdir().unwrap();
        store
            .insert_card(&Card {
                id: "c1".into(),
                status: CardStatus::error(),
                session: "s".into(),
                worktree: wt.path().to_string_lossy().into_owned(),
                ..Default::default()
            })
            .unwrap();

        // The session cannot be recreated: there is no pane holding the
        // error, so attach must report why the relaunch failed instead of a
        // bare "session is gone".
        let sessions: Arc<dyn SessionManager> = Arc::new(CrashingSessions {
            new_err: "tmux: bad working directory".into(),
        });
        let c = Controller::new(
            Context::background(),
            Arc::clone(&store),
            Arc::clone(&sessions),
            Arc::new(|| {}),
        );
        let card = store.get_card("c1").unwrap();
        c.resume(&card).await;

        let app = App {
            ctx: Context::background(),
            store: Arc::clone(&store),
            sessions: Arc::clone(&sessions),
            controller: c,
            mu: StdMutex::new(ConfigState {
                config: Config::default(),
                columns: default_columns(),
            }),
            on_changed: Arc::new(|| {}),
        };
        let err = app.attach_command("c1").await.unwrap_err();
        assert!(
            format!("{err:#}").contains("bad working directory"),
            "{err:#}"
        );
    }
}
