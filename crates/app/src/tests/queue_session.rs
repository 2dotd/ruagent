//! Ports of docker-agent `pkg/app/queue_session_test.go`
//! (`TestQueueMessageUsesSessionSnapshot`, `TestQueueMessageRejectsCancelledSubmission`).
//! Ledger: `docs/port/app.md`.
//!
//! Go's `queueSessionRuntime` (mockRuntime + `submitted` capture for
//! Steer/FollowUp) collapses into the shared `MockRuntime`'s `queue_capture`
//! builder (ledger DEVIATIONS).
//!
//! Both cases are ported (2026-12-26): the attachment surface landed —
//! `tui::messages::Attachment` (PENDING #6) + the queue-method
//! `attachments` parameters + `Session::attached_files_snapshot`
//! (PENDING #5).

use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::Error;
use ruagent_runtime::runtime::Runtime;
use ruagent_tui::messages::Attachment;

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
        let result = if follow {
            app.queue_follow_up_message_for_session(&cancel_ctx, &sess, "cancelled", &[])
        } else {
            app.queue_steering_message_for_session(&cancel_ctx, &sess, "cancelled", &[])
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

/// Go `TestQueueMessageUsesSessionSnapshot`: the attachment resolves against
/// the *original* session snapshot after `ReplaceSession` — the path lands on
/// the original session only, and the runtime receives exactly the returned
/// entry (non-empty ID + MultiContent). For both queue kinds (steer and
/// follow-up subtests).
#[test]
fn queue_message_uses_session_snapshot() {
    // Go: for _, follow := range []bool{false, true} { t.Run(...) }
    for follow in [false, true] {
        let name = if follow { "follow-up" } else { "steer" };
        let ctx = Context::background();
        let (mock, submitted) = MockRuntime::queue_capture();
        let runtime: Arc<dyn Runtime> = Arc::new(mock);
        // Go: original := session.New(); a := New(t.Context(), rt, original)
        let original = test_session();
        let app = App::new(&ctx, runtime, Arc::clone(&original), Vec::<Opt>::new());
        // Go: replacement := session.New(); a.ReplaceSession(t.Context(), replacement)
        // (Rust: replace_session takes the SharedSession by value — the Arc
        // clone below keeps the same session readable for the assertions.)
        let replacement = test_session();
        app.replace_session(&ctx, Arc::clone(&replacement));
        // Go: file := filepath.Join(t.TempDir(), "note.txt")
        //     require.NoError(t, os.WriteFile(file, []byte("original attachment"), 0o600))
        let dir = tempfile::tempdir().expect("temp dir");
        let note = dir.path().join("note.txt");
        std::fs::write(&note, "original attachment").expect("write note.txt");
        let note = note.to_str().expect("temp path is UTF-8").to_string();
        // Go: submitted, err := enqueue(t.Context(), original, "hello",
        //     []messages.Attachment{{FilePath: file}})
        let attachment = Attachment {
            file_path: note.clone(),
            ..Default::default()
        };
        let result = if follow {
            app.queue_follow_up_message_for_session(&ctx, &original, "hello", &[attachment])
        } else {
            app.queue_steering_message_for_session(&ctx, &original, "hello", &[attachment])
        };
        let entry = result.unwrap_or_else(|_| panic!("{name}: enqueue must succeed"));
        // Go: assert.Equal(t, []string{file}, original.AttachedFilesSnapshot())
        assert_eq!(
            original
                .read()
                .expect("session lock poisoned")
                .attached_files_snapshot(),
            vec![note.as_str()],
            "{name}: the attachment must land on the original session"
        );
        // Go: assert.Empty(t, replacement.AttachedFilesSnapshot())
        assert!(
            replacement
                .read()
                .expect("session lock poisoned")
                .attached_files_snapshot()
                .is_empty(),
            "{name}: the replacement session must stay empty"
        );
        // Go: require.Len(t, rt.submitted, 1); assert.Equal(t, submitted, rt.submitted[0])
        let captured = submitted.lock().expect("queue capture lock poisoned");
        assert_eq!(
            captured.len(),
            1,
            "{name}: the runtime must see exactly one message"
        );
        assert_eq!(
            captured[0], entry,
            "{name}: the runtime must receive the returned entry"
        );
        // Go: assert.NotEmpty(t, submitted.ID); assert.NotEmpty(t, submitted.MultiContent)
        assert!(
            !entry.id.is_empty(),
            "{name}: the queue entry ID must be non-empty"
        );
        assert!(
            !entry.multi_content.is_empty(),
            "{name}: the queue entry MultiContent must be non-empty"
        );
    }
}
