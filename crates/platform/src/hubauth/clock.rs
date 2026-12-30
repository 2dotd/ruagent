//! Clock-skew correction — ports `docker-agent/pkg/hubauth/clock.go`.

use chrono::{DateTime, Utc};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

/// How far our clock must differ from Docker's before we correct for it:
/// smaller differences are dominated by request latency and the one-second
/// resolution of the `Date` header.
const SKEW_THRESHOLD: Duration = Duration::from_secs(5);

/// How far this machine's clock is behind Docker's, in nanoseconds. A machine
/// resuming from sleep, or a VM with a drifting clock, can be minutes off —
/// enough to make every fresh token look expired (or a dead one look valid).
pub(crate) static CLOCK_SKEW_NANOS: AtomicI64 = AtomicI64::new(0);

/// Returns the current time as Docker sees it (real time + learned skew).
pub(crate) fn now() -> DateTime<Utc> {
    let skew = chrono::TimeDelta::nanoseconds(CLOCK_SKEW_NANOS.load(Ordering::Relaxed));
    Utc::now() + skew
}

/// Records how far our clock is from the one of the server that issues our
/// tokens. A missing or unparseable date leaves the stored skew unchanged.
#[allow(dead_code)]
pub(crate) fn learn_clock_skew(date: Option<&str>) {
    let date_str = match date {
        Some(d) => d,
        None => return,
    };
    let parsed = match httpdate::parse_http_date(date_str) {
        Ok(t) => DateTime::<Utc>::from(t),
        Err(_) => return,
    };

    // Go: skew := time.Until(date) — date minus the real now.
    let skew_nanos = parsed
        .signed_duration_since(Utc::now())
        .num_nanoseconds()
        .unwrap_or(0);
    let threshold_nanos = i64::try_from(SKEW_THRESHOLD.as_nanos()).expect("threshold fits in i64");

    if skew_nanos > -threshold_nanos && skew_nanos < threshold_nanos {
        CLOCK_SKEW_NANOS.store(0, Ordering::Relaxed);
    } else {
        CLOCK_SKEW_NANOS.store(skew_nanos, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        // The hubauth test lock is a std Mutex held across awaits on purpose:
        // it serializes cases that mutate process-global state (Go runs a
        // package's tests sequentially), and each #[tokio::test] runs on its
        // own thread, so a blocked locker never stalls the holder.
        clippy::await_holding_lock
    )]
    use super::*;
    use crate::hubauth::expiry::expiring;
    use crate::hubauth::test_helpers::{
        install_fake_hub, install_secret, long_lived, make_token, TEST_TOKEN,
    };
    use crate::hubauth::test_lock::lock;
    use crate::hubauth::token::token;
    use ruagent_core::Context;
    use std::time::SystemTime;

    /// Formats `at` the way Go's `dateHeader` does (HTTP-date, GMT).
    fn http_date(at: DateTime<Utc>) -> String {
        httpdate::fmt_http_date(SystemTime::from(at))
    }

    fn millis(a: DateTime<Utc>, b: DateTime<Utc>) -> i64 {
        (a - b).num_milliseconds().abs()
    }

    // Ports Go TestLearnClockSkew. The subcases mutate the process-global
    // skew, so they run sequentially inside this one test fn.
    #[test]
    fn clock_skew_learns_from_date_header() {
        let _guard = lock();

        // ignores small differences (~1s)
        CLOCK_SKEW_NANOS.store(0, Ordering::Relaxed);
        let date = http_date(Utc::now() + Duration::from_secs(1));
        learn_clock_skew(Some(&date));
        assert_eq!(CLOCK_SKEW_NANOS.load(Ordering::Relaxed), 0);
        assert!(
            millis(now(), Utc::now()) < 1000,
            "now() should track the real clock"
        );

        // corrects a clock that is behind (+1h)
        CLOCK_SKEW_NANOS.store(0, Ordering::Relaxed);
        let date = http_date(Utc::now() + Duration::from_secs(3600));
        learn_clock_skew(Some(&date));
        assert!(
            millis(now(), Utc::now() + Duration::from_secs(3600)) < 5000,
            "now() should be ~1h ahead of the real clock"
        );

        // corrects a clock that is ahead (-1h)
        CLOCK_SKEW_NANOS.store(0, Ordering::Relaxed);
        let date = http_date(Utc::now() - Duration::from_secs(3600));
        learn_clock_skew(Some(&date));
        assert!(
            millis(now(), Utc::now() - Duration::from_secs(3600)) < 5000,
            "now() should be ~1h behind the real clock"
        );

        // a missing or unparseable header leaves a known skew alone
        CLOCK_SKEW_NANOS.store(60 * 1_000_000_000, Ordering::Relaxed);
        learn_clock_skew(None);
        learn_clock_skew(Some("nonsense"));
        assert_eq!(
            CLOCK_SKEW_NANOS.load(Ordering::Relaxed),
            60 * 1_000_000_000,
            "an unusable header leaves the known skew alone"
        );

        CLOCK_SKEW_NANOS.store(0, Ordering::Relaxed);
    }

    // Ports Go TestExpiryDecisionsFollowTheIssuersClock: covers the reason
    // clock skew is tracked — a badly skewed machine would otherwise
    // consider every fresh token expired.
    #[test]
    fn expiry_decisions_follow_the_issuers_clock() {
        let _guard = lock();
        let previous = CLOCK_SKEW_NANOS.swap(0, Ordering::Relaxed);

        // Our clock runs an hour ahead of Docker's, so a token just issued
        // with ten minutes of life looks long dead.
        let token = make_token(
            Utc::now() - Duration::from_secs(3600) + Duration::from_secs(600),
            |_| {},
        );
        assert!(expiring(&token));

        let date = http_date(Utc::now() - Duration::from_secs(3600));
        learn_clock_skew(Some(&date));
        assert!(
            !expiring(&token),
            "once the skew is known, the token is fine"
        );

        CLOCK_SKEW_NANOS.store(previous, Ordering::Relaxed);
    }

    // Ports Go TestClockSkewIsLearnedFromTokenResponsesOnly (2 subtests):
    // only a 200 from the exchange endpoint proves we reached Docker, so an
    // error page — from a TLS-terminating proxy, say — must not move this
    // process's idea of the time.
    #[tokio::test]
    async fn clock_skew_is_learned_from_token_responses_only() {
        let _guard = lock();

        // learns from a token response
        {
            let previous = CLOCK_SKEW_NANOS.swap(0, Ordering::Relaxed);
            // Long-lived enough to stay valid once our clock is corrected forward.
            let hub =
                install_fake_hub(&make_token(Utc::now() + chrono::Duration::hours(3), |_| {}));
            install_secret(TEST_TOKEN);
            let date = http_date(Utc::now() + Duration::from_secs(3600));
            hub.respond_with(&[("Date", &date)]);

            token(&Context::background()).await.expect("no error");
            assert!(
                millis(now(), Utc::now() + Duration::from_secs(3600)) < 5000,
                "the token response's Date should move our clock"
            );

            CLOCK_SKEW_NANOS.store(previous, Ordering::Relaxed);
        }

        // ignores an error response
        {
            let previous = CLOCK_SKEW_NANOS.swap(0, Ordering::Relaxed);
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);
            let date = http_date(Utc::now() + Duration::from_secs(3600));
            hub.fail(407, &[("Date", &date)]);

            assert!(token(&Context::background()).await.is_err());
            assert_eq!(
                CLOCK_SKEW_NANOS.load(Ordering::Relaxed),
                0,
                "an error page must not move the clock"
            );

            CLOCK_SKEW_NANOS.store(previous, Ordering::Relaxed);
        }
    }
}
