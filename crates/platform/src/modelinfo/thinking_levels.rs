//! Port of `pkg/modelinfo/thinking_levels.go`: the ordered thinking-effort
//! levels a reasoning-capable model accepts for user-selectable cycling. It
//! combines the provider API's effort vocabulary with per-model gating of the
//! optional top tiers: not every model accepts xhigh or max, and offering them
//! blindly makes the API reject the request.

use ruagent_support::effort::{supported_levels, Level, LevelMap};

use super::claude;
use super::{
    at_least_gpt, bedrock_claude_model_name, gemini_generation, has_google_qualifier,
    is_openai_vendor, leading_int, normalize,
};

/// Go `SupportedThinkingLevels`: the ordered thinking-effort levels a
/// reasoning-capable model accepts for user-selectable cycling. Callers are
/// expected to have already established that the model reasons at all.
pub fn supported_thinking_levels(provider: &str, model_id: &str) -> Vec<Level> {
    supported_levels(true, thinking_level_map(provider, model_id).as_ref())
}

/// Go `thinkingLevelMap`: builds the per-model capability map consumed by
/// [`supported_levels`].
fn thinking_level_map(provider: &str, model_id: &str) -> Option<LevelMap> {
    let mut family = provider_family(provider);
    // Mirrors Go's switch: the first matching case wins and skips the rest.
    if family != "openai" && is_openai_vendor(provider, model_id) {
        // A gateway (Vercel AI Gateway, OpenRouter, ...) fronts many vendors'
        // models under one provider name; an explicit "openai/" qualifier on
        // the model id pins its effort vocabulary to OpenAI's regardless of
        // which gateway provider name is configured.
        family = "openai".to_string();
    } else if family != "google" && has_google_qualifier(model_id) {
        family = "google".to_string();
    }
    match family.as_str() {
        "anthropic" => {
            // The Anthropic effort scale starts at low (ForAnthropic maps
            // minimal onto low), so offering minimal would duplicate low.
            let mut m = LevelMap::new();
            m.insert(Level::Minimal, false);
            for top in anthropic_top_efforts(model_id) {
                m.insert(top, true);
            }
            Some(m)
        }
        "openai" => {
            let mut m = LevelMap::new();
            for top in openai_top_efforts(model_id) {
                m.insert(top, true);
            }
            if openai_drops_minimal_effort(model_id) {
                // gpt-5.6+ (including every later generation, e.g. gpt-6)
                // dropped minimal from its accepted efforts; offering it would
                // make the TUI's Shift+Tab cycle land on a value the API 400s on.
                m.insert(Level::Minimal, false);
            }
            (!m.is_empty()).then_some(m)
        }
        "google" => {
            let mut m = LevelMap::new();
            for top in gemini_top_efforts(model_id) {
                m.insert(top, true);
            }
            if gemini_drops_minimal_effort(model_id) {
                // Gemini 4+ dropped minimal from its accepted thinking levels;
                // offering it would make Shift+Tab cycling land on a value the
                // API rejects.
                m.insert(Level::Minimal, false);
            }
            (!m.is_empty()).then_some(m)
        }
        // Unknown providers (e.g. dmr) get the conservative low/medium/high
        // scale; minimal is far from universally accepted.
        _ => {
            let mut m = LevelMap::new();
            m.insert(Level::Minimal, false);
            Some(m)
        }
    }
}

/// Go `providerFamily`: normalises a provider type onto the model family whose
/// API defines the thinking-level vocabulary, tolerating aliases such as
/// "amazon-bedrock" (hosting Anthropic models), "vertexai" (Gemini), or
/// "chatgpt" (the Codex backend, which serves OpenAI models).
fn provider_family(provider_type: &str) -> String {
    let p = normalize(provider_type);
    if p.contains("anthropic") || p.contains("claude") || p.contains("bedrock") {
        "anthropic".to_string()
    } else if p.contains("google") || p.contains("gemini") || p.contains("vertex") {
        "google".to_string()
    } else if p.contains("openai") || p.contains("azure") || p.contains("chatgpt") {
        "openai".to_string()
    } else {
        p
    }
}

/// Go `anthropicTopEfforts`: the explicit-only effort tiers (xhigh and/or max)
/// a Claude model accepts beyond the universal low/medium/high ladder, in
/// canonical ascending order. Empty for models that top out at high.
///
/// xhigh and max are independent capabilities, not a single ladder: Opus 4.6
/// and Sonnet 4.6 accept max without xhigh, while Opus 4.7+, Fable 5 and
/// Mythos 5 accept both. Returning the supported subset (rather than one "top"
/// tier) lets the Shift+Tab cycle offer every tier a model really has.
///
/// Authoritative per-level availability:
/// https://platform.claude.com/docs/en/build-with-claude/effort
///
/// Works on bare Anthropic IDs ("claude-opus-4-7", "claude-opus-4.7") as well
/// as Bedrock-style IDs with regional prefixes ("us.anthropic.claude-opus-4-7").
fn anthropic_top_efforts(model_id: &str) -> Vec<Level> {
    let (has_xhigh, has_max) = anthropic_top_tier_support(&normalize(model_id));
    match (has_xhigh, has_max) {
        (true, true) => vec![Level::XHigh, Level::Max],
        (false, true) => vec![Level::Max],
        (true, false) => vec![Level::XHigh],
        (false, false) => Vec::new(),
    }
}

/// Go `anthropicTopTierSupport`: whether the normalized Claude model id `m`
/// accepts the xhigh and max effort tiers. The capability matrix it encodes is
/// quoted in [`anthropic_top_efforts`]'s authoritative reference.
fn anthropic_top_tier_support(m: &str) -> (bool, bool) {
    if claude::lookup_claude5(m).is_some() {
        return (true, true);
    }
    let m = bedrock_claude_model_name(m).unwrap_or(m);
    if m.contains("fable") {
        // Fable 5: both xhigh and max.
        return (true, true);
    }
    if m.contains("mythos") {
        // Mythos model ids are inferred from the effort reference (no
        // catalogue entry yet): every variant accepts max, and the full
        // release adds xhigh while the preview tops out at max.
        return (!m.contains("preview"), true);
    }
    // Claude Opus 5+ ships the full effort ladder (xhigh and max), matching
    // Opus 4.7+.
    if m.contains("opus") {
        if let Some((major, _)) = claude::claude_opus_sonnet_version(m) {
            if major >= 5 {
                return (true, true);
            }
        }
    }
    let Some((family, minor)) = claude_family_minor(m) else {
        return (false, false);
    };
    match family {
        "opus" if minor >= 7 => (true, true),
        "opus" if minor == 6 => (false, true),
        "sonnet" if minor >= 6 => (false, true),
        _ => (false, false),
    }
}

/// Go `claudeFamilyMinor`: extracts the family ("opus" or "sonnet") and minor
/// version from a normalized Claude id of the form "...<family>-4-<minor>" or
/// "...<family>-4.<minor>". `None` for other families and for date-stamped 4.0
/// ids such as "claude-opus-4-20250514", whose long digit run is a date, not a
/// minor version.
fn claude_family_minor(m: &str) -> Option<(&'static str, i64)> {
    for fam in ["opus", "sonnet"] {
        let Some((_, rest)) = m.split_once(&format!("{fam}-4")) else {
            continue;
        };
        // Go returns (not continues) on a missing separator or a digit run
        // wider than two, so a malformed first match rejects the whole id.
        let &first = rest.as_bytes().first()?;
        if first != b'-' && first != b'.' {
            return None;
        }
        let (minor, width) = leading_int(&rest[1..]);
        if width == 0 || width > 2 {
            return None;
        }
        return Some((fam, minor));
    }
    None
}

/// Go `openAITopEfforts`: the explicit-only effort tiers (xhigh and/or max) an
/// OpenAI model accepts beyond the universal minimal/low/medium/high ladder.
/// OpenAI's ladder is cumulative (unlike Anthropic's independent tiers):
/// gpt-5.2+ adds xhigh, gpt-5.6+ adds max on top — and gpt-6 and every later
/// generation inherit the full gpt-5.6+ ladder via [`at_least_gpt`], so a new
/// GPT generation needs no code change here. The o-series and gpt-5/5.0/5.1
/// top out at high.
fn openai_top_efforts(model_id: &str) -> Vec<Level> {
    if at_least_gpt(model_id, 5, 6) {
        vec![Level::XHigh, Level::Max]
    } else if at_least_gpt(model_id, 5, 2) {
        vec![Level::XHigh]
    } else {
        Vec::new()
    }
}

/// Go `openAIDropsMinimalEffort`: whether an OpenAI model rejects "minimal".
/// Unlike "none", this restriction applies to every GPT generation from 5.6 on.
fn openai_drops_minimal_effort(model_id: &str) -> bool {
    at_least_gpt(model_id, 5, 6)
}

/// Go `geminiTopEfforts`: the explicit-only effort tiers a Gemini model
/// accepts beyond low/medium/high. Gemini 4 Hydrogen and Neon accept xhigh;
/// Carbon, Argon, and earlier Gemini families top out at high.
/// https://ai.google.dev/gemini-api/docs/thinking#thinking-levels
fn gemini_top_efforts(model_id: &str) -> Vec<Level> {
    let Some((maj, variant)) = gemini_generation(model_id) else {
        return Vec::new();
    };
    if maj < 4 {
        return Vec::new();
    }
    let variant = variant.split('@').next().unwrap_or("");
    let variant = variant.split(':').next().unwrap_or("");
    let head = variant.split('-').next().unwrap_or("");
    match head {
        "hydrogen" | "neon" => vec![Level::XHigh],
        _ => Vec::new(),
    }
}

/// Go `geminiDropsMinimalEffort`: whether a Gemini model rejects "minimal".
/// Gemini 4+ models do not support minimal.
fn gemini_drops_minimal_effort(model_id: &str) -> bool {
    gemini_generation(model_id).is_some_and(|(maj, _)| maj >= 4)
}

#[cfg(test)]
mod tests {
    use super::super::{
        gpt_five_minor, openai_rejects_tools_with_reasoning_effort,
        openai_supports_chat_tools_with_none_effort, openai_supports_explicit_prompt_cache,
        openai_supports_none_effort,
    };
    use super::*;
    use ruagent_support::effort::Level::*;

    /// Go `TestSupportedThinkingLevels` (thinking_levels_test.go), every row.
    #[test]
    fn test_supported_thinking_levels() {
        let cases: &[(&str, &str, &[Level])] = &[
            // claude sonnet tops out at high
            ("anthropic", "claude-sonnet-4-5", &[None, Low, Medium, High]),
            // claude haiku tops out at high
            (
                "anthropic",
                "claude-haiku-4-5-20251001",
                &[None, Low, Medium, High],
            ),
            // claude opus 4.5 tops out at high
            ("anthropic", "claude-opus-4-5", &[None, Low, Medium, High]),
            // date-stamped opus 4.0 tops out at high
            (
                "anthropic",
                "claude-opus-4-20250514",
                &[None, Low, Medium, High],
            ),
            // claude opus 4.6 gets max but not xhigh
            (
                "anthropic",
                "claude-opus-4-6",
                &[None, Low, Medium, High, Max],
            ),
            // claude opus 4.7 gets xhigh and max
            (
                "anthropic",
                "claude-opus-4-7",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // claude opus 4.8 gets xhigh and max
            (
                "anthropic",
                "claude-opus-4-8",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // claude sonnet 4.6 gets max but not xhigh
            (
                "anthropic",
                "claude-sonnet-4-6",
                &[None, Low, Medium, High, Max],
            ),
            // dotted opus version
            (
                "anthropic",
                "claude-opus-4.6",
                &[None, Low, Medium, High, Max],
            ),
            // bedrock regional opus 4.7 gets xhigh and max
            (
                "amazon-bedrock",
                "us.anthropic.claude-opus-4-7",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // bedrock regional sonnet 4.6 gets max but not xhigh
            (
                "amazon-bedrock",
                "global.anthropic.claude-sonnet-4-6",
                &[None, Low, Medium, High, Max],
            ),
            // bedrock sonnet tops out at high
            (
                "amazon-bedrock",
                "anthropic.claude-sonnet-4-5-20250929-v1:0",
                &[None, Low, Medium, High],
            ),
            // claude opus 5 gets xhigh and max
            (
                "anthropic",
                "claude-opus-5",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // bedrock claude opus 5 gets xhigh and max
            (
                "amazon-bedrock",
                "us.anthropic.claude-opus-5-20260724",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // claude fable gets xhigh and max
            (
                "anthropic",
                "claude-fable-5",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // claude mythos 5 gets xhigh and max
            (
                "anthropic",
                "claude-mythos-5",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // claude mythos preview gets max but not xhigh
            (
                "anthropic",
                "claude-mythos-preview",
                &[None, Low, Medium, High, Max],
            ),
            // gpt-5 tops out at high
            ("openai", "gpt-5", &[None, Minimal, Low, Medium, High]),
            // gpt-5.1 tops out at high
            (
                "openai",
                "gpt-5.1-codex",
                &[None, Minimal, Low, Medium, High],
            ),
            // gpt-5.2 gets xhigh
            (
                "openai",
                "gpt-5.2",
                &[None, Minimal, Low, Medium, High, XHigh],
            ),
            // gpt-5.4 variant gets xhigh
            (
                "openai_responses",
                "gpt-5.4-mini",
                &[None, Minimal, Low, Medium, High, XHigh],
            ),
            // gpt-5.6 gets xhigh, max, and drops minimal
            ("openai", "gpt-5.6", &[None, Low, Medium, High, XHigh, Max]),
            // gpt-5.6-sol gets xhigh, max, and drops minimal
            (
                "openai",
                "gpt-5.6-sol",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // gpt-5.6-terra gets xhigh, max, and drops minimal
            (
                "openai_responses",
                "gpt-5.6-terra",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // gpt-5.6-luna gets xhigh, max, and drops minimal
            (
                "openai",
                "gpt-5.6-luna",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // gpt-5.7 (future minor) keeps xhigh, max, and dropped minimal
            ("openai", "gpt-5.7", &[None, Low, Medium, High, XHigh, Max]),
            // gpt-6-astra gets the full gpt-5.6+ ladder (xhigh, max, dropped
            // minimal) even though it rejects wire 'none'
            (
                "openai",
                "gpt-6-astra",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // chatgpt provider maps to the openai scale
            ("chatgpt", "gpt-5.6", &[None, Low, Medium, High, XHigh, Max]),
            // chatgpt provider with gpt-5.2 gets the openai scale (including minimal)
            (
                "chatgpt",
                "gpt-5.2",
                &[None, Minimal, Low, Medium, High, XHigh],
            ),
            // o-series tops out at high
            ("openai", "o3", &[None, Minimal, Low, Medium, High]),
            // gemini 3 pro has no xhigh
            (
                "google",
                "gemini-3-pro-preview",
                &[None, Minimal, Low, Medium, High],
            ),
            // vertex alias maps to gemini scale
            (
                "vertexai",
                "gemini-3-flash-preview",
                &[None, Minimal, Low, Medium, High],
            ),
            // gemini 4 hydrogen gets xhigh and drops minimal
            (
                "google",
                "gemini-4-hydrogen",
                &[None, Low, Medium, High, XHigh],
            ),
            // gemini 4 neon gets xhigh and drops minimal
            ("google", "gemini-4-neon", &[None, Low, Medium, High, XHigh]),
            // vertex gemini 4 neon gets xhigh and drops minimal
            (
                "vertexai",
                "gemini-4-neon@us",
                &[None, Low, Medium, High, XHigh],
            ),
            // gemini 4 carbon drops minimal and tops out at high
            ("google", "gemini-4-carbon", &[None, Low, Medium, High]),
            // gemini 4 argon drops minimal and tops out at high
            ("google", "gemini-4-argon", &[None, Low, Medium, High]),
            // unknown provider gets conservative scale
            ("dmr", "deepseek-r1", &[None, Low, Medium, High]),
            // vercel with openai/ qualified gpt-5.6-sol resolves to the openai
            // scale (xhigh, max, no minimal)
            (
                "vercel",
                "openai/gpt-5.6-sol",
                &[None, Low, Medium, High, XHigh, Max],
            ),
            // vercel without the openai/ qualifier keeps the conservative scale
            ("vercel", "gpt-5.6", &[None, Low, Medium, High]),
            // vercel with a non-openai qualified model is not reclassified
            (
                "vercel",
                "anthropic/claude-sonnet-5-5",
                &[None, Low, Medium, High],
            ),
            // vercel with google/ qualified gemini-4-neon resolves to google
            // scale (xhigh, no minimal)
            (
                "vercel",
                "google/gemini-4-neon",
                &[None, Low, Medium, High, XHigh],
            ),
            // openrouter with google/ qualified gemini-4-carbon resolves to
            // google scale (high, no minimal)
            (
                "openrouter",
                "google/gemini-4-carbon",
                &[None, Low, Medium, High],
            ),
            // openrouter with google/ qualified gemini-3-flash-preview includes minimal
            (
                "openrouter",
                "google/gemini-3-flash-preview",
                &[None, Minimal, Low, Medium, High],
            ),
        ];
        for (provider, model_id, want) in cases {
            assert_eq!(
                &supported_thinking_levels(provider, model_id),
                want,
                "{provider}/{model_id}"
            );
        }
    }

    /// Go `TestOpenAITopEfforts`, every row.
    #[test]
    fn test_openai_top_efforts() {
        let cases: &[(&str, &[Level])] = &[
            ("gpt-5", &[]),
            ("gpt-5.1-codex", &[]),
            ("o3", &[]),
            ("gpt-5.2", &[XHigh]),
            ("gpt-5.4-mini", &[XHigh]),
            ("gpt-5.6", &[XHigh, Max]),
            ("gpt-5.6-sol", &[XHigh, Max]),
            ("gpt-5.6-terra", &[XHigh, Max]),
            ("gpt-5.6-luna", &[XHigh, Max]),
            ("gpt-5.7", &[XHigh, Max]),
            ("GPT-5.6-SOL", &[XHigh, Max]),
            // gpt-6 inherits the full gpt-5.6+ ladder via at_least_gpt.
            ("gpt-6-astra", &[XHigh, Max]),
            ("gpt-6", &[XHigh, Max]),
            // Valid hyphen-delimited snapshot form: still a real gpt-5.6 minor.
            ("gpt-5.6-2026-07-09", &[XHigh, Max]),
            // Vercel-style "openai/" qualified id: normalize strips the qualifier.
            ("openai/gpt-5.6-sol", &[XHigh, Max]),
            // Malformed/date-shaped minors must not parse as gpt-5.6+.
            ("gpt-5.6foo", &[]),
            ("gpt-5.6.20260709", &[]),
            ("gpt-5.20260709", &[]),
            ("gpt-5.", &[]),
            ("gpt-5.abc", &[]),
        ];
        for (model_id, want) in cases {
            assert_eq!(&openai_top_efforts(model_id), want, "{model_id}");
        }
    }

    /// Go `TestGPTFiveMinor`: exercises gptFiveMinor's syntactic
    /// boundary/width checks directly.
    #[test]
    fn test_gpt_five_minor() {
        let cases: &[(&str, i64, bool)] = &[
            // Valid: bare minor and known variant suffixes.
            ("gpt-5.6", 6, true),
            ("gpt-5.6-sol", 6, true),
            ("gpt-5.6-terra", 6, true),
            ("gpt-5.6-luna", 6, true),
            ("gpt-5.2", 2, true),
            ("gpt-5.4-mini", 4, true),
            // Valid: sensible future minors.
            ("gpt-5.7", 7, true),
            ("gpt-5.9-sol", 9, true),
            // Valid: hyphen-delimited dated snapshot form.
            ("gpt-5.6-2026-07-09", 6, true),
            ("gpt-5.6-sol-2026-07-09", 6, true),
            // Valid: case-insensitive.
            ("GPT-5.6-SOL", 6, true),
            // Valid: gateway "openai/" qualifier is stripped before parsing.
            ("openai/gpt-5.6-sol", 6, true),
            // Invalid: not a gpt-5.x id at all.
            ("gpt-5", 0, false),
            ("gpt-4.1", 0, false),
            ("o3", 0, false),
            ("", 0, false),
            // Invalid: no digits after the dot.
            ("gpt-5.", 0, false),
            ("gpt-5.abc", 0, false),
            // Invalid: suffix glued directly onto the digits without a hyphen boundary.
            ("gpt-5.6foo", 0, false),
            // Invalid: dot-separated digit run after the minor looks like a
            // second version/date component, not a suffix.
            ("gpt-5.6.20260709", 0, false),
            // Invalid: an 8-digit run is a date, not a 1-2 digit minor version.
            ("gpt-5.20260709", 0, false),
            // Invalid: minor wider than two digits in general.
            ("gpt-5.666", 0, false),
        ];
        for (model_id, want_minor, want_ok) in cases {
            let got = gpt_five_minor(model_id);
            assert_eq!(got.is_some(), *want_ok, "ok mismatch {model_id:?}");
            if *want_ok {
                assert_eq!(got, Some(*want_minor), "minor mismatch {model_id:?}");
            }
        }
    }

    /// Go `TestOpenAISupportsNoneEffort`, every row.
    #[test]
    fn test_openai_supports_none_effort() {
        let cases: &[(&str, bool)] = &[
            ("gpt-5", false),
            ("gpt-5.2", false),
            ("gpt-5.4-mini", false),
            ("gpt-5.5", false),
            ("gpt-5.6", true),
            ("gpt-5.6-sol", true),
            ("gpt-5.6-terra", true),
            ("gpt-5.6-luna", true),
            ("gpt-5.7", true),
            ("o3", false),
            ("claude-opus-4-7", false),
            // Valid hyphen-delimited snapshot form.
            ("gpt-5.6-2026-07-09", true),
            // Vercel-style "openai/" qualified id.
            ("openai/gpt-5.6-sol", true),
            ("openai/gpt-5.2", false),
            // Malformed/date-shaped minors must not be treated as gpt-5.6+.
            ("gpt-5.6foo", false),
            ("gpt-5.6.20260709", false),
            ("gpt-5.20260709", false),
        ];
        for (model_id, want) in cases {
            assert_eq!(openai_supports_none_effort(model_id), *want, "{model_id}");
        }
    }

    /// Go `TestOpenAISupportsNoneEffort_GPT6Variants`, every row (both the
    /// none-effort and the chat-tools-with-none predicates).
    #[test]
    fn test_openai_supports_none_effort_gpt6_variants() {
        let cases: &[(&str, bool)] = &[
            ("gpt-6-sol", true),
            ("gpt-6-luna", true),
            ("gpt-6-sol-2026-09-22", true),
            ("gpt-6-luna-2026-09-22", true),
            ("openai/gpt-6-sol", true),
            ("vercel/openai/gpt-6-luna-2026-09-22", true),
            (" GPT-6-LUNA ", true),
            ("gpt-6-astra", false),
            ("openai/gpt-6-astra-2026-09-04", false),
            ("gpt-6", false),
            ("gpt-6-terra", false),
            ("gpt-6.1-sol", false),
            ("gpt-7-luna", false),
            ("gpt-6-solar", false),
            ("gpt-6-lunatic", false),
            ("gpt-6-sol-pro", false),
            ("gpt-6-luna-", false),
            ("gpt-6-sol-2026-99-22", false),
            ("gpt-6-sol-2026-02-30", false),
            ("gpt-6-luna-2026-9-22", false),
            ("gpt-6-luna-2026-09-22-extra", false),
        ];
        for (model_id, want) in cases {
            assert_eq!(
                openai_supports_none_effort(model_id),
                *want,
                "none {model_id:?}"
            );
            assert_eq!(
                openai_supports_chat_tools_with_none_effort(model_id),
                *want,
                "chat-tools {model_id:?}"
            );
        }
    }

    /// Go `TestOpenAIDropsMinimalEffort`, every row.
    #[test]
    fn test_openai_drops_minimal_effort() {
        let cases: &[(&str, bool)] = &[
            ("gpt-5", false),
            ("gpt-5.2", false),
            ("gpt-5.5", false),
            ("gpt-5.6", true),
            ("gpt-5.6-sol", true),
            ("gpt-6-astra", true),
            ("gpt-6", true),
            ("gpt-7", true),
            ("o3", false),
            ("claude-opus-4-7", false),
        ];
        for (model_id, want) in cases {
            assert_eq!(openai_drops_minimal_effort(model_id), *want, "{model_id}");
        }
    }

    /// Go `TestOpenAISupportsExplicitPromptCache`, every row.
    #[test]
    fn test_openai_supports_explicit_prompt_cache() {
        let cases: &[(&str, bool)] = &[
            ("gpt-5", false),
            ("gpt-5.2", false),
            ("gpt-5.5", false),
            ("gpt-5.6", true),
            ("gpt-5.6-sol", true),
            ("gpt-5.6-terra", true),
            ("gpt-5.7", true),
            ("o3", false),
            ("claude-opus-4-7", false),
            // Valid hyphen-delimited snapshot form.
            ("gpt-5.6-2026-07-09", true),
            // Vercel-style "openai/" qualified id.
            ("openai/gpt-5.6-sol", true),
            ("openai/gpt-5.2", false),
            // Malformed/date-shaped minors must not be treated as gpt-5.6+.
            ("gpt-5.6foo", false),
            ("gpt-5.20260709", false),
            // gpt-6 inherits explicit prompt-cache support via at_least_gpt.
            ("gpt-6-astra", true),
            ("gpt-6", true),
        ];
        for (model_id, want) in cases {
            assert_eq!(
                openai_supports_explicit_prompt_cache(model_id),
                *want,
                "{model_id}"
            );
        }
    }

    /// Go `TestOpenAIRejectsToolsWithReasoningEffort`, every row.
    #[test]
    fn test_openai_rejects_tools_with_reasoning_effort() {
        let cases: &[(&str, bool)] = &[
            ("gpt-5", false),
            ("gpt-5.1-codex", false),
            ("gpt-5.2", false),
            ("o3-mini", false),
            ("claude-opus-4-7", false),
            ("gpt-5.4", true),
            ("gpt-5.4-mini", true),
            ("gpt-5.5", true),
            ("gpt-5.6", true),
            ("gpt-5.6-terra", true),
            ("gpt-6-astra", true),
            ("gpt-6", true),
            ("gpt-7", true),
            ("openai/gpt-5.4", true),
        ];
        for (model_id, want) in cases {
            assert_eq!(
                openai_rejects_tools_with_reasoning_effort(model_id),
                *want,
                "{model_id}"
            );
        }
    }

    /// Go `TestAnthropicTopEfforts`, every row.
    #[test]
    fn test_anthropic_top_efforts() {
        let cases: &[(&str, &[Level])] = &[
            // Tops out at high (no explicit-only tier).
            ("claude-sonnet-4-5", &[]),
            ("claude-haiku-4-5-20251001", &[]),
            ("claude-opus-4-5", &[]),
            ("claude-opus-4-1-20250805", &[]),
            ("claude-opus-4-20250514", &[]),
            // Max without xhigh.
            ("claude-opus-4-6", &[Max]),
            ("claude-opus-4-6-v1", &[Max]),
            ("claude-opus-4.6", &[Max]),
            ("claude-sonnet-4-6", &[Max]),
            ("claude-sonnet-4-6-20260101", &[Max]),
            ("claude-mythos-preview", &[Max]),
            // Both xhigh and max.
            ("claude-opus-4-7", &[XHigh, Max]),
            ("claude-opus-4-8", &[XHigh, Max]),
            ("claude-opus-5", &[XHigh, Max]),
            ("claude-opus-5-20260724", &[XHigh, Max]),
            ("us.anthropic.claude-opus-5", &[XHigh, Max]),
            ("claude-fable-5", &[XHigh, Max]),
            ("claude-mythos-5", &[XHigh, Max]),
            // Bedrock-style identifiers with regional prefixes: the prefix is
            // stripped before both the numeric and the name-matched
            // (fable/mythos) branches, so all of them must resolve through it.
            ("global.anthropic.claude-opus-4-6-v1", &[Max]),
            ("us.anthropic.claude-opus-4-7", &[XHigh, Max]),
            ("global.anthropic.claude-sonnet-4-6", &[Max]),
            ("us.anthropic.claude-fable-5", &[XHigh, Max]),
            ("global.anthropic.claude-mythos-preview", &[Max]),
            // Case-insensitive.
            ("CLAUDE-OPUS-4-7", &[XHigh, Max]),
        ];
        for (model_id, want) in cases {
            assert_eq!(&anthropic_top_efforts(model_id), want, "{model_id}");
        }
    }

    /// Go `TestGeminiTopEfforts`, every row.
    #[test]
    fn test_gemini_top_efforts() {
        let cases: &[(&str, &[Level])] = &[
            ("gemini-4-hydrogen", &[XHigh]),
            ("gemini-4-neon", &[XHigh]),
            ("gemini-4-hydrogen@eu", &[XHigh]),
            ("gemini-4-neon:free", &[XHigh]),
            ("gemini-4-hydrogen-preview", &[XHigh]),
            ("google/gemini-4-neon", &[XHigh]),
            ("GEMINI-4-HYDROGEN", &[XHigh]),
            ("gemini-4-carbon", &[]),
            ("gemini-4-argon", &[]),
            ("gemini-4-argon-contributor", &[]),
            ("gemini-4-hydrogenic", &[]),
            ("gemini-3.8-flash", &[]),
            ("gemini-3-pro-preview", &[]),
            ("gemini-2.5-pro", &[]),
            ("openai/gemini-4-hydrogen", &[]),
        ];
        for (model_id, want) in cases {
            assert_eq!(&gemini_top_efforts(model_id), want, "{model_id}");
        }
    }

    /// Go `TestGeminiDropsMinimalEffort`, every row.
    #[test]
    fn test_gemini_drops_minimal_effort() {
        let cases: &[(&str, bool)] = &[
            ("gemini-4-hydrogen", true),
            ("gemini-4-neon", true),
            ("gemini-4-carbon", true),
            ("gemini-4-argon", true),
            ("gemini-4.1-hydrogen", true),
            ("gemini-5-foo", true),
            ("gemini-3.8-flash", false),
            ("gemini-3-pro-preview", false),
            ("gemini-2.5-flash", false),
            ("openai/gemini-4-hydrogen", false),
        ];
        for (model_id, want) in cases {
            assert_eq!(gemini_drops_minimal_effort(model_id), *want, "{model_id}");
        }
    }
}
