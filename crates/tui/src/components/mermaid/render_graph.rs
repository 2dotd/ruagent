//! Port of `render_graph.go`: top-down, left-right and mirrored flowchart
//! layouts plus the linear fallback for narrow widths.

use std::collections::{HashMap, HashSet};

use ruagent_support::mermaid::Edge;

use super::render_primitives::*;
use super::{label, Labels};
use crate::ansi;

type Adjacency<'a> = HashMap<&'a str, Vec<&'a Edge>>;

struct Layout {
    lines: Vec<String>,
    width: i64,
    root: i64,
}

pub(crate) fn draw_flowchart(
    edges: &[Edge],
    standalone: &[String],
    nodes: &Labels,
    direction: &str,
    width: i64,
    grouped: bool,
) -> String {
    let group_gap = if grouped { 4 } else { 0 };
    match direction.to_uppercase().as_str() {
        "LR" => draw_graph_horizontal(edges, standalone, nodes, width, group_gap),
        "RL" => flip_graph_horizontal(
            &draw_graph_horizontal(edges, standalone, nodes, width, group_gap),
            width,
            &graph_labels(edges, nodes),
        ),
        "BT" => flip_graph_vertical(&draw_graph(edges, standalone, nodes, width)),
        // Mermaid treats TD and TB as aliases; an omitted direction is also top-down.
        _ => draw_graph(edges, standalone, nodes, width),
    }
}

fn graph<'a>(edges: &'a [Edge], standalone: &'a [String]) -> (Adjacency<'a>, Vec<&'a str>, Vec<&'a str>) {
    let mut adjacency: Adjacency<'a> = HashMap::new();
    let mut indegree: HashMap<&str, usize> = HashMap::new();
    let mut known = HashSet::new();
    let mut order: Vec<&str> = Vec::new();
    let mut add = |id: &'a str, order: &mut Vec<&'a str>| {
        if known.insert(id) {
            order.push(id);
        }
    };
    for edge in edges {
        add(&edge.from, &mut order);
        add(&edge.to, &mut order);
        adjacency.entry(edge.from.as_str()).or_default().push(edge);
        *indegree.entry(edge.to.as_str()).or_default() += 1;
    }
    for id in standalone {
        add(id, &mut order);
    }
    let mut roots: Vec<&str> = order
        .iter()
        .copied()
        .filter(|id| indegree.get(id).copied().unwrap_or(0) == 0)
        .collect();
    if roots.is_empty() && !order.is_empty() {
        roots.push(order[0]);
    }
    (adjacency, roots, order)
}

fn stack_layouts(layouts: &[Layout], width: i64) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for layout in layouts {
        if layout.width > width {
            return None;
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        let indent = " ".repeat(((width - layout.width) / 2).max(0) as usize);
        for line in &layout.lines {
            out.push(format!("{indent}{}", line.trim_end_matches(' ')));
        }
    }
    Some(out.join("\n"))
}

fn draw_graph_horizontal(edges: &[Edge], standalone: &[String], nodes: &Labels, width: i64, group_gap: i64) -> String {
    let (adjacency, roots, order) = graph(edges, standalone);
    let mut expanded = HashSet::new();
    let mut layouts = Vec::new();
    for root in roots.iter().chain(order.iter()) {
        if !expanded.contains(*root) {
            layouts.push(build_horizontal_layout(root, &adjacency, nodes, &mut expanded, group_gap));
        }
    }
    stack_layouts(&layouts, width).unwrap_or_else(|| draw_graph_linear(edges, standalone, nodes, width))
}

fn ref_layout(target: &str, nodes: &Labels, horizontal: bool) -> Layout {
    let reference = format!("↩ {}", label(nodes, target));
    let ref_width = (sw(&reference) + 4).max(8);
    Layout {
        lines: box_parts(&reference, ref_width),
        width: ref_width,
        root: if horizontal { 1 } else { ref_width / 2 },
    }
}

fn build_horizontal_layout(
    id: &str,
    adjacency: &Adjacency<'_>,
    nodes: &Labels,
    expanded: &mut HashSet<String>,
    group_gap: i64,
) -> Layout {
    expanded.insert(id.to_string());
    let l = label(nodes, id);
    let node_width = (sw(l) + 4).max(8);
    let node = box_parts(l, node_width);
    let edges: &[&Edge] = adjacency.get(id).map(Vec::as_slice).unwrap_or(&[]);
    if edges.is_empty() {
        return Layout {
            lines: node,
            width: node_width,
            root: 1,
        };
    }

    let mut children = Vec::with_capacity(edges.len());
    let mut gap = 5 + group_gap;
    for edge in edges {
        gap = gap.max(sw(&edge.label) + 5);
        if expanded.contains(&edge.to) {
            children.push(ref_layout(&edge.to, nodes, true));
        } else {
            children.push(build_horizontal_layout(&edge.to, adjacency, nodes, expanded, group_gap));
        }
    }

    const VERTICAL_GAP: i64 = 1;
    let mut child_y = vec![0i64; children.len()];
    let mut height = 0i64;
    let mut max_child_width = 0;
    for (i, child) in children.iter().enumerate() {
        child_y[i] = height;
        height += child.lines.len() as i64;
        if i < children.len() - 1 {
            height += VERTICAL_GAP;
        }
        max_child_width = max_child_width.max(child.width);
    }
    let first_center = child_y[0] + children[0].root;
    let last = children.len() - 1;
    let last_center = child_y[last] + children[last].root;
    let mut root = (first_center + last_center) / 2;
    let shift = (1 - root).max(0);
    root += shift;
    height += shift;
    for y in child_y.iter_mut() {
        *y += shift;
    }
    height = height.max(root + 2);
    let layout_width = node_width + gap + max_child_width;
    let mut grid: Vec<Canvas> = (0..height).map(|_| canvas(layout_width)).collect();
    for (row, line) in node.iter().enumerate() {
        write_canvas(&mut grid[(root - 1) as usize + row], 0, line);
    }
    let child_x = node_width + gap;
    for (i, child) in children.iter().enumerate() {
        for (row, line) in child.lines.iter().enumerate() {
            write_canvas(&mut grid[child_y[i] as usize + row], child_x, line);
        }
        let center = (child_y[i] + child.root) as usize;
        for x in node_width + 2..child_x - 1 {
            set(&mut grid[center], x, "─");
        }
        set(&mut grid[center], child_x - 1, "▶");
        let edge_label = truncate(&edges[i].label, (gap - 3).max(1));
        write_canvas(&mut grid[center], node_width + 2, &edge_label);
    }
    let branch_x = node_width + 1;
    let first_branch = first_center + shift;
    let last_branch = last_center + shift;
    for y in root.min(first_branch)..=root.max(last_branch) {
        set(&mut grid[y as usize], branch_x, "│");
    }
    for (i, child) in children.iter().enumerate() {
        let center = (child_y[i] + child.root) as usize;
        let glyph = if children.len() == 1 {
            "─"
        } else if i == 0 {
            "╭"
        } else if i == children.len() - 1 {
            "╰"
        } else {
            "├"
        };
        set(&mut grid[center], branch_x, glyph);
    }
    let r = root as usize;
    set(&mut grid[r], node_width - 1, "├");
    for x in node_width..branch_x {
        set(&mut grid[r], x, "─");
    }
    if children.len() > 1 {
        let junction = if root == first_branch {
            "┬"
        } else if root == last_branch {
            "┴"
        } else if children
            .iter()
            .enumerate()
            .any(|(i, child)| child_y[i] + child.root == root)
        {
            "┼"
        } else {
            "┤"
        };
        set(&mut grid[r], branch_x, junction);
    }

    Layout {
        lines: grid.iter().map(canvas_text).collect(),
        width: layout_width,
        root,
    }
}

fn graph_labels(edges: &[Edge], nodes: &Labels) -> Vec<String> {
    let mut labels: Vec<String> = Vec::with_capacity(nodes.len() * 2 + edges.len());
    for l in nodes.values() {
        labels.push(l.clone());
        labels.push(format!("↩ {l}"));
    }
    for edge in edges {
        if !edge.label.is_empty() {
            labels.push(edge.label.clone());
        }
    }
    // Longest first so the longest matching label wins; ties are equal-length
    // prefixes of the same text, so their order does not matter.
    labels.sort_by_key(|b| std::cmp::Reverse(b.len()));
    labels
}

fn flip_graph_horizontal(diagram: &str, width: i64, labels: &[String]) -> String {
    diagram
        .split('\n')
        .map(|original| {
            let mut segments: Vec<String> = Vec::new();
            let mut line = original;
            while !line.is_empty() {
                if let Some(l) = labels.iter().find(|l| line.starts_with(l.as_str())) {
                    segments.push(l.clone());
                    line = &line[l.len()..];
                    continue;
                }
                let (cluster, _) = ansi::first_grapheme_cluster(line);
                line = &line[cluster.len()..];
                segments.push(flip_horizontal_cluster(cluster).to_string());
            }
            for _ in 0..(width - sw(original)).max(0) {
                segments.push(" ".into());
            }
            segments.reverse();
            segments.concat().trim_end_matches(' ').to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn flip_horizontal_cluster(cluster: &str) -> &str {
    match cluster {
        "╭" => "╮",
        "╮" => "╭",
        "╰" => "╯",
        "╯" => "╰",
        "├" => "┤",
        "┤" => "├",
        "▶" => "◀",
        other => other,
    }
}

fn flip_graph_vertical(diagram: &str) -> String {
    let mut lines: Vec<String> = diagram.split('\n').map(flip_vertical_line).collect();
    lines.reverse();
    lines.join("\n")
}

fn flip_vertical_line(line: &str) -> String {
    line.chars()
        .map(|r| match r {
            '╭' => '╰',
            '╮' => '╯',
            '╰' => '╭',
            '╯' => '╮',
            '┬' => '┴',
            '┴' => '┬',
            '▼' => '▲',
            other => other,
        })
        .collect()
}

fn draw_graph(edges: &[Edge], standalone: &[String], nodes: &Labels, width: i64) -> String {
    let (adjacency, roots, order) = graph(edges, standalone);
    let mut expanded = HashSet::new();
    let mut layouts = Vec::new();
    for root in roots.iter().chain(order.iter()) {
        if !expanded.contains(*root) {
            layouts.push(build_graph_layout(root, &adjacency, nodes, &mut expanded));
        }
    }
    stack_layouts(&layouts, width).unwrap_or_else(|| draw_graph_linear(edges, standalone, nodes, width))
}

fn build_graph_layout(id: &str, adjacency: &Adjacency<'_>, nodes: &Labels, expanded: &mut HashSet<String>) -> Layout {
    expanded.insert(id.to_string());
    let l = label(nodes, id);
    let node_width = (sw(l) + 4).max(8);
    let mut node = box_parts(l, node_width);
    let node_center = node_width / 2;

    let edges: &[&Edge] = adjacency.get(id).map(Vec::as_slice).unwrap_or(&[]);
    if edges.is_empty() {
        return Layout {
            lines: node,
            width: node_width,
            root: node_center,
        };
    }
    let mut bottom: Vec<char> = node[2].chars().collect();
    bottom[node_center as usize] = '┬';
    node[2] = bottom.into_iter().collect();

    let mut children = Vec::with_capacity(edges.len());
    for edge in edges {
        if expanded.contains(&edge.to) {
            children.push(ref_layout(&edge.to, nodes, false));
        } else {
            children.push(build_graph_layout(&edge.to, adjacency, nodes, expanded));
        }
    }

    if children.len() == 1 {
        let child = &children[0];
        let root = node_center.max(child.root);
        let mut layout_width = (root + node_width - node_center).max(root + child.width - child.root);
        if !edges[0].label.is_empty() {
            layout_width = layout_width.max(root + 2 + sw(&edges[0].label));
        }
        let (node_offset, child_offset) = (root - node_center, root - child.root);
        let mut lines = place_lines(&node, node_offset, layout_width);
        let mut connector = canvas(layout_width);
        set(&mut connector, root, "│");
        if !edges[0].label.is_empty() {
            write_canvas(&mut connector, root + 2, &edges[0].label);
        }
        lines.push(canvas_text(&connector));
        let mut arrow = canvas(layout_width);
        set(&mut arrow, root, "▼");
        lines.push(canvas_text(&arrow));
        lines.extend(place_lines(&child.lines, child_offset, layout_width));
        return Layout {
            lines,
            width: layout_width,
            root,
        };
    }

    const GAP: i64 = 4;
    let mut child_offsets = vec![0i64; children.len()];
    let mut children_width = 0;
    for (i, child) in children.iter().enumerate() {
        child_offsets[i] = children_width;
        children_width += child.width;
        if i < children.len() - 1 {
            children_width += GAP;
        }
    }
    let mut first_center = child_offsets[0] + children[0].root;
    let last = children.len() - 1;
    let mut last_center = child_offsets[last] + children[last].root;
    let mut root = (first_center + last_center) / 2;
    let left_shift = (node_center - root).max(0);
    root += left_shift;
    for o in child_offsets.iter_mut() {
        *o += left_shift;
    }
    let layout_width = (children_width + left_shift).max(root + node_width - node_center);
    let node_offset = root - node_center;
    let mut lines = place_lines(&node, node_offset, layout_width);

    let mut stem = canvas(layout_width);
    set(&mut stem, root, "│");
    lines.push(canvas_text(&stem));
    let mut junction = canvas(layout_width);
    first_center += left_shift;
    last_center += left_shift;
    for x in first_center..=last_center {
        set(&mut junction, x, "─");
    }
    set(&mut junction, first_center, "╭");
    set(&mut junction, last_center, "╮");
    set(&mut junction, root, "┴");
    lines.push(canvas_text(&junction));

    let mut labels = canvas(layout_width);
    let mut arrows = canvas(layout_width);
    for (i, edge) in edges.iter().enumerate() {
        let center = child_offsets[i] + children[i].root;
        let edge_label = truncate(&edge.label, (children[i].width - 2).max(1));
        write_canvas(&mut labels, center - sw(&edge_label) / 2, &edge_label);
        set(&mut arrows, center, "▼");
    }
    lines.push(canvas_text(&labels));
    lines.push(canvas_text(&arrows));

    let max_height = children.iter().map(|c| c.lines.len()).max().unwrap_or(0);
    for row in 0..max_height {
        let mut c = canvas(layout_width);
        for (i, child) in children.iter().enumerate() {
            if let Some(line) = child.lines.get(row) {
                write_canvas(&mut c, child_offsets[i], line);
            }
        }
        lines.push(canvas_text(&c));
    }
    Layout {
        lines,
        width: layout_width,
        root,
    }
}

fn place_lines(lines: &[String], offset: i64, width: i64) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let mut c = canvas(width);
            write_canvas(&mut c, offset, line);
            canvas_text(&c)
        })
        .collect()
}

struct Linear<'a> {
    adjacency: Adjacency<'a>,
    nodes: &'a Labels,
    width: i64,
    visited: HashSet<&'a str>,
    out: Vec<String>,
}

impl<'a> Linear<'a> {
    fn push(&mut self, line: String) {
        self.out.push(truncate(&line, self.width));
    }

    fn render_children(&mut self, id: &str, prefix: &str) {
        let children: Vec<&'a Edge> = self.adjacency.get(id).cloned().unwrap_or_default();
        if children.len() == 1 {
            let edge = children[0];
            let mut connector = format!("{prefix}│");
            if !edge.label.is_empty() {
                connector += " ";
                connector += &edge.label;
            }
            self.push(connector);
            let to_text = node_text(label(self.nodes, &edge.to));
            if self.visited.contains(edge.to.as_str()) {
                self.push(format!("{prefix}╰──↩ {to_text}"));
                return;
            }
            self.out.push(format!("{prefix}▼"));
            self.visited.insert(&edge.to);
            self.push(format!("{prefix}{to_text}"));
            self.render_children(&edge.to, prefix);
            return;
        }

        for (i, &edge) in children.iter().enumerate() {
            let last = i == children.len() - 1;
            let (branch, continuation) = if last { ("╰─", "  ") } else { ("├─", "│ ") };
            let arrow = if edge.label.is_empty() {
                "──▶ ".to_string()
            } else {
                format!("{} ─▶ ", edge.label)
            };
            let mut line = format!("{prefix}{branch} {arrow}");
            let to_text = node_text(label(self.nodes, &edge.to));
            if self.visited.contains(edge.to.as_str()) {
                line += "↩ ";
                line += &to_text;
                self.push(line);
                continue;
            }
            line += &to_text;
            self.push(line);
            self.visited.insert(&edge.to);
            self.render_children(&edge.to, &format!("{prefix}{continuation} "));
        }
    }

    fn render_root(&mut self, id: &'a str) {
        if self.visited.contains(id) {
            return;
        }
        if !self.out.is_empty() {
            self.out.push(String::new());
        }
        self.visited.insert(id);
        let text = node_text(label(self.nodes, id));
        self.push(text);
        self.render_children(id, "");
    }
}

fn draw_graph_linear(edges: &[Edge], standalone: &[String], nodes: &Labels, width: i64) -> String {
    let (adjacency, roots, order) = graph(edges, standalone);
    let mut linear = Linear {
        adjacency,
        nodes,
        width: width.max(8),
        visited: HashSet::new(),
        out: Vec::new(),
    };
    for root in roots.into_iter().chain(order) {
        linear.render_root(root);
    }
    linear.out.join("\n")
}

fn node_text(label: &str) -> String {
    if label.starts_with("◇ ") && label.ends_with(" ◇") {
        return label.to_string();
    }
    format!("[ {label} ]")
}
