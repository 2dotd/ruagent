//! Port of docker-agent `pkg/agui/usage.go`: the token usage a run reports on
//! its terminal events, summed per provider and model.
//!
//! Go source: `docker-agent/pkg/agui/usage.go`. The Go `translator` calls
//! [`RunUsage::add`], [`RunUsage::add_compaction`] and
//! [`RunUsage::add_evaluation`] as runtime events stream by, and reads
//! [`RunUsage::entries`] when it builds RUN_FINISHED / RUN_ERROR.
//!
//! Deviations from Go (recorded in `docs/port/serve-agui.md`):
//! - Go's `MessageUsage.Attempts` (a server fallback spreading one response
//!   across models) has no counterpart in the Rust runtime's
//!   `runtime::event::MessageUsage` yet, so [`RunUsage::add`] takes the
//!   `len(Attempts) == 0` path — the model's own usage — for every response.
//!   When the runtime grows the field, the attempts loop ports with it.
//! - Go reads the evaluator's usage from a typed `*session.Evaluation`; the
//!   Rust `Event::EvaluationUsage` carries it as an opaque JSON value until
//!   evaluators are ported, so [`RunUsage::add_evaluation`] reads the
//!   evaluation's `model` and `usage` fields from that value.

use std::collections::HashMap;

use ruagent_core::chat::Usage as ChatUsage;
use ruagent_platform::modelsdev;
use ruagent_runtime::runtime::event::Event;
use serde_json::Value;

use super::events::TokenUsage;

/// Names a model: AG-UI reports usage per provider and model.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct UsageKey {
    provider: String,
    model: String,
}

/// Sums the token counts of the responses of one model. Input excludes cache
/// reads and writes, as `chat.Usage` counts them. A count one response left
/// unreported makes its sum unknown.
#[derive(Debug, Clone, Default, PartialEq)]
struct UsageTotals {
    input: i64,
    output: i64,
    cached: i64,
    cache_write: i64,
    reasoning: i64,
    input_unknown: bool,
    output_unknown: bool,
}

/// Sums the model calls a run reported, sub-sessions included: the responses
/// of its agents, the compactions of their sessions and the calls of their
/// hook evaluators.
#[derive(Debug, Clone, Default)]
pub struct RunUsage {
    order: Vec<UsageKey>,
    totals: HashMap<UsageKey, UsageTotals>,
}

impl RunUsage {
    /// Counts the response a TokenUsage event reports. A snapshot refreshes
    /// totals without reporting a response, as the event after a compaction
    /// does, and is not counted.
    pub fn add(&mut self, e: &Event) {
        let Event::TokenUsage { usage, .. } = e else {
            return;
        };
        if usage.snapshot_only {
            return;
        }
        let Some(m) = usage.last_message.as_ref() else {
            return;
        };
        // Go spreads a server-fallback response across m.Attempts when the
        // provider reported them; the Rust runtime's MessageUsage does not
        // carry attempts yet, so every response counts as its own model's.
        self.count(&m.model, &m.usage);
    }

    /// Counts the model call that wrote a compaction summary: its usage comes
    /// with the summary, not with a response.
    pub fn add_compaction(&mut self, e: &Event) {
        let Event::SessionSummary { model, usage, .. } = e else {
            return;
        };
        let Some(u) = usage else {
            return;
        };
        self.count(model, u);
    }

    /// Counts the model call of a hook evaluator, when it reported its usage.
    pub fn add_evaluation(&mut self, e: &Event) {
        let Event::EvaluationUsage {
            evaluation: Some(v),
            ..
        } = e
        else {
            return;
        };
        // The evaluation is an opaque JSON value until evaluators are ported
        // (Go reads the typed *session.Evaluation).
        let model = v.get("model").and_then(Value::as_str).unwrap_or_default();
        let Some(u) = v.get("usage") else {
            return;
        };
        let Ok(usage) = serde_json::from_value::<ChatUsage>(u.clone()) else {
            return;
        };
        self.count(model, &usage);
    }

    fn count(&mut self, model: &str, m: &ChatUsage) {
        let mut key = UsageKey {
            provider: String::new(),
            model: model.to_string(),
        };
        if let Ok(id) = modelsdev::parse_id(model) {
            key = UsageKey {
                provider: id.provider.to_lowercase(),
                model: id.model,
            };
        }
        if !self.totals.contains_key(&key) {
            self.order.push(key.clone());
            self.totals.insert(key.clone(), UsageTotals::default());
        }
        let t = self
            .totals
            .get_mut(&key)
            .expect("the key was just inserted");
        t.input += m.input_tokens;
        t.output += m.output_tokens;
        t.cached += m.cached_input_tokens;
        t.cache_write += m.cache_write_tokens;
        t.reasoning += m.reasoning_tokens;
        t.input_unknown |= m.input_unreported;
        t.output_unknown |= m.output_unreported;
    }

    /// Returns the usage of the run as AG-UI reports it: input counts every
    /// prompt token charged, and output includes reasoning, as every provider
    /// adapter reports it. AG-UI forbids a zero without data: a count a
    /// provider left unreported is not sent, nor the total it is part of, and
    /// parts, whose absence `chat.Usage` cannot tell from a zero, only when
    /// positive. Go returns nil for no entries; an empty `Vec` serializes the
    /// same under the SDK's `omitempty`.
    pub fn entries(&self) -> Vec<TokenUsage> {
        let mut out = Vec::with_capacity(self.order.len());
        for key in &self.order {
            let Some(t) = self.totals.get(key) else {
                continue;
            };
            // The SDK refuses a negative count, and with it the terminal
            // event.
            let input = (t.input + t.cached + t.cache_write).max(0);
            let output = t.output.max(0);
            let mut entry = TokenUsage {
                provider: key.provider.clone(),
                model: key.model.clone(),
                ..Default::default()
            };
            if !t.input_unknown {
                entry.input_tokens = Some(input);
            }
            if !t.output_unknown {
                entry.output_tokens = Some(output);
            }
            if !t.input_unknown && !t.output_unknown {
                entry.total_tokens = Some(input + output);
            }
            if t.cached > 0 {
                entry.cached_input_tokens = Some(t.cached);
            }
            if t.cache_write > 0 {
                entry.cache_write_input_tokens = Some(t.cache_write);
            }
            if t.reasoning > 0 {
                entry.reasoning_tokens = Some(t.reasoning);
            }
            // An entry with no count at all says nothing: skipped.
            let silent = entry.input_tokens.is_none()
                && entry.output_tokens.is_none()
                && entry.total_tokens.is_none()
                && entry.reasoning_tokens.is_none()
                && entry.cached_input_tokens.is_none()
                && entry.cache_write_input_tokens.is_none();
            if !silent {
                out.push(entry);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use ruagent_runtime::runtime::event::{AgentContext, MessageUsage, Usage as SnapshotUsage};
    use serde_json::json;

    // Go's conformance helper usageMessage: a response on a session whose
    // snapshot figures (999/999) must never be counted.
    fn usage_message(model: &str, u: ChatUsage) -> Event {
        Event::token_usage(
            "session",
            "root",
            SnapshotUsage {
                input_tokens: 999,
                output_tokens: 999,
                last_message: Some(MessageUsage {
                    usage: u,
                    model: model.to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    }

    fn evaluation(model: &str, usage: Option<Value>) -> Event {
        let mut v = json!({"model": model});
        if let Some(u) = usage {
            v["usage"] = u;
        }
        Event::EvaluationUsage {
            ctx: AgentContext::new("root"),
            session_id: "session".into(),
            evaluation: Some(v),
        }
    }

    fn summary(model: &str, usage: Option<ChatUsage>) -> Event {
        Event::SessionSummary {
            ctx: AgentContext::new("root"),
            session_id: "session".into(),
            summary: "done".into(),
            first_kept_entry: 0,
            cost: 0.0,
            model: model.to_string(),
            usage,
        }
    }

    fn wire(entries: &[TokenUsage]) -> Value {
        serde_json::to_value(entries).unwrap()
    }

    // Go's TestTranslator_UsageOnTerminalEvents, at the RunUsage level: the
    // run sums the responses of its agents, its sub-agents' and its hook
    // evaluators'; cache reads and writes are part of inputTokens, a part
    // without data is not sent, and a snapshot is not a response.
    #[test]
    fn terminal_sum_per_provider_and_model() {
        let mut u = RunUsage::default();
        u.add(&usage_message(
            "OpenAI/gpt-5",
            ChatUsage {
                input_tokens: 10,
                output_tokens: 5,
                cached_input_tokens: 80,
                cache_write_tokens: 4,
                reasoning_tokens: 2,
                ..Default::default()
            },
        ));
        u.add(&usage_message(
            "anthropic/claude-sonnet-4-5",
            ChatUsage {
                input_tokens: 7,
                output_tokens: 3,
                ..Default::default()
            },
        ));
        // A sub-agent's response, on its own session.
        u.add(&Event::token_usage(
            "child",
            "helper",
            SnapshotUsage {
                last_message: Some(MessageUsage {
                    usage: ChatUsage {
                        input_tokens: 1,
                        output_tokens: 1,
                        cached_input_tokens: 2,
                        ..Default::default()
                    },
                    model: "openai/gpt-5".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ));
        // A snapshot refresh: not a response.
        u.add(&Event::token_usage(
            "session",
            "root",
            SnapshotUsage {
                snapshot_only: true,
                last_message: Some(MessageUsage {
                    usage: ChatUsage {
                        input_tokens: 1000,
                        ..Default::default()
                    },
                    model: "openai/gpt-5".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ));
        // A snapshot without a response at all.
        u.add(&Event::token_usage(
            "session",
            "root",
            SnapshotUsage {
                input_tokens: 1000,
                ..Default::default()
            },
        ));
        // A hook evaluator's call, under the bare name evaluators report,
        // then one that reported no usage.
        u.add_evaluation(&evaluation(
            "gpt-5-mini",
            Some(json!({"input_tokens": 30, "output_tokens": 2})),
        ));
        u.add_evaluation(&evaluation("gpt-5-nano", None));

        assert_eq!(
            wire(&u.entries()),
            json!([
                {"provider":"openai","model":"gpt-5","inputTokens":97,"outputTokens":6,"totalTokens":103,"cachedInputTokens":82,"cacheWriteInputTokens":4,"reasoningTokens":2},
                {"provider":"anthropic","model":"claude-sonnet-4-5","inputTokens":7,"outputTokens":3,"totalTokens":10},
                {"model":"gpt-5-mini","inputTokens":30,"outputTokens":2,"totalTokens":32},
            ])
        );
    }

    // Go's TestTranslator_UsageNeverNegative: the SDK refuses a negative
    // count, and with it the terminal event — a provider's inconsistent
    // figures never cost the client its RUN_FINISHED.
    #[test]
    fn never_negative() {
        let mut u = RunUsage::default();
        u.add(&usage_message(
            "openai/gpt-5",
            ChatUsage {
                input_tokens: -5,
                output_tokens: -1,
                ..Default::default()
            },
        ));
        let entries = u.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].input_tokens, Some(0));
        assert_eq!(entries[0].output_tokens, Some(0));
        assert_eq!(entries[0].total_tokens, Some(0));
        assert!(entries[0].validate().is_ok());
    }

    // Go's TestTranslator_UsageOmitsUnreportedCounts: a count a provider left
    // out of its report is not sent, nor the total it is part of; a reported
    // zero is, and one response without the count makes the model's sum
    // unknown.
    #[test]
    fn omits_unreported_counts() {
        let mut one = RunUsage::default();
        one.add(&usage_message(
            "google/gemini-3",
            ChatUsage {
                input_tokens: 12,
                ..Default::default()
            },
        ));
        // A reported zero.
        assert_eq!(
            wire(&one.entries()),
            json!([{"provider":"google","model":"gemini-3","inputTokens":12,"outputTokens":0,"totalTokens":12}])
        );

        let mut unreported_out = RunUsage::default();
        unreported_out.add(&usage_message(
            "google/gemini-3",
            ChatUsage {
                input_tokens: 12,
                output_unreported: true,
                ..Default::default()
            },
        ));
        assert_eq!(
            wire(&unreported_out.entries()),
            json!([{"provider":"google","model":"gemini-3","inputTokens":12}])
        );

        let mut unreported_in = RunUsage::default();
        unreported_in.add(&usage_message(
            "google/gemini-3",
            ChatUsage {
                output_tokens: 3,
                cached_input_tokens: 2,
                input_unreported: true,
                ..Default::default()
            },
        ));
        assert_eq!(
            wire(&unreported_in.entries()),
            json!([{"provider":"google","model":"gemini-3","outputTokens":3,"cachedInputTokens":2}])
        );

        // One response without the count makes the model's sum unknown; the
        // other model reports cleanly.
        let mut mixed = RunUsage::default();
        mixed.add(&usage_message(
            "google/gemini-3",
            ChatUsage {
                input_tokens: 10,
                output_tokens: 4,
                ..Default::default()
            },
        ));
        mixed.add(&usage_message(
            "google/gemini-3",
            ChatUsage {
                input_tokens: 12,
                output_unreported: true,
                ..Default::default()
            },
        ));
        mixed.add(&usage_message(
            "openai/gpt-5",
            ChatUsage {
                input_tokens: 1,
                output_tokens: 1,
                ..Default::default()
            },
        ));
        assert_eq!(
            wire(&mixed.entries()),
            json!([
                {"provider":"google","model":"gemini-3","inputTokens":22},
                {"provider":"openai","model":"gpt-5","inputTokens":1,"outputTokens":1,"totalTokens":2},
            ])
        );

        // No count at all: no entry.
        let mut silent = RunUsage::default();
        silent.add(&usage_message(
            "google/gemini-3",
            ChatUsage {
                input_unreported: true,
                output_unreported: true,
                ..Default::default()
            },
        ));
        assert!(silent.entries().is_empty());
    }

    // The compaction summary's model call and the evaluator's are counted
    // with the responses; a summary without usage is not.
    #[test]
    fn compaction_and_evaluation_counted() {
        let mut u = RunUsage::default();
        u.add_compaction(&summary(
            "openai/gpt-5",
            Some(ChatUsage {
                input_tokens: 100,
                output_tokens: 20,
                ..Default::default()
            }),
        ));
        u.add_compaction(&summary("openai/gpt-5", None));
        u.add_evaluation(&evaluation("eval-model", Some(json!({"input_tokens": 5}))));
        u.add_evaluation(&evaluation("eval-model", Some(json!(null))));
        u.add_evaluation(&Event::EvaluationUsage {
            ctx: AgentContext::new("root"),
            session_id: "session".into(),
            evaluation: None,
        });
        // A non-usage event is ignored by every add.
        u.add(&Event::warning("hi", "root"));

        assert_eq!(
            wire(&u.entries()),
            json!([
                {"provider":"openai","model":"gpt-5","inputTokens":100,"outputTokens":20,"totalTokens":120},
                {"model":"eval-model","inputTokens":5,"outputTokens":0,"totalTokens":5},
            ])
        );
    }
}
