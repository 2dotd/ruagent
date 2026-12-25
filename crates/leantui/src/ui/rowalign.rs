//! Port of `pkg/leantui/ui/rowalign.go`: aligning rendered transcript rows
//! across frames so unchanged rows are never repainted.
//!
//! The Go items are unexported (internal to the `ui` package); here they
//! are `pub(crate)` for the renderer module.

use ruagent_tui::ansi;
use std::collections::HashMap;

/// A rendered row identified by its transcript block and text. Formatting
/// is ignored: it can change as markdown wraps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameRow {
    pub block: i64,
    pub text: String,
}

/// `blockAt`: the block owning `row`, or -1 when `blocks` is shorter.
pub(crate) fn block_at(blocks: &[i64], row: usize) -> i64 {
    blocks.get(row).copied().unwrap_or(-1)
}

/// `frameRows`: strips the formatting of `lines[from:to]` and pairs each
/// row with its block.
///
/// Deviation: Go indexes `lines[i]` directly (panic on out-of-range); here
/// a missing row yields an empty text instead.
pub(crate) fn frame_rows(
    lines: &[String],
    blocks: &[i64],
    from: usize,
    to: usize,
) -> Vec<FrameRow> {
    let mut rows = Vec::with_capacity(to.saturating_sub(from));
    for i in from..to {
        rows.push(FrameRow {
            block: block_at(blocks, i),
            text: ansi::strip(lines.get(i).map(String::as_str).unwrap_or("")),
        });
    }
    rows
}

/// `archivedRows`: maps each row of `next` to the row of `prev` showing
/// the same text in the same block, or -1 for a new or changed row. Rows
/// are only aligned within their block, and the alignment is an exact
/// longest common subsequence, so unchanged rows are never reported as
/// changed.
pub(crate) fn archived_rows(prev: &[FrameRow], next: &[FrameRow]) -> Vec<i64> {
    let mut matched = vec![-1i64; next.len()];
    // First run of each block in prev: block -> (start, end).
    let mut prev_runs: HashMap<i64, (usize, usize)> = HashMap::new();
    let mut start = 0;
    while start < prev.len() {
        let end = run_end(prev, start);
        prev_runs
            .entry(prev[start].block)
            .or_insert((start, end));
        start = end;
    }
    let mut start = 0;
    while start < next.len() {
        let end = run_end(next, start);
        if let Some(&(a0, a1)) = prev_runs.get(&next[start].block) {
            align_rows(prev, next, a0, a1, start, end, &mut matched);
        }
        start = end;
    }
    matched
}

/// `runEnd`: the exclusive end of the run of equal blocks starting at
/// `start`.
fn run_end(rows: &[FrameRow], start: usize) -> usize {
    let mut end = start + 1;
    while end < rows.len() && rows[end].block == rows[start].block {
        end += 1;
    }
    end
}

/// `alignRows`: matches `prev[a0:a1]` against `next[b0:b1]` with
/// Hirschberg's algorithm: exact, in linear space.
fn align_rows(
    prev: &[FrameRow],
    next: &[FrameRow],
    mut a0: usize,
    mut a1: usize,
    mut b0: usize,
    mut b1: usize,
    matched: &mut [i64],
) {
    // Common prefix.
    while a0 < a1 && b0 < b1 && prev[a0].text == next[b0].text {
        matched[b0] = a0 as i64;
        a0 += 1;
        b0 += 1;
    }
    // Common suffix (b1 stays >= b0 + 1, so the index is safe).
    while a0 < a1 && b0 < b1 && prev[a1 - 1].text == next[b1 - 1].text {
        a1 -= 1;
        b1 -= 1;
        matched[b1] = a1 as i64;
    }
    if a0 == a1 || b0 == b1 {
        return;
    }
    if a1 - a0 == 1 {
        for j in b0..b1 {
            if next[j].text == prev[a0].text {
                matched[j] = a0 as i64;
                return;
            }
        }
        return;
    }
    let mid = (a0 + a1) / 2;
    let n = b1 - b0;
    let forward =
        lcs_lengths(mid - a0, n, |i, j| prev[a0 + i].text == next[b0 + j].text);
    let backward = lcs_lengths(
        a1 - mid,
        n,
        |i, j| prev[a1 - 1 - i].text == next[b1 - 1 - j].text,
    );
    let mut split = 0usize;
    let mut best = -1i64;
    for k in 0..=n {
        let l = forward[k] as i64 + backward[n - k] as i64;
        if l > best {
            split = k;
            best = l;
        }
    }
    align_rows(prev, next, a0, mid, b0, b0 + split, matched);
    align_rows(prev, next, mid, a1, b0 + split, b1, matched);
}

/// `lcsLengths`: for each j in 0..n, the length of the longest common
/// subsequence of the first m rows of `a` and the first j rows of `b`.
fn lcs_lengths<F: Fn(usize, usize) -> bool>(m: usize, n: usize, eq: F) -> Vec<usize> {
    let mut last = vec![0usize; n + 1];
    let mut cur = vec![0usize; n + 1];
    for i in 0..m {
        for j in 1..=n {
            cur[j] = if eq(i, j - 1) {
                last[j - 1] + 1
            } else {
                last[j].max(cur[j - 1])
            };
        }
        std::mem::swap(&mut last, &mut cur);
    }
    last
}
