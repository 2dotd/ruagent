//! Port of the `pkg/tui/styles/*_test.go` suites. Tests that apply a theme
//! or touch other process-wide state hold [`super::test_lock`], because
//! Rust runs tests in parallel threads where Go ran them sequentially.

mod agent_colors;
mod auto_theme;
mod colorutil;
mod misc;
mod theme;
mod theme_watcher;
