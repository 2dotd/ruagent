//! Ports of `latex_test.go` and `mermaid_test.go`.

use super::helpers::*;
use crate::ansi;
use crate::components::markdown::*;
use crate::components::mermaid;

fn trim_line_padding(v: &str) -> String {
    v.split('\n').map(|l| l.trim_end_matches(' ')).collect::<Vec<_>>().join("\n")
}

#[test]
fn latex_inline() {
    let input = r"A map $\mathbb{C}^3 \to \mathbb{C}^3$, $xy$, $x-y$, $-x$, $\frac{1}{2}$, and \(s \to \infty\).";
    assert_eq!(
        plain(&render(80, input)).trim_end_matches(' '),
        "A map ℂ³ → ℂ³, xy, x-y, -x, 1/2, and s → ∞."
    );
}

#[test]
fn latex_display_delimiters() {
    let input = "Before\n\n\\[\nE \\approx \\frac{0.1\\ \\text{lux}}{100\\ \\text{lm/W}}\n\\]\n\nafter";
    assert_eq!(
        trim_line_padding(&plain(&render(80, input))),
        "Before\n\nE ≈ 0.1 lux\n────────\n100 lm/W\n\nafter"
    );
    let dollars = render(80, "$$\\{3x+2y,\\; x \\in \\{0, \\pm 1\\}\\}$$");
    assert_eq!(plain(&dollars).trim_end_matches(' '), "{3x+2y, x ∈ {0, ± 1}}");
}

#[test]
fn latex_inside_markdown_structures() {
    let p = plain(&render(80, "- Formula: $F_1 = u^2$\n\n| Value |\n| --- |\n| $\\mathbb{C}^3$ |"));
    assert!(p.contains("Formula: F₁ = u²"));
    assert!(p.contains("ℂ³"));
}

#[test]
fn latex_preserves_non_math_and_unsupported_input() {
    for input in [
        "Costs $5 and $10 or $8k–$12k; use `$x$`, $HOME, and ${PATH}.",
        r"Unknown $x + \unknown{y}$ after",
        r"Streaming $\mathbb{C}^3",
        r"Escaped \$x-y\$.",
    ] {
        let expected = input.replace(r"\$", "$").replace('`', "");
        assert_eq!(plain(&render(100, input)).trim_end_matches(' '), expected, "{input}");
    }
}

#[test]
fn latex_unclosed_delimiters_keep_rendering_markdown() {
    for (input, expected) in [
        (r"See \( x more examples and **note** this", "See ( x more examples and note this"),
        (r"See \[ x more examples and **note** this", "See [ x more examples and note this"),
    ] {
        let out = render(100, input);
        assert!(plain(&out).contains(expected), "{input}");
        assert!(out.contains("\x1b[1m"));
    }
}

#[test]
fn latex_does_not_render_inside_code() {
    let _g = crate::styles::test_lock();
    let out = FastRenderer::new(80)
        .hide_copy_icon()
        .render("`$x^2$`\n\n```text\n$\\mathbb{C}^3$\n```");
    let p = plain(&out);
    assert!(p.contains("$x^2$"));
    assert!(p.contains("$\\mathbb{C}^3$"));
}

#[test]
fn renders_mermaid_flowchart_inline() {
    let (out, blocks) = {
        let _g = crate::styles::test_lock();
        FastRenderer::new(60).render_with_code_blocks("```mermaid\nflowchart LR\n  A[Build image] -->|success| B{Publish}\n```")
    };
    let p = plain(&out);
    for w in ["Build image", "Publish", "success", "▶", "◇ Publish ◇"] {
        assert!(p.contains(w), "{w}");
    }
    assert!(!p.contains("flowchart LR"));
    assert!(blocks.is_empty());
}

#[test]
fn keeps_declared_node_labels_and_uses_compact_boxes() {
    let p = plain(&render(100, "```mermaid\nflowchart LR\nA[Start] --> B{Validate}\nB -->|yes| C[Done]\n```"));
    assert_eq!(p.matches("Validate").count(), 1);
    assert!(!p.contains("│ B │"));
    for l in p.split('\n') {
        let t = l.trim();
        if t.starts_with('╭') {
            assert!(t.chars().count() < 60);
        }
    }
}

#[test]
fn renders_flowchart_topology() {
    let source = "```mermaid\ngraph TD\nA[\"Client: CLOSED\"] -->|\"Send SYN\"| B[\"Client: SYN-SENT\"]\nB --> C{\"Server reachable?\"}\nC -->|\"Yes\"| D[\"Server: SYN-RECEIVED\"]\nC -->|\"No / timeout\"| E[\"Retransmit SYN\"]\nE --> B\n```";
    let p = plain(&render(80, source));
    for w in [
        "│ Client: CLOSED │",
        "Send SYN",
        "▼",
        "│ Client: SYN-SENT │",
        "Yes",
        "No / timeout",
        "│ Server: SYN-RECEIVED │",
        "│ Retransmit SYN │",
        "↩ Client: SYN-SENT",
    ] {
        assert!(p.contains(w), "{w}");
    }
    assert!(!p.contains("│ B │"));
}

#[test]
fn mermaid_flowchart_centers_parent_and_splits_branches() {
    let diagram = mermaid::render("flowchart TD\nA[Decision] -->|yes| B[Left branch]\nA -->|no| C[Right branch]", 80).unwrap();
    let lines: Vec<&str> = diagram.split('\n').collect();
    assert!(lines.len() >= 9);
    let root = lines[1].find("Decision").unwrap();
    let last = lines[lines.len() - 2];
    assert!(last.find("Left branch").unwrap() < root);
    assert!(last.find("Right branch").unwrap() > root);
    for w in ["╭", "┴", "yes", "no"] {
        assert!(diagram.contains(w));
    }
}

#[test]
fn renders_mermaid_sequence_diagram_inline() {
    let p = plain(&render(
        50,
        "```MERMAID\nsequenceDiagram\nparticipant U as User\nparticipant A as Agent\nU->>A: Ask a question\nA-->>U: Answer\n```",
    ));
    for w in ["User", "Agent", "Ask a question", "Answer"] {
        assert!(p.contains(w));
    }
    assert!(!p.contains("sequenceDiagram"));
}

#[test]
fn mermaid_uses_vertical_layout_when_narrow() {
    let p = plain(&render(16, "```mermaid\ngraph TD\nA[Start] --> B[Finish]\n```"));
    assert!(p.contains("Start") && p.contains("Finish") && p.contains('▼'));
    for l in p.split('\n') {
        assert!(l.trim_end_matches(' ').chars().count() <= 16);
    }
}

#[test]
fn aligns_sequence_participants_on_lifelines() {
    let source = "```mermaid\nsequenceDiagram\nactor User\nparticipant WebApp as Web App\nparticipant API\nparticipant DB as Database\nUser->>WebApp: Submit form\nWebApp->>API: POST /items\nAPI->>DB: Save item\nDB-->>API: Item saved\nAPI-->>WebApp: 201 Created\nWebApp-->>User: Show success message\n```";
    let p = plain(&render(100, source));
    assert!(p.contains("Web App") && p.contains("Database") && p.contains('◀'));
    assert!(!p.contains("DB-"));
    let lines: Vec<&str> = p.split('\n').collect();
    assert!(lines.len() >= 6);
    let hc = lines[2].find('┬').unwrap();
    let ll = lines[3].find('│').unwrap();
    assert_eq!(ansi::string_width(&lines[2][..hc]), ansi::string_width(&lines[3][..ll]));
}

#[test]
fn renders_mermaid_state_diagram_inline() {
    let p = plain(&render(
        50,
        "```mermaid\nstateDiagram-v2\n[*] --> Idle\nstate \"Processing request\" as Working\nIdle --> Working: begin\nWorking --> [*]: complete\n```",
    ));
    for w in ["Start", "Idle", "Processing request", "End"] {
        assert!(p.contains(w));
    }
    assert!(!p.contains("stateDiagram-v2"));
}

#[test]
fn unsupported_mermaid_falls_back_to_code() {
    let (out, blocks) = {
        let _g = crate::styles::test_lock();
        FastRenderer::new(60).render_with_code_blocks("```mermaid\npie\n  title Pets\n  \"Dogs\" : 4\n```")
    };
    assert!(plain(&out).contains("pie"));
    assert_eq!(blocks.len(), 1);
}
