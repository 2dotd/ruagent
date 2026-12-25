//! Port of docker-agent `pkg/modelpicker/search.go`.
//!
//! Go scores with fzf's `algo.FuzzyMatchV1`; this is a port of that
//! algorithm (forward scan, backward shrink, `calculateScore` with fzf's
//! bonus constants), case-insensitive with smart scoring.
//!
//! Deviation: `modelcatalog.ModelChoice` is not ported yet, so
//! [`ModelChoice`] carries only the fields the search reads.

/// The searched fields of Go `modelcatalog.ModelChoice`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelChoice {
    pub name: String,
    pub r#ref: String,
    pub provider: String,
    pub model: String,
}

const SCORE_MATCH: i32 = 16;
const SCORE_GAP_START: i32 = -3;
const SCORE_GAP_EXTENSION: i32 = -1;
const BONUS_BOUNDARY: i32 = SCORE_MATCH / 2;
const BONUS_NON_WORD: i32 = SCORE_MATCH / 2;
const BONUS_CAMEL123: i32 = BONUS_BOUNDARY + SCORE_GAP_EXTENSION;
const BONUS_CONSECUTIVE: i32 = -(SCORE_GAP_START + SCORE_GAP_EXTENSION);
const BONUS_FIRST_CHAR_MULTIPLIER: i32 = 2;
const BONUS_BOUNDARY_WHITE: i32 = BONUS_BOUNDARY + 2;
const BONUS_BOUNDARY_DELIMITER: i32 = BONUS_BOUNDARY + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    White,
    NonWord,
    Delimiter,
    Lower,
    Upper,
    Letter,
    Number,
}

fn class_of(c: char) -> Class {
    match c {
        c if c.is_ascii_lowercase() => Class::Lower,
        c if c.is_ascii_uppercase() => Class::Upper,
        c if c.is_ascii_digit() => Class::Number,
        ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' => Class::White,
        '/' | ',' | ':' | ';' | '|' => Class::Delimiter,
        c if c.is_lowercase() => Class::Lower,
        c if c.is_uppercase() => Class::Upper,
        c if c.is_numeric() => Class::Number,
        c if c.is_alphabetic() => Class::Letter,
        c if c.is_whitespace() => Class::White,
        _ => Class::NonWord,
    }
}

fn bonus_for(prev: Class, cur: Class) -> i32 {
    if cur > Class::NonWord {
        match prev {
            Class::White => return BONUS_BOUNDARY_WHITE,
            Class::Delimiter => return BONUS_BOUNDARY_DELIMITER,
            Class::NonWord => return BONUS_BOUNDARY,
            _ => {}
        }
    }
    if (prev == Class::Lower && cur == Class::Upper) || (prev != Class::Number && cur == Class::Number) {
        return BONUS_CAMEL123;
    }
    match cur {
        Class::NonWord | Class::Delimiter => BONUS_NON_WORD,
        Class::White => BONUS_BOUNDARY_WHITE,
        _ => 0,
    }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// fzf `FuzzyMatchV1` (case-insensitive): `(score, matched)`.
fn fuzzy_match_v1(text: &[char], pattern: &[char]) -> (i32, bool) {
    if pattern.is_empty() {
        return (0, true);
    }
    let mut pidx = 0;
    let (mut sidx, mut eidx) = (None, None);
    for (i, &c) in text.iter().enumerate() {
        if lower(c) == pattern[pidx] {
            sidx.get_or_insert(i);
            pidx += 1;
            if pidx == pattern.len() {
                eidx = Some(i + 1);
                break;
            }
        }
    }
    let (Some(mut sidx), Some(eidx)) = (sidx, eidx) else {
        return (0, false);
    };
    // Shrink from the end to the latest start.
    let mut pidx = pattern.len();
    for i in (sidx..eidx).rev() {
        if lower(text[i]) == pattern[pidx - 1] {
            pidx -= 1;
            if pidx == 0 {
                sidx = i;
                break;
            }
        }
    }
    (calculate_score(text, pattern, sidx, eidx), true)
}

fn calculate_score(text: &[char], pattern: &[char], sidx: usize, eidx: usize) -> i32 {
    let (mut pidx, mut score, mut in_gap, mut consecutive, mut first_bonus) = (0, 0, false, 0, 0);
    let mut prev = if sidx > 0 { class_of(text[sidx - 1]) } else { Class::White };
    for &c in &text[sidx..eidx] {
        let class = class_of(c);
        if pidx < pattern.len() && lower(c) == pattern[pidx] {
            score += SCORE_MATCH;
            let mut bonus = bonus_for(prev, class);
            if consecutive == 0 {
                first_bonus = bonus;
            } else {
                if bonus >= BONUS_BOUNDARY && bonus > first_bonus {
                    first_bonus = bonus;
                }
                bonus = bonus.max(first_bonus).max(BONUS_CONSECUTIVE);
            }
            score += if pidx == 0 { bonus * BONUS_FIRST_CHAR_MULTIPLIER } else { bonus };
            in_gap = false;
            consecutive += 1;
            pidx += 1;
        } else {
            score += if in_gap { SCORE_GAP_EXTENSION } else { SCORE_GAP_START };
            in_gap = true;
            consecutive = 0;
            first_bonus = 0;
        }
        prev = class;
    }
    score
}

/// Go `Score`: fzf match score for a choice; empty query matches with 0.
pub fn score(choice: &ModelChoice, query: &str) -> (i32, bool) {
    let q = query.trim();
    if q.is_empty() {
        return (0, true);
    }
    let text: Vec<char> = format!("{} {} {} {}", choice.name, choice.provider, choice.model, choice.r#ref)
        .chars()
        .collect();
    let pattern: Vec<char> = q.to_lowercase().chars().collect();
    fuzzy_match_v1(&text, &pattern)
}

/// Go `Filter`: matches ranked by score (stable); empty query keeps order.
pub fn filter(choices: &[ModelChoice], query: &str) -> Vec<ModelChoice> {
    if query.trim().is_empty() {
        return choices.to_vec();
    }
    let mut m: Vec<(i32, &ModelChoice)> = choices
        .iter()
        .filter_map(|c| match score(c, query) {
            (s, true) => Some((s, c)),
            _ => None,
        })
        .collect();
    m.sort_by_key(|b| std::cmp::Reverse(b.0));
    m.into_iter().map(|(_, c)| c.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(n: &str) -> ModelChoice {
        ModelChoice {
            name: n.into(),
            ..Default::default()
        }
    }

    #[test]
    fn fuzzy_model_metadata_search() {
        let choices = vec![
            ModelChoice {
                name: "Claude Sonnet".into(),
                r#ref: "sonnet".into(),
                provider: "anthropic".into(),
                model: "claude-sonnet-4-6".into(),
            },
            ModelChoice {
                name: "GPT Five".into(),
                r#ref: "gpt".into(),
                provider: "openai".into(),
                model: "gpt-5".into(),
            },
        ];
        let m = filter(&choices, "cldsn46");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].r#ref, "sonnet");
    }

    #[test]
    fn stable_ranking() {
        let (low, high) = (named("m-o-d-e-l"), named("model"));
        let (ls, ok1) = score(&low, "model");
        let (hs, ok2) = score(&high, "model");
        assert!(ok1 && ok2);
        assert!(hs > ls, "{hs} > {ls}");
        let choices = vec![low.clone(), high.clone(), high.clone(), named("unrelated")];
        assert_eq!(filter(&choices, "model"), vec![high.clone(), high, low]);
        assert!(filter(&choices, "missing").is_empty());
        assert!(filter(&[], "model").is_empty());
    }

    #[test]
    fn equal_scores_and_empty_query_preserve_order() {
        let c = vec![
            ModelChoice { name: "model".into(), r#ref: "second".into(), ..Default::default() },
            ModelChoice { name: "model".into(), r#ref: "first".into(), ..Default::default() },
        ];
        assert_eq!(score(&c[0], "model").0, score(&c[1], "model").0);
        assert_eq!(filter(&c, "model"), c);
        assert_eq!(filter(&c, "  "), c);
        assert_eq!(score(&c[0], ""), (0, true));
    }

    #[test]
    fn unicode_and_case() {
        assert!(score(&named("Größe Modell"), "GRÖ").1);
        assert!(!score(&named("abc"), "abcd").1);
    }
}
