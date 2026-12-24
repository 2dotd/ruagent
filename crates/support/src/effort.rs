//! Port of `pkg/effort`: canonical thinking-effort levels and per-provider
//! mapping helpers. Provider code should use this instead of hard-coding
//! effort strings.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// A thinking effort level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    None,
    Minimal,
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Minimal => "minimal",
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
            Level::XHigh => "xhigh",
            Level::Max => "max",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical low-to-high ordering; None (thinking off) sorts first.
const ORDERED_LEVELS: [Level; 7] = [
    Level::None,
    Level::Minimal,
    Level::Low,
    Level::Medium,
    Level::High,
    Level::XHigh,
    Level::Max,
];

fn normalize(s: &str) -> String {
    s.trim().to_lowercase()
}

fn level_from_exact(s: &str) -> Option<Level> {
    ORDERED_LEVELS.iter().copied().find(|l| l.as_str() == s)
}

fn is_adaptive_effort(l: Level) -> bool {
    matches!(
        l,
        Level::Low | Level::Medium | Level::High | Level::XHigh | Level::Max
    )
}

/// Normalises `s` (case-insensitive, trimmed) and returns the matching level.
/// Returns `None` for unknown strings, adaptive values and empty input; use
/// [`is_valid`] for full validation including adaptive forms.
pub fn parse(s: &str) -> Option<Level> {
    level_from_exact(&normalize(s))
}

/// Reports whether `s` is a recognised thinking_budget effort value: every
/// [`Level`], plain "adaptive", and "adaptive/<effort>".
pub fn is_valid(s: &str) -> bool {
    let norm = normalize(s);
    if level_from_exact(&norm).is_some() || norm == "adaptive" {
        return true;
    }
    match norm.strip_prefix("adaptive/") {
        Some(after) => level_from_exact(after).is_some_and(is_adaptive_effort),
        None => false,
    }
}

/// Reports whether `sub` is a valid effort for "adaptive/<sub>".
pub fn is_valid_adaptive(sub: &str) -> bool {
    level_from_exact(&normalize(sub)).is_some_and(is_adaptive_effort)
}

/// Human-readable list of accepted values, for error messages.
pub fn valid_names() -> &'static str {
    "none, minimal, low, medium, high, xhigh, max, adaptive, adaptive/<effort>"
}

/// Per-model thinking-level support. `true` = supported, `false` = explicitly
/// unsupported, absent = unspecified (supported by default, except the
/// explicit-only top tiers).
pub type LevelMap = HashMap<Level, bool>;

/// Top tiers few models accept; offered only when a [`LevelMap`] declares them.
fn is_explicit_only(l: Level) -> bool {
    matches!(l, Level::XHigh | Level::Max)
}

/// Ordered subset of levels a model supports. Non-reasoning models only
/// support `None`. A `None` map yields every level except the top tiers.
pub fn supported_levels(reasoning: bool, m: Option<&LevelMap>) -> Vec<Level> {
    if !reasoning {
        return vec![Level::None];
    }
    ORDERED_LEVELS
        .iter()
        .copied()
        .filter(|l| match m.and_then(|m| m.get(l)) {
            Some(v) => *v,
            None => !is_explicit_only(*l),
        })
        .collect()
}

/// Maps `requested` onto the nearest level in `supported`: unchanged if
/// supported, else scan upward first, then downward. Falls back to the first
/// supported level, or `None` when `supported` is empty.
pub fn clamp(supported: &[Level], requested: Level) -> Level {
    if supported.contains(&requested) {
        return requested;
    }
    let first = supported.first().copied().unwrap_or(Level::None);
    let Some(idx) = ORDERED_LEVELS.iter().position(|l| *l == requested) else {
        return first;
    };
    ORDERED_LEVELS[idx + 1..]
        .iter()
        .chain(ORDERED_LEVELS[..idx].iter().rev())
        .copied()
        .find(|l| supported.contains(l))
        .unwrap_or(first)
}

/// Level following `current` within `supported`, wrapping. Unknown `current`
/// yields the first supported level (or `None` when empty).
pub fn next_supported_level(supported: &[Level], current: Level) -> Level {
    if supported.is_empty() {
        return Level::None;
    }
    match supported.iter().position(|l| *l == current) {
        Some(i) => supported[(i + 1) % supported.len()],
        None => supported[0],
    }
}

/// OpenAI reasoning_effort string. Per-model gating lives in modelinfo.
pub fn for_openai(l: Level) -> Option<&'static str> {
    Some(l.as_str())
}

/// Anthropic output_config effort string; Minimal maps to low.
pub fn for_anthropic(l: Level) -> Option<&'static str> {
    match l {
        Level::Minimal => Some(Level::Low.as_str()),
        Level::Low | Level::Medium | Level::High | Level::XHigh | Level::Max => Some(l.as_str()),
        Level::None => None,
    }
}

/// Token budget for Bedrock Claude, which only supports token budgets.
pub fn bedrock_tokens(l: Level) -> Option<i64> {
    match l {
        Level::Minimal => Some(1024),
        Level::Low => Some(2048),
        Level::Medium => Some(8192),
        Level::High => Some(16384),
        Level::XHigh | Level::Max => Some(32768),
        Level::None => None,
    }
}

/// Gemini thinkingLevel string.
pub fn for_gemini(l: Level) -> Option<&'static str> {
    match l {
        Level::Minimal | Level::Low | Level::Medium | Level::High | Level::XHigh => {
            Some(l.as_str())
        }
        Level::None | Level::Max => None,
    }
}

#[cfg(test)]
mod tests {
    use super::Level::*;
    use super::*;

    #[test]
    fn test_parse() {
        let cases: &[(&str, Option<Level>)] = &[
            ("none", Some(None)),
            ("minimal", Some(Minimal)),
            ("low", Some(Low)),
            ("medium", Some(Medium)),
            ("high", Some(High)),
            ("xhigh", Some(XHigh)),
            ("max", Some(Max)),
            ("HIGH", Some(High)),
            ("  Medium  ", Some(Medium)),
            ("adaptive", Option::None),
            ("adaptive/high", Option::None),
            ("unknown", Option::None),
            ("", Option::None),
            // extra edge cases
            ("\tmax\n", Some(Max)),
            ("XHIGH", Some(XHigh)),
            ("hígh", Option::None),
        ];
        for (input, want) in cases {
            assert_eq!(parse(input), *want, "input {input:?}");
        }
    }

    #[test]
    fn test_is_valid() {
        for s in [
            "none",
            "minimal",
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "adaptive",
            "adaptive/low",
            "adaptive/medium",
            "adaptive/high",
            "adaptive/xhigh",
            "adaptive/max",
            "ADAPTIVE/HIGH",
            "  adaptive  ",
        ] {
            assert!(is_valid(s), "expected {s:?} to be valid");
        }
        for s in [
            "",
            "unknown",
            "adaptive/none",
            "adaptive/minimal",
            "adaptive/",
            "adaptive/foo",
            "adaptive/ high",
            "adaptive//high",
        ] {
            assert!(!is_valid(s), "expected {s:?} to be invalid");
        }
    }

    #[test]
    fn test_for_openai() {
        for (l, want) in [
            (None, "none"),
            (Minimal, "minimal"),
            (Low, "low"),
            (Medium, "medium"),
            (High, "high"),
            (XHigh, "xhigh"),
            (Max, "max"),
        ] {
            assert_eq!(for_openai(l), Some(want), "{l}");
        }
    }

    #[test]
    fn test_for_anthropic() {
        for (l, want) in [
            (Minimal, Some("low")),
            (Low, Some("low")),
            (Medium, Some("medium")),
            (High, Some("high")),
            (XHigh, Some("xhigh")),
            (Max, Some("max")),
            (None, Option::None),
        ] {
            assert_eq!(for_anthropic(l), want, "{l}");
        }
    }

    #[test]
    fn test_bedrock_tokens() {
        for (l, want) in [
            (Minimal, Some(1024)),
            (Low, Some(2048)),
            (Medium, Some(8192)),
            (High, Some(16384)),
            (XHigh, Some(32768)),
            (Max, Some(32768)),
            (None, Option::None),
        ] {
            assert_eq!(bedrock_tokens(l), want, "{l}");
        }
    }

    #[test]
    fn test_for_gemini() {
        for (l, want) in [
            (Minimal, Some("minimal")),
            (Low, Some("low")),
            (Medium, Some("medium")),
            (High, Some("high")),
            (XHigh, Some("xhigh")),
            (Max, Option::None),
            (None, Option::None),
        ] {
            assert_eq!(for_gemini(l), want, "{l}");
        }
    }

    #[test]
    fn test_is_valid_adaptive() {
        for s in [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "HIGH",
            "  Medium  ",
        ] {
            assert!(is_valid_adaptive(s), "expected {s:?} to be valid");
        }
        for s in [
            "",
            "none",
            "minimal",
            "unknown",
            "adaptive",
            "adaptive/high",
        ] {
            assert!(!is_valid_adaptive(s), "expected {s:?} to be invalid");
        }
    }

    fn lm(entries: &[(Level, bool)]) -> LevelMap {
        entries.iter().copied().collect()
    }

    #[test]
    fn test_supported_levels() {
        let cases: Vec<(&str, bool, Option<LevelMap>, Vec<Level>)> = vec![
            (
                "non-reasoning model only supports none",
                false,
                Some(lm(&[(XHigh, true)])),
                vec![None],
            ),
            (
                "nil map yields defaults without top tiers",
                true,
                Option::None,
                vec![None, Minimal, Low, Medium, High],
            ),
            (
                "false entry excludes level",
                true,
                Some(lm(&[(Minimal, false)])),
                vec![None, Low, Medium, High],
            ),
            (
                "xhigh requires explicit support",
                true,
                Some(lm(&[(XHigh, true)])),
                vec![None, Minimal, Low, Medium, High, XHigh],
            ),
            (
                "max requires explicit support",
                true,
                Some(lm(&[(Max, true)])),
                vec![None, Minimal, Low, Medium, High, Max],
            ),
            (
                "explicit false top tier stays excluded",
                true,
                Some(lm(&[(XHigh, false), (Max, false)])),
                vec![None, Minimal, Low, Medium, High],
            ),
            (
                "anthropic-style map without minimal",
                true,
                Some(lm(&[(Minimal, false), (XHigh, true), (Max, true)])),
                vec![None, Low, Medium, High, XHigh, Max],
            ),
            (
                "empty map behaves like nil",
                true,
                Some(LevelMap::new()),
                vec![None, Minimal, Low, Medium, High],
            ),
        ];
        for (name, reasoning, m, want) in cases {
            assert_eq!(supported_levels(reasoning, m.as_ref()), want, "{name}");
        }
    }

    #[test]
    fn test_clamp() {
        let cases: &[(&str, &[Level], Level, Level)] = &[
            (
                "supported level returned unchanged",
                &[None, Low, Medium, High],
                Medium,
                Medium,
            ),
            ("clamps upward first", &[None, Low, High], Medium, High),
            (
                "clamps downward when nothing above",
                &[None, Low, Medium, High],
                Max,
                High,
            ),
            (
                "minimal clamps up to low",
                &[None, Low, Medium],
                Minimal,
                Low,
            ),
            ("empty supported falls back to none", &[], High, None),
            ("none clamps up when unsupported", &[Low, Medium], None, Low),
        ];
        for (name, supported, requested, want) in cases {
            assert_eq!(clamp(supported, *requested), *want, "{name}");
        }
    }

    #[test]
    fn test_next_supported_level() {
        let supported = [None, Low, Medium, High];
        let cases: &[(&str, &[Level], Level, Level)] = &[
            ("advances to next", &supported, Low, Medium),
            ("wraps to first", &supported, High, None),
            ("unknown current resets to first", &supported, XHigh, None),
            ("empty supported returns none", &[], High, None),
            ("single level cycles onto itself", &[None], None, None),
            (
                "duplicates advance from first match",
                &[Low, Medium, Low, High],
                Low,
                Medium,
            ),
        ];
        for (name, levels, current, want) in cases {
            assert_eq!(next_supported_level(levels, *current), *want, "{name}");
        }
    }

    #[test]
    fn test_next_supported_level_full_cycle() {
        let m = lm(&[(Minimal, false), (XHigh, true), (Max, true)]);
        let supported = supported_levels(true, Some(&m));
        let mut cur = supported[0];
        for _ in &supported {
            cur = next_supported_level(&supported, cur);
        }
        assert_eq!(cur, supported[0]);
    }

    #[test]
    fn test_string() {
        for (l, want) in [
            (None, "none"),
            (Minimal, "minimal"),
            (Low, "low"),
            (Medium, "medium"),
            (High, "high"),
            (XHigh, "xhigh"),
            (Max, "max"),
        ] {
            assert_eq!(l.to_string(), want);
        }
    }

    #[test]
    fn test_serde_roundtrip() {
        for l in ORDERED_LEVELS {
            let json = serde_json::to_string(&l).unwrap();
            assert_eq!(json, format!("\"{}\"", l.as_str()));
            assert_eq!(serde_json::from_str::<Level>(&json).unwrap(), l);
        }
        assert!(serde_json::from_str::<Level>("\"bogus\"").is_err());
    }
}
