//! Port of `pkg/rag/types` (Usage, Event, EventForwarder/EventSubscriber).
//! `Document` already lives in `ruagent_core::provider` and is re-exported.
//! These types stay here until the coordinator moves them to core.

use std::sync::Arc;

pub use ruagent_core::provider::Document;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Usage {
    pub total_tokens: i64,
    pub cost: f64,
    pub model_id: String,
}

impl Usage {
    /// Go `Usage.Add`: model IDs are joined with ",".
    pub fn add(&mut self, other: &Usage) {
        self.total_tokens += other.total_tokens;
        self.cost += other.cost;
        if self.model_id.is_empty() {
            self.model_id = other.model_id.clone();
        } else if !other.model_id.is_empty() && self.model_id != other.model_id {
            self.model_id = format!("{},{}", self.model_id, other.model_id);
        }
    }
}

/// Go `EventTye` (string enum; the watcher also emits ad-hoc values such as
/// `"indexing_completed"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventType(pub &'static str);

impl EventType {
    pub const INDEXING_STARTED: EventType = EventType("indexing_started");
    pub const INDEXING_PROGRESS: EventType = EventType("indexing_progress");
    pub const INDEXING_COMPLETE: EventType = EventType("indexing_complete");
    pub const USAGE: EventType = EventType("usage");
    pub const ERROR: EventType = EventType("error");

    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

impl Default for EventType {
    fn default() -> Self {
        EventType("")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub current: usize,
    pub total: usize,
}

/// Go `types.Event`.
#[derive(Debug, Clone, Default)]
pub struct Event {
    pub r#type: EventType,
    pub strategy_name: String,
    pub message: String,
    pub progress: Option<Progress>,
    pub error: Option<Arc<anyhow::Error>>,
    pub total_tokens: i64,
    pub cost: f64,
}

impl Event {
    pub fn new(t: EventType) -> Self {
        Self {
            r#type: t,
            ..Default::default()
        }
    }
}

pub type EventCallback = Arc<dyn Fn(&Event) + Send + Sync>;

pub type Unsubscribe = ruagent_tools::capabilities::Unsubscribe;

/// Go `EventForwarder`.
pub trait EventForwarder: Send + Sync {
    fn name(&self) -> String;
    /// Replaces the single legacy callback; `None` clears it.
    fn set_event_callback(&self, callback: Option<EventCallback>);
}

/// Go `EventSubscriber`.
pub trait EventSubscriber: Send + Sync {
    fn name(&self) -> String;
    fn subscribe_events(&self, callback: EventCallback) -> Unsubscribe;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(t: i64, c: f64, m: &str) -> Usage {
        Usage {
            total_tokens: t,
            cost: c,
            model_id: m.into(),
        }
    }

    // types_test.go: TestUsage_Add (table)
    #[test]
    fn usage_add() {
        let cases = [
            ("Both empty", u(0, 0.0, ""), u(0, 0.0, ""), u(0, 0.0, "")),
            ("Base empty", u(0, 0.0, ""), u(10, 0.5, "model-a"), u(10, 0.5, "model-a")),
            ("Other empty", u(5, 0.2, "model-a"), u(0, 0.0, ""), u(5, 0.2, "model-a")),
            ("Same model ID", u(5, 0.2, "model-a"), u(10, 0.5, "model-a"), u(15, 0.7, "model-a")),
            (
                "Different model IDs",
                u(5, 0.2, "model-a"),
                u(10, 0.5, "model-b"),
                u(15, 0.7, "model-a,model-b"),
            ),
            (
                "Multiple concatenations",
                u(5, 0.2, "model-a,model-b"),
                u(10, 0.5, "model-c"),
                u(15, 0.7, "model-a,model-b,model-c"),
            ),
        ];
        for (name, mut base, other, want) in cases {
            base.add(&other);
            assert_eq!(base.total_tokens, want.total_tokens, "{name}");
            assert_eq!(base.cost, want.cost, "{name}");
            assert_eq!(base.model_id, want.model_id, "{name}");
        }
    }
}
