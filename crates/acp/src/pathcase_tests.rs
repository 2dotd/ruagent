//! Tests for [`super`] (`pathcase.rs`).
//!
//! The test names mirror the Go test names; calls to the function under
//! test are qualified with `super::` because the local test fns shadow the
//! glob import.

/// Go `TestNormalizePathForComparison` (filesystem_test.go): validates the
/// function exists and returns a string; the exact behavior depends on the
/// platform.
#[test]
fn normalize_path_for_comparison() {
    let result = super::normalize_path_for_comparison("/Some/Path");
    assert!(!result.is_empty());
    #[cfg(any(windows, target_os = "macos"))]
    assert_eq!(result, "/some/path", "case-insensitive platforms lowercase");
    #[cfg(not(any(windows, target_os = "macos")))]
    assert_eq!(
        result, "/Some/Path",
        "case-sensitive platforms keep the path"
    );
}

/// The traversal-check property the function exists for
/// (filesystem.go callers): case variants of one path converge on
/// case-insensitive platforms and stay distinct on case-sensitive ones.
#[test]
fn case_variants_converge() {
    #[cfg(any(windows, target_os = "macos"))]
    {
        assert_eq!(
            super::normalize_path_for_comparison("/Work/DIR/../Secret.TXT"),
            super::normalize_path_for_comparison("/work/dir/../secret.txt"),
        );
        assert_eq!(
            super::normalize_path_for_comparison("/ALREADY/lower"),
            "/already/lower"
        );
        // Non-cased and already-lowercase characters pass through.
        assert_eq!(
            super::normalize_path_for_comparison("/café/naïve"),
            "/café/naïve"
        );
        assert_eq!(
            super::normalize_path_for_comparison("/emoji🎉PATH"),
            "/emoji🎉path"
        );
        assert_eq!(super::normalize_path_for_comparison(""), "");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        assert_eq!(
            super::normalize_path_for_comparison("/Work/DIR"),
            "/Work/DIR"
        );
        assert_ne!(
            super::normalize_path_for_comparison("/Work"),
            super::normalize_path_for_comparison("/work")
        );
        assert_eq!(super::normalize_path_for_comparison(""), "");
    }
}
