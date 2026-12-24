//! Port of `pkg/tools/handler_scope.go`; elicitation types live in
//! `ruagent_core::elicitation` and are re-exported here.

use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::Result;

pub use ruagent_core::elicitation::*;

/// Go `HandlerScope`: host callbacks bound to one runtime request.
#[derive(Clone, Default)]
pub struct HandlerScope {
    pub elicitation: Option<ElicitationHandler>,
    pub oauth_success: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Clone, Copy)]
struct WithoutHandlerScope(bool);

pub fn with_handler_scope(ctx: &Context, scope: HandlerScope) -> Context {
    ctx.with_value(WithoutHandlerScope(false)).with_value(scope)
}

pub fn without_handler_scope(ctx: &Context) -> Context {
    ctx.with_value(WithoutHandlerScope(true))
}

pub fn handler_scope_from(ctx: &Context) -> Option<HandlerScope> {
    if ctx.value::<WithoutHandlerScope>().is_some_and(|w| w.0) {
        return None;
    }
    ctx.value::<HandlerScope>().cloned()
}

pub fn has_handler_scope(ctx: &Context) -> bool {
    handler_scope_from(ctx).is_some()
}

pub async fn scoped_elicitation_handler(
    ctx: &Context,
    req: ElicitParams,
) -> Result<ElicitationResult> {
    match handler_scope_from(ctx).and_then(|s| s.elicitation) {
        Some(h) => h(ctx.clone(), req).await,
        None => Err(anyhow::anyhow!("no request-scoped elicitation handler configured").into()),
    }
}

pub fn notify_scoped_oauth_success(ctx: &Context) {
    if let Some(cb) = handler_scope_from(ctx).and_then(|s| s.oauth_success) {
        cb();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn owner(name: &'static str) -> ElicitationHandler {
        Arc::new(move |_, _| {
            Box::pin(async move {
                let mut content = BTreeMap::new();
                content.insert("owner".to_string(), serde_json::json!(name));
                Ok(ElicitationResult {
                    action: ElicitationAction::Accept,
                    content,
                })
            })
        })
    }

    #[tokio::test]
    async fn handler_scope_routes_callbacks_by_context() {
        let bg = Context::background();
        let a = with_handler_scope(
            &bg,
            HandlerScope {
                elicitation: Some(owner("a")),
                ..Default::default()
            },
        );
        let b = with_handler_scope(
            &bg,
            HandlerScope {
                elicitation: Some(owner("b")),
                ..Default::default()
            },
        );
        let ra = scoped_elicitation_handler(&a, ElicitParams::default())
            .await
            .unwrap();
        let rb = scoped_elicitation_handler(&b, ElicitParams::default())
            .await
            .unwrap();
        assert_eq!(ra.content["owner"], "a");
        assert_eq!(rb.content["owner"], "b");
    }

    #[tokio::test]
    async fn without_handler_scope_prevents_misrouting() {
        let ctx = with_handler_scope(
            &Context::background(),
            HandlerScope {
                elicitation: Some(owner("a")),
                ..Default::default()
            },
        );
        let err = scoped_elicitation_handler(&without_handler_scope(&ctx), ElicitParams::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no request-scoped"));
        // Re-scoping after an explicit opt-out routes again.
        let again = with_handler_scope(&without_handler_scope(&ctx), HandlerScope::default());
        assert!(has_handler_scope(&again));
    }

    #[test]
    fn oauth_success_notified_only_when_scoped() {
        let hit = Arc::new(AtomicBool::new(false));
        let h = hit.clone();
        let ctx = with_handler_scope(
            &Context::background(),
            HandlerScope {
                oauth_success: Some(Arc::new(move || h.store(true, Ordering::SeqCst))),
                ..Default::default()
            },
        );
        notify_scoped_oauth_success(&without_handler_scope(&ctx));
        assert!(!hit.load(Ordering::SeqCst));
        notify_scoped_oauth_success(&ctx);
        assert!(hit.load(Ordering::SeqCst));
    }
}
