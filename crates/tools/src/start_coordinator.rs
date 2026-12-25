//! Port of `pkg/tools/start_coordinator.go`.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_core::Error;
use tokio::sync::oneshot;

use crate::errors::{is_canceled, is_deadline_exceeded};
use crate::interactive::is_authorization_required;
use crate::start_errors::is_partial_start;
use crate::startable::StartableToolSet;

/// Go `StartOutcomeKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcomeKind {
    Ready,
    InFlight,
    TimedOut,
    Canceled,
    AuthorizationRequired,
    Failed,
    Partial,
}

/// Go `StartOutcome`.
pub struct StartOutcome {
    pub tool_set: Arc<StartableToolSet>,
    pub kind: StartOutcomeKind,
    pub err: Option<Error>,
    pub report_failure: bool,
    pub report_recovery: bool,
}

/// Go `StartToolSets`: starts concurrently; receivers keep configuration order.
pub fn start_tool_sets(
    ctx: &Context,
    toolsets: &[Arc<StartableToolSet>],
    timeout: Duration,
) -> Vec<oneshot::Receiver<StartOutcome>> {
    toolsets
        .iter()
        .map(|ts| {
            let (tx, rx) = oneshot::channel();
            let (ctx, ts) = (ctx.clone(), ts.clone());
            tokio::spawn(async move {
                let res = ts.try_start_with_timeout(&ctx, timeout).await;
                let _ = tx.send(classify_start_outcome(&ctx, ts, res).await);
            });
            rx
        })
        .collect()
}

async fn classify_start_outcome(
    ctx: &Context,
    ts: Arc<StartableToolSet>,
    res: ruagent_core::Result<bool>,
) -> StartOutcome {
    let (mut kind, mut report_failure, mut report_recovery) = (StartOutcomeKind::Failed, false, false);
    let err = match res {
        Ok(true) => {
            kind = StartOutcomeKind::Ready;
            None
        }
        Ok(false) => {
            kind = StartOutcomeKind::InFlight;
            None
        }
        Err(e) => {
            if is_deadline_exceeded(&e) {
                kind = StartOutcomeKind::TimedOut;
            } else if is_canceled(&e) {
                kind = StartOutcomeKind::Canceled;
            } else if is_authorization_required(&e) {
                kind = StartOutcomeKind::AuthorizationRequired;
                report_recovery = ts.should_report_recovery_failure().await;
            } else if is_partial_start(&e) {
                kind = StartOutcomeKind::Partial;
                report_failure = ts.should_report_failure().await;
            } else {
                report_failure = ts.should_report_failure().await;
            }
            Some(e)
        }
    };
    if ctx.is_cancelled() && matches!(kind, StartOutcomeKind::TimedOut | StartOutcomeKind::Canceled) {
        kind = StartOutcomeKind::Canceled;
    }
    StartOutcome {
        tool_set: ts,
        kind,
        err,
        report_failure,
        report_recovery,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::Startable;
    use crate::errors::find;
    use async_trait::async_trait;
    use ruagent_core::tools::{Tool, ToolSet};
    use ruagent_core::Result;
    use std::any::{Any, TypeId};

    #[derive(Debug, thiserror::Error)]
    #[error("unavailable")]
    struct Unavailable;

    struct Coordinated(bool);
    #[async_trait]
    impl ToolSet for Coordinated {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(vec![])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            crate::provide_caps!(self, cap, dyn Startable)
        }
    }
    #[async_trait]
    impl Startable for Coordinated {
        async fn start(&self, _: &Context) -> Result<()> {
            if self.0 {
                Err(anyhow::Error::new(Unavailable).into())
            } else {
                Ok(())
            }
        }
        async fn stop(&self, _: &Context) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn start_tool_sets_classifies_and_preserves_order() {
        let first = StartableToolSet::new(Arc::new(Coordinated(false)), Default::default());
        let second = StartableToolSet::new(Arc::new(Coordinated(true)), Default::default());
        let mut rx = start_tool_sets(&Context::background(), &[first, second], Duration::from_secs(1));
        let b = rx.pop().unwrap().await.unwrap();
        let a = rx.pop().unwrap().await.unwrap();
        assert_eq!(a.kind, StartOutcomeKind::Ready);
        assert_eq!(b.kind, StartOutcomeKind::Failed);
        assert!(find::<Unavailable>(b.err.as_ref().unwrap()).is_some());
        assert!(b.report_failure);
    }

    #[tokio::test(start_paused = true)]
    async fn timed_out_vs_canceled() {
        struct Wedged;
        #[async_trait]
        impl ToolSet for Wedged {
            async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
                Ok(vec![])
            }
            fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
                crate::provide_caps!(self, cap, dyn Startable)
            }
        }
        #[async_trait]
        impl Startable for Wedged {
            async fn start(&self, _: &Context) -> Result<()> {
                std::future::pending().await
            }
            async fn stop(&self, _: &Context) -> Result<()> {
                Ok(())
            }
        }
        let ts = StartableToolSet::new(Arc::new(Wedged), Default::default());
        let rx = start_tool_sets(&Context::background(), std::slice::from_ref(&ts), Duration::from_secs(1));
        let mut rx = rx;
        assert_eq!(rx.pop().unwrap().await.unwrap().kind, StartOutcomeKind::TimedOut);

        let ctx = Context::background();
        ctx.cancel.cancel();
        let mut rx = start_tool_sets(&ctx, &[ts], Duration::from_secs(1));
        assert_eq!(rx.pop().unwrap().await.unwrap().kind, StartOutcomeKind::Canceled);
    }
}
