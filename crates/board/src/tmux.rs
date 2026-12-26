//! Port of `pkg/board/tmux.go` plus the `tmux_unix.go` / `tmux_windows.go`
//! and `lock_*` platform helpers: the tmux sessions the board runs its
//! agents in, and the per-user socket directory they live on.

use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use ruagent_core::Context;
use tokio::process::Command;

use crate::git::upstream_base;

/// Identifies both the tmux session and the agent conversation.
#[derive(Debug, Clone, Default)]
pub struct SessionLaunch {
    pub name: String,
    pub work_dir: String,
    pub agent: String,
    pub agent_session: String,
    pub listen_socket: String,
    /// On first launch, create a worktree from worktree_base. On resume,
    /// work_dir is the existing worktree.
    pub worktree_name: String,
    pub worktree_base: String,
    pub prompt: String,
}

/// Abstracts tmux so tests can inject a fake.
#[async_trait]
pub trait SessionManager: Send + Sync {
    async fn new_session(&self, launch: SessionLaunch) -> Result<()>;
    async fn kill_session(&self, name: &str) -> Result<()>;
    /// Reports whether the session exists and its agent pane is still
    /// running. It lets the controller tell a control plane that is merely
    /// slow to start from a session whose agent has died and must be
    /// relaunched.
    async fn alive(&self, name: &str) -> Result<bool>;
    /// Reports whether the session exists at all, dead pane included. It
    /// tells a session holding a dead agent's output (attachable) from one
    /// that is gone entirely.
    async fn exists(&self, name: &str) -> Result<bool>;
}

/// Creates and validates, once per process, the per-user directory holding
/// the board's unix sockets: its private tmux socket and each card's
/// agent control-plane socket. It lives under the system temp dir — never
/// under the data dir: ~/.cagent may be bind-mounted into a docker sandbox,
/// where unix sockets cannot be bound. The checks fail closed: a
/// pre-existing path owned by another user, or not a real directory, must
/// never be used for the sockets.
fn socket_dir_inner() -> Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let dir = std::env::temp_dir().join(format!("cagent-board-{uid}"));
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .with_context(|| format!("create board socket dir {}", dir.display()))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("create board socket dir {}", dir.display()))?;
        }
    }
    let info = std::fs::symlink_metadata(&dir)
        .with_context(|| format!("stat board socket dir {}", dir.display()))?;
    if !info.is_dir() {
        bail!("board socket dir {} is not a directory", dir.display());
    }
    check_owner(&dir, &info)?;
    // Tighten a dir that pre-existed with looser permissions; ownership was
    // verified above, so chmod cannot be tricked into loosening someone
    // else's directory.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o7777 != 0o700 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("tighten board socket dir permissions {}", dir.display()))?;
        }
    }
    Ok(dir)
}

static SOCKET_DIR: OnceLock<Result<PathBuf, anyhow::Error>> = OnceLock::new();

/// The board's per-user socket directory (Go `socketDir`, cached per
/// process).
pub fn socket_dir() -> Result<PathBuf> {
    SOCKET_DIR
        .get_or_init(socket_dir_inner)
        .as_ref()
        .cloned()
        .map_err(|e| anyhow!(e.to_string()))
}

/// Verifies that the board's socket directory belongs to the current user,
/// so the board never binds its sockets inside a directory another local
/// user pre-created. Windows: a no-op (the board requires tmux and cannot
/// run there, but the crate must still compile).
fn check_owner(dir: &std::path::Path, info: &std::fs::Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if info.uid() != unsafe { libc::getuid() } {
            bail!("board socket dir {} is not owned by the current user", dir.display());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, info);
    }
    Ok(())
}

/// The dedicated tmux socket the board runs its sessions on. The board
/// shares the host's tmux binary but not its default server: a private
/// socket keeps the board's server-wide options from leaking into the
/// user's interactive tmux. The path is stable across board restarts so the
/// controller can reattach to sessions left running on it.
///
/// Like tmux's own /tmp/tmux-<uid> convention, the socket lives in a
/// per-user 0700 directory so other local users cannot pre-create or reach
/// it. The directory is created and validated before tmux binds the socket.
pub fn tmux_socket_path() -> Result<PathBuf> {
    Ok(socket_dir()?.join("tmux.sock"))
}

/// Server defaults are tmux options the board applies to its private server
/// so every session feels like a native terminal when attached: no tmux
/// chrome, keys passed straight through, full terminal fidelity, and
/// client-driven sizing.
const SERVER_DEFAULTS: &[&[&str]] = &[
    // Visual chrome: hide every bit of tmux UI.
    &["set", "-g", "status", "off"],
    &["set", "-g", "bell-action", "none"],
    &["set", "-g", "monitor-activity", "off"],
    &["set", "-g", "monitor-bell", "off"],
    // Input behavior: every keystroke reaches the agent, ESC is instant.
    // With no prefix bound, C-b reaches the agent too. extended-keys
    // forwards CSI-u sequences so modified keys reach the agent.
    &["set", "-g", "prefix", "none"],
    &["set", "-g", "prefix2", "none"],
    &["set", "-g", "escape-time", "0"],
    &["set", "-g", "mouse", "on"],
    &["set", "-g", "extended-keys", "always"],
    // Terminal fidelity: truecolor, clipboard, focus events.
    &["set", "-g", "allow-passthrough", "on"],
    &["set", "-g", "focus-events", "on"],
    &["set", "-g", "set-clipboard", "on"],
    &["set", "-g", "default-terminal", "tmux-256color"],
    &[
        "set",
        "-g",
        "terminal-features",
        ",xterm-256color:clipboard:ccolour:cstyle:extkeys:focus:title:mouse:RGB",
    ],
    // Sizing: follow the attached client, not the smallest one.
    &["set", "-g", "aggressive-resize", "on"],
    &["set", "-g", "window-size", "latest"],
    // The board may itself run as a docker CLI plugin (`docker agent
    // board`). Its panes must not inherit the plugin handshake variables:
    // the direct `docker-agent run` launch would detect them, take the
    // plugin code path, and die printing docker usage (exit 125).
    &["set-environment", "-g", "-r", "DOCKER_CLI_PLUGIN_ORIGINAL_CLI_COMMAND"],
    &["set-environment", "-g", "-r", "DOCKER_CLI_PLUGIN_SOCKET"],
    // With no prefix bound, this is the one key the board reserves: it
    // detaches the client and returns the user to the board.
    &["bind-key", "-n", "C-q", "detach-client"],
    // Header buttons (see set_session_header). The "ctrl+q board" hint is
    // wrapped in range=right: clicking it detaches. diff/editor are user
    // ranges dispatched by name; their commands live in per-session
    // @board-diff/@board-editor options, expanded when the popup or shell
    // runs.
    &["bind-key", "-n", "MouseDown1StatusRight", "detach-client"],
    &[
        "bind-key",
        "-n",
        "MouseDown1Status",
        "if",
        "-F",
        "#{==:#{mouse_status_range},diff}",
        // display-popup does not format-expand its shell command, so the
        // per-session diff command is resolved inside the popup via $TMUX.
        r#"display-popup -E -w 90% -h 85% -T " diff — q closes " 'eval "$(tmux show-option -v @board-diff)"'"#,
        r##"if -F "#{==:#{mouse_status_range},editor}" 'run-shell "#{@board-editor}"'"##,
    ],
];

/// Runs `tmux -S <socket> <args...>` against the board's private server and
/// returns combined output as part of any error.
async fn tmux_run(ctx: &Context, args: &[&str]) -> Result<String> {
    let socket = tmux_socket_path()?;
    let mut cmd = Command::new("tmux");
    cmd.arg("-S")
        .arg(&socket)
        .args(args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    let out = tokio::select! {
        r = cmd.output() => r?,
        _ = ctx.cancelled() => bail!("tmux cancelled"),
    };
    if !out.status.success() {
        bail!(
            "tmux {}: {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim(),
            out.status
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Applies [`SERVER_DEFAULTS`] to the board's private server.
async fn apply_server_defaults(ctx: &Context) {
    for args in SERVER_DEFAULTS {
        let _ = tmux_run(ctx, args).await;
    }
}

/// Manages the tmux sessions the board runs its agents in.
pub struct TmuxSessions {
    /// The board-lifetime context tmux commands run under.
    ctx: Context,
}

impl TmuxSessions {
    pub fn new(ctx: Context) -> Self {
        Self { ctx }
    }
}

#[async_trait]
impl SessionManager for TmuxSessions {
    /// Creates a tmux session and runs docker agent in it. The pane briefly
    /// starts the user's shell (new-session), remain-on-exit is set, and
    /// the pane is then respawned with the agent as its process.
    /// respawn-pane avoids typing the command into the user's interactive
    /// shell (send-keys): no shell-history pollution, no dependence on the
    /// shell supporting `exec`, and no race with slow shell startup
    /// swallowing the input. When the agent exits the pane goes dead instead
    /// of dropping back to a shell (see remain-on-exit), so the user can
    /// read its final output and the controller can detect the dead pane
    /// and relaunch.
    async fn new_session(&self, launch: SessionLaunch) -> Result<()> {
        tmux_run(
            &self.ctx,
            &[
                "new-session",
                "-d",
                "-s",
                &launch.name,
                "-c",
                &launch.work_dir,
            ],
        )
        .await?;

        apply_server_defaults(&self.ctx).await;

        // Keep the pane (and thus the session) alive after the agent exits.
        // Set before the agent replaces the pane so there is no race where
        // the agent could exit before the option takes effect.
        let _ = tmux_run(
            &self.ctx,
            &["set-option", "-t", &launch.name, "remain-on-exit", "on"],
        )
        .await;

        // exec makes the agent the pane's process (replacing the /bin/sh
        // tmux runs the command with): when it exits the pane goes dead.
        let cmd = format!("exec {}", launch.agent_command());
        tmux_run(
            &self.ctx,
            &[
                "respawn-pane",
                "-k",
                "-t",
                &launch.name,
                "-c",
                &launch.work_dir,
                &cmd,
            ],
        )
        .await?;
        Ok(())
    }

    /// Kills a tmux session. A missing session is not an error.
    async fn kill_session(&self, name: &str) -> Result<()> {
        let target = format!("={name}");
        match tmux_run(&self.ctx, &["kill-session", "-t", &target]).await {
            Err(e) if is_no_such_session(&e) => Ok(()),
            Err(e) => Err(e),
            Ok(_) => Ok(()),
        }
    }

    /// Reports whether the session exists and its agent pane is still
    /// running. A pane goes dead when the agent exits (remain-on-exit keeps
    /// the session around); a missing session reports not alive.
    async fn alive(&self, name: &str) -> Result<bool> {
        let target = format!("={name}");
        let out = match tmux_run(&self.ctx, &["list-panes", "-t", &target, "-F", "#{pane_dead}"]).await
        {
            Err(e) if is_no_such_session(&e) => return Ok(false),
            Err(e) => return Err(e),
            Ok(out) => out,
        };
        let first = out.trim().lines().next().unwrap_or("");
        Ok(first == "0")
    }

    /// Reports whether the session exists, dead pane included.
    async fn exists(&self, name: &str) -> Result<bool> {
        let target = format!("={name}");
        match tmux_run(&self.ctx, &["has-session", "-t", &target]).await {
            Err(e) if is_no_such_session(&e) => Ok(false),
            Err(e) => Err(e),
            Ok(_) => Ok(true),
        }
    }
}

/// Builds the docker agent invocation for a session. The board owns
/// sessionID and passes it via --session: the first run creates that
/// session, later runs resume it.
///
/// --config-dir, --data-dir, and --cache-dir forward the board's own
/// directories so the agent resolves the same aliases, creates its worktree
/// and session under the data dir the board watches, and shares the board's
/// caches. Directory overrides are process-local flags, not inherited env,
/// so without forwarding an agent spawned in an environment whose $HOME
/// differs from the board's directories (e.g. a docker sandbox with the
/// host dirs bind-mounted) would silently use its own empty config and a
/// data dir the board never looks at. On a host with no overrides this
/// forwards the defaults — a no-op.
///
/// --listen exposes the run's control plane on listen_socket (a unix socket
/// the board owns), so the board can observe and drive the session over
/// HTTP instead of scraping the terminal.
///
/// On the first run, worktree_name is non-empty: --worktree creates an
/// isolated git worktree (branched from worktree_base) and every tool runs
/// inside it. On resume, worktree_name is empty and --worktree is omitted:
/// docker agent reattaches the session to its original worktree
/// automatically, so passing --worktree again (which would fail, the
/// worktree already exists) is avoided.
impl SessionLaunch {
    pub fn agent_command(&self) -> String {
        // Launch through the current binary rather than assuming a
        // `docker agent` plugin is installed; the binary supports direct
        // invocation.
        let bin = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "docker-agent".to_string());
        use ruagent_support::paths;
        let mut cmd = format!(
            "{} run {} --yolo --config-dir {} --data-dir {} --cache-dir {} --session {} --listen {}",
            sh_quote(&bin),
            sh_quote(&self.agent),
            sh_quote(&paths::get_config_dir().to_string_lossy()),
            sh_quote(&paths::get_data_dir().to_string_lossy()),
            sh_quote(&paths::get_cache_dir().to_string_lossy()),
            sh_quote(&self.agent_session),
            sh_quote(&format!("unix://{}", self.listen_socket)),
        );
        if !self.worktree_name.is_empty() {
            cmd += &format!(
                " --worktree={} --worktree-base {}",
                sh_quote(&self.worktree_name),
                sh_quote(&self.worktree_base)
            );
        }
        if !self.prompt.is_empty() {
            cmd += &format!(" {}", sh_quote(&self.prompt));
        }
        cmd
    }
}

/// Single-quotes s for POSIX shells.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Configures a two-row header at the top of a card's tmux session, shown
/// while attached — the equivalent of the original board's terminal dialog
/// header: card title and project on the left; clickable diff, editor, and
/// back-to-board buttons on the right — followed by a blank spacer row.
/// Called before every attach so the header shows the card's current title.
pub async fn set_session_header(
    ctx: &Context,
    name: &str,
    title: &str,
    project: &str,
    worktree: &str,
) {
    let mut left = format!(" 🐳 #[bold]{}#[nobold]", tmux_format_escape(title));
    if !project.is_empty() {
        left += &format!(" · {}", tmux_format_escape(project));
    }
    left += " ";

    // The buttons' commands, stored as session options so the shared mouse
    // binding (server defaults) runs the right card's command. The diff
    // mirrors the board's diff view (against the merge-base with the
    // upstream base); the editor mirrors the board's o binding.
    let wt = sh_quote(worktree);
    let base = upstream_base(ctx, worktree).await;
    let diff_cmd = format!(
        "git -C {} diff --color=always \"$(git -C {} merge-base HEAD {} || echo HEAD)\" | less -R",
        wt,
        wt,
        sh_quote(&base)
    );
    let editor_cmd =
        format!("${{DOCKER_AGENT_BOARD_EDITOR:-${{BOARD_EDITOR:-code}}}} {}", wt);

    let right = "#[range=user|diff] diff #[norange]·#[range=user|editor] editor #[norange]·\
#[range=right] #[bold]ctrl+q#[nobold] board #[norange]";

    let opts: [(&str, &str); 9] = [
        ("@board-diff", &diff_cmd),
        ("@board-editor", &editor_cmd),
        // Two status rows: the header itself and a blank spacer under it,
        // so the agent TUI does not sit glued to the header.
        ("status", "2"),
        // Both rows use the terminal's default background. The range markers
        // make the buttons clickable (MouseDown1Status* bindings in server
        // defaults).
        ("status-style", "bg=default,fg=default"),
        (
            "status-format[0]",
            &format!(
                "#[align=left range=left]#[push-default]#{{T:status-left}}#[pop-default]#[norange]\
#[align=right]{right}"
            ),
        ),
        ("status-format[1]", ""),
        ("status-position", "top"),
        ("status-interval", "0"),
        ("status-left-length", "200"),
    ];
    for (key, value) in opts {
        let _ = tmux_run(ctx, &["set-option", "-t", name, key, value]).await;
    }
    let _ = tmux_run(ctx, &["set-option", "-t", name, "status-left", &left]).await;
    // Re-assert the shared bindings so a server started by an older binary
    // honors them on the next attach.
    apply_server_defaults(ctx).await;
}

/// Makes untrusted text (agent-controlled titles) safe inside a tmux format
/// string: '#' introduces format expansion, so it is doubled; control
/// characters are dropped.
pub(crate) fn tmux_format_escape(s: &str) -> String {
    let mapped: String = s
        .chars()
        .filter(|r| *r >= '\u{20}' && *r != '\u{7f}')
        .collect();
    mapped.replace('#', "##")
}

/// Matches tmux's errors for a missing session or a server that is not
/// running at all.
fn is_no_such_session(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}");
    msg.contains("can't find session")
        || msg.contains("no server running")
        || msg.contains("No such file or directory")
        || msg.contains("error connecting to")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::lock;

    #[test]
    fn sh_quote_cases() {
        assert_eq!(sh_quote("plain"), "'plain'");
        assert_eq!(sh_quote("it's"), r#"'it'\''s'"#);
        assert_eq!(sh_quote("two words"), "'two words'");
    }

    #[tokio::test]
    async fn agent_command_first_run() {
        // Observes the process-global dir overrides: the forwarding test
        // below mutates them under the shared lock, so this test takes it.
        let _g = lock().await;
        // First run: creates the worktree from the base.
        let launch = SessionLaunch {
            agent: "coder".into(),
            agent_session: "sess1".into(),
            listen_socket: "/tmp/a.sock".into(),
            worktree_name: "board-abc".into(),
            worktree_base: "origin/main".into(),
            prompt: "do the thing".into(),
            ..Default::default()
        };
        let cmd = launch.agent_command();
        assert!(cmd.contains(" run 'coder' --yolo "), "{cmd}");
        assert!(cmd.contains(" --session 'sess1' --listen 'unix:///tmp/a.sock'"), "{cmd}");
        assert!(cmd.contains("--worktree='board-abc' --worktree-base 'origin/main'"), "{cmd}");
        assert!(cmd.ends_with(" 'do the thing'"), "{cmd}");

        // The board's config, data, and cache dirs are forwarded so the
        // agent resolves the same aliases and creates its worktree where
        // the board watches, even when the board runs with directory
        // overrides (e.g. in a sandbox whose $HOME differs from the mounted
        // host directories).
        use ruagent_support::paths;
        assert!(
            cmd.contains(&format!(" --config-dir {} ", sh_quote(&paths::get_config_dir().to_string_lossy()))),
            "{cmd}"
        );
        assert!(
            cmd.contains(&format!(" --data-dir {} ", sh_quote(&paths::get_data_dir().to_string_lossy()))),
            "{cmd}"
        );
        assert!(
            cmd.contains(&format!(" --cache-dir {} ", sh_quote(&paths::get_cache_dir().to_string_lossy()))),
            "{cmd}"
        );

        // Resume: no worktree flags, no prompt.
        let cmd = SessionLaunch {
            agent: "coder".into(),
            agent_session: "sess1".into(),
            listen_socket: "/tmp/a.sock".into(),
            ..Default::default()
        }
        .agent_command();
        assert!(!cmd.contains("--worktree"), "{cmd}");
        assert!(cmd.ends_with("--listen 'unix:///tmp/a.sock'"), "{cmd}");
    }

    // Covers the scenario the forwarding exists for: the board running with
    // directory overrides. Serialised: it mutates the process-global
    // overrides, and restores them before returning.
    #[tokio::test]
    async fn agent_command_forwards_dir_overrides() {
        let _g = lock().await;
        let config_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        ruagent_support::paths::set_config_dir(config_dir.path());
        ruagent_support::paths::set_data_dir(data_dir.path());
        ruagent_support::paths::set_cache_dir(cache_dir.path());

        let cmd = SessionLaunch {
            agent: "coder".into(),
            agent_session: "sess1".into(),
            listen_socket: "/tmp/a.sock".into(),
            ..Default::default()
        }
        .agent_command();
        assert!(
            cmd.contains(&format!(" --config-dir {} ", sh_quote(&config_dir.path().to_string_lossy()))),
            "{cmd}"
        );
        assert!(
            cmd.contains(&format!(" --data-dir {} ", sh_quote(&data_dir.path().to_string_lossy()))),
            "{cmd}"
        );
        assert!(
            cmd.contains(&format!(" --cache-dir {} ", sh_quote(&cache_dir.path().to_string_lossy()))),
            "{cmd}"
        );

        ruagent_support::paths::set_config_dir("");
        ruagent_support::paths::set_data_dir("");
        ruagent_support::paths::set_cache_dir("");
    }

    #[test]
    fn tmux_format_escape_cases() {
        assert_eq!(tmux_format_escape("plain title"), "plain title");
        // '#' introduces tmux format expansion: doubled to stay literal.
        assert_eq!(
            tmux_format_escape("fix #123 · #{pane_pid}"),
            "fix ##123 · ##{pane_pid}"
        );
        // Control characters are dropped.
        assert_eq!(tmux_format_escape("a\x1b\nb\x7f"), "ab");
    }
}
