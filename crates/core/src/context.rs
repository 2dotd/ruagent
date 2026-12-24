//! Port of Go `context.Context`: cancellation + typed request-scoped values.
//! Values are keyed by type (Go uses unexported key types for the same effect).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

type Values = Arc<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>;

#[derive(Clone, Default)]
pub struct Context {
    pub cancel: CancellationToken,
    values: Values,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("cancelled", &self.cancel.is_cancelled())
            .field("values", &self.values.len())
            .finish()
    }
}

impl Context {
    pub fn background() -> Self {
        Self::default()
    }

    /// Copy-on-write like `context.WithValue`; a later value of the same type shadows the earlier one.
    pub fn with_value<T: Any + Send + Sync>(&self, v: T) -> Self {
        let mut values = (*self.values).clone();
        values.insert(TypeId::of::<T>(), Arc::new(v));
        Self {
            cancel: self.cancel.clone(),
            values: Arc::new(values),
        }
    }

    pub fn value<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.values
            .get(&TypeId::of::<T>())
            .and_then(|v| v.downcast_ref::<T>())
    }

    /// `context.WithCancel`: cancelling the child never cancels the parent.
    pub fn child(&self) -> Self {
        Self {
            cancel: self.cancel.child_token(),
            values: self.values.clone(),
        }
    }

    /// `context.WithoutCancel`: keeps values, drops the parent's cancellation.
    pub fn without_cancel(&self) -> Self {
        Self {
            cancel: CancellationToken::new(),
            values: self.values.clone(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub async fn cancelled(&self) {
        self.cancel.cancelled().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct SessionId(String);
    #[derive(Debug, PartialEq)]
    struct WorkingDir(String);

    #[test]
    fn missing_value_is_none() {
        assert!(Context::background().value::<SessionId>().is_none());
    }

    #[test]
    fn values_are_typed_and_independent() {
        let ctx = Context::background()
            .with_value(SessionId("s1".into()))
            .with_value(WorkingDir("/tmp".into()));
        assert_eq!(ctx.value::<SessionId>(), Some(&SessionId("s1".into())));
        assert_eq!(ctx.value::<WorkingDir>(), Some(&WorkingDir("/tmp".into())));
    }

    #[test]
    fn with_value_does_not_mutate_parent_and_shadows() {
        let parent = Context::background().with_value(SessionId("a".into()));
        let child = parent.with_value(SessionId("b".into()));
        assert_eq!(parent.value::<SessionId>().unwrap().0, "a");
        assert_eq!(child.value::<SessionId>().unwrap().0, "b");
    }

    #[test]
    fn parent_cancel_propagates_to_child_not_reverse() {
        let parent = Context::background();
        let c1 = parent.child();
        c1.cancel.cancel();
        assert!(!parent.is_cancelled());
        let c2 = parent.child();
        parent.cancel.cancel();
        assert!(c2.is_cancelled());
    }

    #[test]
    fn without_cancel_keeps_values_ignores_parent_cancel() {
        let parent = Context::background().with_value(SessionId("x".into()));
        let detached = parent.without_cancel();
        parent.cancel.cancel();
        assert!(!detached.is_cancelled());
        assert_eq!(detached.value::<SessionId>().unwrap().0, "x");
    }

    #[tokio::test]
    async fn cancelled_future_resolves_after_cancel() {
        let ctx = Context::background();
        let c = ctx.clone();
        tokio::spawn(async move { c.cancel.cancel() });
        tokio::time::timeout(std::time::Duration::from_secs(1), ctx.cancelled())
            .await
            .unwrap();
    }
}
