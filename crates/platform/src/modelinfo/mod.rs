//! Subset of docker-agent `pkg/modelinfo`: model-name predicates used by the
//! defaults pipeline and the OpenAI/Anthropic clients, plus the thinking-level
//! ladder (`thinking_levels.rs`). Store-backed capability resolution is
//! deferred (see docs/port/model.md).

mod caps;
mod claude;
mod thinking_levels;
mod vertex;
pub use caps::*;
pub use claude::*;
pub use thinking_levels::*;
pub use vertex::*;

use crate::catalog::{self, ApiFlavor};
use crate::modelsdev::{Id, Store};

const OPENAI_QUALIFIER_PREFIX: &str = "openai/";

/// Lowercase + trim; gateway paths reduce to the last segment, keeping an
/// `openai/` qualifier when the previous segment is `openai`.
pub(crate) fn normalize(model_id: &str) -> String {
    let m = model_id.trim().to_lowercase();
    let Some((prefix, last)) = m.rsplit_once('/') else {
        return m;
    };
    let prev = prefix.rsplit_once('/').map_or(prefix, |(_, s)| s);
    if prev == "openai" {
        format!("{OPENAI_QUALIFIER_PREFIX}{last}")
    } else {
        last.to_string()
    }
}

pub(crate) fn normalize_openai(model_id: &str) -> String {
    let m = normalize(model_id);
    m.strip_prefix(OPENAI_QUALIFIER_PREFIX)
        .map(str::to_string)
        .unwrap_or(m)
}

fn leading_int(s: &str) -> (i64, usize) {
    let w = s.bytes().take_while(u8::is_ascii_digit).count();
    if w == 0 {
        return (0, 0);
    }
    (s[..w].parse().unwrap_or(0), w)
}

/// `gpt-<major>[.<minor>][-suffix]`, major >= 5, at most two digits each.
fn gpt_generation(model_id: &str) -> Option<(i64, i64)> {
    let m = normalize_openai(model_id);
    let rest = m.strip_prefix("gpt-")?;
    let (maj, w) = leading_int(rest);
    if w == 0 || w > 2 || maj < 5 {
        return None;
    }
    let rest = &rest[w..];
    if rest.is_empty() || rest.starts_with('-') {
        return Some((maj, 0));
    }
    let rest = rest.strip_prefix('.')?;
    let (mn, mw) = leading_int(rest);
    if mw == 0 || mw > 2 {
        return None;
    }
    let tail = &rest[mw..];
    if !tail.is_empty() && !tail.starts_with('-') {
        return None;
    }
    Some((maj, mn))
}

fn at_least_gpt(model_id: &str, major: i64, minor: i64) -> bool {
    gpt_generation(model_id).is_some_and(|(maj, mn)| maj > major || (maj == major && mn >= minor))
}

fn gpt_five_minor(model_id: &str) -> Option<i64> {
    let m = normalize_openai(model_id);
    let rest = m.strip_prefix("gpt-5.")?;
    let (minor, w) = leading_int(rest);
    if w == 0 || w > 2 {
        return None;
    }
    let tail = &rest[w..];
    (tail.is_empty() || tail.starts_with('-')).then_some(minor)
}

fn is_o_series(m: &str) -> bool {
    m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4")
}

fn is_date_only(s: &str) -> bool {
    let b = s.as_bytes();
    if s.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return false;
    }
    let year: u32 = s[0..4].parse().unwrap_or(0);
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    if !(1..=12).contains(&month) {
        return false;
    }
    // Go validates with time.Parse(time.DateOnly, …), which rejects day 0 and
    // days beyond the (leap-aware) month length, e.g. "2026-02-30".
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) {
                29
            } else {
                28
            }
        }
    };
    (1..=days).contains(&day)
}

pub fn supports_responses_api(model_id: &str) -> bool {
    let m = normalize_openai(model_id);
    if m.starts_with("gpt-4.1")
        || m.starts_with("gpt-5")
        || m.starts_with("codex")
        || m.contains("-codex")
    {
        return true;
    }
    if gpt_generation(&m).is_some_and(|(maj, _)| maj >= 6) {
        return true;
    }
    is_o_series(&m)
}

/// OpenAI branch of `SupportsDeferredTools` (the Anthropic branch lands with wave 3).
fn openai_supports_deferred_tools(provider: &str, model_id: &str) -> bool {
    let m = normalize_openai(model_id);
    if gpt_generation(&m).is_some_and(|(maj, _)| maj >= 6) {
        return true;
    }
    match m.as_str() {
        "gpt-5.4" | "gpt-5.4-mini" | "gpt-5.5" | "gpt-5.6-luna" | "gpt-5.6-sol"
        | "gpt-5.6-terra" => true,
        "gpt-5.4-pro" => provider == "openai",
        _ => false,
    }
}

/// Port of `SupportsDeferredTools`.
pub fn supports_deferred_tools(provider: &str, model_id: &str) -> bool {
    let provider = provider.trim().to_lowercase();
    match provider.as_str() {
        "openai" | "chatgpt" => openai_supports_deferred_tools(&provider, model_id),
        "anthropic" => claude::anthropic_supports_deferred_tools(model_id),
        _ => false,
    }
}

pub fn supports_hosted_tool_search(provider: &str, model_id: &str) -> bool {
    let provider = provider.trim().to_lowercase();
    if provider != "openai" {
        return false;
    }
    let mut m = normalize_openai(model_id);
    if m.len() > "-2006-01-02".len() {
        let cut = m.len() - "2006-01-02".len();
        if m.as_bytes()[cut - 1] == b'-' && is_date_only(&m[cut..]) {
            m.truncate(cut - 1);
        }
    }
    m == "gpt-5.6" || openai_supports_deferred_tools(&provider, &m)
}

pub fn uses_reasoning_effort(model_id: &str) -> bool {
    let m = normalize_openai(model_id);
    if m.starts_with("gpt-5-chat") {
        return false;
    }
    if gpt_generation(&m).is_some_and(|(maj, _)| maj >= 6) {
        return true;
    }
    is_o_series(&m) || m.starts_with("gpt-5")
}

pub fn always_reasons(model_id: &str) -> bool {
    is_o_series(&normalize_openai(model_id))
}

fn is_gpt6_sol_or_luna(model_id: &str) -> bool {
    let m = normalize_openai(model_id);
    for model in ["gpt-6-sol", "gpt-6-luna"] {
        if m == model {
            return true;
        }
        if let Some(snapshot) = m.strip_prefix(&format!("{model}-")) {
            return is_date_only(snapshot);
        }
    }
    false
}

pub fn openai_supports_none_effort(model_id: &str) -> bool {
    gpt_five_minor(model_id).is_some_and(|m| m >= 6) || is_gpt6_sol_or_luna(model_id)
}

pub fn openai_supports_chat_tools_with_none_effort(model_id: &str) -> bool {
    is_gpt6_sol_or_luna(model_id)
}

pub fn openai_rejects_tools_with_reasoning_effort(model_id: &str) -> bool {
    at_least_gpt(model_id, 5, 4)
}

pub fn openai_supports_explicit_prompt_cache(model_id: &str) -> bool {
    at_least_gpt(model_id, 5, 6)
}

pub fn has_openai_qualifier(model_id: &str) -> bool {
    model_id
        .trim()
        .to_lowercase()
        .starts_with(OPENAI_QUALIFIER_PREFIX)
}

pub fn is_openai_vendor(provider: &str, model_id: &str) -> bool {
    let p = provider.trim().to_lowercase();
    catalog::lookup(&p).api_flavor == Some(ApiFlavor::OpenAI) || has_openai_qualifier(model_id)
}

/// Go `geminiGeneration`: major version and variant suffix of a normalized
/// Google Gemini 3+ model id of the form
/// "gemini-<major>[.<minor>|-<minor>]-<variant>" (e.g. "gemini-3.1-pro-preview",
/// "gemini-4-hydrogen"). `None` for pre-Gemini-3, malformed, or
/// OpenAI-qualified ids.
pub fn gemini_generation(model_id: &str) -> Option<(i64, String)> {
    let m = normalize(model_id);
    let rest = m.strip_prefix("gemini-")?;
    let (maj, w) = leading_int(rest);
    if w != 1 || maj < 3 {
        return None;
    }
    let rest = &rest[w..];
    if rest.len() < 2 {
        return None;
    }
    match rest.as_bytes()[0] {
        b'-' => {
            let after = &rest[1..];
            let (_, mw) = leading_int(after);
            if mw == 0 {
                return Some((maj, after.to_string()));
            }
            if mw <= 2 && after.len() > mw + 1 && after.as_bytes()[mw] == b'-' {
                return Some((maj, after[mw + 1..].to_string()));
            }
            None
        }
        b'.' => {
            let (_, mw) = leading_int(&rest[1..]);
            if mw == 0 || mw > 2 {
                return None;
            }
            let tail = &rest[1 + mw..];
            if tail.len() < 2 || !tail.starts_with('-') {
                return None;
            }
            Some((maj, tail[1..].to_string()))
        }
        _ => None,
    }
}

/// Go `UsesThinkingLevel`: Gemini 3+ models configure thinking with levels
/// (`thinkingLevel`) rather than token budgets.
pub fn uses_thinking_level(model_id: &str) -> bool {
    gemini_generation(model_id).is_some()
}

/// Go `HasGoogleQualifier`: "google/" or "gemini/" vendor qualification, the
/// convention gateways (Vercel AI Gateway, OpenRouter, Cloudflare AI Gateway)
/// use to route Google's Gemini models through a shared endpoint.
pub fn has_google_qualifier(model_id: &str) -> bool {
    let m = model_id.trim().to_lowercase();
    m.starts_with("google/") || m.starts_with("gemini/")
}

fn bedrock_claude_model_name(m: &str) -> Option<&str> {
    if let Some(bare) = m.strip_prefix("anthropic.") {
        return bare.starts_with("claude-").then_some(bare);
    }
    let (_, rest) = m.split_once('.')?;
    let bare = rest.strip_prefix("anthropic.")?;
    bare.starts_with("claude-").then_some(bare)
}

pub fn is_bedrock_claude_id(model_id: &str) -> bool {
    bedrock_claude_model_name(&normalize(model_id)).is_some()
}

/// Port of `IsClaude` with a nil store (the request hot-path form): the
/// models.dev family lookup is skipped and only name patterns decide.
pub fn is_claude(id: &Id) -> bool {
    is_bedrock_claude_id(&id.model) || normalize(&id.model).starts_with("claude-")
}

/// Go `IsClaude` with a store: the models.dev family wins when the model
/// is catalogued, otherwise the name patterns of [`is_claude`] decide.
pub fn is_claude_with_store(store: Option<&Store>, id: &Id) -> bool {
    let family = lookup_family(store, id);
    if !family.is_empty() {
        return is_claude_family(&family);
    }
    is_claude(id)
}

/// Go `LookupFamily`: the models.dev family ("claude-opus", "gpt", ...), or
/// "" when the store is absent, the id incomplete or the model unknown.
pub fn lookup_family(store: Option<&Store>, id: &Id) -> String {
    let Some(store) = store else {
        return String::new();
    };
    if id.provider.is_empty() || id.model.is_empty() {
        return String::new();
    }
    store.get_model(id).map(|m| m.family).unwrap_or_default()
}

/// Go `IsClaudeFamily`.
pub fn is_claude_family(family: &str) -> bool {
    family.starts_with("claude-")
}

/// Port of `ContextLimit`: catalogue context window, or `fallback` when unknown.
pub fn context_limit(store: Option<&Store>, id: &Id, fallback: i64) -> i64 {
    store
        .and_then(|s| s.get_model(id).ok())
        .map(|m| m.limit.context)
        .filter(|n| *n > 0)
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_reduces_gateway_paths() {
        assert_eq!(normalize(" GPT-5 "), "gpt-5");
        assert_eq!(normalize("openrouter/anthropic/claude-x"), "claude-x");
        assert_eq!(normalize("openai/gpt-5-nano"), "openai/gpt-5-nano");
        assert_eq!(normalize("vercel/openai/gpt-5"), "openai/gpt-5");
        assert_eq!(normalize_openai("openai/gpt-5-nano"), "gpt-5-nano");
    }

    #[test]
    fn gpt_generation_parsing() {
        assert_eq!(gpt_generation("gpt-5"), Some((5, 0)));
        assert_eq!(gpt_generation("gpt-5.6-sol"), Some((5, 6)));
        assert_eq!(gpt_generation("gpt-6-astra"), Some((6, 0)));
        assert_eq!(gpt_generation("gpt-4o"), None);
        assert_eq!(gpt_generation("gpt-5x"), None);
        assert_eq!(gpt_generation("gpt-5.123"), None);
        assert_eq!(gpt_generation("gpt-5.6x"), None);
    }

    #[test]
    fn supports_responses_api_cases() {
        for yes in [
            "gpt-4.1",
            "gpt-4.1-mini",
            "gpt-5",
            "gpt-5-mini",
            "codex-mini",
            "gpt-5-codex",
            "o1",
            "o3-mini",
            "o4-mini",
            "gpt-6-astra",
            "openai/gpt-5",
        ] {
            assert!(supports_responses_api(yes), "{yes}");
        }
        for no in [
            "gpt-4o",
            "gpt-4o-mini",
            "gpt-3.5-turbo",
            "llama3",
            "claude-sonnet-5",
        ] {
            assert!(!supports_responses_api(no), "{no}");
        }
    }

    #[test]
    fn uses_reasoning_effort_cases() {
        assert!(uses_reasoning_effort("o3"));
        assert!(uses_reasoning_effort("gpt-5-mini"));
        assert!(uses_reasoning_effort("gpt-6"));
        assert!(!uses_reasoning_effort("gpt-5-chat-latest"));
        assert!(!uses_reasoning_effort("gpt-4o"));
        assert!(always_reasons("o1-pro"));
        assert!(!always_reasons("gpt-5"));
    }

    #[test]
    fn none_effort_cases() {
        assert!(openai_supports_none_effort("gpt-5.6"));
        assert!(openai_supports_none_effort("gpt-5.10-mini"));
        assert!(!openai_supports_none_effort("gpt-5.5"));
        assert!(openai_supports_none_effort("gpt-6-sol"));
        assert!(openai_supports_none_effort("gpt-6-luna-2026-03-01"));
        assert!(!openai_supports_none_effort("gpt-6-sol-preview"));
        assert!(openai_supports_chat_tools_with_none_effort("gpt-6-sol"));
        assert!(!openai_supports_chat_tools_with_none_effort("gpt-5.6"));
        assert!(openai_rejects_tools_with_reasoning_effort("gpt-5.4"));
        assert!(!openai_rejects_tools_with_reasoning_effort("gpt-5.3"));
    }

    #[test]
    fn openai_vendor_cases() {
        assert!(is_openai_vendor("openai", "anything"));
        assert!(is_openai_vendor(" OpenAI ", "x"));
        assert!(is_openai_vendor("chatgpt", "x"));
        assert!(is_openai_vendor("openrouter", "openai/gpt-5"));
        assert!(!is_openai_vendor("xai", "gpt-5.6"));
        assert!(!is_openai_vendor("mistral", "x"));
    }

    #[test]
    fn hosted_tool_search_cases() {
        assert!(supports_hosted_tool_search("openai", "gpt-5.6"));
        assert!(supports_hosted_tool_search("openai", "gpt-5.6-2026-01-02"));
        assert!(supports_hosted_tool_search("OpenAI", "gpt-5.4-pro"));
        assert!(supports_hosted_tool_search("openai", "gpt-6-astra"));
        assert!(!supports_hosted_tool_search("chatgpt", "gpt-5.6"));
        assert!(!supports_hosted_tool_search("openai", "gpt-5.3"));
    }

    #[test]
    fn supports_deferred_tools_cases() {
        assert!(supports_deferred_tools("openai", "gpt-5.4"));
        assert!(supports_deferred_tools("chatgpt", "gpt-5.5"));
        assert!(supports_deferred_tools("openai", "gpt-6"));
        assert!(supports_deferred_tools("openai", "gpt-5.4-pro"));
        assert!(!supports_deferred_tools("chatgpt", "gpt-5.4-pro"));
        assert!(!supports_deferred_tools("openai", "gpt-4o"));
        assert!(!supports_deferred_tools("mistral", "gpt-5.4"));
    }

    #[test]
    fn is_claude_name_patterns() {
        let id = |m: &str| crate::modelsdev::new_id("x", m);
        assert!(is_claude(&id("claude-sonnet-4-5")));
        assert!(is_claude(&id("anthropic/claude-opus-4.6")));
        assert!(is_claude(&id("us.anthropic.claude-3-7-sonnet")));
        assert!(!is_claude(&id("openai/claude-opus-4-7")));
        assert!(!is_claude(&id("gpt-4o")));
    }

    #[test]
    fn bedrock_claude_ids() {
        assert!(is_bedrock_claude_id("anthropic.claude-sonnet-4-5"));
        assert!(is_bedrock_claude_id("us.anthropic.claude-opus-4"));
        assert!(is_bedrock_claude_id("global.anthropic.claude-haiku"));
        assert!(!is_bedrock_claude_id("amazon.nova-pro"));
        assert!(!is_bedrock_claude_id("anthropic.titan"));
    }

    #[test]
    fn context_limit_fallback() {
        use crate::modelsdev::{new_id, Limit, Model};
        let s = Store::new().with_model(
            new_id("openai", "m"),
            Model {
                limit: Limit {
                    context: 1000,
                    output: 0,
                },
                ..Default::default()
            },
        );
        assert_eq!(context_limit(Some(&s), &new_id("openai", "m"), 0), 1000);
        assert_eq!(context_limit(Some(&s), &new_id("openai", "x"), 7), 7);
        assert_eq!(context_limit(None, &new_id("openai", "m"), 0), 0);
    }

    /// Go `TestGeminiGeneration` (modelinfo_test.go), every row.
    #[test]
    fn test_gemini_generation() {
        let cases: &[(&str, i64, &str, bool)] = &[
            ("gemini-4-hydrogen", 4, "hydrogen", true),
            ("gemini-4-neon", 4, "neon", true),
            ("gemini-4-carbon", 4, "carbon", true),
            ("gemini-4-argon", 4, "argon", true),
            ("gemini-4-hydrogen@eu", 4, "hydrogen@eu", true),
            ("gemini-4.1-neon", 4, "neon", true),
            ("gemini-3-pro", 3, "pro", true),
            ("gemini-3.1-pro-preview", 3, "pro-preview", true),
            ("gemini-3.8-flash", 3, "flash", true),
            ("gemini-3-8-flash", 3, "flash", true),
            ("google/gemini-4-neon", 4, "neon", true),
            ("vercel/google/gemini-4-carbon", 4, "carbon", true),
            ("GEMINI-4-HYDROGEN", 4, "hydrogen", true),
            ("gemini-5-foo", 5, "foo", true),
            // Pre-Gemini-3, malformed, or OpenAI-qualified ids.
            ("gemini-2.5-flash", 0, "", false),
            ("gemini-2.0-flash", 0, "", false),
            ("gemini-1.5-pro", 0, "", false),
            ("gemini-3", 0, "", false),
            ("gemini-4", 0, "", false),
            ("gemini-4-", 0, "", false),
            ("gemini-30-pro", 0, "", false),
            ("gemini-3.", 0, "", false),
            ("gemini-3.1", 0, "", false),
            ("gemini-3.1-", 0, "", false),
            ("gemini-3-1", 0, "", false),
            ("gemini-3.1pro", 0, "", false),
            ("gemini-3.-pro", 0, "", false),
            ("gemini-3.20260709-pro", 0, "", false),
            ("gemini-embedding-2", 0, "", false),
            ("openai/gemini-4-hydrogen", 0, "", false),
            ("", 0, "", false),
        ];
        for (model, want_major, want_variant, want_ok) in cases {
            let got = gemini_generation(model);
            assert_eq!(got.is_some(), *want_ok, "ok mismatch {model:?}");
            if *want_ok {
                assert_eq!(
                    got,
                    Some((*want_major, want_variant.to_string())),
                    "{model:?}"
                );
            }
        }
    }

    /// Go `TestUsesThinkingLevel`, every row.
    #[test]
    fn test_uses_thinking_level() {
        for m in [
            "gemini-3-pro",
            "gemini-3-pro-preview",
            "gemini-3-flash",
            "gemini-3-flash-preview",
            "gemini-3.1-pro-preview",
            "gemini-3.1-flash-preview",
            "gemini-3.5-pro",
            "gemini-3.5-flash",
            "gemini-3.8-flash",
            "gemini-3-8-flash",
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-4-argon",
            "gemini-4-hydrogen@eu",
            "gemini-4.1-neon",
            // case-insensitive
            "GEMINI-3-PRO",
            "GEMINI-4-HYDROGEN",
            "  gemini-3-pro  ",
            "  gemini-4-neon  ",
            // provider-qualified id
            "google/gemini-3-pro",
            "google/gemini-4-carbon",
            "gemini-3.1-flash-image",
            "google/gemini-3.1-flash-image",
        ] {
            assert!(uses_thinking_level(m), "{m:?} should match");
        }
        for m in [
            "gemini-2.5-flash",
            "gemini-2.5-pro",
            "gemini-2.0-flash",
            "gemini-1.5-pro",
            "gpt-4o",
            "claude-sonnet-4-0",
            // no trailing separator
            "gemini-3",
            "gemini-4",
            // trailing dash with no variant
            "gemini-4-",
            // "0" is neither '-' nor '.'
            "gemini-30-pro",
            // dot with no version digit or dash
            "gemini-3.",
            // dot-version but no trailing dash
            "gemini-3.1",
            // dot with no minor digits
            "gemini-3.-pro",
            "",
            // An "openai/" qualifier must NOT be stripped by the generic
            // normalize(): a weird qualified id naming a Gemini model must not
            // be recognized as level-based thinking just because it starts
            // with the gateway's OpenAI vendor prefix.
            "openai/gemini-3-pro",
            "openai/gemini-4-hydrogen",
        ] {
            assert!(!uses_thinking_level(m), "{m:?} should not match");
        }
    }

    /// Go `TestHasGoogleQualifier`, every row.
    #[test]
    fn test_has_google_qualifier() {
        for (model_id, want) in [
            ("google/gemini-4-neon", true),
            ("GOOGLE/gemini-4-carbon", true),
            ("  gemini/gemini-4-argon  ", true),
            ("gemini-4-neon", false),
            ("openai/gemini-4-neon", false),
            ("anthropic/claude-sonnet-5.5", false),
            ("", false),
        ] {
            assert_eq!(has_google_qualifier(model_id), want, "{model_id}");
        }
    }
}
