//! Error type for `pkg/evaluation`. Go wraps with `fmt.Errorf("...: %w")` and
//! tests match sentinels with `errors.Is`; [`Error::Context`] keeps the Go
//! message text and [`Error::is`] walks the chain.

use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Go `ErrNoBaselineEvals`.
    #[error("baseline contains no evaluations")]
    NoBaselineEvals,
    /// Go `ErrNoCurrentEvals`.
    #[error("run produced no evaluations to compare")]
    NoCurrentEvals,
    /// Go `ErrNothingComparable`.
    #[error("baseline and run share no metric or evaluation to compare")]
    NothingComparable,
    /// Go `context.Canceled`.
    #[error("context canceled")]
    Canceled,
    /// Go `context.DeadlineExceeded`.
    #[error("context deadline exceeded")]
    DeadlineExceeded,
    /// Go `fmt.Errorf("<msg>: %w", source)`.
    #[error("{msg}: {source}")]
    Context {
        msg: String,
        #[source]
        source: Box<Error>,
    },
    /// Go `fmt.Errorf("%w: <detail>", source)`.
    #[error("{source}: {detail}")]
    Detail {
        #[source]
        source: Box<Error>,
        detail: String,
    },
    /// A Go format string with `%w` in the middle: `text` is the full message.
    #[error("{text}")]
    Annotated {
        text: String,
        #[source]
        source: Box<Error>,
    },
    /// Go `errors.Join`.
    #[error("{}", join(.0))]
    Joined(Vec<Error>),
    #[error("{0}")]
    Msg(String),
    /// A result shared between deduplicated callers (Go `singleflight`).
    #[error(transparent)]
    Shared(Arc<Error>),
    #[error(transparent)]
    Core(#[from] ruagent_core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

fn join(errs: &[Error]) -> String {
    errs.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }

    /// Go `fmt.Errorf("<msg>: %w", self)`.
    pub fn wrap(self, msg: impl Into<String>) -> Self {
        Error::Context {
            msg: msg.into(),
            source: Box::new(self),
        }
    }

    /// Go `errors.Is`: true when `pred` holds for this error or any wrapped one.
    pub fn is(&self, pred: &dyn Fn(&Error) -> bool) -> bool {
        if pred(self) {
            return true;
        }
        match self {
            Error::Context { source, .. }
            | Error::Detail { source, .. }
            | Error::Annotated { source, .. } => source.is(pred),
            Error::Joined(errs) => errs.iter().any(|e| e.is(pred)),
            Error::Shared(e) => e.is(pred),
            _ => false,
        }
    }

    pub fn is_canceled(&self) -> bool {
        self.is(&|e| {
            matches!(
                e,
                Error::Canceled | Error::Core(ruagent_core::Error::Cancelled)
            )
        })
    }
}

/// Go `errors.Join`: `None` when there is nothing to join.
pub(crate) fn join_errors(errs: Vec<Error>) -> Option<Error> {
    (!errs.is_empty()).then_some(Error::Joined(errs))
}
