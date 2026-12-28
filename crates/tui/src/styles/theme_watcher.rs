//! Port of `pkg/tui/styles/theme_watcher.go`: reports user theme file
//! changes (debounced) without applying them. fsnotify → `notify`;
//! `context.Context` → `CancellationToken`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::theme::{themes_dir, DEFAULT_THEME_REF, USER_THEME_PREFIX};

const DEBOUNCE: Duration = Duration::from_millis(500);

/// fsnotify operation bits relevant to the watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Create,
    Write,
    Remove,
    Rename,
    Chmod,
}

/// A file system event (fsnotify `Event`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub name: PathBuf,
    pub op: Op,
}

type Callback = Arc<dyn Fn(CancellationToken, String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Holds only configuration; each [`ThemeWatcher::run`] owns its own OS
/// watcher, so runs are independent.
#[derive(Clone, Default)]
pub struct ThemeWatcher {
    on_theme_changed: Option<Callback>,
    /// Overrides [`themes_dir`] (tests).
    pub(crate) themes_dir: Option<PathBuf>,
}

impl ThemeWatcher {
    /// The callback should notify the UI task; it receives the run's token.
    pub fn new<F, Fut>(on_theme_changed: F) -> Self
    where
        F: Fn(CancellationToken, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            on_theme_changed: Some(Arc::new(move |c, r| Box::pin(on_theme_changed(c, r)))),
            themes_dir: None,
        }
    }

    pub fn with_themes_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.themes_dir = Some(dir.into());
        self
    }

    fn dir(&self) -> PathBuf {
        self.themes_dir.clone().unwrap_or_else(themes_dir)
    }

    fn find_theme_path(&self, theme_ref: &str) -> Option<PathBuf> {
        let dir = self.dir();
        let base = theme_ref.strip_prefix(USER_THEME_PREFIX).unwrap_or(theme_ref);
        ["yaml", "yml"]
            .iter()
            .map(|ext| dir.join(format!("{base}.{ext}")))
            .find(|p| p.exists())
    }

    /// Watches a user theme until `cancel` fires. Built-in themes without a
    /// user file and missing files are no-ops. `ready` runs after the OS
    /// watcher is attached, before any notification; no-op runs skip it.
    pub async fn run(
        &self,
        cancel: CancellationToken,
        theme_ref: &str,
        ready: Option<Box<dyn FnOnce() + Send>>,
    ) -> std::io::Result<()> {
        if cancel.is_cancelled() || theme_ref == DEFAULT_THEME_REF {
            return Ok(());
        }
        let Some(theme_path) = self.find_theme_path(theme_ref) else {
            tracing::debug!(theme = theme_ref, "No user theme file found, not watching");
            return Ok(());
        };
        let theme_path = std::fs::canonicalize(&theme_path).unwrap_or(theme_path);

        let (tx, rx) = mpsc::unbounded_channel();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(event) => {
                for (name, op) in map_event(&event) {
                    let _ = tx.send(WatchEvent { name, op });
                }
            }
            Err(e) => tracing::warn!(error = %e, "Theme file watcher error"),
        })
        .map_err(std::io::Error::other)?;
        // Watch the directory so atomic saves (write then rename) are seen too.
        let parent = theme_path.parent().unwrap_or(Path::new(".")).to_path_buf();
        notify::Watcher::watch(&mut watcher, &parent, notify::RecursiveMode::NonRecursive)
            .map_err(std::io::Error::other)?;

        if let Some(ready) = ready {
            ready();
        }
        tracing::debug!(theme = theme_ref, path = %theme_path.display(), "Started watching theme file");
        self.watch_loop(cancel, theme_ref, &theme_path, rx).await;
        drop(watcher);
        Ok(())
    }

    pub(crate) async fn watch_loop(
        &self,
        cancel: CancellationToken,
        theme_ref: &str,
        theme_path: &Path,
        mut events: mpsc::UnboundedReceiver<WatchEvent>,
    ) {
        let mut deadline: Option<tokio::time::Instant> = None;
        let theme_path = &clean(theme_path);
        loop {
            let debounce = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = cancel.cancelled() => return,
                event = events.recv() => {
                    let Some(event) = event else { return };
                    let exact = event.name == *theme_path;
                    let basename = event.name.file_name() == theme_path.file_name();
                    if event.op == Op::Chmod {
                        continue;
                    }
                    if !exact && (!basename || !matches!(event.op, Op::Rename | Op::Create)) {
                        continue;
                    }
                    deadline = Some(tokio::time::Instant::now() + DEBOUNCE);
                }
                _ = debounce => {
                    deadline = None;
                    if cancel.is_cancelled() {
                        return;
                    }
                    if theme_path.exists() {
                        if let Some(cb) = &self.on_theme_changed {
                            tracing::debug!(theme = theme_ref, "Theme file changed, signaling");
                            cb(cancel.clone(), theme_ref.to_string()).await;
                        }
                    }
                }
            }
        }
    }
}

fn map_event(event: &notify::Event) -> Vec<(PathBuf, Op)> {
    use notify::event::{EventKind, ModifyKind, RenameMode};
    let op = match event.kind {
        EventKind::Create(_) => Op::Create,
        EventKind::Remove(_) => Op::Remove,
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => Op::Create,
        EventKind::Modify(ModifyKind::Name(_)) => Op::Rename,
        EventKind::Modify(ModifyKind::Metadata(_)) => Op::Chmod,
        EventKind::Modify(_) => Op::Write,
        _ => return Vec::new(),
    };
    event
        .paths
        .iter()
        .map(|p| (std::fs::canonicalize(p).unwrap_or_else(|_| clean(p)), op))
        .collect()
}

fn clean(p: &Path) -> PathBuf {
    p.components().collect()
}
