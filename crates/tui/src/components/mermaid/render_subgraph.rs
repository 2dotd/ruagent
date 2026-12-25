//! Port of `render_subgraph.go`: draws subgraph containers around the
//! already-rendered node boxes.

use std::collections::HashMap;

use ruagent_support::mermaid::Subgraph;

use super::render_primitives::*;
use super::{label, Labels};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub left: i64,
    pub top: i64,
    pub right: i64,
    pub bottom: i64,
    pub ok: bool,
}

pub(crate) fn draw_subgraphs(diagram: &str, subgraphs: &[Subgraph], nodes: &Labels, width: i64) -> String {
    if subgraphs.is_empty() || diagram.is_empty() {
        return diagram.to_string();
    }

    let padding = 2 * subgraph_depth(subgraphs);
    let mut lines: Vec<String> = vec![String::new(); padding];
    lines.extend(diagram.split('\n').map(str::to_string));
    lines.extend(vec![String::new(); padding]);
    let canvas_width = lines.iter().map(|l| sw(l)).max().unwrap_or(0).max(width);
    let mut grid: Vec<Canvas> = lines
        .iter()
        .map(|line| {
            let mut c = canvas(canvas_width);
            write_canvas(&mut c, 0, line);
            c
        })
        .collect();

    let mut bounds: HashMap<String, Bounds> = HashMap::new();
    for subgraph in subgraphs.iter().rev() {
        let mut b = subgraph_bounds(&lines, subgraph, nodes, &bounds, subgraphs);
        if !b.ok {
            continue;
        }
        b.left = (b.left - 1).max(0);
        b.right = (b.right + 3).min(canvas_width - 1);
        b.top = (b.top - 2).max(0);
        b.bottom = (b.bottom + 1).min(grid.len() as i64 - 1);
        bounds.insert(subgraph.id.clone(), b);
    }

    for subgraph in subgraphs {
        let Some(&b) = bounds.get(&subgraph.id) else {
            continue;
        };
        if b.right - b.left < 2 || b.bottom - b.top < 2 {
            continue;
        }
        draw_subgraph_box(&mut grid, b, &subgraph.label);
    }

    grid.iter().map(canvas_text).collect::<Vec<_>>().join("\n")
}

fn subgraph_depth(subgraphs: &[Subgraph]) -> usize {
    let parents: HashMap<&str, &str> = subgraphs
        .iter()
        .map(|s| (s.id.as_str(), s.parent_id.as_str()))
        .collect();
    let mut depth = 1;
    for subgraph in subgraphs {
        let mut current = 1;
        let mut parent = subgraph.parent_id.as_str();
        // A parent cycle cannot come from the parser (parents are always
        // earlier stack entries), but bound the walk anyway.
        while !parent.is_empty() && current <= subgraphs.len() {
            current += 1;
            parent = parents.get(parent).copied().unwrap_or("");
        }
        depth = depth.max(current);
    }
    depth
}

fn subgraph_bounds(
    lines: &[String],
    subgraph: &Subgraph,
    nodes: &Labels,
    known: &HashMap<String, Bounds>,
    subgraphs: &[Subgraph],
) -> Bounds {
    let mut result = Bounds::default();
    for id in &subgraph.nodes {
        result = merge_bounds(result, find_text_bounds(lines, label(nodes, id)));
    }
    for child in subgraphs {
        if child.parent_id == subgraph.id {
            result = merge_bounds(result, known.get(&child.id).copied().unwrap_or_default());
        }
    }
    result
}

pub(crate) fn find_text_bounds(lines: &[String], text: &str) -> Bounds {
    if text.is_empty() {
        return Bounds::default();
    }
    for (y, line) in lines.iter().enumerate() {
        for right_border in [" │", " ├", " ┤"] {
            let needle = format!("│ {text}{right_border}");
            let Some(idx) = line.find(&needle) else {
                continue;
            };
            let x = sw(&line[..idx]) + 2;
            let y = y as i64;
            return Bounds {
                left: (x - 2).max(0),
                top: (y - 1).max(0),
                right: x + sw(text) + 1,
                bottom: (y + 1).min(lines.len() as i64 - 1),
                ok: true,
            };
        }
    }
    Bounds::default()
}

fn merge_bounds(a: Bounds, b: Bounds) -> Bounds {
    if !a.ok {
        return b;
    }
    if !b.ok {
        return a;
    }
    Bounds {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
        ok: true,
    }
}

fn draw_subgraph_box(grid: &mut [Canvas], b: Bounds, text: &str) {
    let (l, t, r, bt) = (b.left as usize, b.top as usize, b.right as usize, b.bottom as usize);
    // Indexes two rows (t and bt) at column x.
    #[allow(clippy::needless_range_loop)]
    for x in l + 1..r {
        if grid[t][x] == " " {
            grid[t][x] = "─".into();
        }
        if grid[bt][x] == " " {
            grid[bt][x] = "─".into();
        }
    }
    for row in grid.iter_mut().take(bt).skip(t + 1) {
        if row[l] == " " {
            row[l] = "│".into();
        }
        if row[r] == " " {
            row[r] = "│".into();
        }
    }
    grid[t][l] = "╭".into();
    grid[t][r] = "╮".into();
    grid[bt][l] = "╰".into();
    grid[bt][r] = "╯".into();
    let text = format!(" {} ", truncate(text, (b.right - b.left - 3).max(1)));
    write_canvas(&mut grid[t], b.left + 2, &text);
}
