//! Port of `limit_large_tool_results_other_test.go`. The `_js_test.go`
//! variant targets the browser limiter, which has no Rust build.

use super::builtins_test::{extract_large_result_path, limit, transform_input, SpillSession};
use crate::builtins::limit_large_tool_results::large_tool_result_dir;

#[tokio::test]
async fn limit_large_tool_results_spill_failure() {
    // Go points TMPDIR at a dir holding a file named like the spill root;
    // here a file sits at this session's spill dir so creating it fails
    // without touching the process environment.
    let s = SpillSession::new("spill-failure");
    let dir = large_tool_result_dir(&s.0);
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    std::fs::write(&dir, "").unwrap();

    for name in ["shell", "read_file"] {
        let category = if name == "read_file" { "filesystem" } else { "shell" };
        let got = limit(transform_input(&s.0, category, name, &"世".repeat(100_000)))
            .await
            .unwrap_or_else(|| panic!("{name}: want rewrite"));
        assert!(got.len() <= 50 * 1024, "{name}: {}", got.len());
        assert!(!got.contains('\u{FFFD}'), "{name}");
        assert!(got.contains("could not be saved"), "{name}");
        assert!(!got.contains("available in a file:"), "{name}");
    }
}

#[tokio::test]
async fn limit_large_tool_results_background_status_and_full_log() {
    let s = SpillSession::new("background-status-session");
    let payload = format!(
        "Job ID: job_1\nCommand: {}\nStatus: failed\nExit Code: 1\n\n--- Output ---\n{}FINAL DIAGNOSTIC",
        "c".repeat(100_000),
        "x".repeat(10 * 1024 * 1024)
    );
    let got = limit(transform_input(&s.0, "background_jobs", "wait_background_job", &payload))
        .await
        .unwrap();
    assert!(got.len() <= 50 * 1024);
    assert!(got.contains("Job ID: job_1"));
    assert!(got.contains("Status: failed"));
    assert!(got.contains("Exit Code: 1"));
    assert!(got.contains("FINAL DIAGNOSTIC"));
    let stored = std::fs::read_to_string(extract_large_result_path(&got)).unwrap();
    assert_eq!(payload, stored);
}
