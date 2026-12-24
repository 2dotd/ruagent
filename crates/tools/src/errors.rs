//! Go `errors.As` / `errors.Is` / `errors.Join` over `ruagent_core::Error`.
//!
//! `core::Error::Other` is `#[error(transparent)]` over `anyhow::Error`, whose
//! `source()` skips the root object, so the walk special-cases it and uses
//! `anyhow::Error::chain`. [`Joined`] mirrors `errors.Join`: the walk descends
//! into every cause, like Go's tree-walking `errors.As`.

use std::error::Error as StdError;

use ruagent_core::Error;

/// Go `errors.Join`: message is the causes' messages joined by newlines.
#[derive(Debug)]
pub struct Joined(pub Vec<Error>);

impl std::fmt::Display for Joined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl StdError for Joined {}

/// Go `errors.Join`; `None` when there is no cause (Go returns nil).
pub fn join(causes: impl IntoIterator<Item = Error>) -> Option<Joined> {
    let v: Vec<Error> = causes.into_iter().collect();
    (!v.is_empty()).then_some(Joined(v))
}

/// Go `errors.As`: first `E` in a depth-first walk of the error tree.
pub fn find<'a, E: StdError + 'static>(err: &'a (dyn StdError + 'static)) -> Option<&'a E> {
    let mut cur: Option<&'a (dyn StdError + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(hit) = e.downcast_ref::<E>() {
            return Some(hit);
        }
        if let Some(Error::Other(a)) = e.downcast_ref::<Error>() {
            for link in a.chain() {
                if let Some(hit) = find_one::<E>(link) {
                    return Some(hit);
                }
            }
            return None;
        }
        if let Some(j) = e.downcast_ref::<Joined>() {
            return j.0.iter().find_map(|c| find::<E>(c));
        }
        if let Some(hit) = find_custom::<E>(e) {
            return Some(hit);
        }
        cur = e.source();
    }
    None
}

// A single anyhow chain link may itself be a tree (Joined, core::Error).
fn find_one<'a, E: StdError + 'static>(e: &'a (dyn StdError + 'static)) -> Option<&'a E> {
    if let Some(hit) = e.downcast_ref::<E>() {
        return Some(hit);
    }
    if e.downcast_ref::<Joined>().is_some() || e.downcast_ref::<Error>().is_some() {
        return find::<E>(e);
    }
    find_custom::<E>(e)
}

/// Aggregate error types that hold a [`Joined`] (start errors) are walked through it.
fn find_custom<'a, E: StdError + 'static>(e: &'a (dyn StdError + 'static)) -> Option<&'a E> {
    use crate::start_errors::{PartialStartError, TotalStartError};
    if let Some(p) = e.downcast_ref::<PartialStartError>() {
        return p.err.as_ref().and_then(|j| find::<E>(j));
    }
    if let Some(t) = e.downcast_ref::<TotalStartError>() {
        return t.err.as_ref().and_then(|j| find::<E>(j));
    }
    None
}

/// Like [`find`] for a `core::Error` value.
pub fn find_in<E: StdError + 'static>(err: &Error) -> Option<&E> {
    find::<E>(err)
}

/// Go `errors.Is(err, ErrCancelled-ish)` for core sentinels compared by predicate.
pub fn any_core(err: &Error, pred: &dyn Fn(&Error) -> bool) -> bool {
    fn walk(e: &(dyn StdError + 'static), pred: &dyn Fn(&Error) -> bool) -> bool {
        if let Some(ce) = e.downcast_ref::<Error>() {
            if pred(ce) {
                return true;
            }
            if let Error::Other(a) = ce {
                return a.chain().skip(1).any(|l| walk(l, pred))
                    || a.downcast_ref::<Error>().is_some_and(pred);
            }
        }
        if let Some(j) = e.downcast_ref::<Joined>() {
            return j.0.iter().any(|c| walk(c, pred));
        }
        e.source().is_some_and(|s| walk(s, pred))
    }
    walk(err, pred)
}

/// A retained error handed out more than once (`core::Error` is not
/// `Clone`). The original stays reachable through [`find`] and [`any_core`].
#[derive(Debug, Clone)]
pub struct SharedError(pub std::sync::Arc<Error>);

impl std::fmt::Display for SharedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl StdError for SharedError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&*self.0)
    }
}

/// Wraps a retained error for another caller.
pub fn shared(e: &std::sync::Arc<Error>) -> Error {
    Error::Other(anyhow::Error::new(SharedError(e.clone())))
}

/// Go `context.DeadlineExceeded` (core `Context` carries no deadline).
pub fn deadline_exceeded() -> Error {
    crate::lifecycle::Error::sentinel(crate::lifecycle::Sentinel::DeadlineExceeded).into()
}

/// `errors.Is(err, context.DeadlineExceeded)`.
pub fn is_deadline_exceeded(err: &Error) -> bool {
    find::<crate::lifecycle::Error>(err)
        .is_some_and(|e| e.is(crate::lifecycle::Sentinel::DeadlineExceeded))
}

/// `errors.Is(err, context.Canceled)`.
pub fn is_canceled(err: &Error) -> bool {
    any_core(err, &|e| matches!(e, Error::Cancelled))
        || find::<crate::lifecycle::Error>(err)
            .is_some_and(|e| e.is(crate::lifecycle::Sentinel::Canceled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_error_keeps_cause_reachable() {
        let inner = std::sync::Arc::new(Error::from(anyhow::Error::new(Needle(7))));
        let e = shared(&inner);
        assert_eq!(e.to_string(), "needle 7");
        assert_eq!(find_in::<Needle>(&e).map(|n| n.0), Some(7));
        let c = shared(&std::sync::Arc::new(Error::Cancelled));
        assert!(is_canceled(&c));
        assert!(is_deadline_exceeded(&deadline_exceeded()));
        assert!(!is_deadline_exceeded(&c));
    }

    #[derive(Debug, thiserror::Error)]
    #[error("needle {0}")]
    struct Needle(u8);

    #[derive(Debug, thiserror::Error)]
    #[error("wrapper: {inner}")]
    struct Wrapper {
        #[source]
        inner: Needle,
    }

    #[test]
    fn finds_through_anyhow_context() {
        let e: Error = anyhow::Error::new(Needle(1)).context("starting").into();
        assert_eq!(find_in::<Needle>(&e).map(|n| n.0), Some(1));
    }

    #[test]
    fn finds_through_source_chain() {
        let e: Error = anyhow::Error::new(Wrapper { inner: Needle(2) }).into();
        assert_eq!(find_in::<Needle>(&e).map(|n| n.0), Some(2));
    }

    #[test]
    fn finds_inside_joined() {
        let j = join([Error::Cancelled, anyhow::Error::new(Needle(3)).into()]).unwrap();
        let e: Error = anyhow::Error::new(j).into();
        assert_eq!(find_in::<Needle>(&e).map(|n| n.0), Some(3));
        assert_eq!(e.to_string(), "cancelled\nneedle 3");
    }

    #[test]
    fn join_of_nothing_is_none() {
        assert!(join(Vec::<Error>::new()).is_none());
    }

    #[test]
    fn missing_is_none() {
        assert!(find_in::<Needle>(&Error::Cancelled).is_none());
    }

    #[test]
    fn any_core_sees_wrapped_sentinel() {
        let e: Error = anyhow::Error::new(Error::Cancelled).context("x").into();
        assert!(any_core(&e, &|e| matches!(e, Error::Cancelled)));
        assert!(!any_core(&e, &|e| matches!(e, Error::ConfirmationDenied)));
    }
}
