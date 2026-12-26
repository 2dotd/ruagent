//! Port of `pkg/tui/components/toolcommon/thinking.go`.

use super::tokencount::format_token_count;

/// Go's `ThinkingDescription`: returns a human-readable description of a
/// model's thinking-effort wire label, shared by the sidebar focus card
/// and the agent-details dialog so both speak the same vocabulary:
///
/// - an effort level passes through verbatim (e.g. "high", "minimal")
/// - "adaptive" stays "adaptive"
/// - a decimal token budget becomes "<count> tokens" (e.g. "8.2K tokens")
/// - "off" stays "off"
/// - an empty label yields "" (the model has no thinking configuration)
pub fn thinking_description(label: &str) -> String {
    if is_all_digits(label) {
        // Go's ParseInt ignores the error, yielding 0 on overflow.
        let n: i64 = label.parse().unwrap_or(0);
        return format!("{} tokens", format_token_count(n));
    }
    label.to_string()
}

/// Go's `isAllDigits`.
pub(crate) fn is_all_digits(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.chars().all(|r| r.is_ascii_digit())
}