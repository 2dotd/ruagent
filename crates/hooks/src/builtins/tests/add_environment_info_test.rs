//! Port of `add_environment_info_test.go`. The `_js_test.go` variant covers
//! the wasm build only and has no Rust counterpart.

use crate::builtins::add_environment_info::{display_arch, display_os, environment_info};
use ruagent_support::shellpath as interim;

#[test]
fn environment_info_block() {
    let git_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(git_dir.path().join(".git")).unwrap();
    let plain = tempfile::tempdir().unwrap();
    let cases = [
        ("with git repo", git_dir.path().to_string_lossy().into_owned(), true),
        ("without git repo", plain.path().to_string_lossy().into_owned(), false),
        ("nonexistent directory", "/path/that/does/not/exist".to_string(), false),
        ("empty directory path", String::new(), false),
    ];
    for (name, dir, expect_git) in cases {
        let git = if expect_git { "Yes" } else { "No" };
        let (shell, _) = interim::detect_shell();
        let expected = format!(
            "Here is useful information about the environment you are running in:\n\t<env>\n\tWorking directory: {dir}\n\tIs directory a git repo: {git}\n\tOperating System: {}\n\tCPU Architecture: {}\n\tShell: {} ({shell})\n\t</env>",
            display_os(),
            display_arch(),
            interim::shell_base_name(&shell),
        );
        assert_eq!(environment_info(&dir), expected, "{name}");
    }
}
