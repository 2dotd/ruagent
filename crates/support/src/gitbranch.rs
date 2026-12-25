//! Port of docker-agent `pkg/gitbranch` (`pkg/gitbranch/gitbranch.go` +
//! `pkg/gitbranch/watcher.go`).
//!
//! Resolves the current branch of a git working directory by reading `.git`
//! metadata directly, without shelling out to the git binary. [`current`] is
//! a point-in-time query; [`watch`] additionally reports branch changes as
//! they happen.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// Go's channels (buffered, try-send, cloneable receivers) have no std
// equivalent; crossbeam-channel is already locked in this workspace.
use crossbeam_channel::{self, Receiver, Sender, TrySendError};
use notify::Watcher as _;

/// Debounce window for HEAD change events (Go `watchDebounce`).
const WATCH_DEBOUNCE: Duration = Duration::from_millis(100);

// ---------------------------------------------------------------------------
// gitbranch.go — pure resolution
// ---------------------------------------------------------------------------

/// Returns the current branch name (or the short commit for a detached
/// HEAD) for the repository containing `dir`, walking up parent directories
/// until a `.git` entry is found. Returns `""` when `dir` is empty or not
/// inside a repository.
pub fn current(dir: &str) -> String {
    match find_head(dir) {
        Some(head) => read_head(&head),
        None => String::new(),
    }
}

/// Locates the HEAD file of the repository containing `dir`, walking up
/// parent directories until a `.git` entry is found. Unlike gitroot, the
/// input is not cleaned first (Go `findHead`); `filepath.Join`/`Dir` clean
/// internally, which [`go_join`]/[`go_dir`] reproduce.
fn find_head(dir: &str) -> Option<String> {
    if dir.is_empty() {
        return None;
    }
    let mut d = dir.to_string();
    loop {
        let git_path = go_join(&d, ".git");
        match fs::metadata(&git_path) {
            Ok(info) if info.is_dir() => return Some(go_join(&git_path, "HEAD")),
            Ok(_) => {
                // A .git file points at the real git dir (submodule or worktree).
                if let Some(gd) = parse_gitdir(&git_path, &d) {
                    return Some(go_join(&gd, "HEAD"));
                }
            }
            Err(_) => {}
        }

        let parent = go_dir(&d);
        if parent == d {
            return None;
        }
        d = parent;
    }
}

/// Reads a `.git` pointer file and resolves the git dir it references.
/// Unlike gitroot's reader there is no size bound (Go `parseGitdir` reads
/// the whole file).
fn parse_gitdir(git_file: &str, base: &str) -> Option<String> {
    let data = fs::read(git_file).ok()?;
    let content = String::from_utf8_lossy(&data);
    let gd = content.trim().strip_prefix("gitdir: ")?;
    if is_abs(gd) {
        Some(gd.to_string())
    } else {
        Some(go_join(base, gd))
    }
}

/// Parses a HEAD file: symbolic refs resolve to the branch name, anything
/// else with at least 7 bytes is treated as a detached HEAD (short commit).
fn read_head(head_path: &str) -> String {
    let data = fs::read(head_path).unwrap_or_default();
    let line = String::from_utf8_lossy(&data);
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("ref: ") {
        return rest.strip_prefix("refs/heads/").unwrap_or(rest).to_string();
    }
    let bytes = line.as_bytes();
    if bytes.len() >= 7 {
        // Byte slice, matching Go's `line[:7]` (lossy for stray UTF-8).
        return String::from_utf8_lossy(&bytes[..7]).into_owned();
    }
    String::new()
}

// ---------------------------------------------------------------------------
// watcher.go — change reporting
// ---------------------------------------------------------------------------

/// Go's `mu`-protected `dir` + `current` fields plus the `changes` channel
/// (both halves): the run loop and the public API share one [`WatcherInner`].
struct WatcherInner {
    state: Mutex<State>,
    /// Go's buffered(1) `changes` channel, send side.
    changes_tx: Sender<String>,
    /// Go's buffered(1) `changes` channel, recv side (drain + [`Watcher::changes`]).
    changes_rx: Mutex<Receiver<String>>,
}

struct State {
    dir: String,
    current: String,
}

impl WatcherInner {
    /// Go `(w *Watcher).Current`: the last observed branch.
    fn current(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .clone()
    }

    /// Go `(w *Watcher).refresh`: publish the branch when it changed,
    /// replacing a stale pending value.
    fn refresh(&self) {
        let branch = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let branch = current(&st.dir);
            if branch == st.current {
                return;
            }
            st.current = branch.clone();
            branch
        };
        match self.changes_tx.try_send(branch) {
            Ok(()) => {}
            Err(TrySendError::Full(branch)) => {
                // Drop the stale pending value, then publish (Go's
                // drain-then-send).
                let _ = self
                    .changes_rx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .try_recv();
                let _ = self.changes_tx.send(branch);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

/// Go's `setDir` request channel messages, multiplexed with fs events into
/// the run loop's single receiver.
enum Command {
    SetDir { dir: String, reply: Sender<String> },
    Shutdown,
}

enum InternalEvent {
    FsHead,
    Command(Command),
}

enum Received {
    Event(InternalEvent),
    DebounceFired,
    Disconnected,
}

/// Reports changes to the current branch of a working directory.
///
/// Go ties the watcher's lifetime to a `context.Context`; here dropping the
/// [`Watcher`] stops the run loop and joins it instead.
pub struct Watcher {
    inner: Arc<WatcherInner>,
    /// Go's `setDir` channel (unbuffered), plus the shutdown signal.
    cmd_tx: Sender<InternalEvent>,
    thread: Option<JoinHandle<()>>,
}

/// Starts watching Git metadata until the returned [`Watcher`] is dropped.
pub fn watch(dir: &str) -> Result<Watcher, notify::Error> {
    let (internal_tx, internal_rx) = crossbeam_channel::unbounded::<InternalEvent>();
    let (changes_tx, changes_rx) = crossbeam_channel::bounded(1);

    // The notify callback replaces fsnotify's event/error channels. Errors
    // and rescan requests are ignored, matching Go's loop, which only stops
    // when the errors channel closes (notify never closes it).
    let fs_tx = internal_tx.clone();
    let mut fs_watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            if event.need_rescan() {
                return;
            }
            for path in event.paths {
                // Go filters `filepath.Base(event.Name) != "HEAD"` in the run
                // loop; filtering here is equivalent and keeps the channel quiet.
                if path.file_name().is_some_and(|name| name == "HEAD") {
                    let _ = fs_tx.send(InternalEvent::FsHead);
                }
            }
        }
    })?;

    let inner = Arc::new(WatcherInner {
        state: Mutex::new(State {
            dir: dir.to_string(),
            current: current(dir),
        }),
        changes_tx,
        changes_rx: Mutex::new(changes_rx),
    });

    // Go's watchHeadDir: watch the directory containing HEAD, if any.
    let mut watched: Option<PathBuf> = None;
    if let Some(head) = find_head(dir) {
        let head_dir = go_dir(&head);
        if fs_watcher
            .watch(Path::new(&head_dir), notify::RecursiveMode::NonRecursive)
            .is_ok()
        {
            watched = Some(PathBuf::from(head_dir));
        }
    }

    let thread_inner = Arc::clone(&inner);
    let thread = thread::spawn(move || {
        run_loop(internal_rx, thread_inner, fs_watcher, watched);
    });

    Ok(Watcher {
        inner,
        cmd_tx: internal_tx,
        thread: Some(thread),
    })
}

impl Watcher {
    /// Returns the last observed branch.
    pub fn current(&self) -> String {
        self.inner.current()
    }

    /// Returns branch values when the observed branch changes. Each call
    /// hands out another receiver of the same channel, like Go's repeated
    /// `Changes()` (values are distributed between readers).
    pub fn changes(&self) -> Receiver<String> {
        self.inner
            .changes_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Switches the watcher to another working directory. Returns the branch
    /// observed for `dir`; if the watcher has stopped, resolves it directly.
    pub fn set_dir(&self, dir: &str) -> String {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        let queued = self.cmd_tx.send(InternalEvent::Command(Command::SetDir {
            dir: dir.to_string(),
            reply: reply_tx,
        }));
        // Go selects on {reply, done}; a stopped run loop drops the reply
        // sender, which lands here as the `Current(dir)` fallback.
        match (queued, reply_rx.recv()) {
            (Ok(()), Ok(branch)) => branch,
            _ => current(dir),
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self
            .cmd_tx
            .send(InternalEvent::Command(Command::Shutdown));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Go `(w *Watcher).run`: the select loop over ctx-cancel, setDir requests,
/// fs events (debounced) and the errors channel. The debounce timer becomes
/// a deadline checked by `recv_timeout`; all sources share one channel.
fn run_loop(
    rx: Receiver<InternalEvent>,
    inner: Arc<WatcherInner>,
    mut fs_watcher: notify::RecommendedWatcher,
    mut watched: Option<PathBuf>,
) {
    let mut deadline: Option<Instant> = None;
    loop {
        let received = match deadline {
            None => match rx.recv() {
                Ok(ev) => Received::Event(ev),
                Err(_) => Received::Disconnected,
            },
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    Received::DebounceFired
                } else {
                    match rx.recv_timeout(d - now) {
                        Ok(ev) => Received::Event(ev),
                        Err(e) if e.is_disconnected() => Received::Disconnected,
                        // crossbeam's only other error is Timeout: the
                        // debounce window elapsed (Go's `<-debounce`).
                        Err(_) => Received::DebounceFired,
                    }
                }
            }
        };

        match received {
            Received::Disconnected => return,
            Received::DebounceFired => {
                deadline = None;
                inner.refresh();
            }
            Received::Event(InternalEvent::FsHead) => {
                // Sliding debounce: each HEAD event restarts the window
                // (Go's timer.Reset).
                deadline = Some(Instant::now() + WATCH_DEBOUNCE);
            }
            Received::Event(InternalEvent::Command(Command::Shutdown)) => return,
            Received::Event(InternalEvent::Command(Command::SetDir { dir, reply })) => {
                if let Some(old) = watched.take() {
                    let _ = fs_watcher.unwatch(&old);
                }
                if let Some(head) = find_head(&dir) {
                    let head_dir = go_dir(&head);
                    if fs_watcher
                        .watch(Path::new(&head_dir), notify::RecursiveMode::NonRecursive)
                        .is_ok()
                    {
                        watched = Some(PathBuf::from(head_dir));
                    }
                }
                let new_current = {
                    let mut st = inner
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.current = current(&dir);
                    st.dir = dir;
                    st.current.clone()
                };
                // Go drains one pending change so the new state is not
                // masked by a stale value.
                let _ = inner
                    .changes_rx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .try_recv();
                let _ = reply.send(new_current);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// filepath helpers (same cleaned-path semantics as gitroot; Go duplicates
// these per package, so this port does too)
// ---------------------------------------------------------------------------

fn is_abs(p: &str) -> bool {
    p.starts_with('/')
}

/// Go `filepath.Join` + `Clean` semantics.
fn go_join(base: &str, name: &str) -> String {
    paths_clean(Path::new(base).join(name))
}

/// Go `filepath.Dir` semantics: strip the last element, then clean.
fn go_dir(d: &str) -> String {
    let prefix = match d.rfind('/') {
        Some(0) => "/",
        Some(i) => &d[..i],
        None => "",
    };
    paths_clean(prefix)
}

fn paths_clean(p: impl AsRef<Path>) -> String {
    crate::paths::clean(p).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go's zero-value `&Watcher{...}` literals: no run loop, no commands.
    #[cfg(test)]
    fn test_watcher(dir: &str, current: &str) -> Watcher {
        let (changes_tx, changes_rx) = crossbeam_channel::bounded(1);
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        drop(cmd_rx);
        Watcher {
            inner: Arc::new(WatcherInner {
                state: Mutex::new(State {
                    dir: dir.to_string(),
                    current: current.to_string(),
                }),
                changes_tx,
                changes_rx: Mutex::new(changes_rx),
            }),
            cmd_tx,
            thread: None,
        }
    }

    // -- gitbranch_test.go --------------------------------------------------

    #[test]
    fn test_read_head_branch() {
        let dir = tempfile::tempdir().unwrap();
        let head = dir.path().join("HEAD");
        fs::write(&head, "ref: refs/heads/main\n").unwrap();

        assert_eq!("main", read_head(&head.to_string_lossy()));
    }

    #[test]
    fn test_read_head_slashed_branch() {
        let dir = tempfile::tempdir().unwrap();
        let head = dir.path().join("HEAD");
        fs::write(&head, "ref: refs/heads/feature/login\n").unwrap();

        assert_eq!("feature/login", read_head(&head.to_string_lossy()));
    }

    #[test]
    fn test_read_head_detached() {
        let dir = tempfile::tempdir().unwrap();
        let head = dir.path().join("HEAD");
        fs::write(&head, "0123456789abcdef\n").unwrap();

        assert_eq!("0123456", read_head(&head.to_string_lossy()));
    }

    #[test]
    fn test_current_walks_up() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/dev\n").unwrap();

        let nested = root.path().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();

        assert_eq!("dev", current(&nested.to_string_lossy()));
    }

    #[test]
    fn test_current_worktree_pointer() {
        let real_git_dir = tempfile::tempdir().unwrap();
        fs::write(
            real_git_dir.path().join("HEAD"),
            "ref: refs/heads/wt\n",
        )
        .unwrap();

        let work = tempfile::tempdir().unwrap();
        fs::write(
            work.path().join(".git"),
            format!("gitdir: {}\n", real_git_dir.path().display()),
        )
        .unwrap();

        assert_eq!("wt", current(&work.path().to_string_lossy()));
    }

    #[test]
    fn test_current_no_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(String::new(), current(&dir.path().to_string_lossy()));
    }

    #[test]
    fn test_current_empty_dir() {
        assert_eq!(String::new(), current(""));
    }

    // -- watcher_test.go ----------------------------------------------------

    #[test]
    fn test_watcher_reports_branch_changes() {
        let dir = tempfile::tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        let head = git_dir.join("HEAD");
        fs::write(&head, "ref: refs/heads/main\n").unwrap();

        let watcher = watch(&dir.path().to_string_lossy()).unwrap();
        assert_eq!("main", watcher.current());

        fs::write(&head, "ref: refs/heads/feature/live-footer\n").unwrap();
        // Go uses testing/synctest-free real time here with a 3s cap; the
        // Rust port waits on the changes receiver with the same cap.
        let changes = watcher.changes();
        match changes.recv_timeout(Duration::from_secs(3)) {
            Ok(branch) => assert_eq!("feature/live-footer", branch),
            Err(e) => panic!("timed out waiting for branch change: {e}"),
        }
    }

    #[test]
    fn test_watcher_set_dir() {
        let empty = tempfile::tempdir().unwrap();
        let watcher = watch(&empty.path().to_string_lossy()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/other\n").unwrap();
        let dir_str = dir.path().to_string_lossy().into_owned();

        assert_eq!("other", watcher.set_dir(&dir_str));
        assert_eq!("other", watcher.current());
    }

    #[test]
    fn test_watcher_refresh_replaces_pending_change() {
        let dir = tempfile::tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/latest\n").unwrap();

        let watcher = test_watcher(&dir.path().to_string_lossy(), "old");
        watcher.inner.changes_tx.send("stale".to_string()).unwrap();

        watcher.inner.refresh();

        assert_eq!("latest", watcher.inner.current());
        let branch = watcher
            .inner
            .changes_rx
            .lock()
            .unwrap()
            .recv()
            .unwrap();
        assert_eq!("latest", branch);

        watcher.inner.refresh();
        assert!(
            watcher.inner.changes_rx.lock().unwrap().try_recv().is_err(),
            "unchanged branches must not be published again"
        );
    }

    #[test]
    fn test_watcher_refresh_concurrent_consumer() {
        // An empty dir avoids filesystem I/O while stressing the
        // notification channel. Go runs this under testing/synctest; the
        // real-time port runs the same 10k producer/consumer cycle.
        let watcher = test_watcher("", "");
        let changes = watcher.changes();
        thread::spawn(move || {
            while changes.recv().is_ok() {}
        });

        for _ in 0..10_000 {
            watcher
                .inner
                .state
                .lock()
                .unwrap()
                .current = "old".to_string();
            watcher.inner.refresh();
        }
    }
}