//! Port of `pkg/ahphost/files/watch.go`: resource watches.
//!
//! Deviation F-1: Go watches through fsnotify; the port polls. Each poll
//! compares a listing of what the watch covers with the last one: a new
//! entry is `added`, a missing one `deleted`, a file whose mtime or size
//! moved `updated`. Batching, includes/excludes, and release follow Go.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::resources::fs_error;
use super::Files;
use crate::ahphost::protocol::hub::{Channel, ReduceOutcome, Releaser};
use crate::ahphost::protocol::{invalid_params, Error, Hub};
use crate::ahphost::types::{
    ActionType, CreateResourceWatchParams, CreateResourceWatchResult, ResourceChange,
    ResourceChangeType, ResourceWatchChangedAction, ResourceWatchState, SnapshotState, StateAction,
};
use crate::ahphost::wire;

const WATCH_SCHEME: &str = "ahp-resource-watch:";
/// Go `watchBatch`: gathers bursts of changes into one action.
const WATCH_BATCH: Duration = Duration::from_millis(50);
/// Go `unwatchedGrace`: releases a watch nobody subscribed to.
const UNWATCHED_GRACE: Duration = Duration::from_secs(60);
/// How often the file system is listed (F-1).
const POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Default, Deserialize)]
struct PatternList {
    #[serde(default)]
    items: Vec<String>,
}

#[derive(Serialize)]
struct ChangeBatch<'a> {
    items: &'a [ResourceChange],
}

impl Files {
    pub(super) fn create_resource_watch(
        &self,
        p: CreateResourceWatchParams,
    ) -> Result<CreateResourceWatchResult, Error> {
        let root = wire::file_path(&p.uri).map_err(|e| invalid_params(e.to_string()))?;
        std::fs::metadata(&root).map_err(|e| fs_error(&p.uri, &e))?;
        let patterns = |raw: &Option<Value>| -> Result<Vec<String>, Error> {
            match raw {
                None => Ok(Vec::new()),
                Some(v) => PatternList::deserialize(v)
                    .map(|l| l.items)
                    .map_err(|_| invalid_params("patterns are { items: [...] }")),
            }
        };
        let includes = patterns(&p.includes)?;
        let excludes = patterns(&p.excludes)?;
        let compile = |list: &[String]| -> Result<Vec<Pattern>, Error> {
            list.iter()
                .map(|pattern| {
                    Pattern::new(pattern)
                        .ok_or_else(|| invalid_params(format!("invalid pattern {pattern:?}")))
                })
                .collect()
        };
        let (includes, excludes) = (compile(&includes)?, compile(&excludes)?);

        let uri = format!("{WATCH_SCHEME}/{}", uuid::Uuid::new_v4());
        let state = ResourceWatchState {
            root: p.uri.clone(),
            recursive: p.recursive == Some(true),
            includes: p.includes.clone(),
            excludes: p.excludes.clone(),
        };
        let hub = self.hub.clone();
        let channel_uri = uri.clone();
        let emit = move |changes: &[ResourceChange]| {
            let Ok(changes) = serde_json::to_value(ChangeBatch { items: changes }) else {
                return;
            };
            hub.dispatch(
                channel_uri.clone(),
                StateAction::ResourceWatchChanged(ResourceWatchChangedAction {
                    r#type: ActionType::ResourceWatchChanged,
                    changes,
                }),
            );
        };
        let w = Watcher::start(root, state.recursive, includes, excludes, Box::new(emit));
        let added = self.hub.r#do(|tx| {
            tx.add(
                uri.clone(),
                Arc::new(WatchChannel {
                    state: Mutex::new(state),
                    watcher: w.clone(),
                }),
            )
        });
        if let Err(e) = added {
            w.close();
            return Err(invalid_params(e.to_string()));
        }
        release_unwatched_later(self.hub.clone(), uri.clone());
        Ok(CreateResourceWatchResult { channel: uri })
    }
}

/// Go `time.AfterFunc(unwatchedGrace, ReleaseUnwatched)`.
fn release_unwatched_later(hub: Arc<Hub>, uri: String) {
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => {
            rt.spawn(async move {
                tokio::time::sleep(UNWATCHED_GRACE).await;
                hub.release_unwatched(&uri);
            });
        }
        Err(_) => {
            std::thread::spawn(move || {
                std::thread::sleep(UNWATCHED_GRACE);
                hub.release_unwatched(&uri);
            });
        }
    }
}

/// Go `watchChannel`: a resource watch, released with its last subscriber.
struct WatchChannel {
    state: Mutex<ResourceWatchState>,
    watcher: Arc<Watcher>,
}

impl Channel for WatchChannel {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::ResourceWatchState(
            self.state.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        )
    }

    /// Go `Reduce`: every change is applied — changes are events, which
    /// the state does not keep (`ahp.ApplyActionToResourceWatch` reports
    /// them as no-ops).
    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        match action {
            StateAction::ResourceWatchChanged(_) => ReduceOutcome::Applied,
            _ => ReduceOutcome::OutOfScope,
        }
    }

    fn releaser(&self) -> Option<&dyn Releaser> {
        Some(self)
    }
}

impl Releaser for WatchChannel {
    fn release(&self) {
        self.watcher.close();
    }
}

/// A doublestar pattern. Go's doublestar lets "dir/**" match the
/// directory too; globset does not, so that form also tries "dir".
struct Pattern {
    full: Matcher,
    dir: Option<Matcher>,
}

/// A compiled glob (`fsx::compile_glob`'s matcher; globset is not a direct
/// dependency of this crate, so it is not named).
type Matcher = Box<dyn Fn(&str) -> bool + Send + Sync>;

fn compile(pattern: &str) -> Option<Matcher> {
    let m = ruagent_support::fsx::compile_glob(pattern).ok()?;
    Some(Box::new(move |s| m.is_match(s)))
}

impl Pattern {
    /// None when Go's `doublestar.ValidatePattern` would refuse it.
    fn new(pattern: &str) -> Option<Self> {
        let full = compile(pattern)?;
        let dir = pattern.strip_suffix("/**").and_then(compile);
        Some(Self { full, dir })
    }

    fn matches(&self, rel: &str) -> bool {
        (self.full)(rel) || self.dir.as_ref().is_some_and(|d| d(rel))
    }
}

type Emit = Box<dyn Fn(&[ResourceChange]) + Send>;

/// What a listing records of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    dir: bool,
    mtime: Option<SystemTime>,
    len: u64,
}

/// Go `watcher`: reports the changes under a file or directory.
struct Watcher {
    root: PathBuf,
    /// Set when root is a file, watched through its directory: a save that
    /// renames over it would end a watch of the file itself.
    file: Option<PathBuf>,
    recursive: bool,
    includes: Vec<Pattern>,
    excludes: Vec<Pattern>,
    done: AtomicBool,
}

impl Watcher {
    /// Go `startWatcher`.
    fn start(
        root: PathBuf,
        recursive: bool,
        includes: Vec<Pattern>,
        excludes: Vec<Pattern>,
        emit: Emit,
    ) -> Arc<Self> {
        let is_file = std::fs::metadata(&root).is_ok_and(|m| !m.is_dir());
        let w = Arc::new(Self {
            file: is_file.then(|| root.clone()),
            recursive: recursive && !is_file,
            root,
            includes,
            excludes,
            done: AtomicBool::new(false),
        });
        let runner = w.clone();
        std::thread::spawn(move || runner.run(emit));
        w
    }

    fn close(&self) {
        self.done.store(true, Ordering::Release);
    }

    /// Go `watcher.run`.
    fn run(&self, emit: Emit) {
        let mut last = self.list();
        let mut pending: HashMap<PathBuf, ResourceChangeType> = HashMap::new();
        let mut order: Vec<PathBuf> = Vec::new();
        let mut flush: Option<Instant> = None;
        while !self.done.load(Ordering::Acquire) {
            std::thread::sleep(POLL_INTERVAL);
            let now = self.list();
            let mut record = |name: &Path, mut kind: ResourceChangeType| {
                if !self.included(name) {
                    return;
                }
                match pending.get(name) {
                    None => order.push(name.to_path_buf()),
                    // Still new to the subscriber.
                    Some(ResourceChangeType::Added) if kind == ResourceChangeType::Updated => {
                        kind = ResourceChangeType::Added;
                    }
                    Some(_) => {}
                }
                pending.insert(name.to_path_buf(), kind);
                flush.get_or_insert_with(|| Instant::now() + WATCH_BATCH);
            };
            for (name, entry) in &now {
                match last.get(name) {
                    None => record(name, ResourceChangeType::Added),
                    Some(prev) if !entry.dir && prev != entry => {
                        record(name, ResourceChangeType::Updated)
                    }
                    Some(_) => {}
                }
            }
            for name in last.keys().filter(|name| !now.contains_key(*name)) {
                record(name, ResourceChangeType::Deleted);
            }
            last = now;

            if flush.is_some_and(|at| Instant::now() >= at) && !self.done.load(Ordering::Acquire) {
                let changes: Vec<ResourceChange> = order
                    .iter()
                    .map(|name| ResourceChange {
                        uri: wire::file_uri(&name.to_string_lossy()),
                        r#type: pending[name].clone(),
                    })
                    .collect();
                emit(&changes);
                pending.clear();
                order.clear();
                flush = None;
            }
        }
    }

    /// What the watch covers now: root's entries (or the watched file),
    /// and with recursion everything under them, exclusions left out.
    fn list(&self) -> BTreeMap<PathBuf, Entry> {
        let mut out = BTreeMap::new();
        if let Some(file) = &self.file {
            if let Ok(info) = std::fs::metadata(file) {
                out.insert(file.clone(), entry(&info));
            }
            return out;
        }
        self.list_dir(&self.root, &mut out);
        out
    }

    fn list_dir(&self, dir: &Path, out: &mut BTreeMap<PathBuf, Entry>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if self.excluded(&path) {
                continue;
            }
            let Ok(info) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            out.insert(path.clone(), entry(&info));
            if self.recursive && info.is_dir() {
                self.list_dir(&path, out);
            }
        }
    }

    /// Go `included`: whether the includes, if any, match a changed path.
    fn included(&self, path: &Path) -> bool {
        if self.includes.is_empty() {
            return true;
        }
        let rel = self.relative(path);
        self.includes.iter().any(|p| p.matches(&rel))
    }

    /// Go `excluded`: whether an exclude matches a path. A pattern for what
    /// a directory holds, such as "dir/**", matches the directory too.
    fn excluded(&self, path: &Path) -> bool {
        let rel = self.relative(path);
        self.excludes.iter().any(|p| p.matches(&rel))
    }

    fn relative(&self, path: &Path) -> String {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        rel.to_string_lossy().replace('\\', "/")
    }
}

fn entry(info: &std::fs::Metadata) -> Entry {
    Entry {
        dir: info.is_dir(),
        mtime: info.modified().ok(),
        len: info.len(),
    }
}
