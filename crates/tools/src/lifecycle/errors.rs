//! Port of `pkg/tools/lifecycle/errors.go`.
//!
//! Go classifies failures with sentinel errors and `errors.Is` over a wrap
//! chain. Rust has no such chain on arbitrary errors, so [`Error`] is a small
//! cloneable chain type: a node is a sentinel, a message, a sentinel wrapping
//! a cause (Go `fmt.Errorf("%w: %w", sentinel, err)`), or a foreign
//! `std::error::Error`. [`Error::is`] walks the chain like `errors.Is`.

use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;

/// Go sentinels from `errors.go`, plus `Canceled`/`DeadlineExceeded` standing
/// in for `context.Canceled`/`context.DeadlineExceeded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sentinel {
    Transport,
    ServerUnavailable,
    ServerCrashed,
    CrashLooping,
    InitTimeout,
    InitNotification,
    CapabilityMissing,
    AuthRequired,
    SessionMissing,
    NotStarted,
    Canceled,
    DeadlineExceeded,
}

impl Sentinel {
    pub fn message(self) -> &'static str {
        match self {
            Sentinel::Transport => "transport failure",
            Sentinel::ServerUnavailable => "server unavailable",
            Sentinel::ServerCrashed => "server crashed",
            Sentinel::CrashLooping => "server crash-looping",
            Sentinel::InitTimeout => "initialize timed out",
            Sentinel::InitNotification => "failed to send initialized notification",
            Sentinel::CapabilityMissing => "capability not supported",
            Sentinel::AuthRequired => "authentication required",
            Sentinel::SessionMissing => "session missing",
            Sentinel::NotStarted => "toolset not started",
            Sentinel::Canceled => "context canceled",
            Sentinel::DeadlineExceeded => "context deadline exceeded",
        }
    }
}

#[derive(Debug)]
enum Node {
    Sentinel(Sentinel),
    Wrap(Sentinel, Error),
    Message(String, Option<Error>),
    Foreign(Box<dyn StdError + Send + Sync>),
}

/// Cloneable error chain; see the module docs.
#[derive(Clone)]
pub struct Error(Arc<Node>);

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn sentinel(s: Sentinel) -> Self {
        Self(Arc::new(Node::Sentinel(s)))
    }

    /// `errors.New(msg)`.
    pub fn msg(msg: impl Into<String>) -> Self {
        Self(Arc::new(Node::Message(msg.into(), None)))
    }

    /// `fmt.Errorf("<msg>: %w", cause)`.
    pub fn context(msg: impl Into<String>, cause: Error) -> Self {
        Self(Arc::new(Node::Message(msg.into(), Some(cause))))
    }

    /// `fmt.Errorf("%w: %w", sentinel, cause)`.
    pub fn wrap(sentinel: Sentinel, cause: Error) -> Self {
        Self(Arc::new(Node::Wrap(sentinel, cause)))
    }

    /// Wraps any foreign error; its source chain is still searched by
    /// [`Error::find`] and [`Error::io_kind`].
    pub fn foreign(e: impl StdError + Send + Sync + 'static) -> Self {
        Self(Arc::new(Node::Foreign(Box::new(e))))
    }

    pub fn canceled() -> Self {
        Self::sentinel(Sentinel::Canceled)
    }

    /// `errors.Is(err, sentinel)`.
    pub fn is(&self, s: Sentinel) -> bool {
        match &*self.0 {
            Node::Sentinel(x) => *x == s,
            Node::Wrap(x, cause) => *x == s || cause.is(s),
            Node::Message(_, Some(cause)) => cause.is(s),
            Node::Message(_, None) | Node::Foreign(_) => false,
        }
    }

    /// `errors.Is(err, target)` for identity of a specific error value.
    pub fn is_same(&self, target: &Error) -> bool {
        if Arc::ptr_eq(&self.0, &target.0) {
            return true;
        }
        match &*self.0 {
            Node::Wrap(_, cause) | Node::Message(_, Some(cause)) => cause.is_same(target),
            _ => false,
        }
    }

    /// `errors.As`: first foreign error (or source thereof) of type `T`.
    pub fn find<T: StdError + 'static>(&self) -> Option<&T> {
        match &*self.0 {
            Node::Wrap(_, cause) | Node::Message(_, Some(cause)) => cause.find(),
            Node::Foreign(e) => {
                let mut cur: Option<&(dyn StdError + 'static)> = Some(e.as_ref());
                while let Some(err) = cur {
                    if let Some(t) = err.downcast_ref::<T>() {
                        return Some(t);
                    }
                    cur = err.source();
                }
                None
            }
            _ => None,
        }
    }

    /// Kind of the first `std::io::Error` in the chain.
    pub fn io_kind(&self) -> Option<std::io::ErrorKind> {
        self.find::<std::io::Error>().map(|e| e.kind())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &*self.0 {
            Node::Sentinel(s) => f.write_str(s.message()),
            Node::Wrap(s, cause) => write!(f, "{}: {cause}", s.message()),
            Node::Message(m, None) => f.write_str(m),
            Node::Message(m, Some(cause)) => write!(f, "{m}: {cause}"),
            Node::Foreign(e) => write!(f, "{e}"),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lifecycle::Error({self})")
    }
}

impl StdError for Error {}

impl From<Sentinel> for Error {
    fn from(s: Sentinel) -> Self {
        Self::sentinel(s)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::foreign(e)
    }
}

impl From<Error> for ruagent_core::Error {
    fn from(e: Error) -> Self {
        if e.is(Sentinel::Canceled) {
            return ruagent_core::Error::Cancelled;
        }
        ruagent_core::Error::Other(anyhow::Error::new(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Sentinel; 9] = [
        Sentinel::Transport,
        Sentinel::ServerUnavailable,
        Sentinel::ServerCrashed,
        Sentinel::InitTimeout,
        Sentinel::InitNotification,
        Sentinel::CapabilityMissing,
        Sentinel::AuthRequired,
        Sentinel::SessionMissing,
        Sentinel::NotStarted,
    ];

    #[test]
    fn errors_are_distinct() {
        for (i, a) in ALL.iter().enumerate() {
            for (j, b) in ALL.iter().enumerate() {
                if i != j {
                    assert!(!Error::from(*a).is(*b), "{a:?} must not be {b:?}");
                }
            }
        }
    }

    #[test]
    fn errors_wrap_works() {
        let wrapped = Error::context("connect", Sentinel::Transport.into());
        assert!(wrapped.is(Sentinel::Transport));
        assert!(!wrapped.is(Sentinel::AuthRequired));
        assert_eq!(wrapped.to_string(), "connect: transport failure");
    }

    #[test]
    fn find_walks_foreign_sources() {
        let e = Error::context(
            "x",
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "bp").into(),
        );
        assert_eq!(e.io_kind(), Some(std::io::ErrorKind::BrokenPipe));
        assert!(Error::msg("plain").io_kind().is_none());
    }

    #[test]
    fn is_same_follows_chain() {
        let inner = Error::msg("inner");
        let outer = Error::wrap(Sentinel::AuthRequired, inner.clone());
        assert!(outer.is_same(&inner));
        assert!(!outer.is_same(&Error::msg("inner")));
    }

    #[test]
    fn converts_to_core_error() {
        let c: ruagent_core::Error = Error::canceled().into();
        assert!(matches!(c, ruagent_core::Error::Cancelled));
    }
}
