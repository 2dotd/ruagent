//! Ports of `create_test.go`.
//!
//! `paths::set_data_dir` is a process-wide override, so the tests that home it
//! are serialised with a lock (Go relies on `TestDatabasePath` being
//! sequential + `t.Cleanup`; Rust tests are parallel by default).

use std::sync::{Mutex, MutexGuard, OnceLock};

use ruagent_config::latest::Toolset;
use ruagent_support::paths;

use super::*;

/// Serialises the data-dir global overrides.
fn data_dir_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Restores the default data dir on drop (Go `t.Cleanup(SetDataDir(""))`).
struct DataDirGuard;

impl Drop for DataDirGuard {
    fn drop(&mut self) {
        paths::set_data_dir("");
    }
}

fn memory_toolset() -> Toolset {
    Toolset {
        r#type: "memory".into(),
        ..Default::default()
    }
}

/// Go `TestCreateToolSet_DefaultPath_SanitisesReservedChars`: the default
/// path branch must not put Windows-reserved characters in the single path
/// segment under `<dataDir>/memory`, regardless of OS.
#[test]
fn test_create_tool_set_default_path_sanitises_reserved_chars() {
    let _lock = data_dir_lock();
    let data_dir = tempfile::tempdir().unwrap();
    paths::set_data_dir(data_dir.path());
    let _guard = DataDirGuard;

    let _ts =
        create_tool_set(&memory_toolset(), "", "", r#"oci:v8<>"|?*\/-deadbeef"#).expect("creates");

    // The directory under <dataDir>/memory must exist and contain no
    // Windows-reserved characters in its single path segment.
    let entries: Vec<_> = std::fs::read_dir(data_dir.path().join("memory"))
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    assert_eq!(entries.len(), 1);

    let name = entries[0].file_name().to_string_lossy().to_string();
    for ch in [':', '<', '>', '"', '|', '?', '*', '\\', '/'] {
        assert!(!name.contains(ch), "{name} must not contain {ch}");
    }
}

/// Go `TestDatabasePath` (all five subtests).
#[test]
fn test_database_path() {
    let _lock = data_dir_lock();
    let data_dir = tempfile::tempdir().unwrap();
    paths::set_data_dir(data_dir.path());
    let _guard = DataDirGuard;
    let base = paths::get_data_dir();

    // "default path per config"
    let p = database_path(&memory_toolset(), "", "", "my-agent").unwrap();
    assert_eq!(
        p,
        base.join("memory")
            .join("my-agent")
            .join("memory.db")
            .to_string_lossy()
    );

    // "empty config name falls back to default"
    let p = database_path(&memory_toolset(), "", "", "").unwrap();
    assert_eq!(
        p,
        base.join("memory")
            .join("default")
            .join("memory.db")
            .to_string_lossy()
    );

    // "reserved characters are sanitised": `:` plus the eight of `<> "|?*\/`
    // each become `_`, so `oci:v8<>"|?*\/-deadbeef` →
    // `oci_v8________-deadbeef` (one `_` after `oci`, eight after `v8`).
    let p = database_path(&memory_toolset(), "", "", r#"oci:v8<>"|?*\/-deadbeef"#).unwrap();
    assert_eq!(
        p,
        base.join("memory")
            .join(format!("oci_v8{}-deadbeef", "_".repeat(8)))
            .join("memory.db")
            .to_string_lossy()
    );

    // "explicit relative path resolves against parent dir"
    let parent_dir = tempfile::tempdir().unwrap();
    let p = database_path(
        &Toolset {
            path: "state/mem.db".into(),
            ..Default::default()
        },
        &parent_dir.path().to_string_lossy(),
        "",
        "ignored",
    )
    .unwrap();
    assert_eq!(
        p,
        parent_dir
            .path()
            .join("state")
            .join("mem.db")
            .to_string_lossy()
    );

    // "explicit path escaping parent dir is rejected"
    let esc_parent = tempfile::tempdir().unwrap();
    let err = database_path(
        &Toolset {
            path: "../escape.db".into(),
            ..Default::default()
        },
        &esc_parent.path().to_string_lossy(),
        "",
        "ignored",
    )
    .unwrap_err();
    assert!(err.contains("invalid memory database path"), "{err}");
}
