//! Port of docker-agent `pkg/session/routing_decision.go` plus the routing
//! helpers of `session.go` (`NewestRequest`, `VisibleExchanges`).

use chrono::{DateTime, Utc};
use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use serde::{Deserialize, Serialize};

use super::{Item, Session};

/// Go `RoutingDecision`: one routing step of a hook-routed conversation.
/// Go `cloneRoutingDecision` is the derived deep `Clone` (the optional
/// probability is an owned value).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingDecision {
    pub id: String,
    pub invocation_id: String,
    pub step_id: String,
    pub phase: String,
    pub from_agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to_agent: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evaluator: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub selected: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fallback_reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub created_at: DateTime<Utc>,
}

impl Session {
    /// Go `AddRoutingDecision`: recorded once per id.
    pub fn add_routing_decision(&mut self, decision: RoutingDecision) {
        if self.routing_decisions.iter().any(|d| d.id == decision.id) {
            return;
        }
        self.routing_decisions.push(decision);
    }

    /// Go `RoutingDecisionHistory`.
    pub fn routing_decision_history(&self) -> Vec<RoutingDecision> {
        self.routing_decisions.clone()
    }

    /// Go `VisibleExchanges`: the user/assistant text the user saw.
    pub fn visible_exchanges(&self) -> Vec<ChatMessage> {
        visible_exchanges(&self.messages)
    }

    /// Go `NewestRequest`: the newest explicit user request, the exchanges
    /// before it, and whether a visible reply already followed it.
    pub fn newest_request(&self) -> (String, Vec<ChatMessage>, bool) {
        let items = &self.messages;
        for (i, item) in items.iter().enumerate().rev() {
            if let Some(m) = &item.message {
                if !m.implicit && m.message.role == MessageRole::User {
                    let answered = !visible_exchanges(&items[i + 1..]).is_empty();
                    return (
                        m.message.content.clone(),
                        visible_exchanges(&items[..i]),
                        answered,
                    );
                }
            }
        }
        (String::new(), visible_exchanges(items), false)
    }
}

/// Go `visibleExchanges`.
fn visible_exchanges(items: &[Item]) -> Vec<ChatMessage> {
    items
        .iter()
        .filter_map(|i| i.message.as_ref())
        .filter(|m| !m.implicit)
        .map(|m| &m.message)
        .filter(|m| {
            !m.content.trim().is_empty()
                && m.tool_calls.is_empty()
                && matches!(m.role, MessageRole::User | MessageRole::Assistant)
        })
        .map(|m| ChatMessage {
            role: m.role,
            content: m.content.clone(),
            ..Default::default()
        })
        .collect()
}
