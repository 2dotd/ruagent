//! Port of `pkg/testutil`: helpers shared by tests (`home.go` and the
//! `geminiintegration` subpackage). `child_windows.go` is a Windows-only test
//! fixture and has no Rust counterpart.

pub mod geminiintegration;
mod home;

pub use home::{require_temp_home, run_with_temp_home};
