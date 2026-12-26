//! Port of docker-agent `pkg/tui/messages` — message types exchanged with the
//! TUI layer.
//!
//! [`Attachment`] has landed (Step 2, PENDING #6); the rest of the Go package
//! (`SendMsg`, the session-lifecycle messages of `session.go`, `edit.go`,
//! `input.go`, …) is owned by the tui agent per `docs/port/app.md`
//! PENDING #6.

mod session;

pub use session::Attachment;
