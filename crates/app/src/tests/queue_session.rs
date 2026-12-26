//! Ports of docker-agent `pkg/app/queue_session_test.go`
//! (`TestQueueMessageUsesSessionSnapshot`, `TestQueueMessageRejectsCancelledSubmission`).
//! Ledger: `docs/port/app.md`.
//!
//! Go's `queueSessionRuntime` (mockRuntime + `submitted` capture for
//! Steer/FollowUp) collapses into the shared `MockRuntime`'s `queue_capture`
//! builder (ledger DEVIATIONS).
//!
//! BLOCKED: `TestQueueMessageUsesSessionSnapshot` needs the
//! `messages.Attachment` type (PENDING #6 — tui messages package, owned by
//! `glm-c1`) and `Session::attached_files_snapshot` (PENDING #5); the ported
//! queue surface carries no attachments parameter until then. When those
//! land, the case asserts: enqueue against the *replaced* (original) session
//! after `ReplaceSession` attaches the file to that snapshot only, the
//! runtime receives exactly the returned entry (non-empty ID + MultiContent).

use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::Error;
use ruagent_runtime::runtime::Runtime;

use crate::app::{App, Opt};
use crate::mock::MockRuntime;
use crate::tests::support::test_session;

/// Go `TestQueueMessageRejectsCancelledSubmission`: a cancelled ctx is
/// rejected before the runtime sees the message — for both queue kinds
/// (steer and follow-up subtests).
#[test]
fn queue_message_rejects_cancelled_submission() {
    // Go: for _, follow := range []bool{false, true} { t.Run(...) }
    for follow in [false, true] {
        let name = if follow { "follow-up" } else { "steer" };
        let ctx = Context::background();
        let (mock, submitted) = MockRuntime::queue_capture();
        let runtime: Arc<dyn Runtime> = Arc::new(mock);
        // Go: sess := session.New(); a := New(t.Context(), rt, sess)
        let sess = test_session();
        let app = App::new(&ctx, runtime, Arc::clone(&sess), Vec::<Opt>::new());
        // Go: ctx, cancel := context.WithCancel(t.Context()); cancel()
        let cancel_ctx = ctx.child();
        cancel_ctx.cancel.cancel();
        // Go: _, err := enqueue(ctx, sess, "cancelled", nil)
        // (the attachments argument is nil here — the only part of the Go
        // test that does not need PENDING #6).
        let result = if follow {
            app.queue_follow_up_message_for_session(&cancel_ctx, &sess, "cancelled")
        } else {
            app.queue_steering_message_for_session(&cancel_ctx, &sess, "cancelled")
        };
        // Go: require.ErrorIs(t, err, context.Canceled)
        let err = result.expect_err(&format!("{name}: a cancelled ctx must be rejected"));
        assert!(
            matches!(err, Error::Cancelled),
            "{name}: expected the cancellation error, got {err:?}"
        );
        // Go: assert.Empty(t, rt.submitted)
        assert!(
            submitted
                .lock()
                .expect("queue capture lock poisoned")
                .is_empty(),
            "{name}: the runtime must not see the cancelled message"
        );
    }
}
