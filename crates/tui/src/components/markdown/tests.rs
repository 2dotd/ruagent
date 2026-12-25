//! Ports of the markdown `*_test.go` suites plus a differential corpus
//! (`testdata/corpus.json`) rendered by the Go `FastRenderer`.

mod ansi_sanitize;
mod corpus;
mod fast_renderer_a;
mod fast_renderer_b;
mod fast_renderer_c;
mod fences;
mod helpers;
mod incremental;
mod latex_mermaid;
mod units;
