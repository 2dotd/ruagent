//! Port of docker-agent `pkg/runtime/toolexec/loop_detector.go`.

use std::collections::HashSet;

use ruagent_core::tools::ToolCall;
use serde::{Deserialize, Serialize};

/// Go `LoopState`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub consecutive: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Detects consecutive identical tool-call batches.
#[derive(Debug, Clone)]
pub struct LoopDetector {
    last_signature: String,
    consecutive: usize,
    threshold: usize,
    exempt_tools: HashSet<String>,
}

impl LoopDetector {
    /// Go `NewLoopDetector`: `exempt` tools never count toward a loop.
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(threshold: usize, exempt: I) -> Self {
        Self {
            last_signature: String::new(),
            consecutive: 0,
            threshold,
            exempt_tools: exempt.into_iter().map(Into::into).collect(),
        }
    }

    pub fn state(&self) -> LoopState {
        LoopState {
            signature: self.last_signature.clone(),
            consecutive: self.consecutive,
        }
    }

    pub fn restore(&mut self, s: &LoopState) {
        self.last_signature = s.signature.clone();
        self.consecutive = s.consecutive;
    }

    pub fn consecutive(&self) -> usize {
        self.consecutive
    }

    pub fn reset(&mut self) {
        self.last_signature.clear();
        self.consecutive = 0;
    }

    /// Exempt batches neither count nor reset, so a looping model cannot
    /// evade detection by interleaving a polling call.
    pub fn record(&mut self, calls: &[ToolCall], exempt_call_ids: &[String]) -> bool {
        if calls.is_empty() || self.is_exempt_batch(calls, exempt_call_ids) {
            return false;
        }
        let sig = call_signature(calls);
        if sig == self.last_signature {
            self.consecutive += 1;
        } else {
            self.last_signature = sig;
            self.consecutive = 1;
        }
        self.consecutive >= self.threshold
    }

    fn is_exempt_batch(&self, calls: &[ToolCall], ids: &[String]) -> bool {
        calls
            .iter()
            .all(|c| self.exempt_tools.contains(&c.function.name) || ids.contains(&c.id))
    }
}

fn call_signature(calls: &[ToolCall]) -> String {
    let mut b = String::new();
    for (i, c) in calls.iter().enumerate() {
        if i > 0 {
            b.push('\0');
        }
        b.push_str(&c.function.name);
        b.push('\0');
        b.push_str(&canonical_json(&c.function.arguments));
    }
    b
}

/// Re-serializes with sorted keys; invalid JSON is returned unchanged.
fn canonical_json(s: &str) -> String {
    fn sort(v: serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(m) => {
                let mut entries: Vec<_> = m.into_iter().collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                serde_json::Value::Object(entries.into_iter().map(|(k, v)| (k, sort(v))).collect())
            }
            serde_json::Value::Array(a) => {
                serde_json::Value::Array(a.into_iter().map(sort).collect())
            }
            other => other,
        }
    }
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v) => sort(v).to_string(),
        Err(_) => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tc(name: &str, args: &str) -> ToolCall {
        ToolCall::function("id", name, args)
    }

    // Go TestLoopDetector_* (loop_detector_test.go).
    #[test]
    fn triggers_at_threshold_and_resets_on_different_batch() {
        let mut d = LoopDetector::new(3, Vec::<String>::new());
        assert!(!d.record(&[tc("a", "{}")], &[]));
        assert!(!d.record(&[tc("a", "{}")], &[]));
        assert!(d.record(&[tc("a", "{}")], &[]));
        assert_eq!(d.consecutive(), 3);
        assert!(!d.record(&[tc("b", "{}")], &[]));
        assert_eq!(d.consecutive(), 1);
        d.reset();
        assert_eq!(d.consecutive(), 0);
        assert!(!d.record(&[], &[]), "empty batch is ignored");
    }

    #[test]
    fn key_order_is_canonicalized() {
        let mut d = LoopDetector::new(2, Vec::<String>::new());
        d.record(&[tc("a", r#"{"x":1,"y":{"b":2,"a":1}}"#)], &[]);
        assert!(d.record(&[tc("a", r#"{"y":{"a":1,"b":2},"x":1}"#)], &[]));
    }

    #[test]
    fn exempt_batches_are_invisible() {
        let mut d = LoopDetector::new(2, ["poll"]);
        d.record(&[tc("a", "{}")], &[]);
        assert!(!d.record(&[tc("poll", "{}")], &[]));
        assert!(
            d.record(&[tc("a", "{}")], &[]),
            "polling must not reset the counter"
        );
        let mut d = LoopDetector::new(1, Vec::<String>::new());
        assert!(
            !d.record(&[tc("a", "{}")], &["id".into()]),
            "exempt call id"
        );
    }

    // Go TestLoopDetectorSuccessfulCallExemptions, 1:1.
    #[test]
    fn test_loop_detector_successful_call_exemptions() {
        let mut d = LoopDetector::new(2, ["poll"]);
        let draw = ToolCall::function("draw", "random_int", r#"{"min":1,"max":6}"#);
        let poll = ToolCall::function("poll", "poll", "");
        let other = ToolCall::function("other", "other", "");
        let ok = |c: &ToolCall| vec![c.id.clone()];

        assert!(!d.record(std::slice::from_ref(&draw), &[]));
        assert!(!d.record(std::slice::from_ref(&draw), &ok(&draw)));
        assert!(!d.record(&[draw.clone(), poll.clone()], &ok(&draw)));
        assert_eq!(
            d.consecutive(),
            1,
            "successful draws and polling do not reset the failed-call count"
        );
        assert!(d.record(std::slice::from_ref(&draw), &[]));

        d.reset();
        assert!(!d.record(&[draw.clone(), other.clone()], &ok(&draw)));
        assert!(
            d.record(&[draw.clone(), other], &ok(&draw)),
            "mixed batches still count"
        );
    }

    #[test]
    fn invalid_json_matches_exactly_and_state_round_trips() {
        let mut d = LoopDetector::new(2, Vec::<String>::new());
        d.record(&[tc("a", "{bad")], &[]);
        let s = d.state();
        let mut d2 = LoopDetector::new(2, Vec::<String>::new());
        d2.restore(&s);
        assert!(d2.record(&[tc("a", "{bad")], &[]));
    }
}
