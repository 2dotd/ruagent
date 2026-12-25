//! Port of `pkg/leantui/ui/boundary_test.go` (`package ui_test`, 1 test):
//! the `ui` module must not reach into runtime/app packages.
//!
//! Deviation: Go parses each non-test `*.go` file's imports; the Rust scan
//! checks the source text of every `src/ui/*.rs` file for the forbidden
//! Go package paths and their workspace-crate equivalents. Inline
//! `#[cfg(test)]` modules live in the same files (Go skips `_test.go`
//! files), but no test module contains a forbidden path.

use std::path::Path;

/// Go: `forbidden := []string{...}` (pkg/runtime, pkg/app, pkg/effort,
/// pkg/session, pkg/sessiontitle, pkg/gitbranch, pkg/tui/messages, pkg/chat).
const FORBIDDEN_PACKAGES: [&str; 8] = [
    "pkg/runtime",
    "pkg/app",
    "pkg/effort",
    "pkg/session",
    "pkg/sessiontitle",
    "pkg/gitbranch",
    "pkg/tui/messages",
    "pkg/chat",
];

/// Rust-side equivalents: the workspace crates mirroring the Go packages
/// that exist in this workspace.
const FORBIDDEN_CRATES: [&str; 2] = ["ruagent_app", "ruagent_runtime"];

// TestUIDoesNotImportRuntimePackages
#[test]
fn ui_does_not_import_runtime_packages() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    let entries = std::fs::read_dir(&ui_dir).expect("read src/ui");

    let mut scanned = 0;
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("read source file");
        for denied in FORBIDDEN_PACKAGES.iter().chain(FORBIDDEN_CRATES.iter()) {
            assert!(
                !source.contains(denied),
                "{} imports forbidden runtime package {denied}",
                path.display()
            );
        }
        scanned += 1;
    }
    // Go: `require.NoError(t, filepath.Glob(...))` — fail loudly on an
    // unreadable/empty directory instead of passing vacuously.
    assert!(scanned > 0, "no source files scanned in {}", ui_dir.display());
}