//! Port of `pkg/mermaid`: parses supported Mermaid diagram syntax into a
//! reusable document model (flowchart/graph, sequenceDiagram, stateDiagram).

mod model;
mod parser;

pub use model::*;
pub use parser::{parse, EDGE_OPERATORS};

#[cfg(test)]
mod tests;
