//! Ports of the Go `pkg/evaluation/*_test.go` files (ledger: docs/port/eval.md).

// Table-driven cases mirror Go's anonymous-struct tables.
#![allow(clippy::type_complexity)]

mod support;

mod agent_image;
mod assertions;
mod baseline;
mod build;
mod container;
mod dockerfile_template;
mod eval;
mod judge;
mod judge_factory;
mod progress;
mod repeat;
mod replay;
mod save;
