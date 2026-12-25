//! Port of `pkg/server/eventlog.go`: a session's events with monotonic
//! sequence numbers, a bounded replay buffer and live fan-out.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use ruagent_core::Context;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tokio::sync::mpsc;

/// How many recent events a log keeps for replay.
pub const DEFAULT_EVENT_LOG_CAPACITY: usize = 1024;

/// What a subscriber receives. `Gap` (Go `gapEvent`) is a per-connection
/// control marker with sequence 0; `SessionExited` is the terminal,
/// sequenced event appended by [`EventLog::close`].
#[derive(Debug, Clone, PartialEq)]
pub enum LogItem<T> {
    Event(T),
    Gap,
    SessionExited { reason: String },
}

impl<T: Serialize> Serialize for LogItem<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            LogItem::Event(e) => e.serialize(s),
            LogItem::Gap => {
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("type", "gap")?;
                m.end()
            }
            LogItem::SessionExited { reason } => {
                let mut m = s.serialize_map(None)?;
                m.serialize_entry("type", "session_exited")?;
                if !reason.is_empty() {
                    m.serialize_entry("reason", reason)?;
                }
                m.end()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqEvent<T> {
    pub seq: u64,
    pub event: LogItem<T>,
}

struct Inner<T> {
    seq: u64,
    buf: VecDeque<SeqEvent<T>>,
    listeners: HashMap<u64, mpsc::Sender<SeqEvent<T>>>,
    next_listener: u64,
    closed: bool,
}

/// Go `eventLog`: one per attached session; one pump appends, any number of
/// SSE clients stream.
pub struct EventLog<T> {
    capacity: usize,
    inner: Mutex<Inner<T>>,
}

impl<T: Clone + Send + 'static> EventLog<T> {
    pub fn new(capacity: usize) -> Self {
        Self::new_at(capacity, 0)
    }

    /// Go `newEventLogAt`: a reattached session continues the previous
    /// log's numbering so resume cursors stay valid.
    pub fn new_at(capacity: usize, start_seq: u64) -> Self {
        let capacity = if capacity == 0 { DEFAULT_EVENT_LOG_CAPACITY } else { capacity };
        Self {
            capacity,
            inner: Mutex::new(Inner {
                seq: start_seq,
                buf: VecDeque::new(),
                listeners: HashMap::new(),
                next_listener: 0,
                closed: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<T>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records the event and delivers it live. A listener whose buffer is
    /// full is dropped: the pump never blocks on a slow client, which then
    /// reconnects and replays.
    pub fn append(&self, event: T) {
        let mut g = self.lock();
        if g.closed {
            return;
        }
        self.append_locked(&mut g, LogItem::Event(event));
    }

    fn append_locked(&self, g: &mut Inner<T>, item: LogItem<T>) {
        g.seq += 1;
        let ev = SeqEvent { seq: g.seq, event: item };
        g.buf.push_back(ev.clone());
        while g.buf.len() > self.capacity {
            g.buf.pop_front();
        }
        g.listeners.retain(|_, tx| tx.try_send(ev.clone()).is_ok());
    }

    /// Appends the terminal `session_exited` event and disconnects every
    /// listener. Idempotent; buffered events stay replayable.
    pub fn close(&self, reason: &str) {
        let mut g = self.lock();
        if g.closed {
            return;
        }
        self.append_locked(
            &mut g,
            LogItem::SessionExited {
                reason: reason.to_string(),
            },
        );
        g.closed = true;
        g.listeners.clear();
    }

    /// Sequence number of the most recent event (0 if none).
    pub fn last_seq(&self) -> u64 {
        self.lock().seq
    }

    #[cfg(test)]
    pub(crate) fn listener_count(&self) -> usize {
        self.lock().listeners.len()
    }

    /// Delivers events until `ctx` is cancelled or the log closes. With
    /// `since`, only newer buffered events are replayed, preceded by a gap
    /// marker when the resume point was evicted or belongs to another log.
    /// Backlog snapshot and listener registration share one lock, so every
    /// event is seen exactly once.
    pub async fn stream(&self, ctx: &Context, since: Option<u64>, mut send: impl FnMut(SeqEvent<T>)) {
        let (last_seq, backlog, rx, id) = {
            let mut g = self.lock();
            let backlog = Self::backlog(&g, since);
            if g.closed {
                (g.seq, backlog, None, 0)
            } else {
                let (tx, rx) = mpsc::channel(self.capacity);
                let id = g.next_listener;
                g.next_listener += 1;
                g.listeners.insert(id, tx);
                (g.seq, backlog, Some(rx), id)
            }
        };
        let _guard = ListenerGuard { log: self, id, active: rx.is_some() };
        if !Self::replay(ctx, since, last_seq, backlog, &mut send) {
            return;
        }
        let Some(mut rx) = rx else { return };
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                ev = rx.recv() => match ev {
                    Some(ev) => send(ev),
                    None => return,
                },
            }
        }
    }

    fn backlog(g: &Inner<T>, since: Option<u64>) -> Vec<SeqEvent<T>> {
        g.buf
            .iter()
            .filter(|e| since.map_or(true, |s| e.seq > s))
            .cloned()
            .collect()
    }

    fn replay(ctx: &Context, since: Option<u64>, last_seq: u64, backlog: Vec<SeqEvent<T>>, send: &mut impl FnMut(SeqEvent<T>)) -> bool {
        if let Some(s) = since {
            if gapped(s, last_seq, &backlog) {
                if ctx.is_cancelled() {
                    return false;
                }
                send(SeqEvent { seq: 0, event: LogItem::Gap });
            }
        }
        for ev in backlog {
            if ctx.is_cancelled() {
                return false;
            }
            send(ev);
        }
        true
    }
}

struct ListenerGuard<'a, T> {
    log: &'a EventLog<T>,
    id: u64,
    active: bool,
}

impl<T> Drop for ListenerGuard<'_, T> {
    fn drop(&mut self) {
        if self.active {
            self.log
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .listeners
                .remove(&self.id);
        }
    }
}

/// Go `gapped`: a cursor above everything this log produced belongs to
/// another log; otherwise a gap means `since + 1` was evicted.
fn gapped<T>(since: u64, last_seq: u64, backlog: &[SeqEvent<T>]) -> bool {
    if since > last_seq {
        return true;
    }
    backlog.first().is_some_and(|e| e.seq > since + 1)
}

#[cfg(test)]
mod tests;
