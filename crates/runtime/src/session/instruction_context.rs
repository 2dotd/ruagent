//! Port of the instruction-context half of docker-agent
//! `pkg/session/session.go` (InstructionSource/Value/Update/ContextState,
//! `PrepareInstructionContext`, `ClearInstructionContext`,
//! `InstructionContextSnapshot`, `instructionMessages`): a cache-stable
//! snapshot of dynamic system context with append-only updates interleaved
//! into the history where they were observed.
//!
//! Deviations:
//! - Go's `*InstructionContextState` nil pointer is `Option`; the nil-map
//!   guards become empty-map checks (an empty Rust map behaves the same).
//! - `instructionValue` hashes the Go `json.Marshal` encoding of the
//!   content; [`go_json_string`] reproduces Go's HTML-safe escaping so the
//!   digest matches Go's byte for byte.

use std::collections::{HashMap, HashSet};

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Session, conversation_items};

/// Go `InstructionSource`: one independently changing piece of trusted
/// context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstructionSource {
    pub path: String,
    pub key: String,
    pub group: String,
    pub label: String,
    pub content: String,
    pub changed_content: String,
    pub removed_content: String,
    pub removed: bool,
    pub available: bool,
    pub complete_group: bool,
    pub set_marker: bool,
}

/// Go `InstructionValue`: a content-addressed instruction value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstructionValue {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub removed_content: String,
}

/// Go `InstructionUpdate`: an append-only context change at a
/// `ConversationItems` boundary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstructionUpdate {
    pub position: usize,
    pub content: String,
}

/// Go `InstructionContextState`: the frozen epoch snapshot plus current
/// values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstructionContextState {
    pub epoch_start: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub initial: HashMap<String, InstructionValue>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub current: HashMap<String, InstructionValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<InstructionUpdate>,
}

impl Session {
    /// Go `PrepareInstructionContext`: observes dynamic context before a
    /// model call. The initial snapshot stays frozen until compaction; later
    /// changes become append-only wrapped-user updates at the current
    /// history position. Returns whether the state changed.
    pub fn prepare_instruction_context(&mut self, sources: &[InstructionSource]) -> bool {
        let Some(state) = self.instruction_context.as_mut() else {
            if sources.iter().any(|s| !s.available) {
                return false;
            }
            let mut state = InstructionContextState {
                epoch_start: -1,
                ..Default::default()
            };
            for source in sources {
                if source.set_marker || source.removed || source.content.trim().is_empty() {
                    continue;
                }
                let value = instruction_value(source);
                state.order.push(source.key.clone());
                state.initial.insert(source.key.clone(), value.clone());
                state.current.insert(source.key.clone(), value);
            }
            self.instruction_context = Some(state);
            return true;
        };

        let items = conversation_items(&self.messages);
        let latest_summary = items
            .iter()
            .rposition(|i| !i.summary.is_empty())
            .map_or(-1, |i| i as i64);
        let mut changed = false;
        if latest_summary > state.epoch_start {
            state.epoch_start = latest_summary;
            state.initial = state.current.clone();
            state.updates.clear();
            changed = true;
        }

        let mut complete_groups = HashSet::new();
        let mut observed_keys = HashSet::new();
        for source in sources {
            if source.available && source.complete_group && !source.group.is_empty() {
                complete_groups.insert(source.group.as_str());
            }
            if source.available && !source.set_marker && !source.key.is_empty() {
                observed_keys.insert(source.key.as_str());
            }
        }

        let mut rendered: Vec<String> = Vec::new();
        for source in sources {
            if !source.available || source.set_marker || source.key.is_empty() {
                continue;
            }
            let previous = state.current.get(&source.key).cloned();
            if source.removed || source.content.trim().is_empty() {
                if previous.is_none() {
                    continue;
                }
                state.current.remove(&source.key);
                if !source.removed_content.is_empty() {
                    rendered.push(source.removed_content.clone());
                } else {
                    rendered.push(format!(
                        "The context under \"{}\" no longer applies. Disregard it.",
                        source_label(source)
                    ));
                }
                continue;
            }
            let current = instruction_value(source);
            match &previous {
                Some(p) if p.hash == current.hash => continue,
                None => {
                    append_missing(&mut state.order, &source.key);
                    rendered.push(format!(
                        "Additional context is now available under \"{}\":\n\n{}",
                        source_label(source),
                        source.content
                    ));
                }
                Some(_) if !source.changed_content.is_empty() => {
                    rendered.push(source.changed_content.clone());
                }
                Some(_) => rendered.push(format!(
                    "The context under \"{}\" changed and supersedes the previous value:\n\n{}",
                    source_label(source),
                    source.content
                )),
            }
            state.current.insert(source.key.clone(), current);
        }
        for key in &state.order {
            let Some(previous) = state.current.get(key) else {
                continue;
            };
            if previous.group.is_empty()
                || !complete_groups.contains(previous.group.as_str())
                || observed_keys.contains(key.as_str())
            {
                continue;
            }
            let previous = state.current.remove(key).expect("checked above");
            if !previous.removed_content.is_empty() {
                rendered.push(previous.removed_content);
            } else {
                rendered.push(format!(
                    "The context under \"{}\" no longer applies. Disregard it.",
                    previous.label
                ));
            }
        }
        if rendered.is_empty() {
            return changed;
        }
        state.updates.push(InstructionUpdate {
            position: items.len(),
            content: format!(
                "<system-update>\n{}\n</system-update>",
                rendered.join("\n\n")
            ),
        });
        true
    }

    /// Go `ClearInstructionContext`: removes a prepared snapshot; returns
    /// whether persisted session metadata changed.
    pub fn clear_instruction_context(&mut self) -> bool {
        self.instruction_context.take().is_some()
    }

    /// Go `InstructionContextSnapshot`: an independent copy for checks made
    /// without holding the session lock.
    pub fn instruction_context_snapshot(&self) -> Option<InstructionContextState> {
        self.instruction_context.clone()
    }
}

/// Go `instructionMessages`: the frozen snapshot as system messages (in
/// observation order) plus the chronological updates.
pub(super) fn instruction_messages(
    state: Option<&InstructionContextState>,
) -> (Vec<ChatMessage>, Vec<InstructionUpdate>) {
    let Some(state) = state else {
        return (Vec::new(), Vec::new());
    };
    let initial = state
        .order
        .iter()
        .filter_map(|key| state.initial.get(key))
        .filter(|value| !value.content.trim().is_empty())
        .map(|value| ChatMessage {
            role: MessageRole::System,
            content: value.content.clone(),
            ..Default::default()
        })
        .collect();
    (initial, state.updates.clone())
}

/// Go `instructionValue`.
fn instruction_value(source: &InstructionSource) -> InstructionValue {
    let digest = Sha256::digest(go_json_string(&source.content).as_bytes());
    InstructionValue {
        hash: digest.iter().map(|b| format!("{b:02x}")).collect(),
        path: source.path.clone(),
        group: source.group.clone(),
        label: source_label(source).to_string(),
        content: source.content.clone(),
        removed_content: source.removed_content.clone(),
    }
}

/// Go `sourceLabel`.
fn source_label(source: &InstructionSource) -> &str {
    if source.label.is_empty() {
        &source.key
    } else {
        &source.label
    }
}

/// Go `json.Marshal(string)`: serde's encoding plus Go's HTML-safe escapes
/// (`<`, `>`, `&`) and the JSONP-safe line separators.
fn go_json_string(s: &str) -> String {
    serde_json::to_string(s)
        .expect("strings always encode")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Go `appendMissing`: keeps `order` a set in first-seen order.
fn append_missing(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|v| v == value) {
        values.push(value.to_string());
    }
}

#[cfg(test)]
#[path = "instruction_context_test.rs"]
mod instruction_context_test;
