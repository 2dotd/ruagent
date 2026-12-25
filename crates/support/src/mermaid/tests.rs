//! Port of `pkg/mermaid/parser_test.go`.

use super::parser::{mermaid_flowchart_directive, split_mermaid_statements};
use super::*;

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parse_flowchart_subgraphs() {
    let doc = parse(
        "flowchart LR
subgraph platform[Platform]
  gateway[API Gateway]
  subgraph services[Services]
    api[API] --> db[(Database)]
  end
  gateway --> api
end
client[Client] --> gateway",
    )
    .unwrap();
    assert_eq!(doc.subgraphs.len(), 2);
    assert_eq!(
        doc.subgraphs[0],
        Subgraph {
            id: "platform".into(),
            label: "Platform".into(),
            parent_id: String::new(),
            nodes: strs(&["gateway", "api"]),
        }
    );
    assert_eq!(
        doc.subgraphs[1],
        Subgraph {
            id: "services".into(),
            label: "Services".into(),
            parent_id: "platform".into(),
            nodes: strs(&["api", "db"]),
        }
    );
}

#[test]
fn parse_flowchart_assigns_repeated_node_to_nested_subgraph() {
    let doc = parse(
        "flowchart LR
subgraph parent[Parent]
  shared[Shared]
  subgraph child[Child]
    shared --> nested[Nested]
  end
end",
    )
    .unwrap();
    assert_eq!(doc.subgraphs.len(), 2);
    assert_eq!(doc.subgraphs[0].nodes, strs(&["shared"]));
    assert_eq!(doc.subgraphs[1].nodes, strs(&["shared", "nested"]));
}

#[test]
fn parse_flowchart_builds_graph() {
    let doc = parse(
        r#"flowchart LR
web-app["Web; App"] -->|request| api{Available?}
api -- yes --> cache[(Cache)] --> result[Done]
api -->|no| error[Error]"#,
    )
    .unwrap();
    assert_eq!(doc.kind, DiagramKind::Flowchart);
    assert_eq!(doc.direction, "LR");
    assert_eq!(doc.nodes["web-app"].label, "Web; App");
    assert_eq!(doc.nodes["api"].label, "Available?");
    assert_eq!(doc.nodes["api"].shape, NodeShape::Decision);
    assert_eq!(doc.nodes["cache"].label, "Cache");
    assert_eq!(doc.edges.len(), 4);
    assert_eq!(doc.edges[0], Edge::new("web-app", "api", "request"));
    assert_eq!(doc.edges[1], Edge::new("api", "cache", "yes"));
    assert_eq!(doc.edges[2], Edge::new("cache", "result", ""));
}

#[test]
fn parse_sequence_diagram_separates_return_arrow_from_participant_id() {
    let doc = parse(
        r#"sequenceDiagram
actor User
participant WebApp as "Web App"
participant DB as Database
User->>WebApp: Submit form
WebApp->>DB: Save
DB-->>WebApp: Saved"#,
    )
    .unwrap();
    assert_eq!(doc.kind, DiagramKind::Sequence);
    assert_eq!(doc.participants, strs(&["User", "WebApp", "DB"]));
    assert_eq!(doc.nodes["WebApp"].label, "Web App");
    assert_eq!(doc.nodes["DB"].label, "Database");
    assert_eq!(doc.edges.len(), 3);
    assert_eq!(doc.edges[2].from, "DB");
    assert_eq!(doc.edges[2].to, "WebApp");
    assert_eq!(doc.edges[2].label, "Saved");
}

#[test]
fn parse_sequence_diagram_preserves_notes_and_messages_in_timeline_order() {
    let doc = parse(
        "sequenceDiagram
    participant C as Client
    participant S as Server

    Note over C,S: TCP three-way handshake

    C->>S: SYN, Seq = x
    Note right of S: SYN received

    S->>C: SYN-ACK, Seq = y, Ack = x + 1
    Note left of C: Server acknowledges client's SYN

    C->>S: ACK, Seq = x + 1, Ack = y + 1
    Note over C,S: Connection established

    C->>S: Data, Seq = x + 1
    S->>C: ACK, Ack = next expected byte",
    )
    .unwrap();
    assert_eq!(doc.edges.len(), 5);
    assert_eq!(doc.sequence_events.len(), 9);
    let ev = &doc.sequence_events;
    assert_eq!(ev[0].kind, SequenceEventKind::Note);
    assert_eq!(ev[0].label, "TCP three-way handshake");
    assert_eq!(ev[0].placement, NotePlacement::Over);
    assert_eq!(ev[1].kind, SequenceEventKind::Message);
    assert_eq!(ev[1].label, "SYN, Seq = x");
    assert_eq!(ev[2].placement, NotePlacement::RightOf);
    assert_eq!(ev[4].label, "Server acknowledges client's SYN");
    assert_eq!(ev[4].placement, NotePlacement::LeftOf);
    assert_eq!(ev[8].label, "ACK, Ack = next expected byte");
}

#[test]
fn parse_sequence_diagram_with_only_notes() {
    let doc = parse("sequenceDiagram\nparticipant A\nparticipant B\nNote over A,B: Waiting").unwrap();
    assert_eq!(doc.sequence_events.len(), 1);
    assert_eq!(doc.sequence_events[0].kind, SequenceEventKind::Note);
}

#[test]
fn parse_state_diagram() {
    let doc = parse(
        r#"stateDiagram-v2
state "Processing request" as Working
[*] --> Idle
Idle --> Working: begin
Working --> [*]: complete"#,
    )
    .unwrap();
    assert_eq!(doc.kind, DiagramKind::State);
    assert_eq!(doc.nodes["Working"].label, "Processing request");
    assert_eq!(doc.edges.len(), 3);
    assert_eq!(doc.nodes[&doc.edges[0].from].label, "Start");
    assert_eq!(doc.nodes[&doc.edges[2].to].label, "End");
}

#[test]
fn parse_state_diagram_direction() {
    for (direction, want) in [("LR", "LR"), ("rl", "RL"), ("TB", "TB"), ("BT", "BT")] {
        let doc = parse(&format!(
            "stateDiagram-v2\ndirection {direction}\n[*] --> Idle\nIdle --> [*]"
        ))
        .unwrap();
        assert_eq!(doc.direction, want, "{direction}");
    }
}

#[test]
fn split_mermaid_statements_honors_quoted_and_delimited_semicolons() {
    let statements = split_mermaid_statements("flowchart TD; A[\"one; two\"] --> B; B --> C\nC --> D");
    assert_eq!(
        statements,
        strs(&["flowchart TD", r#"A["one; two"] --> B"#, "B --> C", "C --> D"])
    );
}

#[test]
fn parse_mermaid_rejects_unsupported_or_incomplete_input() {
    assert_eq!(parse("pie\n  title Pets"), Err(Error::UnsupportedDiagram));
    assert_eq!(parse("flowchart TD\nA[unfinished"), Err(Error::InvalidDiagram));
}

#[test]
fn mermaid_flowchart_directive_table() {
    // Go row "\xff style" is skipped: Rust &str cannot hold invalid UTF-8.
    for (statement, want) in [
        ("", true),
        (" \t\n\u{2003}", true),
        ("direction LR", true),
        (" \tClAsSdEf\u{2003}highlight fill:red", true),
        ("class node highlight", true),
        ("style node fill:red", true),
        ("click node callback", true),
        ("linkStyle 0 stroke:red", true),
        ("node --> other", false),
        ("unknown direction", false),
        ("directional LR", false),
    ] {
        assert_eq!(mermaid_flowchart_directive(statement), want, "{statement:?}");
    }
}

// Edge cases beyond the Go suite.

#[test]
fn parse_empty_and_comment_only_input_is_invalid() {
    assert_eq!(parse(""), Err(Error::InvalidDiagram));
    assert_eq!(parse("%% just a comment\n   \n"), Err(Error::InvalidDiagram));
    assert_eq!(parse("flowchart TD"), Err(Error::InvalidDiagram));
}

#[test]
fn parse_sequence_without_events_is_invalid() {
    assert_eq!(
        parse("sequenceDiagram\nparticipant A"),
        Err(Error::InvalidDiagram)
    );
}

#[test]
fn parse_unicode_labels_and_escaped_quotes() {
    let doc = parse("graph TD\nA[\"say \\\"hi\\\" 界\"] --> B(ü)").unwrap();
    assert_eq!(doc.nodes["A"].label, "say \\\"hi\\\" 界");
    assert_eq!(doc.nodes["B"].label, "ü");
    assert_eq!(doc.nodes["B"].shape, NodeShape::Rounded);
}

#[test]
fn parse_br_tags_become_spaces() {
    let doc = parse("graph TD\nA[one<br/>two<br>three]").unwrap();
    assert_eq!(doc.nodes["A"].label, "one two three");
}
