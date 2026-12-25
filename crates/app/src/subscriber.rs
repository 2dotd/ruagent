//! Port of docker-agent `pkg/app/subscriber.go` (reliable event queue +
//! subscriber configuration) and the best-effort bounded buffer that
//! `app.go`'s fan-out delivers to (`startFanOut`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ruagent_runtime::runtime::Event;
use tokio_util::sync::CancellationToken;

/// Go `subscriberBufferSize`.
pub const SUBSCRIBER_BUFFER_SIZE: usize = 1024;

/// Poll interval for cancellation-aware waits (Go `select`s on channels;
/// std condvar/channels cannot, see ledger DEVIATIONS).
pub const TICK: Duration = Duration::from_millis(5);

/// Go mapper shape (`prepare`): maps an event before queueing, or skips
/// delivery entirely on `None`.
pub type EventMapper = Arc<dyn Fn(Event) -> Option<Event> + Send + Sync>;
/// Go `prepareGeneration` shape: maps an event and stamps the producer
/// generation.
pub type EventGenerationMapper = Arc<dyn Fn(Event, u64) -> Option<Event> + Send + Sync>;
/// Go `registered` signal hook.
pub type RegisteredHook = Arc<dyn Fn() + Send + Sync>;

/// Go `eventSubscriber`: buffers reliable deliveries independently of slow
/// consumers. Best-effort subscribers keep their bounded buffer and overflow
/// policy.
pub struct EventSubscriber {
    /// Best-effort bounded buffer (Go `ch chan tea.Msg`).
    pub best_effort: Option<Arc<BestEffortBuffer>>,
    /// Reliable unbounded queue (Go `queue *eventQueue`).
    pub queue: Option<Arc<EventQueue>>,
    /// Go `prepare`: stamps routing metadata before an event is queued. The
    /// mapper runs on the fan-out thread and must not block; `None` delivery
    /// skips it. Only reliable subscribers receive mapped content (Go sends
    /// the original `msg` on the best-effort channel — kept 1:1).
    pub prepare: Option<EventMapper>,
    /// Go `registered`: signals after registration, before any events are
    /// delivered.
    pub registered: Option<RegisteredHook>,
    /// Go `prepareGeneration`: preserves producer identity through routing
    /// queues.
    pub prepare_generation: Option<EventGenerationMapper>,
}

/// Go `SubscribeOption` family for [`crate::app::App::subscribe_reliable`].
#[derive(Default)]
pub struct SubscribeOptions {
    pub prepare: Option<EventMapper>,
    pub prepare_generation: Option<EventGenerationMapper>,
    pub registered: Option<RegisteredHook>,
}

impl SubscribeOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `WithEventMapper`.
    pub fn with_event_mapper(
        mut self,
        mapper: impl Fn(Event) -> Option<Event> + Send + Sync + 'static,
    ) -> Self {
        self.prepare = Some(Arc::new(mapper));
        self
    }

    /// Go `WithGenerationEventMapper`.
    pub fn with_generation_event_mapper(
        mut self,
        mapper: impl Fn(Event, u64) -> Option<Event> + Send + Sync + 'static,
    ) -> Self {
        self.prepare_generation = Some(Arc::new(mapper));
        self
    }

    /// Go `WithSubscriptionReady`.
    pub fn with_subscription_ready(mut self, ready: impl Fn() + Send + Sync + 'static) -> Self {
        self.registered = Some(Arc::new(ready));
        self
    }
}

/// Go `queuedEvent`.
#[derive(Debug)]
struct QueuedEvent {
    generation: u64,
    event: Event,
}

/// Go `eventQueue`: unbounded FIFO that buffers reliable deliveries
/// independently of slow consumers, with generation-based retirement.
pub struct EventQueue {
    mu: Mutex<VecDeque<QueuedEvent>>,
    cv: Condvar,
    closed: AtomicBool,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self {
            mu: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
        }
    }
}

impl EventQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
        })
    }

    /// Go `pushGeneration`: dropped once the queue is closed.
    pub fn push(&self, event: Event, generation: u64) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut q = self.mu.lock().unwrap();
        q.push_back(QueuedEvent { generation, event });
        self.cv.notify_one();
    }

    /// Number of buffered events (Go `len(q.pending)`).
    pub fn pending_len(&self) -> usize {
        self.mu.lock().unwrap().len()
    }

    /// Go `next(ctx, done)`: blocks until an event is available or either
    /// done token fires; `None` means the subscription is over.
    pub fn next(&self, dones: &[&CancellationToken]) -> Option<Event> {
        let mut q = self.mu.lock().unwrap();
        loop {
            if self.closed.load(Ordering::SeqCst) || dones.iter().any(|d| d.is_cancelled()) {
                return None;
            }
            if let Some(item) = q.pop_front() {
                return Some(item.event);
            }
            q = self.cv.wait_timeout(q, TICK).expect("condvar wait poisoned").0;
        }
    }

    /// Go `retire`: discards deliveries belonging to a replaced generation
    /// (events stamped with `generation >= keep` survive).
    pub fn retire(&self, keep: u64) {
        let mut q = self.mu.lock().unwrap();
        q.retain(|item| item.generation >= keep);
    }

    /// Go `close`.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.mu.lock().unwrap().clear();
        self.cv.notify_all();
    }
}

/// Best-effort bounded FIFO mirroring Go's `chan tea.Msg` with the fan-out's
/// overflow policy: non-boundary events are dropped on overflow, turn
/// boundary events evict the oldest pending delivery instead.
pub struct BestEffortBuffer {
    mu: Mutex<VecDeque<Event>>,
    cv: Condvar,
    capacity: usize,
}

impl BestEffortBuffer {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            capacity,
        })
    }

    /// Fan-out delivery. Returns whether the event was buffered (false =
    /// dropped on overflow, Go's `slog.Warn` path).
    pub fn deliver(&self, event: Event, turn_boundary: bool) -> bool {
        let mut q = self.mu.lock().unwrap();
        if q.len() >= self.capacity {
            if !turn_boundary {
                tracing::warn!("app: subscriber buffer full, dropping event");
                return false;
            }
            // Evict the oldest pending message, then buffer the boundary
            // event (Go: drain one slot, retry once).
            q.pop_front();
        }
        q.push_back(event);
        self.cv.notify_one();
        true
    }

    pub fn len(&self) -> usize {
        self.mu.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Test seam for the `fanout_test.go` ports: pending deliveries in FIFO
    /// order (Go reads the subscriber channel directly).
    pub fn snapshot(&self) -> Vec<Event> {
        self.mu.lock().unwrap().iter().cloned().collect()
    }

    /// Blocks until an event is available or one of `dones` fires; `None`
    /// means the subscriber should stop.
    pub fn recv(&self, dones: &[&CancellationToken]) -> Option<Event> {
        let mut q = self.mu.lock().unwrap();
        loop {
            if dones.iter().any(|d| d.is_cancelled()) {
                return None;
            }
            if let Some(event) = q.pop_front() {
                return Some(event);
            }
            q = self.cv.wait_timeout(q, TICK).expect("condvar wait poisoned").0;
        }
    }
}

/// Shared, cloneable handle to the app's subscriber registry so background
/// threads (fan-out, subscription cleanup) can add/remove without an `App`
/// reference. Removal compares by pointer identity, like Go's `s == sub`.
#[derive(Default)]
pub struct SubscriberRegistry {
    inner: Mutex<Vec<Arc<EventSubscriber>>>,
}

impl SubscriberRegistry {
    pub fn add(&self, sub: Arc<EventSubscriber>) {
        self.inner.lock().unwrap().push(sub);
    }

    pub fn remove(&self, sub: &Arc<EventSubscriber>) {
        let mut subs = self.inner.lock().unwrap();
        if let Some(pos) = subs.iter().position(|s| Arc::ptr_eq(s, sub)) {
            subs.remove(pos);
        }
    }

    pub fn snapshot(&self) -> Vec<Arc<EventSubscriber>> {
        self.inner.lock().unwrap().clone()
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Waits until any of `dones` fires or `finished` is set, polling at
/// [`TICK`] (Go's cleanup `select` in `SubscribeReliable`).
// Consumed by `app.rs`'s reliable-subscribe cleanup once the App type lands.
#[allow(dead_code)]
pub(crate) fn wait_for_shutdown(
    dones: &[CancellationToken],
    finished: &AtomicBool,
) {
    loop {
        if finished.load(Ordering::SeqCst) || dones.iter().any(|d| d.is_cancelled()) {
            return;
        }
        std::thread::sleep(TICK);
    }
}

/// Convenience: a generation counter handle shared with fan-out threads.
// Consumed by `app.rs`'s fan-out generation filter once the App type lands.
#[allow(dead_code)]
pub(crate) type GenerationCell = Arc<AtomicU64>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_push_next_retire_close() {
        let q = EventQueue::new();
        let done = CancellationToken::new();
        q.push(Event::stream_started("s", "root"), 1);
        q.push(Event::stream_started("s", "root"), 0);
        assert_eq!(q.pending_len(), 2);
        // retire(1) keeps generation >= 1.
        q.retire(1);
        assert_eq!(q.pending_len(), 1);
        let ev = q.next(&[&done]).expect("event");
        assert_eq!(ev.kind(), "stream_started");
        assert_eq!(q.pending_len(), 0);

        q.close();
        q.push(Event::warning("late", "root"), 9);
        assert_eq!(q.pending_len(), 0, "closed queue drops pushes");
        assert!(q.next(&[&done]).is_none());
    }

    #[test]
    fn queue_next_returns_on_done() {
        let q = EventQueue::new();
        let done = CancellationToken::new();
        let d2 = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            d2.cancel();
        });
        assert!(q.next(&[&done]).is_none());
    }

    #[test]
    fn best_effort_buffer_drops_then_evicts() {
        let buf = BestEffortBuffer::new(1);
        let done = CancellationToken::new();
        // Capacity 1: first fills, second droppable event is dropped.
        assert!(buf.deliver(Event::warning("filler", "root"), false));
        assert!(!buf.deliver(Event::warning("dropped", "root"), false));
        assert_eq!(buf.len(), 1);
        // A turn-boundary event evicts the oldest pending delivery.
        assert!(buf.deliver(Event::stream_stopped("s", "root", "normal", None), true));
        assert_eq!(buf.len(), 1);
        let ev = buf.recv(&[&done]).expect("event");
        assert_eq!(ev.kind(), "stream_stopped");
    }

    /// Go `TestEventQueueWakeupAndDrain` (`subscriber_test.go`): the consumer
    /// wakes on every push and drains the backlog in order; the done token
    /// releases a blocked `next`.
    #[test]
    fn queue_wakeup_and_drain() {
        let queue = EventQueue::new();
        let done = CancellationToken::new();
        let (tx, rx) = std::sync::mpsc::channel::<Event>();
        let worker_queue = Arc::clone(&queue);
        let worker_done = done.clone();
        let worker = std::thread::spawn(move || {
            while let Some(event) = worker_queue.next(&[&worker_done]) {
                tx.send(event).expect("test receiver alive");
            }
        });
        for i in 0..10u64 {
            queue.push(Event::warning(&format!("msg-{i}"), "root"), i);
            match rx
                .recv_timeout(Duration::from_secs(5))
                .expect("push must wake the consumer")
            {
                Event::Warning { message, .. } => assert_eq!(message, format!("msg-{i}")),
                other => panic!("unexpected event kind: {}", other.kind()),
            }
            assert_eq!(queue.pending_len(), 0, "draining must release the backlog storage");
        }
        done.cancel();
        worker.join().unwrap();
    }
}