//! Port of docker-agent `pkg/cache` (`cache.go`, `lock_unix.go`,
//! `lock_windows.go`, `lock_js.go`).
//!
//! Configurable response cache for agents: maps a normalized user question
//! to a previously produced agent response so asking the exact same
//! question again returns the same answer without invoking the model.
//!
//! Two storage backends:
//!
//!   - an in-memory map (the default), which keeps entries for the lifetime
//!     of the process;
//!   - a JSON-file backed store, which persists entries to disk so they
//!     survive restarts.
//!
//! File-backed caches are concurrent-write-safe across processes. Every
//! [`Cache::store`] takes an exclusive advisory lock on a sibling
//! `<path>.lock` file (POSIX flock / Windows LockFileEx via `fs4`), reloads
//! the current on-disk state under the lock, merges its entry, and writes
//! back atomically via a temp file + rename ([`ruagent_support::atomicfile`]).
//! Storing also adopts the state it read under the lock, so a sibling's
//! entries become visible to this process without waiting for a reload.
//! [`Cache::lookup`] reloads the in-memory map when the file's mtime has
//! advanced since its last load, so cross-process writes made while this
//! process was idle become visible without a restart.
//!
//! Two normalization options:
//!
//!   - case sensitivity: when disabled (the default), questions are compared
//!     case-insensitively;
//!   - blank trimming: when enabled, leading and trailing whitespace is
//!     stripped before comparison.
//!
//! Deviations: Go's `lock_js.go` (wasm, no locking) is not ported — the
//! crate does not target wasm. Go's API is synchronous; this port keeps it
//! synchronous (blocking `std::fs` + blocking flock), mirroring Go.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

use anyhow::{anyhow, Context as _, Result};
use fs4::fs_std::FileExt;
use serde::{Deserialize, Serialize};

/// Go `cache.Config`: how a [`Cache`] normalizes keys and where it stores
/// entries.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    /// Go `Enabled`: toggles the cache on or off. When false, [`Cache::new`]
    /// returns `None`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub enabled: bool,

    /// Go `CaseSensitive`: controls whether question matching is
    /// case-sensitive. The default (false) means "Hello" and "hello" are
    /// treated as the same question.
    #[serde(default, skip_serializing_if = "is_false")]
    pub case_sensitive: bool,

    /// Go `TrimSpaces`: controls whether leading and trailing whitespace is
    /// removed from questions before they are compared. The default (false)
    /// preserves whitespace.
    #[serde(default, skip_serializing_if = "is_false")]
    pub trim_spaces: bool,

    /// Go `Path`: when non-empty, selects a JSON-file backed cache stored at
    /// the given path. When empty, the cache lives only in memory.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Go `cache.Cache`. Stores agent responses keyed on the user's question.
/// Safe for concurrent use by multiple threads and — when configured with a
/// path — by multiple processes (see the module doc).
pub struct Cache {
    state: RwLock<State>,
    case_sensitive: bool,
    trim_spaces: bool,
    /// Go `path`: the JSON file backing this cache; empty for in-memory only.
    path: PathBuf,
}

/// Go `Cache.entries` + `Cache.mtime`.
struct State {
    entries: HashMap<String, String>,
    /// Go `mtime`: the file mtime at our last load, compared against the
    /// current file mtime to decide whether to reload. `None` is the zero
    /// sentinel ("file not found"); it never equals a real mtime, so the
    /// reload proceeds as expected.
    mtime: Option<SystemTime>,
}

impl Cache {
    /// Go `cache.New`. Returns `Ok(None)` when caching is disabled, allowing
    /// callers to short-circuit with a simple `None` check (Go returns
    /// `(nil, nil)`).
    pub fn new(cfg: Config) -> Result<Option<Cache>> {
        if !cfg.enabled {
            return Ok(None);
        }

        let path = PathBuf::from(&cfg.path);
        let mut state = State {
            entries: HashMap::new(),
            mtime: None,
        };

        if !cfg.path.is_empty() {
            load_from_file(&path, &mut state.entries)?;
            state.mtime = mtime_of(&path);
        }

        Ok(Some(Cache {
            state: RwLock::new(state),
            case_sensitive: cfg.case_sensitive,
            trim_spaces: cfg.trim_spaces,
            path,
        }))
    }

    /// Go `cache.Cache.Lookup`: the stored response for the given question,
    /// or `None` when the question was not found.
    ///
    /// When the cache is file-backed and the file has been modified since
    /// our last load (typically by another process), the in-memory state is
    /// reloaded before the lookup so cross-process writes are visible.
    pub fn lookup(&self, question: &str) -> Option<String> {
        self.maybe_reload();
        let key = self.normalize(question);
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state.entries.get(&key).cloned()
    }

    /// Go `cache.Cache.Store`: records the response for the given question,
    /// replacing any existing entry with the same normalized key. Storing
    /// the same (question, response) pair twice is a no-op and skips the
    /// file rewrite — useful when an agent's stop hook re-fires with the
    /// same content (e.g. a cache-replay turn).
    ///
    /// When the cache is file-backed, the operation is serialized across
    /// processes via an advisory lock on a sibling `.lock` file: we take the
    /// lock, reload the on-disk state, merge our entry, write atomically
    /// (temp file + fsync + rename), and release. Persistence failures are
    /// not fatal: the entry stays in memory and the next Store retries the
    /// file write (logged as a warning, as in Go).
    pub fn store(&self, question: &str, response: &str) {
        let key = self.normalize(question);

        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());

        // Cheap in-memory dedup: skip the cross-process lock and disk write
        // when our local view already matches. After a recent Lookup our
        // view is fresh, so this catches the common "store the answer we
        // just replayed" path of cache_response.
        if state.entries.get(&key).map(String::as_str) == Some(response) {
            return;
        }

        if !self.path.as_os_str().is_empty() {
            if let Err(e) = self.persist_to_disk(&mut state, &key, response) {
                // Persistence failures are not fatal: keep the entry in
                // memory and let the next Store retry the file write.
                tracing::warn!(
                    path = %self.path.display(),
                    error = %e,
                    "cache persist failed; keeping entry in memory only"
                );
            }
        }

        // Update in-memory map after persist (not before) so that if persist
        // fails, we still have the entry in memory for this process. The
        // next Lookup will reload from disk if another process wrote
        // successfully.
        state.entries.insert(key, response.to_string());
    }

    /// Go `cache.Cache.persistToDisk`: takes the cross-process lock on
    /// `c.path`'s sibling `.lock` file, reloads the on-disk entries, merges
    /// (key, response), writes atomically, and adopts the merged state. The
    /// caller must hold the write lock.
    ///
    /// Skips the write — but still adopts the on-disk state — when it
    /// already has key → response, which keeps cross-process replays free
    /// of redundant disk traffic.
    fn persist_to_disk(&self, state: &mut State, key: &str, response: &str) -> Result<()> {
        let _unlock = lock_file(&self.path)?;

        let mut entries: HashMap<String, String> = HashMap::new();
        load_from_file(&self.path, &mut entries)?;

        let redundant = entries.get(key).map(String::as_str) == Some(response);
        if !redundant {
            entries.insert(key.to_string(), response.to_string());
            write_json(&self.path, &entries)?;
        }

        // Go `adopt`: merging the on-disk state read under the lock into the
        // in-memory map and refreshing mtime must happen together —
        // advancing the mtime alone would mark this instance up to date
        // against a file whose sibling-written entries it never loaded, and
        // `maybe_reload` would then never reload them. The merge is
        // deliberate: replacing `entries` outright would discard every
        // in-memory entry the on-disk state does not mention, including one
        // an earlier failed `store` kept on purpose.
        state.entries.extend(entries);
        state.mtime = mtime_of(&self.path);
        Ok(())
    }

    /// Go `cache.Cache.maybeReload`: reloads `entries` from disk when the
    /// file mtime has advanced since our last load. Called from `lookup`; a
    /// no-op when the cache is in-memory only or when the file can't be
    /// stat'd (in-memory state is preserved). Re-stats the file under the
    /// write lock to avoid TOCTOU races.
    fn maybe_reload(&self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let mtime = match stat_mtime(&self.path) {
            Some(t) => t,
            None => return,
        };

        {
            let state = self.state.read().unwrap_or_else(|e| e.into_inner());
            if state.mtime == Some(mtime) {
                return;
            }
        }

        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        // Re-stat under the write lock to avoid TOCTOU: the file could have
        // been modified between the initial stat and the lock acquisition.
        // Using the stale info would risk storing a mtime that doesn't match
        // the content we're about to load.
        let mtime = match stat_mtime(&self.path) {
            Some(t) => t,
            // File disappeared or another thread already reloaded to this
            // mtime; nothing to do.
            None => return,
        };
        if state.mtime == Some(mtime) {
            return;
        }
        let mut fresh: HashMap<String, String> = HashMap::new();
        if let Err(e) = load_from_file(&self.path, &mut fresh) {
            tracing::warn!(
                path = %self.path.display(),
                error = %e,
                "cache reload failed; keeping in-memory state"
            );
            return;
        }
        state.entries = fresh;
        state.mtime = Some(mtime);
    }

    /// Go `cache.keyNormalizer`: applies the configured normalization rules
    /// to a question before it is used as a cache key. Trim runs before
    /// lowercase: trim only removes leading/trailing whitespace and is
    /// unaffected by case, so the order is irrelevant for correctness, but
    /// trim-first keeps the lowercased map keys tighter on inputs like
    /// "  HELLO\n".
    fn normalize(&self, question: &str) -> String {
        let s = if self.trim_spaces {
            question.trim()
        } else {
            question
        };
        if self.case_sensitive {
            s.to_string()
        } else {
            s.to_lowercase()
        }
    }
}

/// Go `cache.loadFromFile`: decodes path into entries. A missing file is not
/// an error and leaves entries empty.
fn load_from_file(path: &Path, entries: &mut HashMap<String, String>) -> Result<()> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(anyhow!(e))
                .with_context(|| format!("reading cache file {:?}", path));
        }
    };
    if data.is_empty() {
        return Ok(());
    }
    // Go's `json.Unmarshal` into a map treats JSON null as "set to nil"
    // without error; `Option` mirrors that (null → None, anything else that
    // is not an object of strings → error).
    let decoded: Option<HashMap<String, String>> = serde_json::from_slice(&data)
        .with_context(|| format!("loading cache file {:?}", path))?;
    if let Some(decoded) = decoded {
        entries.extend(decoded);
    }
    Ok(())
}

/// Go `cache.mtimeOf`: the file modification time at path, or `None` (the
/// zero sentinel) if path doesn't exist or can't be stat'd.
fn mtime_of(path: &Path) -> Option<SystemTime> {
    stat_mtime(path)
}

fn stat_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
}

/// Go `cache.lockFile`: takes an exclusive advisory lock on
/// `"<path>.lock"`, creating the lock file (and any missing parent
/// directory) if needed. The returned guard releases the lock and closes
/// the descriptor on drop; errors in the release path are ignored — the OS
/// releases the lock when the descriptor is closed regardless.
///
/// The lock file is intentionally never renamed or deleted: doing so would
/// let two processes lock different inodes for the same logical resource
/// and lose mutual exclusion. It's a long-lived sentinel.
fn lock_file(path: &Path) -> Result<LockGuard> {
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock_path = PathBuf::from(lock_path);

    let dir = parent_dir(&lock_path);
    create_dir_0700(dir).with_context(|| format!("creating lock directory {:?}", dir))?;

    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(&lock_path)
        .with_context(|| format!("opening lock file {:?}", lock_path))?;

    // Go: `unix.Flock(fd, LOCK_EX)` (blocking). fs4 maps to flock on unix
    // and LockFileEx on Windows.
    FileExt::lock_exclusive(&file)
        .with_context(|| format!("locking {:?}", lock_path))?;

    Ok(LockGuard(file))
}

/// Releases the advisory lock on drop (Go's `defer unlock()`); closing the
/// descriptor also releases the OS lock.
struct LockGuard(File);

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

/// Go `cache.writeJSON`: atomically writes entries to path as
/// pretty-printed JSON (sorted keys, two-space indent — matching Go's
/// `json.MarshalIndent`).
///
/// [`ruagent_support::atomicfile::write`] publishes via a sibling temp file,
/// fsync and rename, so a concurrent reader sees either the previous
/// content or the new content in full — never a partial write. The parent
/// directory is fsync'd after the rename so the rename itself is durable
/// across an OS crash.
fn write_json(path: &Path, entries: &HashMap<String, String>) -> Result<()> {
    let dir = parent_dir(path);
    create_dir_0700(dir).with_context(|| format!("creating cache directory {:?}", dir))?;

    // Go marshals map keys in sorted order; BTreeMap gives the same order.
    let sorted: BTreeMap<&String, &String> = entries.iter().collect();
    let data = serde_json::to_string_pretty(&sorted).context("marshaling cache")?;

    ruagent_support::atomicfile::write(path, data.as_bytes(), 0o600)
        .with_context(|| format!("writing cache file {:?}", path))?;

    sync_dir(dir);
    Ok(())
}

/// Go `filepath.Dir`: the containing directory, or "." for a bare file name.
fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    }
}

/// Go `os.MkdirAll(dir, 0o700)`: existing directories keep their mode;
/// only newly created ones get 0o700 (umask-adjusted, as in Go).
fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Go `cache.syncDir`: best-effort fsync of a directory so a recent rename
/// inside it is persisted. Directory fsync is not portable (e.g.
/// unsupported on Windows); a failure here does not invalidate the data.
fn sync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

#[cfg(test)]
mod tests;