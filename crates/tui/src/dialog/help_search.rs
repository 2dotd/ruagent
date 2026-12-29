//! Port of `docker-agent/pkg/tui/dialog/help_search.go`.

use std::cmp::Ordering;

use regex::Regex;

use crate::bubbles::key::Binding;

use super::help::HelpSection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HelpSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

#[derive(Debug, Clone, Copy, Default)]
struct HelpTextMatch {
    span: Option<HelpSpan>,
    score: i32,
}

struct HelpTerm {
    text: String,
    pattern: Regex,
}

impl HelpTerm {
    fn r#match(&self, text: &str) -> HelpTextMatch {
        let mut best = HelpTextMatch::default();
        for m in self.pattern.find_iter(text) {
            let start = m.start();
            let end = m.end();
            let before = text[..start].chars().next_back();
            let after = text[end..].chars().next();
            let score = if start == 0 && end == text.len() {
                4
            } else if !before.is_some_and(help_word_rune) && !after.is_some_and(help_word_rune) {
                3
            } else if !before.is_some_and(help_word_rune) {
                2
            } else {
                1
            };
            if score > best.score {
                best = HelpTextMatch {
                    span: Some(HelpSpan { start, end }),
                    score,
                };
            }
        }
        best
    }

    fn match_keys(&self, keys: &[String]) -> HelpTextMatch {
        let mut best = HelpTextMatch::default();
        let mut offset = 0usize;
        for alias in keys {
            let mut m = self.r#match(alias);
            if m.score == 0 {
                m = self.match_compact_chord(alias);
            }
            if m.score > best.score {
                if let Some(ref mut span) = m.span {
                    span.start += offset;
                    span.end += offset;
                }
                best = m;
            }
            offset += alias.len() + ", ".len();
        }
        best
    }

    fn match_compact_chord(&self, alias: &str) -> HelpTextMatch {
        let mut remaining = self.text.as_str();
        for (start, r) in alias.char_indices() {
            if r == '+' {
                continue;
            }
            let Some(next) = remaining.chars().next() else {
                break;
            };
            let mut lower = r.to_lowercase();
            if lower.next() != Some(next) || lower.next().is_some() {
                break;
            }
            remaining = &remaining[next.len_utf8()..];
            if remaining.is_empty() {
                let end = start + r.len_utf8();
                return HelpTextMatch {
                    span: Some(HelpSpan { start: 0, end }),
                    score: 1,
                };
            }
        }
        HelpTextMatch::default()
    }
}

fn help_word_rune(r: char) -> bool {
    r.is_alphabetic() || r.is_numeric() || is_unicode_mark(r)
}

fn is_unicode_mark(r: char) -> bool {
    // Non-ASCII combining marks.
    ('\u{0300}'..='\u{036F}').contains(&r)
        || ('\u{1AB0}'..='\u{1AFF}').contains(&r)
        || ('\u{1DC0}'..='\u{1DFF}').contains(&r)
        || ('\u{20D0}'..='\u{20FF}').contains(&r)
        || ('\u{FE20}'..='\u{FE2F}').contains(&r)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HelpRank {
    exact_key: bool,
    direct: i32,
    score: i32,
}

fn compare_help_rank(a: HelpRank, b: HelpRank) -> Ordering {
    b.exact_key
        .cmp(&a.exact_key)
        .then_with(|| b.direct.cmp(&a.direct))
        .then_with(|| b.score.cmp(&a.score))
}

#[derive(Clone)]
pub(crate) struct HelpBindingMatch {
    pub(crate) binding: Binding,
    pub(crate) rank: HelpRank,
    pub(crate) keys: Vec<HelpSpan>,
    pub(crate) desc: Vec<HelpSpan>,
}

impl HelpBindingMatch {
    pub(crate) fn description(&self) -> String {
        capitalize_first(&self.binding.help().desc)
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub(crate) struct HelpMatch {
    pub(crate) section: usize,
    pub(crate) title: Vec<HelpSpan>,
    pub(crate) note: Vec<HelpSpan>,
    pub(crate) rows: Vec<HelpBindingMatch>,
    pub(crate) rank: HelpRank,
}

pub(crate) fn match_shortcuts(sections: &[HelpSection], words: &[&str]) -> Vec<HelpMatch> {
    let terms: Vec<HelpTerm> = words
        .iter()
        .filter_map(|word| {
            let pat = format!("(?i){}", regex::escape(word));
            Regex::new(&pat).ok().map(|pattern| HelpTerm {
                text: word.to_lowercase(),
                pattern,
            })
        })
        .collect();

    let mut matches = Vec::new();
    for (i, section) in sections.iter().enumerate() {
        let mut m = HelpMatch {
            section: i,
            title: Vec::new(),
            note: Vec::new(),
            rows: Vec::new(),
            rank: HelpRank::default(),
        };
        let mut section_scores = vec![0i32; terms.len()];
        let mut section_wide = true;
        for (j, term) in terms.iter().enumerate() {
            let title = term.r#match(&section.title);
            let note = term.r#match(&section.note);
            add_help_span(&mut m.title, title);
            add_help_span(&mut m.note, note);
            section_scores[j] = title.score.max(note.score);
            m.rank.score += section_scores[j];
            section_wide = section_wide && section_scores[j] > 0;
        }
        for binding in &section.bindings {
            if !binding.enabled() {
                continue;
            }
            let Some(row) = match_help_binding(binding, &terms, &section_scores) else {
                continue;
            };
            if section_wide {
                if compare_help_rank(row.rank, m.rank) == Ordering::Less {
                    m.rank = row.rank;
                }
                m.rows.push(row);
            } else {
                let rank = row.rank;
                matches.push(HelpMatch {
                    section: i,
                    title: m.title.clone(),
                    note: m.note.clone(),
                    rows: vec![row],
                    rank,
                });
            }
        }
        if section_wide {
            m.rows.sort_by(|a, b| compare_help_rank(a.rank, b.rank));
            matches.push(m);
        }
    }
    matches.sort_by(|a, b| compare_help_rank(a.rank, b.rank));
    matches
}

fn match_help_binding(
    binding: &Binding,
    terms: &[HelpTerm],
    section_scores: &[i32],
) -> Option<HelpBindingMatch> {
    let mut m = HelpBindingMatch {
        binding: binding.clone(),
        rank: HelpRank::default(),
        keys: Vec::new(),
        desc: Vec::new(),
    };
    if terms.len() == 1 {
        m.rank.exact_key = binding
            .keys()
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(&terms[0].text));
    }
    let description = m.description();
    for (i, term) in terms.iter().enumerate() {
        let keys = term.match_keys(binding.keys());
        let desc = term.r#match(&description);
        add_help_span(&mut m.keys, keys);
        add_help_span(&mut m.desc, desc);
        let direct = keys.score.max(desc.score);
        if direct > 0 {
            m.rank.direct += 1;
            m.rank.score += direct;
        } else if section_scores[i] > 0 {
            m.rank.score += section_scores[i];
        } else {
            return None;
        }
    }
    Some(m)
}

fn add_help_span(spans: &mut Vec<HelpSpan>, m: HelpTextMatch) {
    if m.score == 0 {
        return;
    }
    let Some(span) = m.span else {
        return;
    };
    let pos = spans
        .binary_search_by_key(&span.start, |s| s.start)
        .unwrap_or_else(|e| e);
    spans.insert(pos, span);
}
