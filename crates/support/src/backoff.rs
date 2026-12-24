//! Port of `pkg/backoff`: exponential backoff with jitter and a
//! cancellation-aware sleep.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

const BASE_DELAY: Duration = Duration::from_millis(200);
const MAX_DELAY: Duration = Duration::from_secs(2);
const FACTOR: f64 = 2.0;
const JITTER: f64 = 0.1;

/// Caps how long a Retry-After header is honoured.
pub const MAX_RETRY_AFTER_WAIT: Duration = Duration::from_secs(60);

/// Backoff for a 0-indexed attempt: exponential, capped at 2s, ±10% jitter.
/// Negative attempts are treated as 0.
pub fn calculate(attempt: i64) -> Duration {
    let attempt = attempt.max(0);
    let max = MAX_DELAY.as_nanos() as f64;
    let mut delay = BASE_DELAY.as_nanos() as f64;
    for _ in 0..attempt {
        delay *= FACTOR;
        if delay > max {
            break;
        }
    }
    delay = delay.min(max);
    delay += delay * JITTER * (2.0 * rand::random::<f64>() - 1.0);
    Duration::from_nanos(delay as u64)
}

/// Sleeps for `d`, returning early if `cancel` fires. Returns true when the
/// sleep completed, false when it was interrupted.
pub async fn sleep_with_context(cancel: &CancellationToken, d: Duration) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(d) => true,
        _ = cancel.cancelled() => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculate() {
        let ms = Duration::from_millis;
        for (attempt, min, max) in [
            (0, ms(180), ms(220)),
            (1, ms(360), ms(440)),
            (2, ms(720), ms(880)),
            (3, ms(1440), ms(1760)),
            (10, ms(1800), ms(2200)),
            (i64::MAX, ms(1800), ms(2200)),
        ] {
            for _ in 0..50 {
                let b = calculate(attempt);
                assert!(b >= min && b <= max, "attempt_{attempt}: {b:?}");
            }
        }
    }

    #[test]
    fn test_calculate_negative_attempt_treated_as_zero() {
        let b = calculate(-1);
        assert!(b >= Duration::from_millis(180) && b <= Duration::from_millis(220));
    }

    #[tokio::test(start_paused = true)]
    async fn test_sleep_completes_normally() {
        let start = tokio::time::Instant::now();
        let token = CancellationToken::new();
        assert!(sleep_with_context(&token, Duration::from_millis(10)).await);
        assert_eq!(start.elapsed(), Duration::from_millis(10));
    }

    #[tokio::test(start_paused = true)]
    async fn test_sleep_interrupted_by_context() {
        let token = CancellationToken::new();
        let t2 = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            t2.cancel();
        });
        let start = tokio::time::Instant::now();
        assert!(!sleep_with_context(&token, Duration::from_secs(1)).await);
        assert_eq!(start.elapsed(), Duration::from_millis(10));
    }

    #[tokio::test(start_paused = true)]
    async fn test_sleep_already_cancelled() {
        let token = CancellationToken::new();
        token.cancel();
        assert!(!sleep_with_context(&token, Duration::from_secs(1)).await);
    }

    #[tokio::test(start_paused = true)]
    async fn test_sleep_zero_duration() {
        let token = CancellationToken::new();
        assert!(sleep_with_context(&token, Duration::ZERO).await);
    }
}
