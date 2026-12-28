//! Port of `docker-agent/pkg/tui/components/editor/completions/file.go`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use ruagent_support::fsx::VcsMatcher;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::components::completion::{Item, MatchMode};

use super::{AsyncLoader, Completion};

const INITIAL_MAX_FILES: usize = 100;
const INITIAL_MAX_DEPTH: usize = 2;
const DEFAULT_MAX_FILES: usize = 10_000;

pub struct FileCompletion {
    cancel: CancellationToken,
    root: String,
    items: Arc<Mutex<Option<Vec<Item>>>>,
}

/// `NewFileCompletion`.
#[allow(non_snake_case)]
pub fn NewFileCompletion(cancel: CancellationToken) -> Arc<FileCompletion> {
    NewFileCompletionAt(cancel, ".")
}

/// `NewFileCompletionAt`.
#[allow(non_snake_case)]
pub fn NewFileCompletionAt(cancel: CancellationToken, root: &str) -> Arc<FileCompletion> {
    Arc::new(FileCompletion {
        cancel,
        root: root.to_string(),
        items: Arc::new(Mutex::new(None)),
    })
}

/// Loads file items using `loader` (`LoadFileItems`).
pub async fn load_file_items(
    cancel: &CancellationToken,
    loader: &dyn AsyncLoader,
    full: bool,
) -> Option<Vec<Item>> {
    let mut rx = if full {
        loader.load_items_async(cancel)
    } else {
        loader.load_initial_items_async(cancel)
    };
    rx.recv().await
}

impl FileCompletion {
    pub fn load(&self, cancel: &CancellationToken, full: bool) -> Option<Vec<Item>> {
        if cancel.is_cancelled() {
            return None;
        }
        if let Some(cached) = self.items.lock().unwrap().clone() {
            return Some(cached);
        }

        let max_files = if full { DEFAULT_MAX_FILES } else { INITIAL_MAX_FILES };
        let max_depth = if full { None } else { Some(INITIAL_MAX_DEPTH) };
        let matcher = VcsMatcher::new(&self.root).ok().flatten();

        let mut files = walk_files(
            cancel,
            Path::new(&self.root),
            max_files,
            max_depth,
            matcher.as_deref(),
        )?;
        files.sort();
        if cancel.is_cancelled() {
            return None;
        }

        let items: Vec<Item> = files
            .into_iter()
            .map(|f| Item {
                label: f.clone(),
                value: format!("@{f}"),
                ..Default::default()
            })
            .collect();

        if full {
            *self.items.lock().unwrap() = Some(items.clone());
        }
        Some(items)
    }

    fn load_async(&self, cancel: &CancellationToken, full: bool) -> mpsc::Receiver<Vec<Item>> {
        let (tx, rx) = mpsc::channel(1);
        let cancel = cancel.clone();
        let root = self.root.clone();
        let cache = Arc::clone(&self.items);
        std::thread::spawn(move || {
            let tmp = FileCompletion {
                cancel: cancel.clone(),
                root,
                items: cache,
            };
            if let Some(items) = tmp.load(&cancel, full) {
                if !cancel.is_cancelled() {
                    let _ = tx.blocking_send(items);
                }
            }
        });
        rx
    }
}

impl Completion for FileCompletion {
    fn trigger(&self) -> &str {
        "@"
    }

    fn items(&self) -> Vec<Item> {
        self.load(&self.cancel, true).unwrap_or_default()
    }

    fn requires_empty_editor(&self) -> bool {
        false
    }

    fn match_mode(&self) -> MatchMode {
        MatchMode::Fuzzy
    }

    fn as_async_loader(&self) -> Option<&dyn AsyncLoader> {
        Some(self)
    }
}

impl AsyncLoader for FileCompletion {
    fn load_initial_items_async(&self, cancel: &CancellationToken) -> mpsc::Receiver<Vec<Item>> {
        self.load_async(cancel, false)
    }

    fn load_items_async(&self, cancel: &CancellationToken) -> mpsc::Receiver<Vec<Item>> {
        self.load_async(cancel, true)
    }
}

fn walk_files(
    cancel: &CancellationToken,
    root: &Path,
    max_files: usize,
    max_depth: Option<usize>,
    matcher: Option<&VcsMatcher>,
) -> Option<Vec<String>> {
    if !root.is_dir() {
        return None;
    }
    let mut files = Vec::new();
    walk_dir(cancel, root, root, 0, max_files, max_depth, matcher, &mut files)?;
    Some(files)
}

#[allow(clippy::too_many_arguments)]
fn walk_dir(
    cancel: &CancellationToken,
    root: &Path,
    dir: &Path,
    depth: usize,
    max_files: usize,
    max_depth: Option<usize>,
    matcher: Option<&VcsMatcher>,
    out: &mut Vec<String>,
) -> Option<()> {
    if cancel.is_cancelled() {
        return None;
    }
    if out.len() >= max_files {
        return Some(());
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if cancel.is_cancelled() {
            return None;
        }
        if out.len() >= max_files {
            return Some(());
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);

        if name_str.starts_with('.') {
            let allowed = is_dir && matches!(name_str.as_ref(), ".github" | ".gitlab");
            if !allowed {
                continue;
            }
        }
        if is_dir && matches!(name_str.as_ref(), "node_modules" | "vendor" | "target" | ".git") {
            continue;
        }
        if let Some(m) = matcher {
            if m.should_ignore(&path.to_string_lossy()) {
                continue;
            }
        }

        if is_dir {
            if max_depth.is_some_and(|max| depth + 1 >= max) {
                continue;
            }
            walk_dir(cancel, root, &path, depth + 1, max_files, max_depth, matcher, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // TestFileCompletionLoads
    #[tokio::test]
    async fn file_completion_loads() {
        let cancel = CancellationToken::new();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("sub").join("dir")).unwrap();
        let nested = PathBuf::from("sub").join("dir").join("file");
        for file in [
            PathBuf::from("z"),
            PathBuf::from("a"),
            nested.clone(),
            PathBuf::from(".hidden"),
        ] {
            std::fs::write(root.join(&file), b"").unwrap();
        }

        let source = NewFileCompletionAt(cancel.clone(), &root.to_string_lossy());
        let initial = load_file_items(&cancel, source.as_ref(), false)
            .await
            .unwrap();
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[0].value, "@a");
        assert_eq!(initial[1].label, "z");

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(load_file_items(&cancelled, source.as_ref(), true)
            .await
            .is_none());

        let mut full_rx = source.load_items_async(&cancel);
        let full = full_rx.recv().await.unwrap();
        assert_eq!(full.len(), 3);
        assert_eq!(full[1].label, nested.to_string_lossy());

        std::fs::write(root.join("later"), b"").unwrap();
        assert_eq!(
            source.items().iter().map(|i| &i.label).collect::<Vec<_>>(),
            full.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        let mut init_rx = source.load_initial_items_async(&cancel);
        let cached = init_rx.recv().await.unwrap();
        assert_eq!(
            cached.iter().map(|i| &i.label).collect::<Vec<_>>(),
            full.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
    }

    // TestFileCompletionRetriesFailedScan
    #[test]
    fn file_completion_retries_failed_scan() {
        let cancel = CancellationToken::new();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let source = NewFileCompletionAt(cancel.clone(), &missing.to_string_lossy());
        assert!(source.load(&cancel, true).is_none());

        std::fs::create_dir(&missing).unwrap();
        let items = source.load(&cancel, true).unwrap();
        assert!(items.is_empty());
    }
}
