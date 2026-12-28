//! Stand-in for `pkg/tui/components/completion` (`completion.go`),
//! providing `Item`, `MatchMode`, and `FilterItems` needed by
//! `ui/autocomplete.rs`. Replaced when `pkg/tui/components/completion`
//! is ported to `ruagent-tui`.

use ruagent_support::fuzzy::fzfalgo::{fuzzy_match_v1, Tables};
use ruagent_support::fuzzy::fzfutil::to_chars;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMode {
    Fuzzy,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Item {
    pub label: String,
    pub description: String,
    pub value: String,
    pub pinned: bool,
    pub disabled: bool,
}

pub fn filter_items(items: &[Item], query: &str, match_mode: MatchMode) -> Vec<Item> {
    if query.is_empty() {
        return items.to_vec();
    }

    let mut filtered: Vec<Item> = items.iter().filter(|item| item.pinned).cloned().collect();
    let lower_query = query.to_lowercase();
    let pattern: Vec<u32> = lower_query.chars().map(|c| c as u32).collect();
    let tables = Tables::uninitialized();

    let mut matches: Vec<(Item, i32)> = Vec::new();
    for item in items {
        if item.pinned {
            continue;
        }
        let mut matched = false;
        let mut score = 0;
        match match_mode {
            MatchMode::Prefix => {
                let lower_label = item.label.to_lowercase();
                let lower_val = item
                    .value
                    .strip_prefix('/')
                    .unwrap_or(&item.value)
                    .to_lowercase();
                if lower_label.starts_with(&lower_query) || lower_val.starts_with(&lower_query) {
                    matched = true;
                    score = 1000 - item.label.len() as i32;
                }
            }
            MatchMode::Fuzzy => {
                let chars = to_chars(item.label.as_bytes());
                let (res, _) =
                    fuzzy_match_v1(&tables, false, false, true, &chars, &pattern, true);
                if res.start >= 0 {
                    matched = true;
                    score = res.score;
                }
            }
        }
        if matched {
            matches.push((item.clone(), score));
        }
    }

    matches.sort_by_key(|b| std::cmp::Reverse(b.1));
    for (item, _) in matches {
        filtered.push(item);
    }
    filtered
}
