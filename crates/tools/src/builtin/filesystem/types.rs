//! Port of `pkg/tools/builtin/filesystem/types`: wire contracts, edit_file
//! argument repair, edit application and the edit diff metadata.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryTreeArgs {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFileArgs {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadMultipleFilesArgs {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub json: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadMultipleFilesMeta {
    pub files: Vec<ReadFileMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilesContentArgs {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub query: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_regex: bool,
    #[serde(
        default,
        rename = "excludePatterns",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub exclude_patterns: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilesContentMeta {
    #[serde(rename = "matchCount")]
    pub match_count: usize,
    #[serde(rename = "fileCount")]
    pub file_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDirectoryArgs {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDirectoryMeta {
    /// Go nil slices encode as `null`.
    pub files: Option<Vec<String>>,
    pub dirs: Option<Vec<String>>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryTreeMeta {
    #[serde(rename = "fileCount")]
    pub file_count: usize,
    #[serde(rename = "dirCount")]
    pub dir_count: usize,
    pub truncated: bool,
}

/// `line`/`limit` are options so an omitted value differs from an explicit 0.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFileArgs {
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFileMeta {
    #[serde(default)]
    pub path: String,
    #[serde(rename = "lineCount", default)]
    pub line_count: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    #[serde(rename = "oldText", default)]
    pub old_text: String,
    #[serde(rename = "newText", default)]
    pub new_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditFileArgs {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub edits: Vec<Edit>,
}

/// Go `ValidateReadFileRange`: explicit non-positive values are rejected.
pub fn validate_read_file_range(line: Option<i64>, limit: Option<i64>) -> Result<(), String> {
    if let Some(l) = line.filter(|l| *l < 1) {
        return Err(format!(
            "invalid line {l}: line numbers are 1-based and must be >= 1"
        ));
    }
    if let Some(l) = limit.filter(|l| *l < 1) {
        return Err(format!("invalid limit {l}: limit must be >= 1"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct RawEditArgs {
    #[serde(default)]
    path: String,
    #[serde(default)]
    edits: Option<Value>,
}

/// Go `ParseEditFileArgs`: tolerates extra closing delimiters, stray
/// backslashes and double-serialized `edits`.
pub fn parse_edit_file_args(data: &[u8]) -> Result<EditFileArgs, String> {
    let mut did_repair = false;
    let raw: RawEditArgs = match serde_json::from_slice(data) {
        Ok(r) => r,
        Err(e) => {
            let repaired = try_repair(data)
                .ok_or_else(|| format!("failed to parse edit_file arguments: {e}"))?;
            did_repair = true;
            tracing::debug!("Repaired malformed edit_file JSON arguments");
            serde_json::from_slice(&repaired)
                .map_err(|e| format!("failed to parse edit_file arguments after repair: {e}"))?
        }
    };
    let mut args = EditFileArgs {
        path: raw.path,
        edits: Vec::new(),
    };
    let Some(edits) = raw.edits.filter(|v| !v.is_null()) else {
        return Ok(args);
    };
    match serde_json::from_value::<Vec<Edit>>(edits.clone()) {
        Ok(e) => args.edits = e,
        Err(e) => {
            let Some(inner) = edits.as_str().map(str::to_string) else {
                return Err(format!(
                    "edits field is neither an array nor a JSON string: {e}"
                ));
            };
            match serde_json::from_str::<Vec<Edit>>(&inner) {
                Ok(e) => args.edits = e,
                Err(e) => {
                    let repaired = try_repair(inner.as_bytes()).ok_or_else(|| {
                        format!("failed to parse double-serialized edits string: {e}")
                    })?;
                    args.edits = serde_json::from_slice(&repaired).map_err(|e| {
                        format!("failed to parse double-serialized edits string after repair: {e}")
                    })?;
                    did_repair = true;
                }
            }
        }
    }
    if did_repair {
        if let Some(i) = args.edits.iter().position(|e| e.old_text.is_empty()) {
            return Err(format!(
                "repaired edits payload is invalid: edit {} has empty oldText",
                i + 1
            ));
        }
    }
    Ok(args)
}

/// Byte offset of a serde syntax error (serde reports line/column).
fn error_offset(data: &[u8], e: &serde_json::Error) -> Option<usize> {
    let (line, col) = (e.line(), e.column());
    if line == 0 {
        return None;
    }
    let mut start = 0;
    for _ in 1..line {
        start += data[start..].iter().position(|b| *b == b'\n')? + 1;
    }
    Some(start + col.saturating_sub(1))
}

/// Go `tryRepairEditFileJSON`: up to three single-character removals at the
/// syntax-error offset.
fn try_repair(data: &[u8]) -> Option<Vec<u8>> {
    let mut cur = data.to_vec();
    for _ in 0..3 {
        let err = match serde_json::from_slice::<Value>(&cur) {
            Ok(_) => return Some(cur),
            Err(e) if e.is_syntax() || e.is_eof() => e,
            Err(_) => return None,
        };
        let off = error_offset(&cur, &err)?;
        if off >= cur.len() {
            return None;
        }
        let remove = match cur[off] {
            b'}' | b']' => 1,
            b'\\' => match cur.get(off + 1) {
                Some(b'n' | b't' | b'r') => 2,
                _ => 1,
            },
            _ => return None,
        };
        cur.drain(off..off + remove);
    }
    serde_json::from_slice::<Value>(&cur).ok().map(|_| cur)
}

/// Go `CountMatchesUpTo`: overlapping matches, stopping at `limit`.
pub fn count_matches_up_to(s: &str, sub: &str, limit: usize) -> usize {
    let mut n = 0;
    let mut rest = s;
    while n < limit {
        let Some(i) = rest.find(sub) else { break };
        n += 1;
        let step = rest[i..].chars().next().map_or(1, char::len_utf8);
        rest = &rest[i + step..];
    }
    n
}

fn to_crlf(content: &str, old: &str, new: &str) -> Option<(String, String)> {
    if !content.contains("\r\n") || !old.contains('\n') || old.contains('\r') {
        return None;
    }
    let f = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
    Some((f(old), f(new)))
}

/// Go `ApplyEdits`: each edit must match exactly once; LF-only text is
/// retried with the file's CRLF endings.
pub fn apply_edits(content: &str, edits: &[Edit]) -> Result<String, String> {
    let mut content = content.to_string();
    for (i, e) in edits.iter().enumerate() {
        if e.old_text.is_empty() {
            return Err(format!("Edit {} failed: oldText must not be empty", i + 1));
        }
        let (mut old, mut new) = (e.old_text.clone(), e.new_text.clone());
        let mut n = count_matches_up_to(&content, &old, 2);
        if n == 0 {
            if let Some((o, nw)) = to_crlf(&content, &old, &new) {
                n = count_matches_up_to(&content, &o, 2);
                old = o;
                new = nw;
            }
        }
        match n {
            0 => return Err(format!("Edit {} failed: old text not found", i + 1)),
            1 => content = content.replacen(&old, &new, 1),
            _ => {
                return Err(format!(
                    "Edit {} failed: old text matches more than once; include more surrounding context so it matches exactly once",
                    i + 1
                ))
            }
        }
    }
    Ok(content)
}

/// Go `MaxEditFileMetaBytes`.
pub const MAX_EDIT_FILE_META_BYTES: usize = 256 * 1024;

/// go-udiff `OpKind` (encoded as its integer value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum OpKind {
    Delete,
    Insert,
    Equal,
}

impl From<u8> for OpKind {
    fn from(v: u8) -> Self {
        match v {
            0 => OpKind::Delete,
            1 => OpKind::Insert,
            _ => OpKind::Equal,
        }
    }
}

impl From<OpKind> for u8 {
    fn from(k: OpKind) -> u8 {
        k as u8
    }
}

/// go-udiff `Line` (Go field names on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HunkLine {
    #[serde(rename = "Kind")]
    pub kind: OpKind,
    #[serde(rename = "Content")]
    pub content: String,
}

/// go-udiff `Hunk`: 1-based start lines in the old and new text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    #[serde(rename = "FromLine")]
    pub from_line: usize,
    #[serde(rename = "ToLine")]
    pub to_line: usize,
    #[serde(rename = "Lines")]
    pub lines: Vec<HunkLine>,
}

/// Go `EditFileMeta`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditFileMeta {
    pub path: String,
    pub hunks: Option<Vec<Hunk>>,
    pub added: usize,
    pub removed: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Lines with their terminators (go-udiff `splitLines`).
fn split_lines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

/// A line-level edit: replace old lines `[start, end)` with `new`.
struct LineEdit<'a> {
    start: usize,
    end: usize,
    new: Vec<&'a str>,
}

/// Myers diff over lines, grouped into contiguous replacements. Common
/// prefix/suffix are trimmed first; a very large differing middle becomes one
/// replacement so memory stays bounded.
fn line_edits<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<LineEdit<'a>> {
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    if am.is_empty() && bm.is_empty() {
        return vec![];
    }
    if am.len() + bm.len() > 8192 {
        return vec![LineEdit {
            start: pre,
            end: pre + am.len(),
            new: bm.to_vec(),
        }];
    }
    myers(am, bm)
        .into_iter()
        .map(|e| LineEdit {
            start: e.start + pre,
            end: e.end + pre,
            new: e.new,
        })
        .collect()
}

fn myers<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<LineEdit<'a>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let off = max as isize;
    let mut v = vec![0isize; 2 * max + 2];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let idx = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                trace.push(v.clone());
                break 'outer;
            }
            k += 2;
        }
    }
    // Backtrack into (op, a_index, b_index) steps.
    let mut ops: Vec<(OpKind, usize, usize)> = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..trace.len() - 1).rev() {
        let v = &trace[d];
        let d = d as isize;
        let k = x - y;
        let prev_k = if k == -d || (k != d && v[(k - 1 + off) as usize] < v[(k + 1 + off) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + off) as usize];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push((OpKind::Equal, x as usize, y as usize));
        }
        if x == prev_x {
            y -= 1;
            ops.push((OpKind::Insert, x as usize, y as usize));
        } else {
            x -= 1;
            ops.push((OpKind::Delete, x as usize, y as usize));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push((OpKind::Equal, x as usize, y as usize));
    }
    ops.reverse();

    let mut edits: Vec<LineEdit> = Vec::new();
    let mut cur: Option<LineEdit> = None;
    for (op, ai, bi) in ops {
        match op {
            OpKind::Equal => {
                if let Some(e) = cur.take() {
                    edits.push(e);
                }
            }
            OpKind::Delete => {
                let e = cur.get_or_insert(LineEdit {
                    start: ai,
                    end: ai,
                    new: vec![],
                });
                e.end = ai + 1;
            }
            OpKind::Insert => {
                let e = cur.get_or_insert(LineEdit {
                    start: ai,
                    end: ai,
                    new: vec![],
                });
                e.new.push(b[bi]);
            }
        }
    }
    if let Some(e) = cur {
        edits.push(e);
    }
    edits
}

/// go-udiff `toUnified` hunk grouping over line edits.
fn to_hunks(lines: &[&str], edits: &[LineEdit], context: usize) -> Vec<Hunk> {
    let gap = context * 2;
    let mut hunks = Vec::new();
    let mut h: Option<Hunk> = None;
    let (mut last, mut to_line) = (0usize, 0usize);
    let add_equal = |h: &mut Hunk, start: isize, end: isize| -> usize {
        let mut delta = 0;
        for i in start..end {
            if i < 0 {
                continue;
            }
            if i as usize >= lines.len() {
                return delta;
            }
            h.lines.push(HunkLine {
                kind: OpKind::Equal,
                content: lines[i as usize].to_string(),
            });
            delta += 1;
        }
        delta
    };
    for e in edits {
        let (start, end) = (e.start, e.end);
        match &mut h {
            Some(_) if start == last => {}
            Some(hh) if start <= last + gap => {
                to_line += add_equal(hh, last as isize, start as isize);
            }
            _ => {
                if let Some(mut prev) = h.take() {
                    add_equal(&mut prev, last as isize, (last + context) as isize);
                    hunks.push(prev);
                }
                to_line += start - last;
                let mut nh = Hunk {
                    from_line: start + 1,
                    to_line: to_line + 1,
                    lines: vec![],
                };
                let delta = add_equal(&mut nh, start as isize - context as isize, start as isize);
                nh.from_line -= delta;
                nh.to_line -= delta;
                h = Some(nh);
            }
        }
        let hh = h.as_mut().unwrap();
        last = start;
        for line in &lines[start..end] {
            hh.lines.push(HunkLine {
                kind: OpKind::Delete,
                content: line.to_string(),
            });
            last += 1;
        }
        for l in &e.new {
            hh.lines.push(HunkLine {
                kind: OpKind::Insert,
                content: l.to_string(),
            });
            to_line += 1;
        }
    }
    if let Some(mut prev) = h {
        add_equal(&mut prev, last as isize, (last + context) as isize);
        hunks.push(prev);
    }
    hunks
}

/// Go `NewEditFileMeta`: unified-diff hunks (3 lines of context), shrunk to
/// fit [`MAX_EDIT_FILE_META_BYTES`]. Deviation: hunks come from a Myers line
/// diff; go-udiff may choose different but equivalent alignments.
pub fn new_edit_file_meta(path: &str, before: &str, after: &str) -> Result<EditFileMeta, String> {
    let (a, b) = (split_lines(before), split_lines(after));
    let edits = line_edits(&a, &b);
    let hunks = to_hunks(&a, &edits, 3);
    let mut meta = EditFileMeta {
        path: path.into(),
        hunks: (!hunks.is_empty()).then(|| hunks.clone()),
        ..Default::default()
    };
    for l in hunks.iter().flat_map(|h| &h.lines) {
        match l.kind {
            OpKind::Insert => meta.added += 1,
            OpKind::Delete => meta.removed += 1,
            OpKind::Equal => {}
        }
    }
    let size = |m: &EditFileMeta| serde_json::to_vec(m).map(|v| v.len()).unwrap_or(usize::MAX);
    if size(&meta) <= MAX_EDIT_FILE_META_BYTES {
        return Ok(meta);
    }
    // Drop context first so a huge unchanged line cannot crowd out a small edit.
    meta.truncated = true;
    meta.hunks = None;
    let header = size(&meta);
    if header > MAX_EDIT_FILE_META_BYTES {
        return Err("edit diff header exceeds metadata limit".into());
    }
    let mut budget = MAX_EDIT_FILE_META_BYTES - header - 2;
    let mut kept = Vec::new();
    for h in to_hunks(&a, &edits, 0) {
        let n = serde_json::to_vec(&h)
            .map(|v| v.len())
            .unwrap_or(usize::MAX);
        if n + 1 > budget {
            continue;
        }
        budget -= n + 1;
        kept.push(h);
    }
    meta.hunks = (!kept.is_empty()).then_some(kept);
    Ok(meta)
}

/// Go `DecodeEditFileMeta`: accepts JSON-decoded metadata; requires a path.
pub fn decode_edit_file_meta(v: Option<&Value>) -> Option<EditFileMeta> {
    let m: EditFileMeta = serde_json::from_value(v?.clone()).ok()?;
    (!m.path.is_empty()).then_some(m)
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
