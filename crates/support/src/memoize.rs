//! Port of docker-agent `pkg/memoize`: caches the results of expensive calls,
//! keyed by string, with an optional time-to-live. Concurrent calls for the
//! same key are de-duplicated so the function runs only once at a time.
//!
//! A failed call is never cached. Expired entries are evicted lazily on access.
//!
//! Deviation: Go's singleflight shares one in-flight result (error included)
//! with every waiter. Here waiters queue on a per-key lock and re-check the
//! cache, so after a failure the next waiter retries instead of receiving the
//! same error. Successful results are still computed exactly once.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

/// Go `NoExpiration`: any ttl of zero keeps cached values forever.
pub const NO_EXPIRATION: Option<Duration> = None;

struct Entry<T> {
    value: T,
    expires: Option<Instant>,
}

type FlightLock = Arc<tokio::sync::Mutex<()>>;

/// Go `Memoizer[T]`. Safe for concurrent use.
pub struct Memoizer<T> {
    ttl: Option<Duration>,
    entries: Mutex<HashMap<String, Entry<T>>>,
    flights: Mutex<HashMap<String, FlightLock>>,
}

impl<T: Clone> Memoizer<T> {
    /// Go `New`. `None` or a zero ttl keeps values forever.
    pub fn new(ttl: Option<Duration>) -> Self {
        Self {
            ttl: ttl.filter(|d| !d.is_zero()),
            entries: Mutex::new(HashMap::new()),
            flights: Mutex::new(HashMap::new()),
        }
    }

    /// Go `Memoize`: the cached value for `key`, computing it with `f` on a
    /// miss or after expiry.
    pub async fn memoize<E, F, Fut>(&self, key: &str, f: F) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        if let Some(v) = self.load(key) {
            return Ok(v);
        }
        let flight = self
            .flights
            .lock()
            .unwrap()
            .entry(key.to_string())
            .or_default()
            .clone();
        let _guard = flight.lock().await;
        // A previous holder may have populated the cache while we waited.
        if let Some(v) = self.load(key) {
            return Ok(v);
        }
        let v = f().await?;
        self.store(key, v.clone());
        Ok(v)
    }

    fn load(&self, key: &str) -> Option<T> {
        let mut entries = self.entries.lock().unwrap();
        let e = entries.get(key)?;
        if e.expires.is_some_and(|exp| Instant::now() >= exp) {
            entries.remove(key);
            return None;
        }
        Some(e.value.clone())
    }

    fn store(&self, key: &str, value: T) {
        let expires = self.ttl.map(|ttl| Instant::now() + ttl);
        self.entries
            .lock()
            .unwrap()
            .insert(key.to_string(), Entry { value, expires });
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, Ordering};

    type R<T> = Result<T, String>;

    #[tokio::test]
    async fn test_memoize_caches_value() {
        let m = Memoizer::new(NO_EXPIRATION);
        let calls = AtomicI32::new(0);
        for _ in 0..3 {
            let v: R<i32> = m
                .memoize("key", || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(42)
                })
                .await;
            assert_eq!(v.unwrap(), 42);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_memoize_caches_zero_value() {
        let m = Memoizer::new(NO_EXPIRATION);
        let calls = AtomicI32::new(0);
        for _ in 0..3 {
            let v: R<i32> = m
                .memoize("key", || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(0)
                })
                .await;
            assert_eq!(v.unwrap(), 0);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "a zero value must still be cached");
    }

    #[tokio::test]
    async fn test_memoize_isolates_keys() {
        let m = Memoizer::new(NO_EXPIRATION);
        let a: R<String> = m.memoize("a", || async { Ok("value-a".into()) }).await;
        let b: R<String> = m.memoize("b", || async { Ok("value-b".into()) }).await;
        assert_eq!(a.unwrap(), "value-a");
        assert_eq!(b.unwrap(), "value-b");
    }

    #[tokio::test]
    async fn test_memoize_does_not_cache_errors() {
        let m = Memoizer::<i32>::new(NO_EXPIRATION);
        let calls = AtomicI32::new(0);
        for _ in 0..2 {
            let r: R<i32> = m
                .memoize("key", || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err("boom".to_string())
                })
                .await;
            assert_eq!(r.unwrap_err(), "boom");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn test_memoize_retries_after_error_then_caches() {
        let m = Memoizer::new(NO_EXPIRATION);
        let calls = AtomicI32::new(0);
        let compute = || async {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("transient".to_string())
            } else {
                Ok(99)
            }
        };
        assert!(m.memoize("key", compute).await.is_err());
        assert_eq!(m.memoize("key", compute).await.unwrap(), 99);
        assert_eq!(m.memoize("key", compute).await.unwrap(), 99);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "value must be cached after first success");
    }

    #[tokio::test(start_paused = true)]
    async fn test_memoize_expires() {
        let ttl = Duration::from_millis(10);
        let m = Memoizer::new(Some(ttl));
        let calls = AtomicI32::new(0);
        let compute = || async { R::Ok(calls.fetch_add(1, Ordering::SeqCst) + 1) };

        assert_eq!(m.memoize("key", compute).await.unwrap(), 1);
        tokio::time::advance(ttl - Duration::from_nanos(1)).await;
        assert_eq!(m.memoize("key", compute).await.unwrap(), 1, "cached until deadline");
        tokio::time::advance(Duration::from_nanos(1)).await;
        assert_eq!(m.memoize("key", compute).await.unwrap(), 2, "expires at deadline");
    }

    #[tokio::test]
    async fn test_memoize_zero_ttl_never_expires() {
        for ttl in [Some(Duration::ZERO), NO_EXPIRATION] {
            let m = Memoizer::new(ttl);
            let calls = AtomicI32::new(0);
            let compute = || async {
                calls.fetch_add(1, Ordering::SeqCst);
                R::Ok(7)
            };
            assert_eq!(m.memoize("key", compute).await.unwrap(), 7);
            assert_eq!(m.memoize("key", compute).await.unwrap(), 7);
            assert_eq!(calls.load(Ordering::SeqCst), 1, "ttl={ttl:?} must never expire");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn test_memoize_evicts_expired_entry() {
        let ttl = Duration::from_millis(5);
        let m = Memoizer::new(Some(ttl));
        m.memoize("key", || async { R::Ok(1) }).await.unwrap();
        assert_eq!(m.len(), 1);
        tokio::time::advance(ttl).await;
        assert_eq!(m.len(), 1, "expiry alone must not eagerly evict entries");
        assert!(m.load("key").is_none());
        assert_eq!(m.len(), 0, "expired entry must be evicted on access");
    }

    #[tokio::test]
    async fn test_memoize_panic_propagates() {
        let m = Arc::new(Memoizer::<i32>::new(NO_EXPIRATION));
        let m2 = m.clone();
        let res = tokio::spawn(async move {
            let _: R<i32> = m2.memoize("key", || async { panic!("kaboom") }).await;
        })
        .await;
        assert!(res.unwrap_err().is_panic());
        let v = m.memoize("key", || async { R::Ok(5) }).await.unwrap();
        assert_eq!(v, 5);
        assert_eq!(m.len(), 1);
    }

    #[tokio::test]
    async fn test_memoize_nil_interface_value() {
        let m = Memoizer::<Option<String>>::new(NO_EXPIRATION);
        let v = m.memoize("key", || async { R::Ok(None) }).await.unwrap();
        assert!(v.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_memoize_concurrent_single_flight() {
        let m = Arc::new(Memoizer::new(NO_EXPIRATION));
        let calls = Arc::new(AtomicI32::new(0));
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..50 {
            let (m, calls) = (m.clone(), calls.clone());
            set.spawn(async move {
                m.memoize("key", || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    R::Ok(7)
                })
                .await
                .unwrap()
            });
        }
        while let Some(v) = set.join_next().await {
            assert_eq!(v.unwrap(), 7);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_memoize_concurrent_distinct_keys() {
        let m = Arc::new(Memoizer::new(Some(Duration::from_millis(1))));
        let mut set = tokio::task::JoinSet::new();
        for i in 0..100 {
            let m = m.clone();
            set.spawn(async move {
                let key = ((b'a' + (i % 5) as u8) as char).to_string();
                for _ in 0..20 {
                    m.memoize(&key, || async { R::Ok(i) }).await.unwrap();
                }
            });
        }
        while let Some(r) = set.join_next().await {
            r.unwrap();
        }
    }
}
