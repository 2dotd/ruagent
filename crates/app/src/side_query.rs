//! Port of docker-agent `pkg/app/side_query.go`.
//!
//! Go type-asserts the runtime onto an optional `sideQueryPreparer`
//! capability. The frozen `ruagent_runtime::Runtime` trait has no
//! `prepare_side_query` method yet (ledger PENDING #2), so every runtime
//! currently reports the Go "not available" error.
//!
//! The App-facing `PrepareSideQuery` method lands in `app.rs` once the App
//! type exists.

use anyhow::{anyhow, Result};

/// Go `errors.New("/btw is not available for this runtime")`.
pub const ERR_BTW_UNAVAILABLE: &str = "/btw is not available for this runtime";

/// Go's not-available error for runtimes without local, model-backed
/// side-query support.
pub fn btw_unavailable() -> Result<()> {
    Err(anyhow!(ERR_BTW_UNAVAILABLE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn btw_unavailable_reports_go_message() {
        let err = btw_unavailable().unwrap_err();
        assert_eq!(err.to_string(), ERR_BTW_UNAVAILABLE);
    }
}