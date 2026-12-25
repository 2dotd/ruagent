//! Port of `snapshot_test.go`. The three Go scenarios run against
//! [`FakeManager`]: an in-memory content snapshotter over the real temp
//! worktree with the same Track/Patch/Revert/Cleanup contract (Revert
//! restores each file to its first-listed patch's state, deleting files
//! that did not exist then). The last test repeats the undo scenario
//! against the real `platform_ext` shadow-git manager (skips without git).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;

use super::support::*;
use crate::builtins::{register_snapshot_with, SnapshotController, SnapshotManager, SnapshotPatch, SnapshotRepo, SNAPSHOT};
use crate::handler::{BuiltinFunc, Registry};
use crate::types::{EventType, Input};

#[derive(Default)]
pub(super) struct FakeManager {
    repos: Mutex<HashMap<String, Arc<FakeRepo>>>,
}

impl FakeManager {
    fn repo(&self, dir: &str) -> Arc<FakeRepo> {
        self.repos.lock().unwrap()[dir].clone()
    }
}

#[async_trait]
impl SnapshotManager for FakeManager {
    async fn open(&self, _: &Context, dir: &str) -> anyhow::Result<Option<Arc<dyn SnapshotRepo>>> {
        if !Path::new(dir).join(".git").is_dir() {
            return Ok(None);
        }
        let repo = self
            .repos
            .lock()
            .unwrap()
            .entry(dir.to_string())
            .or_insert_with(|| {
                Arc::new(FakeRepo {
                    worktree: PathBuf::from(dir),
                    snapshots: Mutex::new(Vec::new()),
                    cleanups: AtomicUsize::new(0),
                })
            })
            .clone();
        Ok(Some(repo))
    }
}

type Tree = BTreeMap<String, Vec<u8>>;

struct FakeRepo {
    worktree: PathBuf,
    snapshots: Mutex<Vec<Tree>>,
    cleanups: AtomicUsize,
}

fn scan(dir: &Path, out: &mut Tree) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if e.file_name() == ".git" {
            continue;
        }
        if p.is_dir() {
            scan(&p, out);
        } else {
            out.insert(path_str(&p), std::fs::read(&p).unwrap());
        }
    }
}

impl FakeRepo {
    fn tree(&self) -> Tree {
        let mut t = Tree::new();
        scan(&self.worktree, &mut t);
        t
    }
    fn snapshot(&self, hash: &str) -> anyhow::Result<Tree> {
        let i: usize = hash.parse()?;
        self.snapshots
            .lock()
            .unwrap()
            .get(i)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown snapshot {hash}"))
    }
}

#[async_trait]
impl SnapshotRepo for FakeRepo {
    async fn track(&self, _: &Context) -> anyhow::Result<String> {
        let t = self.tree();
        let mut s = self.snapshots.lock().unwrap();
        s.push(t);
        Ok((s.len() - 1).to_string())
    }

    async fn patch(&self, _: &Context, hash: &str) -> anyhow::Result<SnapshotPatch> {
        let then = self.snapshot(hash)?;
        let now = self.tree();
        let keys: BTreeSet<&String> = then.keys().chain(now.keys()).collect();
        let files = keys.into_iter().filter(|k| then.get(*k) != now.get(*k)).cloned().collect();
        Ok(SnapshotPatch {
            hash: hash.to_string(),
            files,
        })
    }

    async fn revert(&self, _: &Context, patches: &[SnapshotPatch]) -> anyhow::Result<()> {
        let mut seen = HashSet::new();
        for p in patches {
            let then = self.snapshot(&p.hash)?;
            for f in &p.files {
                if !seen.insert(f.clone()) {
                    continue;
                }
                match then.get(f) {
                    Some(content) => std::fs::write(f, content)?,
                    None => std::fs::remove_file(f)?,
                }
            }
        }
        Ok(())
    }

    async fn cleanup(&self, _: &Context) -> anyhow::Result<()> {
        self.cleanups.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Fixture {
    manager: Arc<FakeManager>,
    ctrl: Arc<dyn SnapshotController>,
    hook: BuiltinFunc,
    dir: tempfile::TempDir,
}

impl Fixture {
    /// Go `snapshotBuiltinRepo` plus `RegisterSnapshot(r, true)`.
    fn new() -> Fixture {
        let manager = Arc::new(FakeManager::default());
        let r = Registry::new();
        let ctrl = register_snapshot_with(&r, true, manager.clone()).unwrap();
        let hook = r.lookup_builtin(SNAPSHOT).unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        write_file(dir.path(), "base.txt", "base");
        Fixture { manager, ctrl, hook, dir }
    }

    fn cwd(&self) -> String {
        path_str(self.dir.path())
    }

    async fn fire(&self, event: EventType, reason: &str) {
        let input = Input {
            session_id: "s".into(),
            cwd: self.cwd(),
            hook_event_name: event,
            reason: reason.into(),
            ..Default::default()
        };
        let out = (self.hook)(ctx(), input, Vec::new()).await.unwrap();
        assert!(out.is_none());
    }

    async fn record_turn(&self, name: &str, contents: &str) {
        self.fire(EventType::TURN_START, "").await;
        write_file(self.dir.path(), name, contents);
        self.fire(EventType::TURN_END, "continue").await;
    }

    fn exists(&self, name: &str) -> bool {
        self.dir.path().join(name).exists()
    }
}

#[tokio::test]
async fn snapshot_builtin_undo_survives_stream_end() {
    let fx = Fixture::new();
    fx.fire(EventType::TURN_START, "").await;
    write_file(fx.dir.path(), "changed.txt", "changed");
    fx.fire(EventType::TURN_END, "continue").await;
    fx.fire(EventType::TURN_START, "").await;
    fx.fire(EventType::TURN_END, "normal").await;
    fx.fire(EventType::SESSION_END, "stream_ended").await;

    // Go asserts the shadow repo dir survives under the data dir; the fake
    // records the cleanup call instead.
    assert_eq!(fx.manager.repo(&fx.cwd()).cleanups.load(Ordering::SeqCst), 1);

    let (files, restored) = fx.ctrl.undo_last(&ctx(), "s", &fx.cwd()).await.unwrap();
    assert!(restored);
    assert_eq!(files, 1);
    assert!(!fx.exists("changed.txt"));
}

#[tokio::test]
async fn snapshot_builtin_list_and_reset() {
    let fx = Fixture::new();
    let cwd = fx.cwd();
    assert!(fx.ctrl.list("s").is_empty());

    fx.record_turn("a.txt", "a").await;
    fx.record_turn("b.txt", "b").await;
    fx.record_turn("c.txt", "c").await;

    let snaps = fx.ctrl.list("s");
    assert_eq!(snaps.len(), 3);
    assert!(snaps.iter().all(|s| s.files == 1), "{snaps:?}");

    // Reset to snapshot 2: revert turn 3 only.
    let (files, restored) = fx.ctrl.reset(&ctx(), "s", &cwd, 2).await.unwrap();
    assert!(restored);
    assert_eq!(files, 1);
    assert!(fx.exists("a.txt"));
    assert!(fx.exists("b.txt"));
    assert!(!fx.exists("c.txt"));
    assert_eq!(fx.ctrl.list("s").len(), 2);

    // Reset to original: revert the remaining checkpoints.
    let (files, restored) = fx.ctrl.reset(&ctx(), "s", &cwd, 0).await.unwrap();
    assert!(restored);
    assert_eq!(files, 2);
    assert!(!fx.exists("a.txt"));
    assert!(!fx.exists("b.txt"));
    assert!(fx.ctrl.list("s").is_empty());

    // Subsequent reset is a no-op.
    let (_, restored) = fx.ctrl.reset(&ctx(), "s", &cwd, 0).await.unwrap();
    assert!(!restored);
}

#[tokio::test]
async fn snapshot_builtin_reset_keep_beyond_history_is_noop() {
    let fx = Fixture::new();
    let cwd = fx.cwd();
    fx.record_turn("a.txt", "a").await;

    // keep == len(history) keeps everything.
    let (files, restored) = fx.ctrl.reset(&ctx(), "s", &cwd, 1).await.unwrap();
    assert!(!restored);
    assert_eq!(files, 0);
    assert!(fx.exists("a.txt"));
    assert_eq!(fx.ctrl.list("s").len(), 1);

    // keep way past the end is also a no-op.
    let (_, restored) = fx.ctrl.reset(&ctx(), "s", &cwd, 99).await.unwrap();
    assert!(!restored);
    assert_eq!(fx.ctrl.list("s").len(), 1);
}

/// Go `TestSnapshotBuiltinUndoSurvivesStreamEnd` against the real shadow-git
/// manager (skips without git).
#[tokio::test]
async fn snapshot_builtin_undo_with_real_shadow_git() {
    let Some(dir) = super::support::init_git_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    write_file(dir.path(), "base.txt", "base");
    super::support::run_git(dir.path(), &["add", "."]);
    super::support::run_git(dir.path(), &["commit", "--quiet", "-m", "base"]);
    let r = Registry::new();
    let manager = crate::builtins::shadow_git_manager(&path_str(data.path()));
    let ctrl = register_snapshot_with(&r, true, manager).unwrap();
    let hook = r.lookup_builtin(SNAPSHOT).unwrap();
    let cwd = path_str(dir.path());
    let fire = |event: EventType, reason: &'static str| {
        let input = Input {
            session_id: "s".into(),
            cwd: cwd.clone(),
            hook_event_name: event,
            reason: reason.into(),
            ..Default::default()
        };
        (hook)(ctx(), input, Vec::new())
    };
    fire(EventType::TURN_START, "").await.unwrap();
    write_file(dir.path(), "changed.txt", "changed");
    fire(EventType::TURN_END, "continue").await.unwrap();
    fire(EventType::SESSION_END, "stream_ended").await.unwrap();
    let entries = std::fs::read_dir(data.path().join("snapshot")).unwrap().count();
    assert_eq!(entries, 1, "shadow repo survives session_end");
    let (files, restored) = ctrl.undo_last(&ctx(), "s", &cwd).await.unwrap();
    assert!(restored);
    assert_eq!(files, 1);
    assert!(!dir.path().join("changed.txt").exists());
}