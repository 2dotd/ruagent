//! Ported test suites, one module per Go `_test.go` file. Ledger:
//! `docs/port/app.md` (test map).

mod app;
mod event_generation;
mod fanout;
mod operation;
mod reliable_subscriber;
mod run;
mod support;
