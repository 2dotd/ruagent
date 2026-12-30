//! Hub authentication primitives — ports `docker-agent/pkg/hubauth`.
//!
//! Slice 1 (self-contained, no network): clock-skew correction (`clock.go`),
//! unverified JWT expiry inspection (`expiry.go`), token identity
//! (`identity.go`), credential helpers (`credentials.go`).
//!
//! Slice 2a (exchange half, no `Token()` orchestration yet): the shared
//! on-disk token cache (`cache.go`), the Hub token exchange + validation
//! (`exchange.go`), and the Docker CLI credential lookup
//! (`dockerConfigCredentials`). `token.go`'s singleflight `Token()`/
//! `Invalidate()` orchestration is slice 2b.
//!
//! Go sources: `pkg/hubauth/{clock,expiry,identity,credentials,cache,exchange}.go`.

pub mod cache;
pub mod clock;
pub mod credentials;
pub mod exchange;
pub mod expiry;
pub mod identity;
pub mod token;

/// Fake-hub test harness, ported from `helpers_test.go` (slice 2b).
#[cfg(test)]
pub(crate) mod test_helpers;

// Go's exported API (expiry.go: ExpiryLeeway/Expiry/Expiring/ExpiringAt;
// identity.go: Identity/IdentityFromToken; exchange.go: Staging).
pub use exchange::staging;
pub use expiry::{expiring, expiring_at, expiry, EXPIRY_LEEWAY};
pub use identity::{identity_from_token, Identity};

/// Classification of a hubauth failure, mirroring Go's sentinel errors
/// (`errRejected`, `errTransient`, `errNoCredentials`) so callers can branch on
/// the kind without matching on message text. The message carries Go's wording
/// for logs and the deferred `ErrorContains` assertions.
#[derive(Debug, Clone, thiserror::Error)]
pub enum HubError {
    /// Docker refused the stored access token (revoked, or never had access):
    /// retrying won't help until the user signs in again.
    #[error(
        "the stored access token was refused, sign in again with `docker login` (HTTP {status})"
    )]
    Rejected { status: u16 },
    /// A server-side failure worth retrying (429 / 5xx), carrying the HTTP status.
    #[error("temporary failure: exchanging access token: HTTP {status}")]
    Transient { status: u16 },
    /// A network/transport failure worth retrying (timeout, DNS, connection).
    #[error("temporary failure: exchanging access token: {cause}")]
    TransientCause { cause: String },
    /// The credential store holds no access token we can exchange.
    #[error("no Docker access token in the credential store")]
    NoCredentials,
    /// The credential store failed to read. Go wraps this as
    /// `fmt.Errorf("%w: %w", errNoCredentials, err)`, so the cause rides along
    /// for logs and the `ErrorContains` assertions.
    #[error("no Docker access token in the credential store: {cause}")]
    NoCredentialsCause { cause: String },
    /// Anything else (an unusable exchange result, a disabled exchange, ...).
    #[error("{0}")]
    Other(String),
}

impl HubError {
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            HubError::Transient { .. } | HubError::TransientCause { .. }
        )
    }
    pub fn is_rejected(&self) -> bool {
        matches!(self, HubError::Rejected { .. })
    }
    pub fn is_no_credentials(&self) -> bool {
        matches!(
            self,
            HubError::NoCredentials | HubError::NoCredentialsCause { .. }
        )
    }

    pub(crate) fn rejected(status: u16) -> Self {
        HubError::Rejected { status }
    }
    pub(crate) fn transient(status: u16) -> Self {
        HubError::Transient { status }
    }
    pub(crate) fn transient_cause(cause: impl Into<String>) -> Self {
        HubError::TransientCause {
            cause: cause.into(),
        }
    }
    pub(crate) fn no_credentials() -> Self {
        HubError::NoCredentials
    }
    pub(crate) fn no_credentials_cause(cause: impl Into<String>) -> Self {
        HubError::NoCredentialsCause {
            cause: cause.into(),
        }
    }
    pub(crate) fn other(msg: impl Into<String>) -> Self {
        HubError::Other(msg.into())
    }
}

/// Serializes tests that mutate hubauth process-global state: the clock skew
/// ([`clock::CLOCK_SKEW_NANOS`]), the environment (`DOCKER_AGENT_HUB_LOGIN_URL`,
/// `DOCKER_AGENT_NO_TOKEN_EXCHANGE`), the shared cache directory
/// (`ruagent_support::paths`), and the exchange/credential seams. Rust runs
/// tests in parallel; this hubauth-local lock keeps those cases from stomping
/// each other without coupling to the crate-wide `test_lock` (only hubauth
/// mutates these globals, so no cross-module serialization is needed). Guards
/// save and restore each global around the case (RAII / explicit) so a failure
/// in one case does not leak state into the next.
#[cfg(test)]
pub(crate) mod test_lock {
    use std::sync::Mutex;

    pub(crate) static LOCK: Mutex<()> = Mutex::new(());

    /// Lock ignoring poisoning so one failing case does not cascade.
    pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
}
