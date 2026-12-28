//! Go `pkg/tui/service`: TUI services (session state bridges). Ported from
//! `docker-agent/pkg/tui/service` — `sessionstate.go`,
//! `staticsessionstate.go`, `embeddedsessionstate.go`.
//!
//! The `supervisor`, `tabstate` and `tuistate` sub-packages land with
//! later waves (`supervisor` needs `tui/messages`, which is not ported
//! yet).

mod embeddedsessionstate;
mod sessionstate;
mod staticsessionstate;

pub mod supervisor;
pub mod tabstate;
pub mod tuistate;

#[cfg(test)]
mod tests;

pub use embeddedsessionstate::EmbeddedSessionState;
pub use sessionstate::{PauseState, SessionState, SessionStateReader, SessionTitleEvent};
pub use staticsessionstate::StaticSessionState;
