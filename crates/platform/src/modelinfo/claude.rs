//! Claude predicates from `pkg/modelinfo/claude5.go` and `modelinfo.go`
//! (`RejectsTokenThinking`, `RejectsSampling`, `SupportsAdaptiveThinking`,
//! `SupportsFullThinkingDisplay`, the Anthropic branch of `SupportsDeferredTools`).

use super::{bedrock_claude_model_name, leading_int, normalize};

/// Go `DefaultAnthropicContextLimit`.
pub const DEFAULT_ANTHROPIC_CONTEXT_LIMIT: i64 = 200_000;

/// Go `Claude5Model`: request-policy differences between the Claude 5.x models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Claude5Model {
    pub can_disable_thinking: bool,
    pub checks_thinking_prefix: bool,
    pub bedrock_mantle_only: bool,
    pub no_server_side_fallback: bool,
    pub later_structured_outputs: bool,
}

const fn m(
    can_disable_thinking: bool,
    checks_thinking_prefix: bool,
    bedrock_mantle_only: bool,
    no_server_side_fallback: bool,
    later_structured_outputs: bool,
) -> Claude5Model {
    Claude5Model {
        can_disable_thinking,
        checks_thinking_prefix,
        bedrock_mantle_only,
        no_server_side_fallback,
        later_structured_outputs,
    }
}

const CLAUDE5_MODELS: &[(&str, Claude5Model)] = &[
    ("claude-haiku-5-5", m(true, true, false, true, false)),
    ("claude-opus-5", m(true, false, false, false, false)),
    ("claude-opus-5-5", m(false, true, false, false, false)),
    ("claude-opus-5-6", m(false, true, false, false, true)),
    ("claude-sonnet-5", m(true, false, false, false, false)),
    ("claude-sonnet-5-5", m(false, true, false, false, false)),
    ("claude-sonnet-5-6", m(false, true, false, false, true)),
    ("claude-fable-5", m(false, false, false, false, false)),
    ("claude-fable-5-1", m(false, true, false, false, false)),
    ("claude-fable-5-2", m(false, true, false, false, false)),
    ("claude-mythos-5", m(false, false, true, false, false)),
    ("claude-mythos-5-1", m(false, false, false, false, false)),
    ("claude-mythos-5-2", m(false, true, false, false, false)),
];

/// Go `LookupClaude5`: bare, gateway-qualified, dotted, Bedrock and Vertex spellings.
pub fn lookup_claude5(model_id: &str) -> Option<Claude5Model> {
    let n = normalize(model_id);
    let mut s = bedrock_claude_model_name(&n).unwrap_or(&n);
    s = s.split_once('@').map_or(s, |(a, _)| a);
    s = s.split_once(':').map_or(s, |(a, _)| a);
    if let Some(i) = s.rfind("-v") {
        let (_, w) = leading_int(&s[i + 2..]);
        if w > 0 && i + 2 + w == s.len() {
            s = &s[..i];
        }
    }
    let key = s.replace('.', "-");
    CLAUDE5_MODELS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
}

const ADAPTIVE_ONLY_OPUS_PREFIXES: [&str; 4] = [
    "claude-opus-4-6",
    "claude-opus-4-7",
    "claude-opus-4-8",
    "claude-opus-5",
];

fn bare_claude(model_id: &str) -> String {
    let n = normalize(model_id);
    bedrock_claude_model_name(&n)
        .map(str::to_owned)
        .unwrap_or(n)
}

fn is_adaptive_only_opus(model_id: &str) -> bool {
    let m = bare_claude(model_id);
    ADAPTIVE_ONLY_OPUS_PREFIXES
        .iter()
        .any(|p| m == *p || m.starts_with(&format!("{p}-")))
}

/// Go `RejectsTokenThinking`.
pub fn rejects_token_thinking(model_id: &str) -> bool {
    lookup_claude5(model_id).is_some() || is_adaptive_only_opus(model_id)
}

/// Go `RejectsSampling`: temperature/top_p/top_k rejected in every mode.
pub fn rejects_sampling(model_id: &str) -> bool {
    if lookup_claude5(model_id).is_some() {
        return true;
    }
    let m = bare_claude(model_id);
    let m = m.split_once('@').map_or(m.as_str(), |(a, _)| a);
    let Some(rest) = m.strip_prefix("claude-") else {
        return false;
    };
    let (family, rest) = rest.split_once('-').unwrap_or((rest, ""));
    let (major, w) = leading_int(rest);
    if w == 0 || w > 2 {
        return false;
    }
    let minor = minor_after(&rest[w..]);
    match family {
        "opus" => major > 4 || (major == 4 && minor >= 7),
        "sonnet" | "haiku" => major >= 5,
        "fable" | "mythos" => true,
        _ => false,
    }
}

/// A minor after `-` or `.`, at most two digits (wider runs are dates).
fn minor_after(rest: &str) -> i64 {
    let Some(tail) = rest.strip_prefix(['-', '.']) else {
        return 0;
    };
    let (n, w) = leading_int(tail);
    if w > 0 && w <= 2 {
        n
    } else {
        0
    }
}

/// Go `claudeOpusSonnetVersion`.
pub(super) fn claude_opus_sonnet_version(m: &str) -> Option<(i64, i64)> {
    for fam in ["opus-", "sonnet-"] {
        let Some((_, rest)) = m.split_once(fam) else {
            continue;
        };
        let (maj, w) = leading_int(rest);
        if w == 0 || w > 2 {
            return None;
        }
        return Some((maj, minor_after(&rest[w..])));
    }
    None
}

/// Go `SupportsAdaptiveThinking`.
pub fn supports_adaptive_thinking(model_id: &str) -> bool {
    if lookup_claude5(model_id).is_some() {
        return true;
    }
    let m = bare_claude(model_id);
    if m.contains("fable") || m.contains("mythos") {
        return true;
    }
    claude_opus_sonnet_version(&m).is_some_and(|(maj, min)| maj >= 5 || (maj == 4 && min >= 6))
}

/// Go `SupportsFullThinkingDisplay`.
pub fn supports_full_thinking_display(model_id: &str) -> bool {
    !supports_adaptive_thinking(model_id)
}

/// Anthropic branch of Go `SupportsDeferredTools`.
pub(crate) fn anthropic_supports_deferred_tools(model_id: &str) -> bool {
    let m = normalize(model_id);
    if m.contains("haiku") {
        return false;
    }
    if m.contains("fable") {
        return true;
    }
    claude_opus_sonnet_version(&m).is_some_and(|(maj, min)| maj > 4 || (maj == 4 && min >= 5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_claude5() {
        let known = [
            ("claude-haiku-5-5", m(true, true, false, true, false)),
            ("claude-opus-5", m(true, false, false, false, false)),
            ("claude-opus-5-5", m(false, true, false, false, false)),
            ("claude-opus-5-6", m(false, true, false, false, true)),
            ("claude-sonnet-5", m(true, false, false, false, false)),
            ("claude-sonnet-5-5", m(false, true, false, false, false)),
            ("claude-sonnet-5-6", m(false, true, false, false, true)),
            ("claude-fable-5", m(false, false, false, false, false)),
            ("claude-fable-5-1", m(false, true, false, false, false)),
            ("claude-fable-5-2", m(false, true, false, false, false)),
            ("claude-mythos-5", m(false, false, true, false, false)),
            ("claude-mythos-5-1", m(false, false, false, false, false)),
            ("claude-mythos-5-2", m(false, true, false, false, false)),
            (
                "anthropic.claude-opus-5-5",
                m(false, true, false, false, false),
            ),
            (
                "us.anthropic.claude-sonnet-5-5-v1:0",
                m(false, true, false, false, false),
            ),
            (
                "global.anthropic.claude-fable-5-1",
                m(false, true, false, false, false),
            ),
            (
                "global.anthropic.claude-fable-5-2",
                m(false, true, false, false, false),
            ),
            (
                "us.anthropic.claude-mythos-5-2-v1:0",
                m(false, true, false, false, false),
            ),
            (
                "claude-mythos-5-2@20261101",
                m(false, true, false, false, false),
            ),
            (
                "claude-opus-5-5@20261001",
                m(false, true, false, false, false),
            ),
            (
                "vendor/claude-fable-5-1",
                m(false, true, false, false, false),
            ),
            ("claude-opus-5.6", m(false, true, false, false, true)),
            (
                "anthropic/claude-sonnet-5.6",
                m(false, true, false, false, true),
            ),
            (
                "anthropic/claude-haiku-5.5",
                m(true, true, false, true, false),
            ),
            ("CLAUDE-HAIKU-5-5", m(true, true, false, true, false)),
        ];
        for (id, want) in known {
            assert_eq!(lookup_claude5(id), Some(want), "{id}");
        }
        for id in [
            "openai/claude-opus-5-5",
            "openai/claude-opus-5.5",
            "claude-opus-5.7",
            "claude-haiku-5",
            "claude-haiku-4-5",
            "claude-mythos-5-preview",
            "claude-opus-5-7",
            "claude-opus-5-5-20261001",
            "gpt-5",
            "",
        ] {
            assert_eq!(lookup_claude5(id), None, "{id}");
        }
    }

    #[test]
    fn test_claude5_capabilities() {
        for id in [
            "claude-haiku-5-5",
            "claude-opus-5",
            "claude-opus-5-5",
            "claude-opus-5-6",
            "claude-sonnet-5",
            "claude-sonnet-5-5",
            "claude-sonnet-5-6",
            "claude-fable-5",
            "claude-fable-5-1",
            "claude-fable-5-2",
            "claude-mythos-5",
            "claude-mythos-5-1",
            "claude-mythos-5-2",
            "us.anthropic.claude-haiku-5-5",
        ] {
            assert!(rejects_token_thinking(id), "{id}");
            assert!(supports_adaptive_thinking(id), "{id}");
            assert!(!supports_full_thinking_display(id), "{id}");
        }
    }

    #[test]
    fn test_rejects_token_thinking() {
        for (id, want) in [
            ("claude-opus-4-6", true),
            ("claude-opus-4-7", true),
            ("claude-opus-4-6-20251101", true),
            ("claude-opus-4-7-20260101", true),
            ("CLAUDE-OPUS-4-7", true),
            ("  claude-opus-4-6  ", true),
            ("claude-opus-4-5", false),
            ("claude-opus-4-5-20251015", false),
            ("claude-opus-4-8", true),
            ("claude-opus-4-8-20260601", true),
            ("anthropic.claude-opus-4-8-20260601-v1:0", true),
            ("global.anthropic.claude-opus-4-8-20260601-v1:0", true),
            ("us.anthropic.claude-opus-4-6-v1:0", true),
            ("global.anthropic.claude-sonnet-4-5-20250929-v1:0", false),
            ("claude-sonnet-4-7", false),
            ("claude-sonnet-4-5", false),
            ("claude-haiku-4-5", false),
            ("claude-opus-4-60", false),
            ("claude-opus-4-70", false),
            ("claude-opus-4-80", false),
            ("claude-opus-5", true),
            ("claude-opus-5-20260724", true),
            ("global.anthropic.claude-opus-5-20260724-v1:0", true),
            ("", false),
            ("openai/claude-opus-4-7", false),
        ] {
            assert_eq!(rejects_token_thinking(id), want, "{id:?}");
        }
    }

    #[test]
    fn test_supports_adaptive_thinking() {
        for (id, want) in [
            ("claude-opus-4-6", true),
            ("claude-opus-4-7", true),
            ("claude-opus-4-8", true),
            ("claude-opus-4-8-20260601", true),
            ("claude-opus-4.7", true),
            ("claude-sonnet-4-6", true),
            ("claude-sonnet-4-6-20251114", true),
            ("claude-sonnet-5", true),
            ("claude-opus-5", true),
            ("claude-fable-5", true),
            ("claude-mythos-5", true),
            ("claude-mythos-preview", true),
            ("claude-haiku-4-5", false),
            ("claude-sonnet-4-5", false),
            ("claude-sonnet-4-0", false),
            ("claude-opus-4-5", false),
            ("claude-opus-4-1", false),
            ("claude-opus-4-0", false),
            ("claude-opus-4-20250514", false),
            ("claude-opus-4-1-20250805", false),
            ("claude-3-opus-20240229", false),
            ("claude-3-5-sonnet-20241022", false),
            ("claude-3-7-sonnet-20250219", false),
            ("claude-3-haiku-20240307", false),
            ("anthropic.claude-opus-4-8-20260601-v1:0", true),
            ("global.anthropic.claude-sonnet-4-6-20251114-v1:0", true),
            ("us.anthropic.claude-sonnet-4-6-v1:0", true),
            ("global.anthropic.claude-sonnet-4-5-20250929-v1:0", false),
            ("us.anthropic.claude-haiku-4-5-v1:0", false),
            ("anthropic/claude-opus-4.6", true),
            ("openrouter/anthropic/claude-sonnet-4-6", true),
            ("anthropic/claude-haiku-4-5", false),
            ("CLAUDE-SONNET-4-6", true),
            ("  claude-opus-4-8  ", true),
            ("gpt-5", false),
            ("gemini-3-pro", false),
            ("", false),
        ] {
            assert_eq!(supports_adaptive_thinking(id), want, "{id:?}");
            // Superset of RejectsTokenThinking.
            if rejects_token_thinking(id) {
                assert!(supports_adaptive_thinking(id), "{id:?}");
            }
        }
    }

    #[test]
    fn test_supports_full_thinking_display() {
        for (id, want) in [
            ("claude-sonnet-4-5", true),
            ("claude-haiku-4-5", true),
            ("claude-opus-4-5", true),
            ("claude-opus-4-6", false),
            ("claude-opus-4-7", false),
            ("claude-opus-4-8", false),
            ("claude-opus-5", false),
            ("claude-sonnet-4-6", false),
            ("claude-sonnet-5", false),
            ("claude-fable-5", false),
            ("claude-mythos-5", false),
            ("global.anthropic.claude-sonnet-5-v1:0", false),
            ("anthropic/claude-sonnet-5", false),
            ("global.anthropic.claude-sonnet-4-5-20250929-v1:0", true),
        ] {
            assert_eq!(supports_full_thinking_display(id), want, "{id}");
        }
    }

    #[test]
    fn test_rejects_sampling() {
        for (id, want) in [
            ("claude-haiku-4-5", false),
            ("claude-haiku-5", true),
            ("claude-haiku-5-5", true),
            ("claude-haiku-5-5-20251001", true),
            ("vendor/claude-haiku-5", true),
            ("us.anthropic.claude-haiku-5-5", true),
            ("claude-sonnet-4-5", false),
            ("claude-sonnet-5", true),
            ("claude-opus-4-6", false),
            ("claude-opus-4-7", true),
            ("claude-fable-5", true),
            ("claude-mythos-5", true),
            ("not-a-claude-model", false),
        ] {
            assert_eq!(rejects_sampling(id), want, "{id}");
        }
    }

    #[test]
    fn anthropic_deferred_tools_rows() {
        for (id, want) in [
            ("claude-opus-5", true),
            ("claude-opus-4-5", true),
            ("claude-opus-4-5-20251101", true),
            ("claude-sonnet-4-5", true),
            ("claude-opus-4-1", false),
            ("claude-sonnet-4-0", false),
            ("claude-haiku-4-5", false),
            ("claude-fable-5", true),
            ("claude-sonnet-5", true),
        ] {
            assert_eq!(
                super::super::supports_deferred_tools("anthropic", id),
                want,
                "{id}"
            );
        }
        assert!(!super::super::supports_deferred_tools(
            "anthropic-proxy",
            "claude-opus-4-6"
        ));
    }
}
