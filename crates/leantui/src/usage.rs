//! Port of `docker-agent/pkg/leantui/usage.go`.

use ruagent_runtime::runtime::event::Usage;

use crate::leantui::Model;
use crate::ui::status::StatusModel;
use crate::ui::usage::{UsageSnapshot, UsageTracker};

impl Model {
    #[allow(dead_code)]
    pub(crate) fn track_stream_started(&mut self, session_id: &str) {
        track_stream_started(&mut self.ev.usage, &mut self.ev.status, session_id);
    }

    #[allow(dead_code)]
    pub(crate) fn track_stream_stopped(&mut self) {
        track_stream_stopped(&mut self.ev.usage, &mut self.ev.status);
    }

    #[allow(dead_code)]
    pub(crate) fn set_token_usage(&mut self, session_id: &str, usage: Option<&Usage>) {
        set_token_usage(&mut self.ev.usage, &mut self.ev.status, session_id, usage);
    }

    #[allow(dead_code)]
    pub(crate) fn apply_usage_snapshot(&mut self) {
        apply_usage_snapshot(&self.ev.usage, &mut self.ev.status);
    }
}

/// Records a newly-started stream and refreshes the footer (`trackStreamStarted`).
pub fn track_stream_started(tracker: &mut UsageTracker, status: &mut StatusModel, session_id: &str) {
    tracker.stream_started(session_id);
    apply_usage_snapshot(tracker, status);
}

/// Records a finished stream and refreshes the footer (`trackStreamStopped`).
pub fn track_stream_stopped(tracker: &mut UsageTracker, status: &mut StatusModel) {
    tracker.stream_stopped();
    apply_usage_snapshot(tracker, status);
}

/// Applies token usage from a runtime event to the tracker and status footer (`setTokenUsage`).
pub fn set_token_usage(
    tracker: &mut UsageTracker,
    status: &mut StatusModel,
    session_id: &str,
    usage: Option<&Usage>,
) {
    let Some(usage) = usage else {
        return;
    };

    let snapshot = UsageSnapshot {
        context_length: usage.context_length,
        context_limit: usage.context_limit,
        tokens: usage.input_tokens + usage.output_tokens,
        cost: usage.cost,
        compaction_threshold: usage.compaction_threshold,
    };
    if session_id.is_empty() {
        // Once session-scoped usage exists, it is authoritative for the chat
        // footer. Empty-session usage comes from side work such as RAG indexing.
        if tracker.is_empty() {
            apply_status_usage(status, snapshot, usage.cost, true);
        }
        return;
    }
    tracker.record(session_id, snapshot);
    apply_usage_snapshot(tracker, status);
}

/// Pushes the tracker's derived footer usage onto the status line:
/// the active session's context window plus the run's total cost (`applyUsageSnapshot`).
pub fn apply_usage_snapshot(tracker: &UsageTracker, status: &mut StatusModel) {
    if tracker.is_empty() {
        return;
    }

    let total_cost = tracker.total_cost();
    let (usage, ok) = tracker.active();
    if ok {
        apply_status_usage(status, usage, total_cost, true);
        return;
    }

    status.cost = total_cost;
    status.cost_known = true;
}

/// Copies a usage snapshot and cost onto `StatusModel` (`applyStatusUsage`).
pub fn apply_status_usage(
    status: &mut StatusModel,
    usage: UsageSnapshot,
    cost: f64,
    cost_known: bool,
) {
    status.context_length = usage.context_length;
    status.context_limit = usage.context_limit;
    status.compaction_threshold = usage.compaction_threshold;
    status.tokens = usage.tokens;
    status.cost = cost;
    status.cost_known = cost_known;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_session_usage_applies_only_when_tracker_empty() {
        let mut tracker = UsageTracker::new();
        let mut status = StatusModel::default();

        let side_usage = Usage {
            input_tokens: 100,
            output_tokens: 50,
            context_length: 150,
            context_limit: 1000,
            cost: 0.01,
            compaction_threshold: 0.8,
            ..Default::default()
        };
        set_token_usage(&mut tracker, &mut status, "", Some(&side_usage));
        assert_eq!(status.tokens, 150);
        assert!(status.cost_known);
        assert!((status.cost - 0.01).abs() < f64::EPSILON);

        let root_usage = Usage {
            input_tokens: 200,
            output_tokens: 100,
            context_length: 300,
            context_limit: 2000,
            cost: 0.05,
            compaction_threshold: 0.7,
            ..Default::default()
        };
        track_stream_started(&mut tracker, &mut status, "root");
        set_token_usage(&mut tracker, &mut status, "root", Some(&root_usage));
        assert_eq!(status.tokens, 300);

        // Subsequent empty-session usage must not clobber session-scoped usage.
        set_token_usage(&mut tracker, &mut status, "", Some(&side_usage));
        assert_eq!(status.tokens, 300);
        assert!((status.cost - 0.05).abs() < f64::EPSILON);

        track_stream_stopped(&mut tracker, &mut status);
        assert_eq!(status.tokens, 300);
    }

    #[test]
    fn nil_usage_is_ignored() {
        let mut tracker = UsageTracker::new();
        let mut status = StatusModel::default();
        set_token_usage(&mut tracker, &mut status, "root", None);
        assert!(!status.cost_known);
        assert_eq!(status.tokens, 0);
    }
}
