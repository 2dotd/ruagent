//! Port of `pkg/mermaid/parser.go` plus the per-grammar files
//! `parser_flowchart.go`, `parser_sequence.go` and `parser_state.go`.

use super::model::*;

/// Edge operators in match priority order (Go `EdgeOperators`).
pub const EDGE_OPERATORS: [&str; 9] = [
    "-.->", "-->>", "-->", "==>", "---", "->>", "--x", "--o", "->",
];

/// Parses a supported Mermaid diagram into a document model.
pub fn parse(source: &str) -> Result<Document, Error> {
    let statements = split_mermaid_statements(source);
    if statements.is_empty() {
        return Err(Error::InvalidDiagram);
    }

    let mut doc = Document::default();
    let header: Vec<&str> = statements[0].split_whitespace().collect();
    if header.is_empty() {
        return Err(Error::InvalidDiagram);
    }
    match header[0].to_lowercase().as_str() {
        "graph" | "flowchart" => {
            doc.kind = DiagramKind::Flowchart;
            if header.len() > 1 {
                doc.direction = header[1].to_uppercase();
            }
            parse_flowchart(&mut doc, &statements[1..]);
        }
        "sequencediagram" => {
            doc.kind = DiagramKind::Sequence;
            parse_sequence(&mut doc, &statements[1..]);
        }
        "statediagram" | "statediagram-v2" => {
            doc.kind = DiagramKind::State;
            parse_state(&mut doc, &statements[1..]);
        }
        _ => return Err(Error::UnsupportedDiagram),
    }

    if doc.edges.is_empty() && doc.node_order.is_empty() {
        return Err(Error::InvalidDiagram);
    }
    if doc.kind == DiagramKind::Sequence && doc.sequence_events.is_empty() {
        return Err(Error::InvalidDiagram);
    }
    Ok(doc)
}

pub(crate) fn split_mermaid_statements(source: &str) -> Vec<String> {
    let runes: Vec<char> = source.chars().collect();
    let mut statements = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut stack: Vec<char> = Vec::new();
    let flush = |start: usize, end: usize, statements: &mut Vec<String>| {
        let statement: String = runes[start..end].iter().collect();
        let statement = statement.trim();
        if !statement.is_empty() && !statement.starts_with("%%") {
            statements.push(statement.to_string());
        }
    };

    for (i, &r) in runes.iter().enumerate() {
        if let Some(q) = quote {
            if r == q && !is_rune_escaped(&runes, i) {
                quote = None;
            }
            continue;
        }
        match r {
            '"' | '`' => quote = Some(r),
            '[' | '(' | '{' => stack.push(r),
            ']' | ')' | '}' => {
                stack.pop();
            }
            ';' | '\n' if stack.is_empty() => {
                flush(start, i, &mut statements);
                start = i + 1;
            }
            _ => {}
        }
    }
    flush(start, runes.len(), &mut statements);
    statements
}

fn is_rune_escaped(input: &[char], position: usize) -> bool {
    input[..position]
        .iter()
        .rev()
        .take_while(|&&c| c == '\\')
        .count()
        % 2
        == 1
}

fn is_byte_escaped(input: &[u8], position: usize) -> bool {
    input[..position]
        .iter()
        .rev()
        .take_while(|&&c| c == b'\\')
        .count()
        % 2
        == 1
}

fn is_identifier_byte(ch: u8) -> bool {
    ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'-'
}

struct ParsedNode {
    id: String,
    label: String,
    shape: NodeShape,
}

/// Byte cursor over one statement. Positions only ever land on ASCII
/// delimiters, so slicing the input at them is always on a char boundary.
struct Cursor<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn bytes(&self) -> &'a [u8] {
        self.input.as_bytes()
    }

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn has_prefix(&self, prefix: &str) -> bool {
        self.bytes()[self.pos..].starts_with(prefix.as_bytes())
    }

    fn skip_space(&mut self) {
        while !self.eof() && matches!(self.bytes()[self.pos], b' ' | b'\t' | b'\r') {
            self.pos += 1;
        }
    }

    fn read_node(&mut self) -> Option<ParsedNode> {
        let id = self.read_identifier()?;
        let label = id.clone();
        self.skip_space();
        if self.eof() {
            return Some(ParsedNode {
                id,
                label,
                shape: NodeShape::Default,
            });
        }

        let (open, closing, shape) = if self.has_prefix("((") {
            ("((", "))", NodeShape::Circle)
        } else if self.has_prefix("([") {
            ("([", "])", NodeShape::Stadium)
        } else if self.has_prefix("[[") {
            ("[[", "]]", NodeShape::Subroutine)
        } else if self.has_prefix("[(") {
            ("[(", ")]", NodeShape::Cylinder)
        } else if self.has_prefix("{{") {
            ("{{", "}}", NodeShape::Hexagon)
        } else if self.has_prefix("[") {
            ("[", "]", NodeShape::Rectangle)
        } else if self.has_prefix("(") {
            ("(", ")", NodeShape::Rounded)
        } else if self.has_prefix("{") {
            ("{", "}", NodeShape::Decision)
        } else if self.has_prefix(">") {
            (">", "]", NodeShape::Default)
        } else {
            return Some(ParsedNode {
                id,
                label,
                shape: NodeShape::Default,
            });
        };

        let content = self.read_delimited(open, closing)?;
        Some(ParsedNode {
            id,
            label: clean_mermaid_label(content),
            shape,
        })
    }

    fn read_delimited(&mut self, open: &str, closing: &str) -> Option<&'a str> {
        self.skip_space();
        if !self.has_prefix(open) {
            return None;
        }
        self.pos += open.len();
        let start = self.pos;
        let mut quote = 0u8;
        while !self.eof() {
            let ch = self.bytes()[self.pos];
            if quote != 0 {
                if ch == quote && !is_byte_escaped(self.bytes(), self.pos) {
                    quote = 0;
                }
                self.pos += 1;
                continue;
            }
            if ch == b'"' || ch == b'`' {
                quote = ch;
                self.pos += 1;
                continue;
            }
            if self.has_prefix(closing) {
                let content = &self.input[start..self.pos];
                self.pos += closing.len();
                return Some(content);
            }
            self.pos += 1;
        }
        None
    }

    fn read_identifier(&mut self) -> Option<String> {
        self.skip_space();
        let start = self.pos;
        while !self.eof() {
            if self.pos > start && self.starts_edge_operator() {
                break;
            }
            if !is_identifier_byte(self.bytes()[self.pos]) {
                break;
            }
            self.pos += 1;
        }
        (self.pos > start).then(|| self.input[start..self.pos].to_string())
    }

    fn starts_edge_operator(&self) -> bool {
        EDGE_OPERATORS.iter().any(|op| self.has_prefix(op))
    }

    fn read_edge_operator(&mut self) -> Option<&'static str> {
        self.skip_space();
        let op = EDGE_OPERATORS.iter().find(|op| self.has_prefix(op))?;
        self.pos += op.len();
        Some(op)
    }

    fn read_pipe_label(&mut self) -> Option<&'a str> {
        self.skip_space();
        if !self.consume(b'|') {
            return None;
        }
        let start = self.pos;
        let mut quote = 0u8;
        while !self.eof() {
            let ch = self.bytes()[self.pos];
            if quote != 0 {
                if ch == quote && !is_byte_escaped(self.bytes(), self.pos) {
                    quote = 0;
                }
                self.pos += 1;
                continue;
            }
            if ch == b'"' || ch == b'`' {
                quote = ch;
                self.pos += 1;
                continue;
            }
            if ch == b'|' {
                let label = &self.input[start..self.pos];
                self.pos += 1;
                return Some(label);
            }
            self.pos += 1;
        }
        None
    }

    fn read_state_reference(&mut self) -> Option<String> {
        self.skip_space();
        if self.has_prefix("[*]") {
            self.pos += 3;
            return Some("[*]".to_string());
        }
        self.read_identifier()
    }

    fn read_quoted(&mut self) -> Option<&'a str> {
        self.skip_space();
        if self.eof() || self.bytes()[self.pos] != b'"' {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        while !self.eof() {
            if self.bytes()[self.pos] == b'"' && !is_byte_escaped(self.bytes(), self.pos) {
                let value = &self.input[start..self.pos];
                self.pos += 1;
                return Some(value);
            }
            self.pos += 1;
        }
        None
    }

    fn consume_keyword(&mut self, keyword: &str) -> bool {
        let position = self.pos;
        match self.read_identifier() {
            Some(value) if value.eq_ignore_ascii_case(keyword) => true,
            _ => {
                self.pos = position;
                false
            }
        }
    }

    fn consume(&mut self, ch: u8) -> bool {
        self.skip_space();
        if self.eof() || self.bytes()[self.pos] != ch {
            return false;
        }
        self.pos += 1;
        true
    }

    fn remaining(&mut self) -> &'a str {
        self.skip_space();
        let value = &self.input[self.pos..];
        self.pos = self.input.len();
        value
    }

    fn read_flowchart_connector(&mut self) -> Option<&'a str> {
        let position = self.pos;
        if self.read_edge_operator().is_some() {
            return Some(self.read_pipe_label().unwrap_or(""));
        }

        self.pos = position;
        self.skip_space();
        if !self.has_prefix("--") {
            return None;
        }
        self.pos += 2;
        let label_start = self.pos;
        if let Some(end) = self.input[self.pos..].find("-->") {
            self.pos += end;
            let label = &self.input[label_start..self.pos];
            self.pos += 3;
            return Some(label);
        }
        self.pos = position;
        None
    }
}

fn add_node(doc: &mut Document, id: &str, label: &str, shape: NodeShape) {
    match doc.nodes.get_mut(id) {
        Some(current) if label == id => {
            if current.shape == NodeShape::Default && shape != NodeShape::Default {
                current.shape = shape;
            }
        }
        _ => {
            doc.nodes.insert(
                id.to_string(),
                Node {
                    id: id.to_string(),
                    label: label.to_string(),
                    shape,
                },
            );
        }
    }
    add_order(doc, id);
}

fn add_order(doc: &mut Document, id: &str) {
    append_unique(&mut doc.node_order, id);
}

fn append_unique(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|v| v == value) {
        values.push(value.to_string());
    }
}

pub(crate) fn clean_mermaid_label(label: &str) -> String {
    let mut label = label.trim();
    let b = label.as_bytes();
    if b.len() >= 2 {
        let (first, last) = (b[0], b[b.len() - 1]);
        if first == last && matches!(first, b'"' | b'\'' | b'`') {
            label = label[1..label.len() - 1].trim();
        }
    }
    label.replace("<br/>", " ").replace("<br>", " ")
}

// --- flowchart ---

fn parse_flowchart(doc: &mut Document, statements: &[String]) {
    let mut subgraph_stack: Vec<usize> = Vec::new();
    for statement in statements {
        if let Some((id, label)) = parse_mermaid_subgraph(statement) {
            let parent_id = subgraph_stack
                .last()
                .map(|&i| doc.subgraphs[i].id.clone())
                .unwrap_or_default();
            doc.subgraphs.push(Subgraph {
                id,
                label,
                parent_id,
                nodes: Vec::new(),
            });
            subgraph_stack.push(doc.subgraphs.len() - 1);
            continue;
        }
        if statement.trim().eq_ignore_ascii_case("end") {
            subgraph_stack.pop();
            continue;
        }
        if mermaid_flowchart_directive(statement) {
            continue;
        }
        let mut cursor = Cursor::new(statement);
        let Some(mut from) = cursor.read_node() else {
            continue;
        };
        add_node(doc, &from.id, &from.label, from.shape);
        add_subgraph_node(doc, &subgraph_stack, &from.id);

        let mut parsed_edge = false;
        loop {
            let Some(label) = cursor.read_flowchart_connector() else {
                break;
            };
            let Some(to) = cursor.read_node() else {
                break;
            };
            add_node(doc, &to.id, &to.label, to.shape);
            add_subgraph_node(doc, &subgraph_stack, &to.id);
            doc.edges.push(Edge {
                from: from.id.clone(),
                to: to.id.clone(),
                label: clean_mermaid_label(label),
            });
            from = to;
            parsed_edge = true;
        }
        if !parsed_edge {
            add_order(doc, &from.id);
        }
    }
}

fn parse_mermaid_subgraph(statement: &str) -> Option<(String, String)> {
    let fields: Vec<&str> = statement.split_whitespace().collect();
    if fields.len() < 2 || !fields[0].eq_ignore_ascii_case("subgraph") {
        return None;
    }

    let definition = statement[fields[0].len()..].trim();
    let mut cursor = Cursor::new(definition);
    if let Some(node) = cursor.read_node() {
        if cursor.eof() {
            return Some((node.id, node.label));
        }
    }

    let label = clean_mermaid_label(definition);
    let id = label.to_lowercase().replace(' ', "-");
    (!id.is_empty()).then_some((id, label))
}

fn add_subgraph_node(doc: &mut Document, stack: &[usize], id: &str) {
    if let Some(&index) = stack.last() {
        append_unique(&mut doc.subgraphs[index].nodes, id);
    }
}

pub(crate) fn mermaid_flowchart_directive(statement: &str) -> bool {
    match statement.split_whitespace().next() {
        None => true,
        Some(field) => matches!(
            field.to_lowercase().as_str(),
            "direction" | "classdef" | "class" | "style" | "click" | "linkstyle"
        ),
    }
}

// --- sequence ---

fn parse_sequence(doc: &mut Document, statements: &[String]) {
    for statement in statements {
        let mut cursor = Cursor::new(statement);
        let Some(keyword) = cursor.read_identifier() else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("note") {
            parse_sequence_note(doc, &mut cursor);
            continue;
        }
        if keyword.eq_ignore_ascii_case("participant") || keyword.eq_ignore_ascii_case("actor") {
            let Some(id) = cursor.read_identifier() else {
                continue;
            };
            let mut label = id.clone();
            if cursor.consume_keyword("as") {
                label = clean_mermaid_label(cursor.remaining());
            }
            add_node(doc, &id, &label, NodeShape::Default);
            append_unique(&mut doc.participants, &id);
            continue;
        }

        cursor.pos = 0;
        let Some(from) = cursor.read_identifier() else {
            continue;
        };
        if cursor.read_edge_operator().is_none() {
            continue;
        }
        let Some(to) = cursor.read_identifier() else {
            continue;
        };
        if !cursor.consume(b':') {
            continue;
        }
        let label = cursor.remaining().trim().to_string();
        add_node(doc, &from, &from, NodeShape::Default);
        add_node(doc, &to, &to, NodeShape::Default);
        append_unique(&mut doc.participants, &from);
        append_unique(&mut doc.participants, &to);
        doc.edges.push(Edge::new(&from, &to, &label));
        doc.sequence_events.push(SequenceEvent {
            kind: SequenceEventKind::Message,
            from,
            to,
            label,
            placement: NotePlacement::Over,
        });
    }
}

fn parse_sequence_note(doc: &mut Document, cursor: &mut Cursor<'_>) {
    let Some(placement) = cursor.read_identifier() else {
        return;
    };
    let placement = match placement.to_lowercase().as_str() {
        "over" => NotePlacement::Over,
        "left" => {
            if !cursor.consume_keyword("of") {
                return;
            }
            NotePlacement::LeftOf
        }
        "right" => {
            if !cursor.consume_keyword("of") {
                return;
            }
            NotePlacement::RightOf
        }
        _ => return,
    };

    let Some(from) = cursor.read_identifier() else {
        return;
    };
    let mut to = from.clone();
    if placement == NotePlacement::Over && cursor.consume(b',') {
        match cursor.read_identifier() {
            Some(t) => to = t,
            None => return,
        }
    }
    if !cursor.consume(b':') {
        return;
    }
    let label = cursor.remaining().trim().to_string();
    add_node(doc, &from, &from, NodeShape::Default);
    add_node(doc, &to, &to, NodeShape::Default);
    append_unique(&mut doc.participants, &from);
    append_unique(&mut doc.participants, &to);
    doc.sequence_events.push(SequenceEvent {
        kind: SequenceEventKind::Note,
        from,
        to,
        label,
        placement,
    });
}

// --- state ---

fn parse_state(doc: &mut Document, statements: &[String]) {
    let mut pseudo_state = 0;
    for statement in statements {
        let mut cursor = Cursor::new(statement);
        if cursor.consume_keyword("direction") {
            if let Some(direction) = cursor.read_identifier() {
                if cursor.eof() && valid_direction(&direction) {
                    doc.direction = direction.to_uppercase();
                }
            }
            continue;
        }
        if cursor.consume_keyword("state") {
            let Some(label) = cursor.read_quoted() else {
                continue;
            };
            if !cursor.consume_keyword("as") {
                continue;
            }
            if let Some(id) = cursor.read_identifier() {
                add_node(doc, &id, label, NodeShape::Default);
            }
            continue;
        }

        let Some(mut from) = cursor.read_state_reference() else {
            continue;
        };
        if cursor.read_edge_operator() != Some("-->") {
            continue;
        }
        let Some(mut to) = cursor.read_state_reference() else {
            continue;
        };
        let mut label = String::new();
        if cursor.consume(b':') {
            label = cursor.remaining().trim().to_string();
        }
        if from == "[*]" {
            pseudo_state += 1;
            from = pseudo_state_id("start", pseudo_state);
            add_node(doc, &from, "Start", NodeShape::Default);
        } else {
            add_node(doc, &from, &from.clone(), NodeShape::Default);
        }
        if to == "[*]" {
            pseudo_state += 1;
            to = pseudo_state_id("end", pseudo_state);
            add_node(doc, &to, "End", NodeShape::Default);
        } else {
            add_node(doc, &to, &to.clone(), NodeShape::Default);
        }
        doc.edges.push(Edge { from, to, label });
    }
}

fn valid_direction(direction: &str) -> bool {
    matches!(
        direction.to_uppercase().as_str(),
        "TD" | "TB" | "BT" | "LR" | "RL"
    )
}

fn pseudo_state_id(kind: &str, index: usize) -> String {
    format!("__{kind}_{}", "_".repeat(index))
}
