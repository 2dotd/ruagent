//! Rust ports of the Go `pkg/chatserver/*_test.go` suites.
//!
//! Test files mirror the Go test file names 1:1. Because they live inside
//! the `chatserver` module tree they can reach `pub(crate)` seams (fake
//! clocks, pool internals) the same way Go tests reach unexported fields
//! of the same package.
//!
//! Slice status (see `docs/port/serve-chatserver.md` for the full matrix):
//! - `server_test` — type-level cases only; agent/router/SSE cases pending.
//! - `conversation_lock_test`, `conversations_test`,
//!   `conversations_eviction_test` — complete for this slice.
//! - `agent_test`, `handlers_test`, `lifecycle_test`, `cancellation_test`,
//!   `conversations_transaction_test`, `runtime_pool_test`, `openapi_test`,
//!   `routing_test`, `startup_test` — pending later slices.

mod agent_test;
mod cancellation_test;
mod conversation_lock_test;
mod conversations_eviction_test;
mod conversations_test;
mod conversations_transaction_test;
mod handlers_test;
mod helpers;
mod lifecycle_test;
mod openapi_test;
mod runtime_pool_test;
mod server_test;
mod stubs;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::RwLock;
use std::time::{Duration, SystemTime};

use ruagent_core::chat::Message as ChatMessage;
use ruagent_runtime::session::{Message as SessionMessage, Session, SharedSession};

use crate::chatserver::conversations::unix_secs;

/// Go `session.New()` wrapped in the store's [`SharedSession`] shape.
pub(crate) fn new_shared_session() -> SharedSession {
    Arc::new(RwLock::new(Session::new()))
}

/// Go `session.UserMessage(content)`.
pub(crate) fn user_msg(content: &str) -> SessionMessage {
    SessionMessage {
        message: ChatMessage::user(content),
        ..Default::default()
    }
}

/// Go tests assign `c.now = func() time.Time { return now }` with a mutable
/// captured clock; the Rust equivalent is an atomic cell read through the
/// store's [`with_clock`](crate::chatserver::conversations::ConversationStore::with_clock)
/// seam. Returns the store plus the clock cell so tests can advance time.
pub(crate) fn store_with_fake_clock(
    max_entries: usize,
    ttl: Duration,
    start_unix_secs: i64,
) -> (
    crate::chatserver::conversations::ConversationStore,
    Arc<AtomicU64>,
) {
    let cell = Arc::new(AtomicU64::new(start_unix_secs as u64));
    let clock = {
        let cell = Arc::clone(&cell);
        move || unix_secs(cell.load(Ordering::SeqCst) as i64)
    };
    let store = crate::chatserver::conversations::ConversationStore::new(max_entries, ttl)
        .with_clock(clock);
    (store, cell)
}

/// Advance a fake clock cell.
pub(crate) fn advance(cell: &AtomicU64, secs: u64) {
    cell.fetch_add(secs, Ordering::SeqCst);
}

/// Read a fake clock cell as a [`SystemTime`] (test assertions).
#[allow(dead_code)]
pub(crate) fn now_of(cell: &AtomicU64) -> SystemTime {
    unix_secs(cell.load(Ordering::SeqCst) as i64)
}
