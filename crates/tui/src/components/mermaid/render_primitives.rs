//! Port of `render_primitives.go`: canvas cells, boxes and truncation.

use ruagent_support::mermaid::Edge;

use super::{label, Labels};
use crate::ansi;

/// One string per terminal cell; continuation cells of wide clusters are "".
pub(crate) type Canvas = Vec<String>;

pub(crate) fn canvas(width: i64) -> Canvas {
    vec![" ".to_string(); width.max(0) as usize]
}

pub(crate) fn sw(value: &str) -> i64 {
    ansi::string_width(value) as i64
}

pub(crate) fn write_canvas(canvas: &mut Canvas, mut start: i64, mut value: &str) {
    let len = canvas.len() as i64;
    while !value.is_empty() {
        let (cluster, cluster_width) = ansi::first_grapheme_cluster(value);
        value = &value[cluster.len()..];
        let cluster_width = cluster_width as i64;
        if cluster_width == 0 {
            let mut i = (start - 1).min(len - 1);
            while i >= 0 {
                if !canvas[i as usize].is_empty() {
                    canvas[i as usize].push_str(cluster);
                    break;
                }
                i -= 1;
            }
            continue;
        }
        if start >= 0 && start < len {
            canvas[start as usize] = cluster.to_string();
        }
        let mut i = 1;
        while i < cluster_width && start + i >= 0 && start + i < len {
            canvas[(start + i) as usize] = String::new();
            i += 1;
        }
        start += cluster_width;
    }
}

pub(crate) fn canvas_text(canvas: &Canvas) -> String {
    canvas.concat().trim_end_matches(' ').to_string()
}

pub(crate) fn set(canvas: &mut Canvas, x: i64, value: &str) {
    canvas[x as usize] = value.to_string();
}

pub(crate) fn draw_edges(edges: &[Edge], standalone: &[String], nodes: &Labels, width: i64) -> String {
    let width = width.max(8);
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for edge in edges {
        let (from, to) = (label(nodes, &edge.from), label(nodes, &edge.to));
        let connector = if edge.label.is_empty() {
            " ──▶ ".to_string()
        } else {
            format!(" ─{}─▶ ", truncate(&edge.label, (width / 3).max(3)))
        };
        let cw = sw(&connector);
        let left_width = (sw(from) + 4).max(8).min(((width - cw) / 2).max(4));
        let right_width = (sw(to) + 4).max(8).min((width - cw - left_width).max(4));
        if left_width + cw + right_width <= width && left_width >= 8 && right_width >= 8 {
            out.extend(draw_row(from, to, &connector, left_width, right_width));
        } else {
            out.extend(draw_box(from, width));
            let mut arrow = "    │".to_string();
            if !edge.label.is_empty() {
                arrow += " ";
                arrow += &truncate(&edge.label, (width - 7).max(1));
            }
            out.push(arrow);
            out.push("    ▼".to_string());
            out.extend(draw_box(to, width));
        }
        seen.insert(edge.from.as_str());
        seen.insert(edge.to.as_str());
    }
    for id in standalone {
        if !seen.contains(id.as_str()) {
            out.extend(draw_box(label(nodes, id), width));
        }
    }
    out.join("\n")
}

fn draw_row(from: &str, to: &str, connector: &str, left_width: i64, right_width: i64) -> Vec<String> {
    let (left, right) = (box_parts(from, left_width), box_parts(to, right_width));
    let gap = " ".repeat(sw(connector) as usize);
    vec![
        format!("{}{gap}{}", left[0], right[0]),
        format!("{}{connector}{}", left[1], right[1]),
        format!("{}{gap}{}", left[2], right[2]),
    ]
}

pub(crate) fn draw_box(label: &str, width: i64) -> Vec<String> {
    let box_width = (sw(label) + 4).max(8).min(width);
    box_parts(label, box_width)
}

pub(crate) fn box_parts(label: &str, width: i64) -> Vec<String> {
    let width = width.max(4);
    let inner = (width - 2) as usize;
    let label = truncate(label, (inner as i64 - 2).max(1));
    let padding = (inner as i64 - sw(&label) - 2).max(0) as usize;
    vec![
        format!("╭{}╮", "─".repeat(inner)),
        format!("│ {label}{} │", " ".repeat(padding)),
        format!("╰{}╯", "─".repeat(inner)),
    ]
}

pub(crate) fn truncate(value: &str, width: i64) -> String {
    if sw(value) <= width {
        return value.to_string();
    }
    if width <= 1 {
        return "…".to_string();
    }
    ansi::truncate(value, width as usize, "…")
}
