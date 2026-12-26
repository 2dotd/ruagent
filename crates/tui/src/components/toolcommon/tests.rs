//! Ports of the `toolcommon` `*_test.go` suites.
//!
//! Go's benchmarks (`BenchmarkWrapLines`, `BenchmarkTruncateText`,
//! `BenchmarkRuneWidth`) are skipped — ledger: no Rust counterpart
//! harness in this wave.

mod base;
mod common;
mod effort_gauge;
mod hyperlink;
mod pluralize;
mod thinking;
mod tokencount;
mod truncate;