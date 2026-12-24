//! Port of `pkg/tools/mcp/cancellable_parent.go`.
//!
//! The connector detaches its context so the connection outlives the request
//! that started it, but flows waiting on the user (OAuth, elicitation) still
//! need the caller's cancellation. The caller's context rides along as a value
//! on the detached one so those flows can opt in.

use ruagent_core::Context;

#[derive(Clone)]
struct CancellableParent(Context);

/// Attaches `parent` to `ctx`.
pub fn with_cancellable_parent(ctx: &Context, parent: &Context) -> Context {
    ctx.with_value(CancellableParent(parent.clone()))
}

/// The parent attached by [`with_cancellable_parent`]; `None` means no
/// user-cancellation signal is available on this path.
pub fn cancellable_parent_from_context(ctx: &Context) -> Option<Context> {
    ctx.value::<CancellableParent>().map(|p| p.0.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let parent = Context::background().child();
        let detached = with_cancellable_parent(&parent.without_cancel(), &parent);
        let got = cancellable_parent_from_context(&detached).expect("parent attached");
        parent.cancel.cancel();
        assert!(
            got.is_cancelled(),
            "returned parent must observe the original cancellation"
        );
    }

    #[test]
    fn absent_returns_none() {
        assert!(cancellable_parent_from_context(&Context::background()).is_none());
    }

    #[test]
    fn detached_ctx_stays_independent() {
        let parent = Context::background().child();
        let detached = with_cancellable_parent(&parent.without_cancel(), &parent);
        parent.cancel.cancel();
        assert!(
            !detached.is_cancelled(),
            "detached ctx must not inherit the parent's cancellation"
        );
        assert!(cancellable_parent_from_context(&detached)
            .unwrap()
            .is_cancelled());
    }

    // Go `NilParentIsNoOp` has no Rust equivalent (no nil Context); the
    // closest case is re-attaching, which must shadow the earlier parent.
    #[test]
    fn reattach_shadows_previous_parent() {
        let first = Context::background().child();
        let second = Context::background().child();
        let ctx = with_cancellable_parent(
            &with_cancellable_parent(&Context::background(), &first),
            &second,
        );
        second.cancel.cancel();
        assert!(cancellable_parent_from_context(&ctx)
            .unwrap()
            .is_cancelled());
        assert!(!first.is_cancelled());
    }
}
