//! Port of `lineutil.go`: style-preserving segment edits on display-column
//! ranges and grapheme-cluster column positions.

use crate::ansi;
use crate::lipgloss::Style;

pub(crate) fn style_line_segment(line: &str, start_col: usize, end_col: usize, style: &Style) -> String {
    let plain_width = ansi::string_width(line);
    if start_col >= plain_width || start_col >= end_col {
        return line.to_string();
    }
    let end_col = end_col.min(plain_width);
    let before = ansi::cut(line, 0, start_col);
    let segment = ansi::strip(&ansi::cut(line, start_col, end_col));
    let after = ansi::cut(line, end_col, plain_width);
    format!("{before}{}{after}", style.render(&segment))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LineGrapheme {
    pub text: String,
    pub start_col: usize,
    pub end_col: usize,
}

pub(crate) fn line_graphemes(line: &str) -> Vec<LineGrapheme> {
    let mut clusters = Vec::new();
    let mut rest = line;
    let mut col = 0;
    while !rest.is_empty() {
        let (cluster, width) = ansi::first_grapheme_cluster(rest);
        if cluster.is_empty() {
            break;
        }
        clusters.push(LineGrapheme {
            text: cluster.to_string(),
            start_col: col,
            end_col: col + width,
        });
        rest = &rest[cluster.len()..];
        col += width;
    }
    clusters
}
