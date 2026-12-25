//! Port of `render_sequence.go`.

use std::collections::{HashMap, HashSet};

use ruagent_support::mermaid::{Edge, NotePlacement, SequenceEvent, SequenceEventKind};

use super::render_primitives::*;
use super::{label, Labels};

type Centers = HashMap<String, i64>;

pub(crate) fn draw_sequence(
    edges: &[Edge],
    events: &[SequenceEvent],
    participants: &[String],
    nodes: &Labels,
    width: i64,
) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |id: &str, order: &mut Vec<String>| {
        if seen.insert(id.to_string()) {
            order.push(id.to_string());
        }
    };
    for id in participants {
        add(id, &mut order);
    }
    for edge in edges {
        add(&edge.from, &mut order);
        add(&edge.to, &mut order);
    }
    if order.len() < 2 || width / (order.len() as i64) < 10 {
        return draw_sequence_linear(edges, events, participants, nodes, width);
    }

    let width = width.max(8);
    let cell_width = width / order.len() as i64;
    let centers: Centers = order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i as i64 * cell_width + cell_width / 2))
        .collect();

    let mut out = Vec::new();
    for row in 0..3 {
        let mut c = canvas(width);
        for id in &order {
            let l = label(nodes, id);
            let box_width = (sw(l) + 4).max(8).min(cell_width - 2);
            let parts = box_parts(l, box_width);
            write_canvas(&mut c, centers[id] - box_width / 2, &parts[row]);
        }
        if row == 2 {
            for id in &order {
                set(&mut c, centers[id], "┬");
            }
        }
        out.push(canvas_text(&c));
    }
    out.push(lifeline(&order, &centers, width));

    let fallback: Vec<SequenceEvent>;
    let events = if events.is_empty() {
        fallback = edges
            .iter()
            .map(|e| SequenceEvent {
                kind: SequenceEventKind::Message,
                from: e.from.clone(),
                to: e.to.clone(),
                label: e.label.clone(),
                placement: NotePlacement::Over,
            })
            .collect();
        &fallback
    } else {
        events
    };
    for event in events {
        match event.kind {
            SequenceEventKind::Message => out.extend(render_message(event, &order, &centers, width)),
            SequenceEventKind::Note => out.extend(render_note(event, &order, &centers, width)),
        }
    }
    out.join("\n")
}

fn draw_sequence_linear(
    edges: &[Edge],
    events: &[SequenceEvent],
    participants: &[String],
    nodes: &Labels,
    width: i64,
) -> String {
    if events.is_empty() {
        return draw_edges(edges, participants, nodes, width);
    }
    let mut out: Vec<String> = Vec::new();
    for event in events {
        match event.kind {
            SequenceEventKind::Message => {
                let edge = Edge::new(&event.from, &event.to, &event.label);
                let drawn = draw_edges(&[edge], &[], nodes, width);
                out.extend(drawn.split('\n').map(str::to_string));
            }
            SequenceEventKind::Note => {
                out.extend(draw_box(&format!("Note: {}", event.label), width));
            }
        }
    }
    out.join("\n")
}

fn render_message(event: &SequenceEvent, order: &[String], centers: &Centers, width: i64) -> Vec<String> {
    let (Some(&from), Some(&to)) = (centers.get(&event.from), centers.get(&event.to)) else {
        return Vec::new();
    };
    let mut c = sequence_canvas(order, centers, width);
    if from == to {
        let l = truncate(&event.label, (width - from - 7).max(1));
        write_canvas(&mut c, from, &format!("├── {l} ──↩"));
    } else {
        let (left, right) = (from.min(to), from.max(to));
        for x in left + 1..right {
            set(&mut c, x, "─");
        }
        let l = truncate(&event.label, (right - left - 4).max(1));
        let label_start = left + (right - left - sw(&l)) / 2;
        write_canvas(&mut c, label_start, &format!(" {l} "));
        if from < to {
            set(&mut c, from, "├");
            set(&mut c, to, "▶");
        } else {
            set(&mut c, to, "◀");
            set(&mut c, from, "┤");
        }
    }
    vec![canvas_text(&c), lifeline(order, centers, width)]
}

fn render_note(event: &SequenceEvent, order: &[String], centers: &Centers, width: i64) -> Vec<String> {
    let (Some(&from), Some(&to)) = (centers.get(&event.from), centers.get(&event.to)) else {
        return Vec::new();
    };
    let box_width = (sw(&event.label) + 4).max(10).min(width);
    let start = match event.placement {
        NotePlacement::LeftOf => from - box_width - 2,
        NotePlacement::RightOf => from + 2,
        NotePlacement::Over => (from.min(to) + from.max(to) - box_width) / 2,
    };
    let start = start.max(0).min((width - box_width).max(0));

    let mut out: Vec<String> = box_parts(&event.label, box_width)
        .iter()
        .map(|part| {
            let mut c = sequence_canvas(order, centers, width);
            write_canvas(&mut c, start, part);
            canvas_text(&c)
        })
        .collect();
    out.push(lifeline(order, centers, width));
    out
}

fn sequence_canvas(order: &[String], centers: &Centers, width: i64) -> Canvas {
    let mut c = canvas(width);
    for id in order {
        set(&mut c, centers[id], "│");
    }
    c
}

fn lifeline(order: &[String], centers: &Centers, width: i64) -> String {
    canvas_text(&sequence_canvas(order, centers, width))
}
