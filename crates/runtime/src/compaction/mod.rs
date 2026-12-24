//! Port of docker-agent `pkg/compaction/compaction.go`.
//!
//! Token estimation and keep-window selection for session compaction.

use ruagent_core::chat::{Message, MessagePartType, MessageRole};

pub const SYSTEM_PROMPT: &str = include_str!("prompts/compaction-system.txt");
pub const USER_PROMPT: &str = include_str!("prompts/compaction-user.txt");

/// Fraction of the context window at which compaction triggers by default.
pub const DEFAULT_THRESHOLD: f64 = 0.9;

const CHARS_PER_TOKEN: f64 = 3.5;
const PER_MESSAGE_OVERHEAD: i64 = 5;
const BINARY_ATTACHMENT_TOKENS: i64 = 1_500;

const CALIBRATION_MIN_TOKENS: i64 = 512;
const CALIBRATION_MIN: f64 = 0.75;
const CALIBRATION_MAX: f64 = 2.0;

/// When `tokens > 0` compaction triggers above `min(tokens, context_limit)`;
/// otherwise `fraction` (in (0,1], default [`DEFAULT_THRESHOLD`]) applies.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Threshold {
    pub fraction: f64,
    pub tokens: i64,
}

impl Threshold {
    pub fn token_limit(&self, context_limit: i64) -> i64 {
        if context_limit <= 0 {
            return 0;
        }
        if self.tokens > 0 {
            return self.tokens.min(context_limit);
        }
        // `!(f > 0 && f <= 1)` also rejects NaN, like Go.
        let f = if self.fraction > 0.0 && self.fraction <= 1.0 {
            self.fraction
        } else {
            DEFAULT_THRESHOLD
        };
        (context_limit as f64 * f) as i64
    }

    pub fn should_compact(&self, input: i64, output: i64, added: i64, context_limit: i64) -> bool {
        if context_limit <= 0 {
            return false;
        }
        input + output + added > self.token_limit(context_limit)
    }

    pub fn effective_fraction(&self, context_limit: i64) -> f64 {
        if self.tokens > 0 {
            if context_limit <= 0 {
                return 0.0;
            }
            return (self.tokens as f64 / context_limit as f64).min(1.0);
        }
        self.fraction
    }
}

pub fn should_compact(
    input: i64,
    output: i64,
    added: i64,
    context_limit: i64,
    threshold: f64,
) -> bool {
    Threshold {
        fraction: threshold,
        tokens: 0,
    }
    .should_compact(input, output, added, context_limit)
}

pub fn estimate_message_tokens(msg: &Message) -> i64 {
    Estimator::default().estimate_message_tokens(msg)
}

/// Heuristic estimator calibrated against provider-reported usage
/// (see Go `NewEstimator` for the full derivation).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Estimator {
    scale: f64,
}

impl Estimator {
    pub fn new<'a>(messages: impl IntoIterator<Item = &'a Message>) -> Self {
        let (mut reported_sum, mut estimated_sum) = (0i64, 0i64);
        let (mut window_heuristic, mut window_reported) = (0i64, 0i64);
        let mut prev_total = -1i64;
        let mut prev_model = String::new();
        for msg in messages {
            let (prompt, total) = prompt_and_total_tokens(msg);
            if prompt <= 0 {
                let reported = reported_message_tokens(msg);
                if reported > 0 {
                    window_reported += reported + PER_MESSAGE_OVERHEAD;
                } else {
                    window_heuristic += heuristic_message_tokens(msg);
                }
                continue;
            }
            if prev_total >= 0 && window_heuristic > 0 && same_tokenizer(&prev_model, &msg.model) {
                let actual = prompt - prev_total - window_reported;
                if actual > 0 {
                    reported_sum += actual;
                    estimated_sum += window_heuristic;
                }
            }
            prev_total = total;
            prev_model = msg.model.clone();
            window_heuristic = 0;
            window_reported = 0;
        }
        if estimated_sum < CALIBRATION_MIN_TOKENS {
            return Self::default();
        }
        let ratio = reported_sum as f64 / estimated_sum as f64;
        Self {
            scale: ratio.clamp(CALIBRATION_MIN, CALIBRATION_MAX),
        }
    }

    pub fn scale(&self) -> f64 {
        if self.scale <= 0.0 {
            1.0
        } else {
            self.scale
        }
    }

    pub fn estimate_message_tokens(&self, msg: &Message) -> i64 {
        let reported = reported_message_tokens(msg);
        if reported > 0 {
            return reported + PER_MESSAGE_OVERHEAD;
        }
        (heuristic_message_tokens(msg) as f64 * self.scale()) as i64
    }
}

pub fn new_slice_estimator(messages: &[Message]) -> Estimator {
    Estimator::new(messages.iter())
}

fn same_tokenizer(a: &str, b: &str) -> bool {
    a.is_empty() || b.is_empty() || a == b
}

/// Deviation: core `Message` has no `OpenAIResponse`, so only stored
/// reasoning content keeps reasoning tokens counted.
fn reported_message_tokens(msg: &Message) -> i64 {
    let Some(u) = &msg.usage else { return 0 };
    let mut reported = u.output_tokens;
    if msg.reasoning_content.is_empty() {
        reported -= u.reasoning_tokens;
    }
    reported
}

fn prompt_and_total_tokens(msg: &Message) -> (i64, i64) {
    let Some(u) = &msg.usage else { return (0, 0) };
    let prompt = u.input_tokens + u.cached_input_tokens + u.cache_write_tokens;
    (
        prompt,
        prompt + (u.output_tokens - u.reasoning_tokens).max(0),
    )
}

fn heuristic_message_tokens(msg: &Message) -> i64 {
    let mut chars = msg.content.len() + msg.reasoning_content.len();
    let mut attachments = 0i64;
    let mut skipped_mirror = msg.content.is_empty();
    for part in &msg.multi_content {
        let is_text = part.kind.is_none() || part.kind == Some(MessagePartType::Text);
        if !skipped_mirror && is_text && part.text == msg.content {
            skipped_mirror = true;
            continue;
        }
        chars += part.text.len();
        if part.image_url.is_some() || part.file.is_some() {
            attachments += 1;
        }
    }
    for tc in &msg.tool_calls {
        chars += tc.function.arguments.len() + tc.function.name.len();
    }
    if let Some(fc) = &msg.function_call {
        chars += fc.arguments.len() + fc.name.len();
    }
    (chars as f64 / CHARS_PER_TOKEN) as i64
        + attachments * BINARY_ATTACHMENT_TOKENS
        + PER_MESSAGE_OVERHEAD
}

fn is_turn_boundary(role: MessageRole) -> bool {
    matches!(role, MessageRole::User | MessageRole::Assistant)
}

/// Earliest index whose suffix fits in `max_tokens`, snapped to a
/// user/assistant boundary; `len` means "compact everything".
pub fn split_index_for_keep(messages: &[Message], max_tokens: i64) -> usize {
    if messages.is_empty() {
        return 0;
    }
    let estimator = new_slice_estimator(messages);
    let mut tokens = 0;
    let mut last_valid = messages.len();
    for (i, m) in messages.iter().enumerate().rev() {
        tokens += estimator.estimate_message_tokens(m);
        if tokens > max_tokens {
            return last_valid;
        }
        if is_turn_boundary(m.role) {
            last_valid = i;
        }
    }
    messages.len()
}

/// Smallest index whose suffix fits in `context_limit`, snapped to a
/// user/assistant boundary.
pub fn first_index_in_budget(messages: &[Message], context_limit: i64) -> usize {
    let estimator = new_slice_estimator(messages);
    let mut tokens = 0;
    let mut last_valid = messages.len();
    for (i, m) in messages.iter().enumerate().rev() {
        tokens += estimator.estimate_message_tokens(m);
        if tokens > context_limit {
            return last_valid;
        }
        if is_turn_boundary(m.role) {
            last_valid = i;
        }
    }
    last_valid
}

#[cfg(test)]
mod tests;
