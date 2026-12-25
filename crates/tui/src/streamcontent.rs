//! Port of docker-agent `pkg/tui/streamcontent` (`identity.go`,
//! `streams.go`): logical assistant-message boundaries.
//!
//! [`Tracker`] gives legacy events without message IDs a per-message
//! identity; [`Streams`] counts active streams per session so a session's
//! replies complete only when its last stream stops, even when nested
//! streams share the session.

use std::collections::HashMap;

/// `streamcontent.Identity`: the logical message a chunk belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub session_id: String,
    pub message_id: String,
}

/// `streamcontent.Tracker`. The zero value is ready to use (Go lazily
/// creates the map).
#[derive(Debug, Default)]
pub struct Tracker {
    sequence: u64,
    legacy: HashMap<String, String>,
}

impl Tracker {
    /// `Tracker.Resolve`: events with a message ID pass through; empty IDs
    /// get a stable per-session `legacy:<n>` identity.
    pub fn resolve(&mut self, session_id: &str, message_id: &str) -> Identity {
        let mut message_id = message_id.to_string();
        if message_id.is_empty() {
            if let Some(existing) = self.legacy.get(session_id) {
                message_id = existing.clone();
            } else {
                self.sequence += 1;
                message_id = format!("legacy:{}", self.sequence);
                self.legacy.insert(session_id.into(), message_id.clone());
            }
        }
        Identity {
            session_id: session_id.into(),
            message_id,
        }
    }

    /// `Tracker.Finish`: forgets the session's legacy identity so the next
    /// empty-ID event starts a fresh one.
    pub fn finish(&mut self, session_id: &str) {
        self.legacy.remove(session_id);
    }
}

/// `streamcontent.Streams`. The zero value is ready to use.
#[derive(Debug, Default)]
pub struct Streams {
    active: HashMap<String, usize>,
}

impl Streams {
    /// `Streams.Start`: one more active stream for the session.
    pub fn start(&mut self, session_id: &str) {
        *self.active.entry(session_id.into()).or_insert(0) += 1;
    }

    /// `Streams.Stop`: reports whether the session has no active stream
    /// left. Unknown sessions complete immediately (Go's map lookup yields
    /// 0).
    pub fn stop(&mut self, session_id: &str) -> bool {
        match self.active.get(session_id).copied() {
            Some(n) if n > 1 => {
                self.active.insert(session_id.into(), n - 1);
                false
            }
            _ => {
                self.active.remove(session_id);
                true
            }
        }
    }

    /// `Streams.Reset`: forgets every session.
    pub fn reset(&mut self) {
        self.active.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `TestStreamsCompleteOnlyWhenTheLastStreamStops`
    /// (streams_test.go), 1:1.
    #[test]
    fn streams_complete_only_when_the_last_stream_stops() {
        let mut streams = Streams::default();
        streams.start("root");
        streams.start("root");
        streams.start("child");
        assert!(
            !streams.stop("root"),
            "a nested stream sharing the session keeps it live"
        );
        assert!(streams.stop("child"));
        assert!(streams.stop("root"));
        assert!(
            streams.stop("unknown"),
            "a stray stop completes its session"
        );

        streams.start("root");
        streams.reset();
        assert!(streams.stop("root"));
    }

    /// Sessions are counted independently.
    #[test]
    fn streams_sessions_are_independent() {
        let mut streams = Streams::default();
        streams.start("a");
        streams.start("b");
        streams.start("b");
        assert!(!streams.stop("b"), "b still has one stream left");
        assert!(streams.stop("a"), "a completes on its own");
        assert!(streams.stop("b"), "b completes on its last stream");
        assert!(streams.stop("b"), "a stray stop completes");
    }

    /// `Tracker.Resolve` with an existing ID passes it through untouched.
    #[test]
    fn tracker_resolve_passthrough() {
        let mut tracker = Tracker::default();
        let id = tracker.resolve("s1", "msg-42");
        assert_eq!(id.session_id, "s1");
        assert_eq!(id.message_id, "msg-42");
        // Passthrough does not touch the legacy sequence.
        let legacy = tracker.resolve("s1", "");
        assert_eq!(legacy.message_id, "legacy:1");
    }

    /// Empty IDs get a stable per-session `legacy:<n>` identity; the
    /// sequence is global across sessions.
    #[test]
    fn tracker_resolve_assigns_stable_legacy_ids() {
        let mut tracker = Tracker::default();
        let a1 = tracker.resolve("a", "");
        assert_eq!(a1.message_id, "legacy:1");
        // Same session, same identity.
        assert_eq!(tracker.resolve("a", "").message_id, "legacy:1");
        // Another session gets the next sequence number.
        let b1 = tracker.resolve("b", "");
        assert_eq!(b1.message_id, "legacy:2");
        assert_eq!(tracker.resolve("b", "").message_id, "legacy:2");
    }

    /// `Tracker.Finish` clears the session's identity; the next empty-ID
    /// event starts a fresh one (sequence keeps counting up).
    #[test]
    fn tracker_finish_forgets_session() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.resolve("a", "").message_id, "legacy:1");
        tracker.finish("a");
        tracker.finish("never-seen"); // removing an unknown session is a no-op
        assert_eq!(tracker.resolve("a", "").message_id, "legacy:2");
    }
}
