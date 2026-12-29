//! Port of `pkg/tui/components/tool/editfile/wordiff.go` (tokenizer
//! slice): splits a line into word/whitespace/punctuation runs so
//! word-level diffs highlight natural edit boundaries instead of the
//! rune boundaries a plain rune diff would produce.
//!
//! Tokens are sliced from the source instead of being re-encoded, so the
//! token stream stays byte-identical to the line — segment offsets must
//! line up with the text the future word-emphasis applier slices.

/// Go's `kindIdent` / `kindSpace` / `kindOther` (`iota` in wordiff.go).
const KIND_IDENT: i32 = 0;
const KIND_SPACE: i32 = 1;
const KIND_OTHER: i32 = 2;

/// Go's `tokenizeForWordDiff` (wordiff.go:31-66). An empty line yields no
/// tokens (Go: nil). Identifier and whitespace runs are coalesced; every
/// other rune is emitted alone so a lone added bracket or comma shows up
/// as a precise highlight.
pub fn tokenize_for_word_diff(line: &str) -> Vec<String> {
    if line.is_empty() {
        return Vec::new();
    }

    let mut tokens = Vec::new();
    let mut start = 0;
    let mut current_kind = -1;

    // Byte offsets of each rune; `&str` guarantees valid UTF-8, so this
    // walk matches Go's `utf8.DecodeRuneInString` iteration.
    for (i, r) in line.char_indices() {
        let k = rune_kind(r);
        if k != current_kind || (k != KIND_IDENT && k != KIND_SPACE) {
            if i > start {
                tokens.push(line[start..i].to_owned());
            }
            start = i;
            current_kind = k;
        }
    }
    if start < line.len() {
        tokens.push(line[start..].to_owned());
    }

    tokens
}

/// Go's `runeKind` (wordiff.go:68-84). Deviation: Go's `unicode.IsLetter`
/// / `unicode.IsDigit` map onto Rust's `is_alphabetic` / `is_numeric`,
/// which are slightly broader (letter/other numerals); ASCII identifier
/// characters behave identically.
fn rune_kind(r: char) -> i32 {
    if r.is_alphabetic() || r.is_numeric() || r == '_' {
        KIND_IDENT
    } else if r.is_whitespace() {
        KIND_SPACE
    } else {
        KIND_OTHER
    }
}
/// Go `wordSegment`: a run of a line, marked when it is part of the edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordSegment {
    pub text: String,
    pub changed: bool,
}

fn seg(text: &str, changed: bool) -> WordSegment {
    WordSegment {
        text: text.to_string(),
        changed,
    }
}

/// One replaced span in token indices (Go `lcs.Diff`).
struct TokenDiff {
    start: usize,
    end: usize,
    repl_start: usize,
    repl_end: usize,
}

/// Token-level LCS diff (Go `lcs.DiffLines`). Lines are short, so a plain
/// O(n·m) table is fine. Deviation: tie-breaking may differ from Go's
/// Myers implementation; both produce a minimal edit.
fn diff_tokens(a: &[String], b: &[String]) -> Vec<TokenDiff> {
    let (n, m) = (a.len(), b.len());
    let mut l = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i][j] = if a[i] == b[j] {
                l[i + 1][j + 1] + 1
            } else {
                l[i + 1][j].max(l[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut open: Option<(usize, usize)> = None;
    let close = |open: &mut Option<(usize, usize)>, out: &mut Vec<TokenDiff>, i, j| {
        if let Some((s, rs)) = open.take() {
            out.push(TokenDiff {
                start: s,
                end: i,
                repl_start: rs,
                repl_end: j,
            });
        }
    };
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            close(&mut open, &mut out, i, j);
            i += 1;
            j += 1;
        } else {
            open.get_or_insert((i, j));
            if j < m && (i == n || l[i][j + 1] >= l[i + 1][j]) {
                j += 1;
            } else {
                i += 1;
            }
        }
    }
    close(&mut open, &mut out, i, j);
    out
}

/// Go `diffWords`: segments both lines on word-token boundaries.
pub fn diff_words(old_line: &str, new_line: &str) -> (Vec<WordSegment>, Vec<WordSegment>) {
    if old_line == new_line {
        let s = vec![seg(old_line, false)];
        return (s.clone(), s);
    }
    let old_tokens = tokenize_for_word_diff(old_line);
    let new_tokens = tokenize_for_word_diff(new_line);
    let whole = || {
        (
            vec![seg(old_line, !old_line.is_empty())],
            vec![seg(new_line, !new_line.is_empty())],
        )
    };
    if old_tokens.is_empty() || new_tokens.is_empty() {
        return whole();
    }

    let mut old_segs = Vec::new();
    let mut new_segs = Vec::new();
    let push = |segs: &mut Vec<WordSegment>, tokens: &[String], changed: bool| {
        let text = tokens.concat();
        if !text.is_empty() {
            segs.push(WordSegment { text, changed });
        }
    };
    let (mut old_pos, mut new_pos) = (0, 0);
    for d in diff_tokens(&old_tokens, &new_tokens) {
        if d.start > old_pos {
            push(&mut old_segs, &old_tokens[old_pos..d.start], false);
        }
        if d.repl_start > new_pos {
            push(&mut new_segs, &new_tokens[new_pos..d.repl_start], false);
        }
        push(&mut old_segs, &old_tokens[d.start..d.end], true);
        push(&mut new_segs, &new_tokens[d.repl_start..d.repl_end], true);
        old_pos = d.end;
        new_pos = d.repl_end;
    }
    push(&mut old_segs, &old_tokens[old_pos..], false);
    push(&mut new_segs, &new_tokens[new_pos..], false);

    if !any_changed(&old_segs) && !any_changed(&new_segs) {
        return whole();
    }
    (old_segs, new_segs)
}

/// Go `minWordDiffSimilarity`: below this Dice coefficient the lines are
/// unrelated rewrites and get no word emphasis.
const MIN_WORD_DIFF_SIMILARITY: f64 = 0.40;
/// Go `maxWordDiffIslands`: caps disjoint highlighted runs per line.
const MAX_WORD_DIFF_ISLANDS: usize = 5;

/// Go `diffWordsForDisplay`: empty for both sides when emphasis would
/// mislead (dissimilar lines) or be too fragmented.
pub fn diff_words_for_display(
    old_line: &str,
    new_line: &str,
) -> (Vec<WordSegment>, Vec<WordSegment>) {
    let none = (Vec::new(), Vec::new());
    let old_non_ws = count_non_space(old_line);
    let new_non_ws = count_non_space(new_line);
    if old_non_ws == 0 || new_non_ws == 0 {
        return none;
    }
    let (old_segs, new_segs) = diff_words(old_line, new_line);
    if !any_changed(&old_segs) && !any_changed(&new_segs) {
        return none;
    }
    let unchanged = count_unchanged_non_space(&old_segs).min(count_unchanged_non_space(&new_segs));
    if unchanged == 0 {
        return none;
    }
    let similarity = (2 * unchanged) as f64 / (old_non_ws + new_non_ws) as f64;
    if similarity < MIN_WORD_DIFF_SIMILARITY {
        return none;
    }
    let old_segs = tidy_word_segments(old_segs);
    let new_segs = tidy_word_segments(new_segs);
    if changed_runs(&old_segs) > MAX_WORD_DIFF_ISLANDS
        || changed_runs(&new_segs) > MAX_WORD_DIFF_ISLANDS
    {
        return none;
    }
    (old_segs, new_segs)
}

/// Go `tidyWordSegments`: never emphasize leading indentation, absorb
/// whitespace-only gaps between changes, then coalesce.
fn tidy_word_segments(segs: Vec<WordSegment>) -> Vec<WordSegment> {
    let mut out = Vec::with_capacity(segs.len());
    for (i, s) in segs.into_iter().enumerate() {
        if i == 0 && s.changed {
            let trimmed = s.text.trim_start();
            let lead = s.text.len() - trimmed.len();
            if lead > 0 {
                out.push(seg(&s.text[..lead], false));
                if !trimmed.is_empty() {
                    out.push(seg(trimmed, true));
                }
                continue;
            }
        }
        out.push(s);
    }
    for i in 1..out.len().saturating_sub(1) {
        if !out[i].changed
            && out[i - 1].changed
            && out[i + 1].changed
            && out[i].text.chars().all(char::is_whitespace)
        {
            out[i].changed = true;
        }
    }
    let mut merged: Vec<WordSegment> = Vec::with_capacity(out.len());
    for s in out {
        match merged.last_mut() {
            Some(last) if last.changed == s.changed => last.text.push_str(&s.text),
            _ => merged.push(s),
        }
    }
    merged
}

fn count_non_space(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

fn count_unchanged_non_space(segs: &[WordSegment]) -> usize {
    segs.iter()
        .filter(|s| !s.changed)
        .map(|s| count_non_space(&s.text))
        .sum()
}

fn changed_runs(segs: &[WordSegment]) -> usize {
    segs.iter().filter(|s| s.changed).count()
}

fn any_changed(segs: &[WordSegment]) -> bool {
    segs.iter().any(|s| s.changed)
}
