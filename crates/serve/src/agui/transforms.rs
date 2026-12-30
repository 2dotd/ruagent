//! Seam for the Go runtime's message transforms (`pkg/runtime/transforms.go`):
//! the in-process-only handler that rewrites the chat messages just before
//! they go to the model.
//!
//! The Rust runtime has not ported the transform chain yet — see the
//! deviation note in `crates/runtime/src/runtime/fallback.rs` — so agui
//! defines the seam here: the context, state and approval modules build
//! their transforms against this trait, and the server registers them with
//! the runtime's counterpart of Go's `WithMessageTransform` once the chain
//! is ported.
//!
//! Go's [`MessageTransform`] takes a `context.Context` only for cancellation
//! (the approval gate waits for a resume or a cancel); the seam takes a
//! [`CancellationToken`] instead. Go's signature returns an error the runtime
//! logs and falls through on; the encoding here cannot fail, but the trait
//! keeps the `Result` so the ported chain's contract stays the same.
//!
//! The trait is object-safe (async_trait boxes the future) so a transform
//! passes around as `Arc<dyn MessageTransform>`, as Go passes
//! `runtime.MessageTransform`.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use tokio_util::sync::CancellationToken;

/// The subset of Go `hooks.Input` the agui transforms read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TransformInput {
    pub session_id: String,
    /// Go `hooks.Input.Compaction`: marks the prompt of a provider-native
    /// compaction; transforms skip it, its summary is stored.
    pub compaction: bool,
}

/// Go `runtime.MessageTransform` (pkg/runtime/transforms.go).
#[async_trait]
pub trait MessageTransform: Send + Sync {
    /// Returns the (possibly rewritten) message slice. An error falls through
    /// to the previous slice, as the runtime does with a transform that
    /// fails; it must never break the run loop.
    async fn transform(
        &self,
        input: &TransformInput,
        cancel: &CancellationToken,
        msgs: Vec<Message>,
    ) -> anyhow::Result<Vec<Message>>;
}

/// A transform the server hands to the runtime, as Go hands a
/// `runtime.MessageTransform` to `WithMessageTransform`.
pub type SharedTransform = Arc<dyn MessageTransform>;

/// Registers `transform` with the runtime's synchronous chain (Go
/// `runtime.WithMessageTransform`). Go transforms block their goroutine; on a
/// multi-thread runtime this blocks in place the same way. A current-thread
/// runtime cannot block on work its own thread must do (the pause gate is
/// released by the stream task), so there a transform that is not ready at
/// once leaves the messages as they are.
pub fn into_runtime(
    transform: SharedTransform,
) -> ruagent_runtime::runtime::transforms::MessageTransform {
    use futures::FutureExt;
    Arc::new(move |ctx, input, msgs| {
        let input = TransformInput {
            session_id: input.session_id.clone(),
            compaction: input.compaction,
        };
        let fallback = msgs.clone();
        let cancel = ctx.cancel.clone();
        let fut = transform.transform(&input, &cancel, msgs);
        let result = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| handle.block_on(fut))
            }
            Ok(_) => match fut.now_or_never() {
                Some(result) => result,
                None => return Ok(fallback),
            },
            Err(_) => futures::executor::block_on(fut),
        };
        // The runtime logs a failing transform and goes on without it.
        result.map_err(ruagent_core::Error::Other)
    })
}
