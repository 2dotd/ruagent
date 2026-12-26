//! Hub authentication primitives — ports `docker-agent/pkg/hubauth` slice 1.
//!
//! Self-contained: no network or HTTP exchange in this slice. Clock-skew
//! correction (`clock.go`), unverified JWT expiry inspection (`expiry.go`),
//! token identity (`identity.go`) and credential helpers (`credentials.go`).
//! Token acquisition / exchange lives in the deferred token slice.
//!
//! Go sources: `pkg/hubauth/{clock,expiry,identity,credentials}.go`.

pub mod clock;
pub mod credentials;
pub mod expiry;
pub mod identity;

// Go's exported API (expiry.go: ExpiryLeeway/Expiry/Expiring/ExpiringAt;
// identity.go: Identity/IdentityFromToken).
pub use expiry::{expiring, expiring_at, expiry, EXPIRY_LEEWAY};
pub use identity::{identity_from_token, Identity};

/// Serializes tests that mutate [`clock::CLOCK_SKEW_NANOS`]. Rust runs tests
/// in parallel; a hubauth-local lock keeps the clock-skew cases from stomping
/// each other without coupling to the crate-wide `test_lock` (only hubauth
/// mutates this global, so no cross-module serialization is needed).
#[cfg(test)]
pub(crate) mod test_lock {
    use std::sync::Mutex;

    pub(crate) static LOCK: Mutex<()> = Mutex::new(());

    /// Lock ignoring poisoning so one failing case does not cascade.
    pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
}
