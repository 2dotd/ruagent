//! Port of `render_test.go`, `render_primitives_test.go` and
//! `render_subgraph_test.go`.

use super::render_primitives::*;
use super::render_subgraph::find_text_bounds;
use super::*;
use crate::testutil::assert_golden;

const DIR: &str = "src/components/mermaid/testdata";

// Generated from the Go table so sources (ZWJ, VS16) stay byte-identical.
#[rustfmt::skip]
const CASES: &[(&str, &str, usize)] = &[
        (
            "flowchart top down",
            "flowchart TD\nA[Start] -->|go| B[Finish]",
            60,
        ),
        (
            "flowchart top bottom alias",
            "flowchart TB\nA[Start] -->|go| B[Finish]",
            60,
        ),
        (
            "flowchart bottom top",
            "flowchart BT\nA[Start] -->|go| B[Finish]",
            60,
        ),
        (
            "flowchart left right",
            "flowchart LR\nA[Start] -->|go| B[Finish]",
            60,
        ),
        (
            "flowchart right left",
            "flowchart RL\nA[Start] -->|go| B[Finish]",
            60,
        ),
        (
            "right left structural labels",
            "flowchart RL\nA[╭ A ▶ B ┤] -->|╰ edge ▶ ╮| B[Target]",
            100,
        ),
        (
            "right left chain",
            "flowchart RL\nClient --> API\nAPI --> Database",
            100,
        ),
        (
            "right left branching",
            r#"flowchart RL
A[Start] --> B{Decision}
B -->|Yes| C[Option A]
B -->|No| D[Option B]
C --> E[Finish]
D --> E"#,
            100,
        ),
        (
            "horizontal two branches",
            "flowchart LR\nA[Root] --> B[Top]\nA --> C[Bottom]",
            100,
        ),
        (
            "horizontal branching",
            "flowchart LR\nA[Root] --> B[Top]\nA --> C[Middle]\nA --> D[Bottom]",
            100,
        ),
        (
            "narrow horizontal fallback",
            "flowchart LR\nA[Long starting node] --> B[Long finishing node]",
            16,
        ),
        (
            "subgraph",
            r#"flowchart LR
client[Client] --> api
subgraph backend[Backend]
  api[API] --> db[Database]
  api --> cache[Cache]
end"#,
            100,
        ),
        (
            "subgraph whole node label",
            r#"flowchart LR
long[DeployProd] --> short[Deploy]
subgraph production[Production]
  short
end"#,
            80,
        ),
        (
            "subgraph right padding",
            r#"flowchart LR
subgraph infrastructure[Infrastructure]
  runtime[Tool Runtime] --> docker[Docker]
end"#,
            80,
        ),
        (
            "sibling subgraphs",
            r#"flowchart LR
subgraph agents[Agents]
  router[Router] --> developer[Developer]
end
subgraph infra[Infrastructure]
  runtime[Runtime] --> docker[Docker]
end
developer --> runtime"#,
            100,
        ),
        (
            "nested subgraphs",
            r#"flowchart TD
subgraph platform[Platform]
  gateway[Gateway] --> api
  subgraph services[Services]
    api[API] --> db[Database]
  end
end"#,
            80,
        ),
        (
            "flowchart node shapes and quoted labels",
            r#"flowchart LR
rect[Rectangle] --> rounded(Rounded)
rounded --> stadium([Stadium])
stadium --> subroutine[[Subroutine]]
subroutine --> database[(Database)]
database --> circle((Circle))
circle --> decision{Decision}
decision --> hexagon{{Hexagon}}
hexagon --> quoted["Quoted; label"]"#,
            160,
        ),
        (
            "flowchart shared target and cycle",
            r#"flowchart TD
A[Start] --> B[Left]
A --> C[Right]
B --> D[Merge]
C --> D
D --> B"#,
            80,
        ),
        (
            "flowchart standalone and disconnected components",
            r#"flowchart TD
A[First] --> B[Second]
Standalone[No connections]
C[Third] --> D[Fourth]"#,
            60,
        ),
        (
            "flowchart unicode labels",
            r#"flowchart LR
user[👩🏽‍💻 Developer] -->|构建 🚀| runtime[⚙️ Runtime]
runtime --> result[成功]"#,
            80,
        ),
        (
            "narrow branching fallback",
            r#"flowchart TD
A[Choose deployment target] -->|production| B[Production cluster]
A -->|staging| C[Staging cluster]
B --> D[Run health checks]
C --> D"#,
            24,
        ),
        (
            "flowchart ignored style directives",
            r#"flowchart LR
A[Styled source] --> B[Styled target]
classDef important fill:#f96
class A important
style B stroke:#333
click A "https://example.com"
linkStyle 0 stroke-width:2px"#,
            60,
        ),
        (
            "sequence diagram",
            r#"sequenceDiagram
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
S->>C: ACK, Ack = next expected byte"#,
            100,
        ),
        (
            "sequence multiple participants",
            r#"sequenceDiagram
actor U as User
participant W as Web App
participant A as API
participant D as Database
U->>W: Submit form
W->>A: POST /items
A->>D: Save item
D-->>A: Item saved
A-->>W: 201 Created
W-->>U: Show success"#,
            100,
        ),
        (
            "sequence self message",
            r#"sequenceDiagram
participant W as Worker
participant Q as Queue
W->>W: Validate payload
W->>Q: Publish job
Q-->>W: Accepted"#,
            60,
        ),
        (
            "sequence narrow linear fallback",
            r#"sequenceDiagram
participant C as Client application
participant S as Remote server
C->>S: Send a request with a long description
S-->>C: Return a detailed response"#,
            24,
        ),
        (
            "sequence notes only",
            r#"sequenceDiagram
participant A as Service A
participant B as Service B
Note left of A: Before
Note over A,B: Waiting for work
Note right of B: After"#,
            60,
        ),
        (
            "state top down direction",
            r#"stateDiagram-v2
state "Waiting for work" as Waiting
direction TD
[*] --> Waiting
Waiting --> Running: start
Running --> [*]: finish"#,
            80,
        ),
        (
            "state top bottom direction",
            r#"stateDiagram-v2
state "Waiting for work" as Waiting
direction TB
[*] --> Waiting
Waiting --> Running: start
Running --> [*]: finish"#,
            80,
        ),
        (
            "state bottom top direction",
            r#"stateDiagram-v2
state "Waiting for work" as Waiting
direction BT
[*] --> Waiting
Waiting --> Running: start
Running --> [*]: finish"#,
            80,
        ),
        (
            "state left right direction",
            r#"stateDiagram-v2
state "Waiting for work" as Waiting
direction LR
[*] --> Waiting
Waiting --> Running: start
Running --> [*]: finish"#,
            80,
        ),
        (
            "state right left direction",
            r#"stateDiagram-v2
state "Waiting for work" as Waiting
direction RL
[*] --> Waiting
Waiting --> Running: start
Running --> [*]: finish"#,
            80,
        ),
        (
            "state lifecycle and cycle",
            r#"stateDiagram-v2
state "Processing request" as Processing
[*] --> Idle
Idle --> Processing: begin
Processing --> Waiting: retry
Waiting --> Processing: resume
Processing --> Idle: reset
Processing --> [*]: complete"#,
            80,
        ),
        (
            "state narrow fallback",
            r#"stateDiagram
[*] --> AwaitingInput
AwaitingInput --> ProcessingLongRunningRequest: submit
ProcessingLongRunningRequest --> AwaitingInput: retry
ProcessingLongRunningRequest --> [*]: complete"#,
            22,
        ),
];

#[test]
fn render_goldens() {
    let mut failed = Vec::new();
    for (name, source, width) in CASES {
        let rendered = render(source, *width).unwrap_or_else(|| panic!("{name}: not rendered"));
        let path = format!("{}/{DIR}/{name}.golden", env!("CARGO_MANIFEST_DIR"));
        if std::fs::read_to_string(&path).unwrap() != rendered {
            failed.push(*name);
        }
    }
    for name in &failed {
        let (_, source, width) = CASES.iter().find(|c| c.0 == *name).unwrap();
        assert_golden(DIR, name, &render(source, *width).unwrap());
    }
}
#[test]
fn box_parts_accounts_for_emoji_grapheme_width() {
    let gear = "\u{2699}\u{FE0F} Runtime";
    let parts = box_parts(gear, sw(gear) + 4);
    assert_eq!(sw(&parts[0]), sw(&parts[1]));
    assert_eq!(sw(&parts[1]), sw(&parts[2]));
    assert_eq!(parts[1], "│ \u{2699}\u{FE0F} Runtime │");
}

#[test]
fn write_canvas_keeps_emoji_grapheme_clusters_together() {
    let mut c = canvas(8);
    write_canvas(&mut c, 1, "\u{2699}\u{FE0F}X");
    write_canvas(&mut c, 7, ".");
    let line = canvas_text(&c);
    assert!(line.contains("\u{2699}\u{FE0F}X"), "{line:?}");
    assert_eq!(sw(&line), 8);
}

#[test]
fn box_parts_uses_rounded_corners() {
    assert_eq!(box_parts("Node", 8), vec!["╭──────╮", "│ Node │", "╰──────╯"]);
}

#[test]
fn write_canvas_accounts_for_wide_and_combining_runes() {
    let mut c = canvas(12);
    write_canvas(&mut c, 2, "界A");
    write_canvas(&mut c, 11, ".");
    let line = canvas_text(&c);
    assert_eq!(sw(&line), 12);
    let index = line.find('A').unwrap();
    assert_eq!(sw(&line[..index]), 4);

    let mut c = canvas(8);
    write_canvas(&mut c, 1, "e\u{0301}x");
    write_canvas(&mut c, 7, ".");
    let line = canvas_text(&c);
    assert!(line.contains("e\u{0301}x"));
    assert_eq!(sw(&line), 8);
}

#[test]
fn find_text_bounds_matches_whole_node_label() {
    let lines: Vec<String> = [
        "╭────────────╮     ╭────────╮",
        "│ DeployProd │────▶│ Deploy │",
        "╰────────────╯     ╰────────╯",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let bounds = find_text_bounds(&lines, "Deploy");
    assert!(bounds.ok);
    assert_eq!(sw("│ DeployProd │────▶│ "), bounds.left + 2);
}

// Edge cases beyond the Go suite.

#[test]
fn render_rejects_unsupported_and_invalid() {
    assert!(render("pie\n title x", 80).is_none());
    assert!(render("", 80).is_none());
    assert!(render("flowchart TD\nA[unfinished", 80).is_none());
}

#[test]
fn render_tiny_widths_do_not_panic() {
    for width in [0, 1, 4, 8] {
        for (_, source, _) in CASES {
            let _ = render(source, width);
        }
    }
}
