//! Port of `pkg/board`: the Kanban board engine that orchestrates agents.
//!
//! Each card owns an agent running in a tmux session on an isolated git
//! worktree; the board observes and drives the agent through the control
//! plane its run exposes with `--listen`. Columns form a pipeline: moving a
//! card forward sends the destination column's prompt to its agent.
//!
//! Module map (Go `pkg/board` → Rust):
//!
//! | Go file | Rust module |
//! |---|---|
//! | `model.go` | [`model`] |
//! | `paths.go` | [`paths`] |
//! | `store.go` | [`store`] |
//! | `git.go` | [`git`] |
//! | `lock_unix.go` / `lock_windows.go` | [`lock`] |
//! | `tmux.go` (+ platform files) | [`tmux`] |
//! | `client.go` | [`client`] |
//! | `controller.go` | [`controller`] |
//! | `app.go` | [`app`] |
//! | `tui/` | [`tui`] |
//!
//! See `docs/port/board.md` for the full ledger.

use thiserror::Error;

pub mod app;
pub mod client;
pub mod controller;
pub mod git;
pub mod lock;
pub mod model;
pub mod paths;
pub mod store;
pub mod tmux;
pub mod tui;

/// Sentinel errors with identity semantics (Go `errors.Is` targets).
/// Wrapped in `anyhow::Error` by every entry point; tests match them with
/// [`anyhow::Error::is`].
#[derive(Debug, Error)]
pub enum BoardError {
    /// Go `ErrCardNotFound`: a lookup of a card that does not exist (any
    /// more). Carries the id, like Go's `fmt.Errorf("%w: %s", …)`.
    #[error("card not found: {0}")]
    CardNotFound(String),
    /// Go `ErrCardBusy`: rejects a forward move of a busy card.
    #[error("cannot move a busy card forward")]
    CardBusy,
    /// Go `errStreamIdle`: a stream aborted by the idle watchdog.
    #[error("event stream idle: heartbeats stopped")]
    StreamIdle,
    /// Go's terminal `errors.New("event stream closed")`.
    #[error("event stream closed")]
    StreamClosed,
    /// Go `ErrAgentStarting`: the agent has not answered on its control
    /// plane yet, so there is no UI worth attaching to.
    #[error("the agent is still starting")]
    AgentStarting,
    /// Go's `errors.New("another docker agent board is already running")`.
    #[error("another docker agent board is already running")]
    BoardAlreadyRunning,
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Serialisation helpers for tests that touch process-global state.
    //!
    //! Go relies on its serial test phase: non-parallel tests (the ones that
    //! mutate `paths` overrides or env vars) finish before any `t.Parallel()`
    //! test resumes. Rust runs every `#[test]` fn in its own thread, so every
    //! test that mutates — or observes consistency of — global state takes
    //! [`lock`] instead.
    //!
    //! The lock is a tokio mutex so async tests can hold it across awaits
    //! (a std guard across an await trips `clippy::await_holding_lock` and
    //! would not serialise against async callers anyway). Every caller must
    //! be a `#[tokio::test]`.

    use std::ffi::OsString;

    pub(crate) async fn lock() -> tokio::sync::MutexGuard<'static, ()> {
        static M: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        M.lock().await
    }

    /// Sets env vars for the duration of a test (Go `t.Setenv`), restoring
    /// the previous values on drop. Callers must hold [`lock`].
    pub(crate) struct EnvGuard(Vec<(&'static str, Option<OsString>)>);

    impl EnvGuard {
        pub(crate) fn set(pairs: &[(&'static str, &str)]) -> Self {
            let saved = pairs
                .iter()
                .map(|(k, _)| (*k, std::env::var_os(k)))
                .collect();
            for (k, v) in pairs {
                std::env::set_var(k, v);
            }
            Self(saved)
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in &self.0 {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
    }
}
