//! Go `pkg/cli/runner.go`'s message-preparation half now lives in
//! `ruagent_app::cli::prepare` (below the App, which needs it for
//! `SendFirstMessage`); re-exported here for the runner and its callers.

pub use ruagent_app::cli::prepare::*;
