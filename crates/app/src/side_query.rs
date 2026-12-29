//! Port of docker-agent `pkg/app/side_query.go`.
//!
//! Go type-asserts the runtime onto an optional `sideQueryPreparer`
//! capability; here `Runtime::prepare_side_query` defaults to unsupported,
//! which [`App::prepare_side_query`] maps to Go's "not available" error.

use std::sync::Arc;

use anyhow::{anyhow, Result};
use ruagent_core::context::Context;
use ruagent_runtime::runtime::side_query::SideQuery;

use crate::app::App;

/// Go `errors.New("/btw is not available for this runtime")`.
pub const ERR_BTW_UNAVAILABLE: &str = "/btw is not available for this runtime";

/// Go's not-available error for runtimes without local, model-backed
/// side-query support.
pub fn btw_unavailable() -> Result<()> {
    Err(anyhow!(ERR_BTW_UNAVAILABLE))
}

impl App {
    /// Go `PrepareSideQuery`: captures a `/btw` snapshot of the current
    /// session. Errors when the runtime has no local, model-backed support
    /// for side queries (remote sessions, external harnesses).
    pub fn prepare_side_query(&self, ctx: &Context) -> Result<SideQuery> {
        let sess = self.session();
        let runtime = self.runtime();
        let prepared = Self::bridge(async move { runtime.prepare_side_query(ctx, &sess).await });
        prepared.map_err(|err| {
            if err.to_string() == ruagent_runtime::runtime::ERR_UNSUPPORTED {
                anyhow!(ERR_BTW_UNAVAILABLE)
            } else {
                anyhow!(err.to_string())
            }
        })
    }
}

/// Adapts a prepared [`SideQuery`] to the TUI dialog's runner signature.
pub fn side_query_runner(query: SideQuery) -> ruagent_tui::dialog::SideQueryRunner {
    let query = Arc::new(query);
    Arc::new(move |ctx, question, emit| {
        let query = Arc::clone(&query);
        Box::pin(async move {
            query
                .run(&ctx, &question, &move |chunk: &str| emit(chunk.to_string()))
                .await
                .map_err(|e| e.to_string())
        })
    })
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
