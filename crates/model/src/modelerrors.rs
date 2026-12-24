//! `pkg/modelerrors` lives in `ruagent_support`; core converts `StatusError`
//! into `Error::Status` via `From`, so `?` works directly.

use std::time::Duration;

pub use ruagent_support::modelerrors::*;

/// Status code and Retry-After of a core error, when it came from an HTTP status.
pub fn status_of(err: &ruagent_core::Error) -> Option<(u16, Option<Duration>)> {
    match err {
        ruagent_core::Error::Status {
            status,
            retry_after,
            ..
        } => Some((*status, *retry_after)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_error_maps_to_core_status() {
        let e: ruagent_core::Error = StatusError::new(429, "slow down")
            .with_retry_after(Duration::from_secs(1))
            .into();
        assert_eq!(e.to_string(), "HTTP 429: slow down");
        assert_eq!(status_of(&e), Some((429, Some(Duration::from_secs(1)))));
        let e: ruagent_core::Error = StatusError::new(500, "boom").into();
        assert_eq!(status_of(&e), Some((500, None)));
        assert_eq!(status_of(&ruagent_core::Error::Cancelled), None);
    }
}
