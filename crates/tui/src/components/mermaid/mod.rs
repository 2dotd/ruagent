//! Port of `pkg/tui/components/mermaid`: parses Mermaid diagrams and renders
//! terminal-native views.

mod render_graph;
mod render_primitives;
mod render_sequence;
mod render_subgraph;

use std::collections::HashMap;

use ruagent_support::mermaid::{self as parser, DiagramKind, NodeShape};

/// Node id → display label (Go `map[string]string`; a missing id reads as "").
pub(crate) type Labels = HashMap<String, String>;

pub(crate) fn label<'a>(labels: &'a Labels, id: &str) -> &'a str {
    labels.get(id).map(String::as_str).unwrap_or("")
}

/// Parses `source` and renders its diagram within `width` terminal cells.
/// Returns `None` when the diagram type or syntax is unsupported.
pub fn render(source: &str, width: usize) -> Option<String> {
    let document = parser::parse(source).ok()?;
    let width = width as i64;

    let labels: Labels = document
        .nodes
        .iter()
        .map(|(id, node)| {
            let text = if node.shape == NodeShape::Decision {
                format!("◇ {} ◇", node.label)
            } else {
                node.label.clone()
            };
            (id.clone(), text)
        })
        .collect();

    match document.kind {
        DiagramKind::Flowchart => {
            let diagram = render_graph::draw_flowchart(
                &document.edges,
                &document.node_order,
                &labels,
                &document.direction,
                width,
                !document.subgraphs.is_empty(),
            );
            Some(render_subgraph::draw_subgraphs(
                &diagram,
                &document.subgraphs,
                &labels,
                width,
            ))
        }
        DiagramKind::Sequence => Some(render_sequence::draw_sequence(
            &document.edges,
            &document.sequence_events,
            &document.participants,
            &labels,
            width,
        )),
        DiagramKind::State => Some(render_graph::draw_flowchart(
            &document.edges,
            &document.node_order,
            &labels,
            &document.direction,
            width,
            false,
        )),
        DiagramKind::Unknown => None,
    }
}

#[cfg(test)]
mod tests;
