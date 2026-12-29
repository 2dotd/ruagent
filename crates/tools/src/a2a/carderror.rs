//! Port of `pkg/tools/a2a/carderror.go`: card-resolution failures as
//! structured status errors, so the start backoff gate can pace them.

use ruagent_core::Error;
use ruagent_support::modelerrors::{parse_retry_after_header, StatusError};

use super::client::{ResolveError, RetryAfterRecorder};

/// Go `enrichCardError`: wraps a failed card resolution as a
/// [`StatusError`] when it is a non-OK status, forwarding rec's
/// Retry-After only when its recorded status matches — mirroring remote
/// MCP's `enrichConnectError`.
pub(super) fn enrich_card_error(err: ResolveError, rec: Option<&RetryAfterRecorder>) -> Error {
    let wrapped = format!("failed to fetch A2A agent card: {err}");
    let ResolveError::Status(status_err) = err else {
        return Error::Other(anyhow::anyhow!(wrapped));
    };
    let retry_after = rec
        .filter(|r| r.status == status_err.status_code && !r.retry_after.is_empty())
        .map(|r| parse_retry_after_header(&r.retry_after))
        .unwrap_or_default();
    // Go `modelerrors.WrapHTTPError`: every status here is >= 400 (a 2xx
    // other than 200 would pass through unwrapped).
    if status_err.status_code < 400 {
        return Error::Other(anyhow::anyhow!(wrapped));
    }
    Error::Other(anyhow::Error::new(
        StatusError::new(status_err.status_code, wrapped).with_retry_after(retry_after),
    ))
}
