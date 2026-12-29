//! Port of `pkg/tui/tuitest`: a black-box harness that drives a
//! [`Model`](crate::tea::Model) through a real headless
//! [`Program`](crate::tea::Program) and asserts on captured frames.
//!
//! ```ignore
//! Driver::new(model, 120, 40)
//!     .type_text("What's 2+2?")
//!     .enter()
//!     .wait_for(&contains("4"))
//!     .assert_golden("basic_math");
//! ```
//!
//! Frames are captured inside the wrapped model's `update` on the program
//! task, so capture is race-free. Failures panic (Go `t.Fatalf`).
//!
//! Debugging (Go flags → environment variables):
//! `RUAGENT_TUITEST_LIVE=1` streams frames to stderr,
//! `RUAGENT_TUITEST_FRAMES=<dir>` dumps them to files,
//! `RUAGENT_TUITEST_UPDATE=1` rewrites goldens.

mod clipboard;
mod debug;
mod driver;
mod golden;
mod matchers;
mod mouse;

pub use debug::LiveWriter;
pub use driver::{Driver, DriverOptions};
pub use golden::assert_golden;
pub use matchers::*;

use driver::POLL_INTERVAL;

#[cfg(test)]
mod driver_test;
