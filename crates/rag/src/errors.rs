//! Error helpers shared by the rag modules.
//!
//! Go wraps with `fmt.Errorf("msg: %w", err)` and tests `errors.Is`/`As`
//! through the chain. Here every error is an [`anyhow::Error`]: [`wrap`]
//! adds a context whose text is `"msg: <inner>"` (so `Display` reads like
//! Go) while the inner chain stays available for downcasting.

use std::error::Error as StdError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::{Context, Error as CoreError};
use ruagent_support::modelerrors::{self, StatusError};

pub type Result<T, E = anyhow::Error> = std::result::Result<T, E>;

/// `fmt.Errorf("<msg>: %w", err)`.
pub fn wrap(err: anyhow::Error, msg: impl std::fmt::Display) -> anyhow::Error {
    let text = format!("{msg}: {err}");
    err.context(text)
}

/// `fmt.Errorf(...)` wrapping, used as `wrapf!(err, "failed {}", x)`.
#[macro_export]
macro_rules! wrapf {
    ($err:expr, $($arg:tt)*) => {
        $crate::errors::wrap(::anyhow::Error::from($err), format!($($arg)*))
    };
}

/// Go `context.DeadlineExceeded` (the tools crate's lifecycle sentinel, so
/// `StartableToolSet` and RAG agree on it).
pub fn deadline_exceeded() -> anyhow::Error {
    ruagent_tools::errors::deadline_exceeded().into()
}

/// Marks a context created by [`with_timeout`]; set once the deadline fires.
#[derive(Clone)]
pub struct Deadline {
    pub at: tokio::time::Instant,
    fired: Arc<AtomicBool>,
}

impl Deadline {
    pub fn fired(&self) -> bool {
        self.fired.load(Ordering::SeqCst)
    }
}

/// Go `context.WithTimeout`: a child context cancelled after `d`.
/// The returned guard cancels the timer task (Go `cancel()`).
pub fn with_timeout(ctx: &Context, d: Duration) -> (Context, TimeoutGuard) {
    let fired = Arc::new(AtomicBool::new(false));
    let at = tokio::time::Instant::now() + d;
    let child = ctx.child().with_value(Deadline {
        at,
        fired: fired.clone(),
    });
    let token = child.cancel.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep_until(at) => {
                fired.store(true, Ordering::SeqCst);
                token.cancel();
            }
            _ = token.cancelled() => {}
        }
    });
    (child, TimeoutGuard(task))
}

pub struct TimeoutGuard(tokio::task::JoinHandle<()>);

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Go `ctx.Err()`.
pub fn ctx_err(ctx: &Context) -> Result<()> {
    if !ctx.is_cancelled() {
        return Ok(());
    }
    if ctx.value::<Deadline>().is_some_and(Deadline::fired) {
        return Err(deadline_exceeded());
    }
    Err(CoreError::Cancelled.into())
}

fn walk<'a>(err: &'a anyhow::Error, f: &mut dyn FnMut(&'a (dyn StdError + 'static)) -> bool) -> bool {
    for e in err.chain() {
        if f(e) {
            return true;
        }
        if let Some(CoreError::Other(inner)) = e.downcast_ref::<CoreError>() {
            if walk(inner, f) {
                return true;
            }
        }
    }
    false
}

/// `errors.Is(err, context.Canceled)`.
pub fn is_cancelled(err: &anyhow::Error) -> bool {
    if matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Cancelled)) {
        return true;
    }
    walk(err, &mut |e| {
        matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Cancelled))
    })
}

/// `errors.Is(err, context.DeadlineExceeded)`.
pub fn is_deadline_exceeded(err: &anyhow::Error) -> bool {
    if err.downcast_ref::<CoreError>().is_some_and(ruagent_tools::errors::is_deadline_exceeded) {
        return true;
    }
    walk(err, &mut |e| e.downcast_ref::<CoreError>().is_some_and(ruagent_tools::errors::is_deadline_exceeded))
}

/// Cancellation or deadline.
pub fn is_context_error(err: &anyhow::Error) -> bool {
    is_cancelled(err) || is_deadline_exceeded(err)
}

/// HTTP status of a `StatusError` (support or core form) in the chain.
pub fn status_code(err: &anyhow::Error) -> Option<u16> {
    let mut code = None;
    walk(err, &mut |e| {
        if let Some(CoreError::Status { status, .. }) = e.downcast_ref::<CoreError>() {
            code = Some(*status);
            return true;
        }
        if let Some(se) = e.downcast_ref::<StatusError>() {
            code = Some(se.status_code);
            return true;
        }
        false
    });
    code
}

/// `errors.Is(err, target)` for an arbitrary error type. `downcast_ref` also
/// sees context layers, which `chain()` exposes only as wrapper types.
pub fn find<T: StdError + Send + Sync + 'static>(err: &anyhow::Error) -> bool {
    if err.downcast_ref::<T>().is_some() {
        return true;
    }
    walk(err, &mut |e| {
        e.is::<T>()
            || matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Other(inner)) if inner.downcast_ref::<T>().is_some())
    })
}

#[derive(Debug)]
struct TextError(String);
impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl StdError for TextError {}

/// Go `modelerrors.ClassifyModelError` → `(retryable, rate_limited)`.
pub fn classify_model_error(err: &anyhow::Error) -> (bool, bool) {
    if is_context_error(err) {
        return (false, false);
    }
    let text = err.to_string();
    if let Some(code) = status_code(err) {
        let se = StatusError::new(code, text);
        let (r, rl, _) = modelerrors::classify_model_error(&se);
        return (r, rl);
    }
    let (r, rl, _) = modelerrors::classify_model_error(&TextError(text));
    (r, rl)
}

/// Go `modelerrors.RetryableHTTPStatus` restricted to a typed status (the
/// `errors.AsType[*StatusError]` pre-filter of `isGateArmingTransientError`).
pub fn retryable_http_status(err: &anyhow::Error) -> bool {
    status_code(err).is_some_and(|c| c == 429 || matches!(c, 500 | 502 | 503 | 504 | 529 | 408))
}

/// Converts to the crate-boundary error type.
pub fn into_core(err: anyhow::Error) -> CoreError {
    match err.downcast::<CoreError>() {
        Ok(e) => e,
        Err(e) => CoreError::Other(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_reads_like_go_and_keeps_chain() {
        let e = wrap(CoreError::Cancelled.into(), "outer");
        let e = wrap(e, "top");
        assert_eq!(e.to_string(), "top: outer: cancelled");
        assert!(is_cancelled(&e));
    }

    #[test]
    fn status_found_through_core_other() {
        let inner = anyhow::Error::new(StatusError::new(404, "nope"));
        let e: anyhow::Error = CoreError::Other(inner).into();
        let e = wrap(e, "batch 1 failed");
        assert_eq!(status_code(&e), Some(404));
        assert_eq!(classify_model_error(&e), (false, false));
    }

    #[tokio::test(start_paused = true)]
    async fn with_timeout_reports_deadline() {
        let (ctx, _g) = with_timeout(&Context::background(), Duration::from_secs(1));
        assert!(ctx_err(&ctx).is_ok());
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(is_deadline_exceeded(&ctx_err(&ctx).unwrap_err()));
    }
}
