//! Ported test suites, one module per Go `_test.go` file. Ledger:
//! `docs/port/app.md` (test map).

mod app;
mod attachments;
mod capabilities;
mod commands;
mod event_generation;
mod event_lifecycle;
mod fanout;
mod model_state;
mod operation;
mod queue_session;
mod reliable_subscriber;
mod run;
mod support;
mod title;
