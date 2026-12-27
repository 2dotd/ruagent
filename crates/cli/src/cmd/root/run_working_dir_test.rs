//! Port of `cmd/root/run_working_dir_test.go`.

use ruagent_runtime::session::Session;

use super::run_state::RunFlags;

// Only an explicit --working-dir makes generic new-session actions in the
// TUI default to the initial session's directory; the value passed on is the
// session's effective directory (worktree/resume resolution included), not
// the raw flag.
#[test]
fn explicit_default_working_dir() {
    // Reads the process CWD, which the auto-discovery tests chdir away from.
    let _lock = crate::test_support::lock();
    // no explicit flag keeps the picker
    let f = RunFlags::default();
    let sess = Session::new().with_working_dir("/repo");
    assert_eq!(
        f.explicit_default_working_dir(&sess),
        "",
        "without --working-dir no default may be configured"
    );

    // explicit flag uses the session's effective directory
    let f = RunFlags {
        working_dir_changed: true,
        ..Default::default()
    };
    let sess = Session::new().with_working_dir("/repo/worktree");
    assert_eq!(f.explicit_default_working_dir(&sess), "/repo/worktree");

    // explicit flag falls back to the process CWD
    let f = RunFlags {
        working_dir_changed: true,
        ..Default::default()
    };
    let wd = std::env::current_dir().unwrap();
    assert_eq!(
        f.explicit_default_working_dir(&Session::new()),
        wd.display().to_string(),
        "an empty session working dir must mirror the TUI's CWD fallback"
    );
}