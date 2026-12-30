//! Port of docker-agent `pkg/runtime/message_queue.go`.

use std::sync::{Arc, Mutex};

use ruagent_core::Context;
use ruagent_core::chat::MessagePart;

/// Go `QueuedMessage`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueuedMessage {
    pub id: String,
    pub content: String,
    pub multi_content: Vec<MessagePart>,
    pub recall: bool,
}

/// Go `runtime.RecallHandler`: delivers a tool-produced recall through an
/// embedder-owned wake-up path; the bool reports whether the handler took
/// it. Go's handler is a plain func type; the server crate's seam carries a
/// future-returning variant of its own until this surface stabilises.
pub type RecallHandler = Arc<dyn Fn(Context, QueuedMessage) -> bool + Send + Sync>;

/// Go `recallKey`: the context marker telling a tool-produced recall from a
/// user-typed turn.
#[derive(Debug, Clone, Copy)]
struct RecallKey(bool);

/// Go `runtime.WithRecall`: marks (or unmarks) ctx as carrying a
/// tool-produced recall. Like Go, an unchanged flag returns ctx as-is.
pub fn with_recall(ctx: &Context, recall: bool) -> Context {
    if is_recall(ctx) == recall {
        return ctx.clone();
    }
    ctx.with_value(RecallKey(recall))
}

/// Go `runtime.IsRecall`: reports whether ctx carries a tool-produced recall.
pub fn is_recall(ctx: &Context) -> bool {
    ctx.value::<RecallKey>().is_some_and(|k| k.0)
}

/// Go `MessageQueue`. Must be safe for concurrent use and never block.
pub trait MessageQueue: Send + Sync {
    /// False when the queue is full or `ctx` is cancelled.
    fn enqueue(&self, ctx: &Context, msg: QueuedMessage) -> bool;
    fn dequeue(&self, ctx: &Context) -> Option<QueuedMessage>;
    fn drain(&self, ctx: &Context) -> Vec<QueuedMessage>;
    /// Go `cancelableMessageQueue.Cancel`.
    fn cancel(&self, _id: &str) -> bool {
        false
    }
    /// `(depth, capacity)`; `None` when the queue does not report it.
    fn status(&self) -> Option<(usize, usize)> {
        None
    }
}

pub const DEFAULT_STEER_QUEUE_CAPACITY: usize = 5;
pub const DEFAULT_FOLLOW_UP_QUEUE_CAPACITY: usize = 20;

/// Go `inMemoryMessageQueue`: FIFO with a fixed capacity.
#[derive(Debug, Default)]
pub struct InMemoryMessageQueue {
    messages: Mutex<Vec<QueuedMessage>>,
    capacity: usize,
}

impl InMemoryMessageQueue {
    /// Go `NewInMemoryMessageQueue`.
    pub fn new(capacity: usize) -> Self {
        Self {
            messages: Mutex::new(Vec::new()),
            capacity,
        }
    }
}

impl MessageQueue for InMemoryMessageQueue {
    fn enqueue(&self, ctx: &Context, msg: QueuedMessage) -> bool {
        if ctx.is_cancelled() {
            return false;
        }
        let mut m = self.messages.lock().unwrap();
        if m.len() >= self.capacity {
            return false;
        }
        m.push(msg);
        true
    }
    fn dequeue(&self, _ctx: &Context) -> Option<QueuedMessage> {
        let mut m = self.messages.lock().unwrap();
        (!m.is_empty()).then(|| m.remove(0))
    }
    fn drain(&self, _ctx: &Context) -> Vec<QueuedMessage> {
        std::mem::take(&mut *self.messages.lock().unwrap())
    }
    fn cancel(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let mut m = self.messages.lock().unwrap();
        match m.iter().position(|x| x.id == id) {
            Some(i) => {
                m.remove(i);
                true
            }
            None => false,
        }
    }
    fn status(&self) -> Option<(usize, usize)> {
        Some((self.messages.lock().unwrap().len(), self.capacity))
    }
}

/// Go `QueueStatus`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueStatus {
    pub steer_depth: usize,
    pub steer_capacity: usize,
    pub followup_depth: usize,
    pub followup_capacity: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str) -> QueuedMessage {
        QueuedMessage {
            id: id.into(),
            content: id.into(),
            ..Default::default()
        }
    }

    // Go message_queue_test.go
    #[test]
    fn fifo_capacity_drain_cancel() {
        let ctx = Context::background();
        let q = InMemoryMessageQueue::new(2);
        assert!(q.enqueue(&ctx, msg("a")));
        assert!(q.enqueue(&ctx, msg("b")));
        assert!(!q.enqueue(&ctx, msg("c")), "full");
        assert_eq!(q.status(), Some((2, 2)));
        assert_eq!(q.dequeue(&ctx).unwrap().id, "a");
        assert!(q.cancel("b"));
        assert!(!q.cancel("b"));
        assert!(!q.cancel(""));
        assert!(q.dequeue(&ctx).is_none());
        q.enqueue(&ctx, msg("x"));
        assert_eq!(q.drain(&ctx).len(), 1);
        assert!(q.drain(&ctx).is_empty());
    }

    #[test]
    fn cancelled_context_rejects_enqueue() {
        let ctx = Context::background();
        ctx.cancel.cancel();
        assert!(!InMemoryMessageQueue::new(5).enqueue(&ctx, msg("a")));
    }
}
