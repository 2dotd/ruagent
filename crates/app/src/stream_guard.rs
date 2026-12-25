//! Port of the `sync.Locker` role `pkg/app`'s `streamGuard` field plays
//! (Go `WithStreamGuard(l sync.Locker)`): the App holds the embedder's lock
//! for the duration of every direct RunStream call, so a concurrent
//! SessionManager AddMessage/UpdateMessage/RunSession sees the stream as
//! busy the same way (#3590).
//!
//! DEVIATION (ledger): Go passes a `sync.Locker` such as a bare
//! `sync.Mutex`. A guard-based release handle cannot work here:
//! `std::sync::MutexGuard` is `!Send` and the only way to unlock a std
//! mutex is to drop the guard, and Go holds the lock inside
//! `go func() { release := a.acquireStreamGuard(); defer release(); ... }()`
//! — a spawned task here must be `Send` across its `.await` points. The
//! embedder's lock therefore exposes a bare `lock`/`unlock` pair.

use std::sync::Arc;

/// Go `sync.Locker`: a blocking, non-reentrant mutual-exclusion pair.
pub trait StreamGuard: Send + Sync {
    /// Go `Lock`: blocks until the lock is held.
    fn lock(&self);
    /// Go `Unlock`.
    fn unlock(&self);
}

/// Go's release closure (`return a.streamGuard.Unlock`, or a no-op release
/// when no guard is attached) as an RAII handle: `Drop` performs the
/// unlock, mirroring Go's `defer release()` — including release when the
/// stream future is dropped (cancelled) mid-run.
pub struct StreamGuardHandle {
    guard: Option<Arc<dyn StreamGuard>>,
}

impl StreamGuardHandle {
    /// Go's no-op release for a bare App with no SessionManager to race
    /// against.
    pub fn noop() -> Self {
        Self { guard: None }
    }

    /// Wraps an already-acquired guard. The App's acquire helper (Go
    /// `acquireStreamGuard`, lands with `app.rs`) locks first, then wraps.
    pub fn attached(guard: Arc<dyn StreamGuard>) -> Self {
        Self {
            guard: Some(guard),
        }
    }

    /// True when this handle is the no-op variant (no guard attached).
    pub fn is_noop(&self) -> bool {
        self.guard.is_none()
    }
}

impl Drop for StreamGuardHandle {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Test double: counts acquire/release and asserts they pair. The
    /// counter is held externally so the guard can coerce to
    /// `Arc<dyn StreamGuard>` while tests still observe the count.
    struct CountingGuard {
        locked: Arc<AtomicUsize>,
    }

    impl CountingGuard {
        fn new() -> (Self, Arc<AtomicUsize>) {
            let locked = Arc::new(AtomicUsize::new(0));
            (Self { locked: Arc::clone(&locked) }, locked)
        }
    }

    impl StreamGuard for CountingGuard {
        fn lock(&self) {
            assert_eq!(
                self.locked.fetch_add(1, Ordering::SeqCst),
                0,
                "double acquire"
            );
        }
        fn unlock(&self) {
            assert_eq!(
                self.locked.fetch_sub(1, Ordering::SeqCst),
                1,
                "unlock without lock"
            );
        }
    }

    #[test]
    fn handle_unlocks_on_drop() {
        let (guard_impl, locked) = CountingGuard::new();
        let guard: Arc<dyn StreamGuard> = Arc::new(guard_impl);
        guard.lock();
        let handle = StreamGuardHandle::attached(guard);
        assert_eq!(locked.load(Ordering::SeqCst), 1);
        assert!(!handle.is_noop());
        drop(handle);
        assert_eq!(locked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn noop_handle_never_unlocks() {
        let handle = StreamGuardHandle::noop();
        assert!(handle.is_noop());
        drop(handle); // must not panic (no guard to unlock)
    }

    #[test]
    fn handle_is_send_across_threads() {
        // Go holds the lock in a spawned goroutine; the Rust handle must be
        // Send so a spawned stream task can hold it across awaits — and the
        // unlock must then happen on the worker thread.
        let (guard_impl, locked) = CountingGuard::new();
        let guard: Arc<dyn StreamGuard> = Arc::new(guard_impl);
        guard.lock();
        let handle = StreamGuardHandle::attached(guard);
        let worker = std::thread::spawn(move || drop(handle));
        worker.join().unwrap();
        assert_eq!(locked.load(Ordering::SeqCst), 0);
    }
}