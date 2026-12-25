//! Port of `strategy/indexing_errors.go`.

use crate::errors::{self, classify_model_error, is_context_error, retryable_http_status};

/// Go `errIndexingAborted`: a permanent model/provider failure that must stop
/// the whole indexing run (docker-agent#3082).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct IndexingAborted(String);

pub const INDEXING_ABORTED: &str = "indexing aborted due to non-retryable model error";

/// Go `classifyModelCallError`: permanent failures (including 429) get the
/// abort marker; transient ones and cancellation pass through unchanged.
pub fn classify_model_call_error(err: anyhow::Error) -> anyhow::Error {
    if is_context_error(&err) {
        return err;
    }
    let (retryable, _) = classify_model_error(&err);
    if !retryable {
        let msg = format!("{INDEXING_ABORTED}: {err}");
        return err.context(IndexingAborted(msg));
    }
    err
}

/// Go `isIndexingAborted`.
pub fn is_indexing_aborted(err: &anyhow::Error) -> bool {
    errors::find::<IndexingAborted>(err)
}

/// Go `isGateArmingTransientError`: a typed 429/408/5xx status.
pub(crate) fn is_gate_arming_transient_error(err: &anyhow::Error) -> bool {
    retryable_http_status(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::wrap;
    use ruagent_support::modelerrors::StatusError;

    fn status(code: u16, msg: &str) -> anyhow::Error {
        anyhow::Error::new(StatusError::new(code, msg.to_string()))
    }

    // TestClassifyModelCallError
    #[test]
    fn classify_model_call_error_table() {
        let cases: Vec<(&str, anyhow::Error, bool)> = vec![
            ("404 model not found", status(404, "not_found_error: model: claude-sonnet-4-7"), true),
            ("401 unauthorized", status(401, "unauthorized"), true),
            ("429 rate limited", status(429, "too many requests"), true),
            ("500 server error", status(500, "server error"), false),
            ("timeout message", anyhow::anyhow!("request timeout"), false),
            ("context canceled", ruagent_core::Error::Cancelled.into(), false),
            ("context deadline", errors::deadline_exceeded(), false),
            ("wrapped 404", wrap(status(404, "no such model"), "batch 1 failed"), true),
        ];
        for (name, err, want) in cases {
            let text = err.to_string();
            let code = errors::status_code(&err);
            let got = classify_model_call_error(err);
            assert_eq!(is_indexing_aborted(&got), want, "{name}");
            assert!(got.to_string().contains(&text), "{name}: keeps the original error");
            assert_eq!(errors::status_code(&got), code, "{name}: errors.Is through the chain");
        }
    }
}
