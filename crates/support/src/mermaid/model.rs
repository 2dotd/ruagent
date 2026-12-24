//! Port of `pkg/mermaid/model.go`.

use std::collections::HashMap;

/// Errors returned by [`super::parse`]; messages match the Go sentinels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// `ErrUnsupportedDiagram`: the diagram grammar is not supported.
    #[error("unsupported Mermaid diagram")]
    UnsupportedDiagram,
    /// `ErrInvalidDiagram`: no renderable syntax could be parsed.
    #[error("invalid Mermaid diagram")]
    InvalidDiagram,
}

/// Identifies a Mermaid diagram grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiagramKind {
    #[default]
    Unknown,
    Flowchart,
    Sequence,
    State,
}

/// The visual shape declared for a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeShape {
    #[default]
    Default,
    Rectangle,
    Rounded,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    Decision,
    Hexagon,
}

/// A declared or implicitly referenced diagram node.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Node {
    pub id: String,
    pub label: String,
    pub shape: NodeShape,
}

/// Identifies an item on a sequence-diagram timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SequenceEventKind {
    #[default]
    Message,
    Note,
}

/// Where a sequence note is anchored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotePlacement {
    #[default]
    Over,
    LeftOf,
    RightOf,
}

/// A message or note in timeline order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SequenceEvent {
    pub kind: SequenceEventKind,
    pub from: String,
    pub to: String,
    pub label: String,
    pub placement: NotePlacement,
}

/// Groups flowchart nodes and nested subgraphs under a labeled container.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Subgraph {
    pub id: String,
    pub label: String,
    pub parent_id: String,
    pub nodes: Vec<String>,
}

/// The syntax model produced by [`super::parse`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub kind: DiagramKind,
    pub direction: String,
    pub nodes: HashMap<String, Node>,
    pub node_order: Vec<String>,
    pub edges: Vec<Edge>,
    pub subgraphs: Vec<Subgraph>,
    pub participants: Vec<String>,
    pub sequence_events: Vec<SequenceEvent>,
}

/// Connects two nodes and optionally carries a display label.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub label: String,
}

impl Edge {
    pub fn new(from: &str, to: &str, label: &str) -> Self {
        Self {
            from: from.to_string(),
            to: to.to_string(),
            label: label.to_string(),
        }
    }
}
