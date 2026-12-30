//! Port of docker-agent `pkg/cache` tests (`cache_test.go`,
//! `sharing_violation_*_test.go`), 1:1 plus edge/error paths.

use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tempfile::TempDir;

use super::{Cache, Config};

/// Go `time.Unix(946684800, 0)` (2000-01-01): baseline mtime for the dedup
/// test, so a coincidental rewrite is detectable even on coarse filesystems.
fn baseline() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(946684800)
}

fn set_mtime(path: &Path, when: SystemTime) {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    f.set_times(std::fs::FileTimes::new().set_modified(when))
        .unwrap();
}

fn mtime(path: &Path) -> SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

fn read_json(path: &Path) -> serde_json::Value {
    let data = std::fs::read_to_string(path).unwrap();
    serde_json::from_str(&data).unwrap()
}

/// Go `path + ".lock"` (the sibling sentinel), string-concat semantics.
fn lock_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".lock");
    PathBuf::from(s)
}

fn enabled(path: &Path) -> Config {
    Config {
        enabled: true,
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    }
}

fn memory() -> Config {
    Config {
        enabled: true,
        ..Default::default()
    }
}

// Go TestNew_disabled.
#[test]
fn new_disabled() {
    let c = Cache::new(Config {
        enabled: false,
        ..Default::default()
    })
    .unwrap();
    assert!(c.is_none());
}

// Go TestMemoryCache_caseSensitiveDefault.
#[test]
fn memory_cache_case_sensitive() {
    let c = Cache::new(Config {
        enabled: true,
        case_sensitive: true,
        ..Default::default()
    })
    .unwrap()
    .unwrap();

    c.store("Hello", "world");

    assert_eq!(c.lookup("Hello").as_deref(), Some("world"));
    assert_eq!(
        c.lookup("hello"),
        None,
        "case-sensitive cache should not match different case"
    );
}

// Go TestMemoryCache_caseInsensitive.
#[test]
fn memory_cache_case_insensitive() {
    let c = Cache::new(memory()).unwrap().unwrap();

    c.store("Hello", "world");

    assert_eq!(c.lookup("HELLO").as_deref(), Some("world"));
}

// Go TestMemoryCache_trimSpaces.
#[test]
fn memory_cache_trim_spaces() {
    let c = Cache::new(Config {
        trim_spaces: true,
        ..memory()
    })
    .unwrap()
    .unwrap();

    c.store("  hello  ", "world");

    assert_eq!(c.lookup("hello").as_deref(), Some("world"));
    assert_eq!(c.lookup("\thello\n").as_deref(), Some("world"));
}

// Go TestMemoryCache_noTrimByDefault.
#[test]
fn memory_cache_no_trim_by_default() {
    let c = Cache::new(memory()).unwrap().unwrap();

    c.store("  hello  ", "world");

    assert_eq!(
        c.lookup("hello"),
        None,
        "without TrimSpaces, whitespace must be significant"
    );
}

// Go TestMemoryCache_overwrite.
#[test]
fn memory_cache_overwrite() {
    let c = Cache::new(memory()).unwrap().unwrap();

    c.store("q", "first");
    c.store("q", "second");

    assert_eq!(c.lookup("q").as_deref(), Some("second"));
}

// Go TestFileCache_dedupSkipsRedundantWrite: storing the exact same
// (question, response) pair twice is a no-op; the JSON file is rewritten
// only when the value changes.
#[test]
fn file_cache_dedup_skips_redundant_write() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();

    c.store("q", "a");
    // Separate the baseline from the next write even on coarse-grained
    // filesystems.
    set_mtime(&path, baseline());
    let before = mtime(&path);

    // Same pair: must not rewrite the file (mtime stays the same).
    c.store("q", "a");
    assert_eq!(
        mtime(&path),
        before,
        "identical Store must not rewrite the cache file"
    );

    // Different value: must rewrite.
    c.store("q", "b");
    assert!(
        mtime(&path) > before,
        "different Store must rewrite the cache file"
    );
    assert_eq!(read_json(&path), serde_json::json!({"q": "b"}));
}

// Go TestFileCache_persists.
#[test]
fn file_cache_persists() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let cfg = || Config {
        enabled: true,
        case_sensitive: false,
        trim_spaces: true,
        path: path.to_string_lossy().into_owned(),
    };

    let c1 = Cache::new(cfg()).unwrap().unwrap();
    c1.store("  Hello  ", "world");

    // File must exist on disk and contain the normalized key.
    assert_eq!(read_json(&path), serde_json::json!({"hello": "world"}));

    // A new cache loaded from the same file recovers the entries.
    let c2 = Cache::new(cfg()).unwrap().unwrap();
    assert_eq!(c2.lookup("HELLO").as_deref(), Some("world"));
}

// Go TestFileCache_missingFileIsFine.
#[test]
fn file_cache_missing_file_is_fine() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("nested").join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();

    assert_eq!(c.lookup("anything"), None);

    c.store("hello", "world");

    assert_eq!(c.lookup("hello").as_deref(), Some("world"));

    // And the directory should have been created.
    assert!(path.exists());
}

// Go TestFileCache_corruptFile.
#[test]
fn file_cache_corrupt_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");
    std::fs::write(&path, b"not json").unwrap();

    let err = Cache::new(enabled(&path))
        .err()
        .expect("expected a load error");
    assert!(format!("{err:#}").contains("loading cache file"), "{err:#}");
}

// Go TestFileCache_persistenceFailureKeepsInMemory: a Store whose file
// write fails still updates the in-memory map. We force the failure by
// replacing the cache directory with a regular file after New returned.
#[test]
fn file_cache_persistence_failure_keeps_in_memory() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("cache");
    let path = dir.join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();
    std::fs::write(&dir, b"blocker").unwrap();

    // Store must not panic or block on the underlying write failure.
    c.store("q", "a");

    // In-memory state is intact even though the file write failed.
    assert_eq!(c.lookup("q").as_deref(), Some("a"));

    // And the file was indeed never written.
    assert!(
        !path.exists(),
        "cache file must not exist when persistence fails"
    );
}

// Go TestFileCache_atomicWriteLeavesNoTempFiles: the rename-based atomic
// write does not leak temporary files on the happy path. Only the JSON file
// and the persistent .lock sentinel are expected to remain.
#[test]
fn file_cache_atomic_write_leaves_no_temp_files() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();

    for i in 0..5 {
        c.store(&format!("q{i}"), &format!("a{i}"));
    }

    let mut entries = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    entries.sort();

    assert_eq!(
        entries,
        vec!["cache.json".to_string(), "cache.json.lock".to_string()]
    );
}

// Go TestFileCache_concurrentStoreNeverYieldsTornFile: concurrent Store
// calls always leave a fully valid JSON file behind — a parallel reader
// never observes a half-written cache thanks to rename-over-temp atomicity.
#[test]
fn file_cache_concurrent_store_never_yields_torn_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c = Arc::new(Cache::new(enabled(&path)).unwrap().unwrap());

    let writer = {
        let c = Arc::clone(&c);
        std::thread::spawn(move || {
            for i in 0..50 {
                c.store(&format!("q{i}"), &format!("a{i}"));
            }
        })
    };

    // While writes are happening, repeatedly read and parse the file.
    // Without atomic rename, this would intermittently see truncated /
    // half-written content and parsing would error.
    for _ in 0..100 {
        match std::fs::read(&path) {
            Ok(data) => {
                if data.is_empty() {
                    continue;
                }
                let m: serde_json::Value = serde_json::from_slice(&data)
                    .unwrap_or_else(|e| panic!("reader observed a torn write: {e}"));
                assert!(m.is_object());
            }
            // Tolerate transient open failures caused by the writer itself:
            // the file may not exist yet. Go also tolerates Windows sharing
            // violations here (isTransientSharingViolation); POSIX renames
            // never make the destination unopenable, so only NotFound is
            // expected on unix.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => panic!("{e}"),
        }
    }

    writer.join().unwrap();
}

// Go TestFileCache_crossProcessConcurrentStoresPreserveAllEntries: two
// independent Cache instances (read: two processes) pointed at the same
// path race to Store many distinct keys. The advisory file lock must
// serialize the read-modify-write window so the on-disk file contains every
// entry written by either side.
#[test]
fn file_cache_cross_process_concurrent_stores_preserve_all_entries() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c_a = Arc::new(Cache::new(enabled(&path)).unwrap().unwrap());
    let c_b = Arc::new(Cache::new(enabled(&path)).unwrap().unwrap());

    const WRITES_PER_SIDE: usize = 50;

    let a = {
        let c = Arc::clone(&c_a);
        std::thread::spawn(move || {
            for i in 0..WRITES_PER_SIDE {
                c.store(&format!("a{i}"), &format!("va{i}"));
            }
        })
    };
    let b = {
        let c = Arc::clone(&c_b);
        std::thread::spawn(move || {
            for i in 0..WRITES_PER_SIDE {
                c.store(&format!("b{i}"), &format!("vb{i}"));
            }
        })
    };

    a.join().unwrap();
    b.join().unwrap();

    let on_disk = read_json(&path);
    let obj = on_disk.as_object().unwrap();
    assert_eq!(
        obj.len(),
        2 * WRITES_PER_SIDE,
        "expected every key from both sides to be on disk; got {obj:?}"
    );
    for i in 0..WRITES_PER_SIDE {
        assert_eq!(obj[&format!("a{i}")], serde_json::json!(format!("va{i}")));
        assert_eq!(obj[&format!("b{i}")], serde_json::json!(format!("vb{i}")));
    }
}

// Go TestFileCache_lookupReloadsAfterExternalWrite: a Cache instance picks
// up entries written by another instance (read: another process) without
// restart — Lookup notices the mtime advanced and re-reads the file.
#[test]
fn file_cache_lookup_reloads_after_external_write() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let reader = Cache::new(enabled(&path)).unwrap().unwrap();

    // Initially nothing on disk; reader sees no entry.
    assert_eq!(reader.lookup("q"), None);

    let writer = Cache::new(enabled(&path)).unwrap().unwrap();
    writer.store("q", "a");

    // File mtime granularity on some filesystems (macOS HFS+ historically,
    // some network FS) is 1 second. Bump the mtime explicitly so we don't
    // false-pass on a coincidentally-equal timestamp. We use a future time
    // so the reader's last-seen mtime is unambiguously older.
    let future = SystemTime::now() + Duration::from_secs(2);
    set_mtime(&path, future);

    assert_eq!(
        reader.lookup("q").as_deref(),
        Some("a"),
        "reader must reload and see the entry written by the sibling instance"
    );
}

// Go TestFileCache_lockFileNeverDeleted: the .lock sidecar is not removed
// by Store, and its inode is stable across Stores so flock semantics hold.
#[test]
fn file_cache_lock_file_never_deleted() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();

    c.store("q", "a");
    let lock = lock_path(&path);
    let lock1 = std::fs::metadata(&lock).expect("lock file must exist after first Store");

    c.store("q2", "a2");
    let lock2 = std::fs::metadata(&lock).expect("lock file must persist across Stores");

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            lock1.ino(),
            lock2.ino(),
            "lock file inode must be stable across Stores so flock semantics hold"
        );
    }
    #[cfg(not(unix))]
    assert_eq!(lock1.len(), lock2.len());
}

// Go TestFileCache_storeMakesSiblingEntriesVisible, first subtest: after
// merging into an existing file, the sibling's entries become visible to
// this process (persistToDisk adopts the on-disk state it read under the
// lock and refreshes mtime together).
#[test]
fn file_cache_store_makes_sibling_entries_visible_after_merge() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c_a = Cache::new(enabled(&path)).unwrap().unwrap();
    let c_b = Cache::new(enabled(&path)).unwrap().unwrap();

    c_b.store("question-1", "answer-1");
    c_a.store("question-2", "answer-2");

    // Both keys are on disk; this is the part that already worked.
    assert_eq!(
        read_json(&path),
        serde_json::json!({"question-1": "answer-1", "question-2": "answer-2"})
    );

    assert_eq!(c_a.lookup("question-2").as_deref(), Some("answer-2"));
    assert_eq!(
        c_a.lookup("question-1").as_deref(),
        Some("answer-1"),
        "the sibling's entry is in the cache file and must be visible"
    );
}

// Go TestFileCache_storeMakesSiblingEntriesVisible, second subtest:
// persistToDisk short-circuits when the on-disk state already maps
// key -> response, and refreshes mtime on that path too. It must adopt the
// entries it read there as well.
#[test]
fn file_cache_store_makes_sibling_entries_visible_after_shortcut() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c_a = Cache::new(enabled(&path)).unwrap().unwrap();
    let c_b = Cache::new(enabled(&path)).unwrap().unwrap();

    c_b.store("shared", "same-answer");
    c_b.store("only-b", "b-answer");

    // Storing a pair the file already contains takes the shortcut.
    c_a.store("shared", "same-answer");

    assert_eq!(
        c_a.lookup("only-b").as_deref(),
        Some("b-answer"),
        "entries read during the shortcut must also become visible"
    );
}

// Go TestFileCache_successfulStoreKeepsUnpersistedInMemoryEntry: adopting
// the on-disk view by replacing entries would discard entries that an
// earlier failed Store deliberately kept in memory, so adoption must merge.
#[test]
fn file_cache_successful_store_keeps_unpersisted_in_memory_entry() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("cache");
    let path = dir.join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();

    // A plain file where the cache directory belongs makes MkdirAll fail,
    // so the first Store cannot persist and keeps its entry in memory only.
    std::fs::write(&dir, b"blocker").unwrap();
    c.store("kept-in-memory", "value-1");
    assert!(!path.exists());

    // Unblock the directory so the next Store persists successfully.
    std::fs::remove_file(&dir).unwrap();
    c.store("persisted", "value-2");
    assert!(path.exists());

    assert_eq!(
        c.lookup("kept-in-memory").as_deref(),
        Some("value-1"),
        "a later successful Store must not drop an in-memory-only entry"
    );
    assert_eq!(c.lookup("persisted").as_deref(), Some("value-2"));
}

// Edge: an empty cache file is treated as "no entries" (Go loadFromFile's
// `len(data) == 0` branch), and the cache remains usable.
#[test]
fn file_cache_empty_file_is_no_entries() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");
    File::create(&path).unwrap();

    let c = Cache::new(enabled(&path)).unwrap().unwrap();
    assert_eq!(c.lookup("q"), None);

    c.store("q", "a");
    assert_eq!(c.lookup("q").as_deref(), Some("a"));
    assert_eq!(read_json(&path), serde_json::json!({"q": "a"}));
}

// Edge: JSON null loads as "no entries" (Go's json.Unmarshal sets a map
// target to nil without error); anything that is not an object of strings
// fails to load.
#[test]
fn file_cache_json_null_and_bad_shapes() {
    // null → accepted as empty (Go semantics).
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");
    std::fs::write(&path, b"null").unwrap();
    let c = Cache::new(enabled(&path)).unwrap().unwrap();
    assert_eq!(c.lookup("q"), None);

    // Arrays, scalars and non-string values → load errors.
    for body in ["[1,2]", "\"str\"", "{\"a\":1}"] {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("cache.json");
        std::fs::write(&path, body).unwrap();
        let err = Cache::new(enabled(&path))
            .err()
            .expect("expected a load error");
        assert!(
            format!("{err:#}").contains("loading cache file"),
            "{body}: {err:#}"
        );
    }
}

// Edge: after the file is deleted, Lookup keeps the in-memory state (Go
// maybeReload returns early when the stat fails).
#[test]
fn file_cache_deleted_file_keeps_in_memory() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c = Cache::new(enabled(&path)).unwrap().unwrap();
    c.store("q", "a");
    assert!(path.exists());

    std::fs::remove_file(&path).unwrap();

    assert_eq!(c.lookup("q").as_deref(), Some("a"));
}

// Edge: trim + case-insensitive combined — "  HELLO\n" normalizes to
// "hello" (Go keyNormalizer: trim runs before lowercase).
#[test]
fn normalize_trim_before_lower() {
    let c = Cache::new(Config {
        trim_spaces: true,
        ..memory()
    })
    .unwrap()
    .unwrap();

    c.store("  HELLO\n", "world");

    assert_eq!(c.lookup("hello").as_deref(), Some("world"));
    assert_eq!(c.lookup("HELLO").as_deref(), Some("world"));
}

// Edge: a file-backed cache whose sibling wrote a key we never stored —
// our next Store must not clobber it (read-modify-write under the lock).
#[test]
fn file_cache_store_preserves_sibling_keys_on_disk() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("cache.json");

    let c_a = Cache::new(enabled(&path)).unwrap().unwrap();
    let c_b = Cache::new(enabled(&path)).unwrap().unwrap();

    c_b.store("theirs", "their-answer");
    c_a.store("mine", "my-answer");

    assert_eq!(
        read_json(&path),
        serde_json::json!({"theirs": "their-answer", "mine": "my-answer"})
    );
}
