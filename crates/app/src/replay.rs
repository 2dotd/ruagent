//! Port of docker-agent `pkg/replay/replay.go`: compares the behaviour of two
//! recorded agent sessions by their tool-call sequences (never by prose) and
//! reports the first divergence only.

use std::fmt::Write as _;

use ruagent_core::chat::MessageRole;
use ruagent_runtime::session::Session;
use serde::{Deserialize, Serialize};

/// Go `ToolCall`: the comparable part of a tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ToolCall {
    pub name: String,
    pub arguments: String,
}

/// Go `Turn`: one assistant turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Turn {
    pub index: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// Carried for reporting; never compared.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
}

/// Go `Kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[serde(rename = "tool_calls")]
    ToolCalls,
    #[serde(rename = "extra_turn")]
    ExtraTurn,
    #[serde(rename = "missing_turn")]
    MissingTurn,
}

/// Go `Divergence`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Divergence {
    pub kind: Kind,
    pub turn_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a: Option<Turn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b: Option<Turn>,
}

/// Go `Result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CompareResult {
    pub turns_a: usize,
    pub turns_b: usize,
    pub turns_matched: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence: Option<Divergence>,
}

impl CompareResult {
    /// Go `Result.Identical`.
    pub fn identical(&self) -> bool {
        self.divergence.is_none()
    }
}

/// Bounds the sub-session walk so a pathological session cannot recurse forever.
const MAX_SUB_SESSION_DEPTH: usize = 32;
const MAX_ARG_RUNES: usize = 120;
/// Per-call truncation alone is unbounded in the number of parallel calls.
const MAX_PRINTED_CALLS: usize = 10;

/// Go `TurnsOf`: assistant turns in order, sub-sessions walked in place.
/// `None` (Go nil session) yields no turns.
pub fn turns_of(sess: Option<&Session>) -> Vec<Turn> {
    let mut turns = Vec::new();
    append_turns(&mut turns, sess, 0);
    turns
}

fn append_turns(turns: &mut Vec<Turn>, sess: Option<&Session>, depth: usize) {
    let Some(sess) = sess else { return };
    if depth > MAX_SUB_SESSION_DEPTH {
        return;
    }
    for item in &sess.messages {
        if let Some(sub) = &item.sub_session {
            append_turns(turns, Some(sub), depth + 1);
            continue;
        }
        let Some(m) = &item.message else { continue };
        if m.message.role != MessageRole::Assistant {
            continue;
        }
        turns.push(Turn {
            index: turns.len(),
            agent: m.agent_name.clone(),
            content: m.message.content.clone(),
            tool_calls: m
                .message
                .tool_calls
                .iter()
                .map(|tc| ToolCall {
                    name: tc.function.name.clone(),
                    arguments: tc.function.arguments.clone(),
                })
                .collect(),
        });
    }
}

/// Go `Compare`.
pub fn compare(a: &[Turn], b: &[Turn]) -> CompareResult {
    let mut result = CompareResult {
        turns_a: a.len(),
        turns_b: b.len(),
        ..Default::default()
    };
    let shorter = a.len().min(b.len());
    for i in 0..shorter {
        if same_behaviour(&a[i], &b[i]) {
            result.turns_matched += 1;
            continue;
        }
        result.divergence = Some(Divergence {
            kind: Kind::ToolCalls,
            turn_index: i,
            a: Some(a[i].clone()),
            b: Some(b[i].clone()),
        });
        return result;
    }
    if b.len() > a.len() {
        result.divergence = Some(Divergence {
            kind: Kind::ExtraTurn,
            turn_index: shorter,
            a: None,
            b: Some(b[shorter].clone()),
        });
    } else if a.len() > b.len() {
        result.divergence = Some(Divergence {
            kind: Kind::MissingTurn,
            turn_index: shorter,
            a: Some(a[shorter].clone()),
            b: None,
        });
    }
    result
}

/// Go `CompareSessions`.
pub fn compare_sessions(a: Option<&Session>, b: Option<&Session>) -> CompareResult {
    compare(&turns_of(a), &turns_of(b))
}

/// Order matters: the same calls in another order are a different plan.
fn same_behaviour(a: &Turn, b: &Turn) -> bool {
    a.tool_calls.len() == b.tool_calls.len()
        && a.tool_calls
            .iter()
            .zip(&b.tool_calls)
            .all(|(x, y)| x.name == y.name && same_arguments(&x.arguments, &y.arguments))
}

/// Equal JSON values compare equal (key order / whitespace vary run to run);
/// non-JSON payloads fall back to string equality.
fn same_arguments(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (
        serde_json::from_str::<serde_json::Value>(a),
        serde_json::from_str::<serde_json::Value>(b),
    ) {
        (Ok(av), Ok(bv)) => json_equal(&av, &bv),
        _ => false,
    }
}

/// Go decodes numbers into float64, so `1` and `1.0` are equal there;
/// serde_json's `Value` equality distinguishes them.
fn json_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_equal(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_equal(v, w)))
        }
        _ => a == b,
    }
}

/// Go `PrintResult`.
pub fn print_result(
    out: &mut impl std::io::Write,
    r: &CompareResult,
    name_a: &str,
    name_b: &str,
) -> std::io::Result<()> {
    out.write_all(format_result(r, name_a, name_b).as_bytes())
}

/// String form of [`print_result`].
pub fn format_result(r: &CompareResult, name_a: &str, name_b: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Comparing {name_a} ({} turns) against {name_b} ({} turns)",
        r.turns_a, r.turns_b
    );
    let Some(d) = &r.divergence else {
        let _ = writeln!(
            s,
            "\n✅ Identical behaviour across all {} turns.",
            r.turns_matched
        );
        return s;
    };
    let _ = writeln!(
        s,
        "\n❌ First divergence at turn {} (after {} matching turn(s)).",
        d.turn_index, r.turns_matched
    );
    match d.kind {
        Kind::ExtraTurn => {
            let _ = writeln!(s, "   {name_a} stopped; {name_b} continued with:");
            print_calls(&mut s, d.b.as_ref());
        }
        Kind::MissingTurn => {
            let _ = writeln!(s, "   {name_a} continued; {name_b} stopped. {name_a} did:");
            print_calls(&mut s, d.a.as_ref());
        }
        Kind::ToolCalls => {
            let _ = writeln!(s, "   {name_a} called:");
            print_calls(&mut s, d.a.as_ref());
            let _ = writeln!(s, "   {name_b} called:");
            print_calls(&mut s, d.b.as_ref());
        }
    }
    s.push_str(
        "\nEverything after this point is downstream of the divergence and is not compared.\n",
    );
    s
}

fn print_calls(s: &mut String, t: Option<&Turn>) {
    let Some(t) = t else { return };
    if t.tool_calls.is_empty() {
        s.push_str("     (no tool calls — a final answer)\n");
        return;
    }
    for (i, tc) in t.tool_calls.iter().enumerate() {
        if i == MAX_PRINTED_CALLS {
            let _ = writeln!(
                s,
                "     … and {} more call(s)",
                t.tool_calls.len() - MAX_PRINTED_CALLS
            );
            return;
        }
        let _ = writeln!(
            s,
            "     {}({})",
            sanitize_for_terminal(&tc.name),
            truncate_args(&tc.arguments)
        );
    }
}

fn truncate_args(args: &str) -> String {
    let args = sanitize_for_terminal(args);
    if args.chars().count() <= MAX_ARG_RUNES {
        return args;
    }
    let mut out: String = args.chars().take(MAX_ARG_RUNES - 1).collect();
    out.push('…');
    out
}

/// Model-generated arguments can carry CR / escape sequences that would
/// redraw the report; C0 controls and DEL become spaces.
fn sanitize_for_terminal(s: &str) -> String {
    s.chars()
        .map(|c| {
            if (c as u32) < 0x20 || c == '\x7f' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::Message as ChatMessage;
    use ruagent_core::tools::{FunctionCall, ToolCall as ChatToolCall};
    use ruagent_runtime::session::{Item, Message};

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall {
            name: name.into(),
            arguments: args.into(),
        }
    }

    fn turn(content: &str, calls: Vec<ToolCall>) -> Turn {
        Turn {
            content: content.into(),
            tool_calls: calls,
            ..Default::default()
        }
    }

    fn indexed(mut turns: Vec<Turn>) -> Vec<Turn> {
        for (i, t) in turns.iter_mut().enumerate() {
            t.index = i;
        }
        turns
    }

    fn msg_item(agent: &str, role: MessageRole, content: &str, calls: &[(&str, &str)]) -> Item {
        Item::message(Message {
            agent_name: agent.into(),
            message: ChatMessage {
                role,
                content: content.into(),
                tool_calls: calls
                    .iter()
                    .map(|(n, a)| ChatToolCall {
                        function: FunctionCall {
                            name: (*n).into(),
                            arguments: (*a).into(),
                        },
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    fn session_with(items: Vec<Item>) -> Session {
        let mut s = Session::new();
        s.messages = items;
        s
    }

    #[test]
    fn compare_identical_behaviour() {
        let a = indexed(vec![
            turn("looking", vec![call("read_file", r#"{"path":"a"}"#)]),
            turn("done", vec![]),
        ]);
        let b = indexed(vec![
            turn("having a look", vec![call("read_file", r#"{"path":"a"}"#)]),
            turn("finished", vec![]),
        ]);
        let got = compare(&a, &b);
        assert!(got.identical());
        assert_eq!(got.turns_matched, 2);
        assert!(got.divergence.is_none());
    }

    #[test]
    fn compare_prose_is_never_a_divergence() {
        let a = indexed(vec![turn("I will now read the file.", vec![])]);
        let b = indexed(vec![turn(
            "Sure! Let me take a look at that file for you.",
            vec![],
        )]);
        assert!(compare(&a, &b).identical());
    }

    #[test]
    fn compare_different_tool_name() {
        let a = indexed(vec![turn("", vec![call("read_file", r#"{"path":"a"}"#)])]);
        let b = indexed(vec![turn("", vec![call("shell", r#"{"cmd":"cat a"}"#)])]);
        let got = compare(&a, &b);
        let d = got.divergence.unwrap();
        assert_eq!(d.kind, Kind::ToolCalls);
        assert_eq!(d.turn_index, 0);
        assert_eq!(got.turns_matched, 0);
    }

    #[test]
    fn compare_same_tool_different_arguments() {
        let a = indexed(vec![turn("", vec![call("read_file", r#"{"path":"a"}"#)])]);
        let b = indexed(vec![turn("", vec![call("read_file", r#"{"path":"b"}"#)])]);
        assert_eq!(compare(&a, &b).divergence.unwrap().kind, Kind::ToolCalls);
    }

    #[test]
    fn compare_tool_call_order_matters() {
        let a = indexed(vec![turn(
            "",
            vec![call("read_file", "{}"), call("shell", "{}")],
        )]);
        let b = indexed(vec![turn(
            "",
            vec![call("shell", "{}"), call("read_file", "{}")],
        )]);
        assert!(!compare(&a, &b).identical());
    }

    #[test]
    fn compare_reports_first_divergence_only() {
        let a = indexed(vec![
            turn("", vec![call("read_file", r#"{"path":"a"}"#)]),
            turn("", vec![call("read_file", r#"{"path":"b"}"#)]),
            turn("", vec![call("read_file", r#"{"path":"c"}"#)]),
        ]);
        let b = indexed(vec![
            turn("", vec![call("read_file", r#"{"path":"a"}"#)]),
            turn("", vec![call("shell", r#"{"cmd":"x"}"#)]),
            turn("", vec![call("shell", r#"{"cmd":"y"}"#)]),
        ]);
        let got = compare(&a, &b);
        let d = got.divergence.unwrap();
        assert_eq!(d.turn_index, 1, "the first difference, not the last");
        assert_eq!(got.turns_matched, 1);
        assert_eq!(d.a.unwrap().tool_calls[0].name, "read_file");
        assert_eq!(d.b.unwrap().tool_calls[0].name, "shell");
    }

    #[test]
    fn compare_length_mismatch_after_matching_prefix() {
        let short = indexed(vec![turn("", vec![call("read_file", "{}")])]);
        let long = indexed(vec![
            turn("", vec![call("read_file", "{}")]),
            turn("", vec![call("shell", "{}")]),
        ]);

        // second run continued
        let d = compare(&short, &long).divergence.unwrap();
        assert_eq!(d.kind, Kind::ExtraTurn);
        assert_eq!(d.turn_index, 1);
        assert!(d.a.is_none());
        assert!(d.b.is_some());

        // second run stopped early
        let d = compare(&long, &short).divergence.unwrap();
        assert_eq!(d.kind, Kind::MissingTurn);
        assert!(d.a.is_some());
        assert!(d.b.is_none());
    }

    #[test]
    fn compare_empty_runs() {
        assert!(compare(&[], &[]).identical());
        let got = compare(&[], &indexed(vec![turn("", vec![call("shell", "{}")])]));
        assert_eq!(got.divergence.unwrap().kind, Kind::ExtraTurn);
    }

    #[test]
    fn turns_of_extracts_assistant_turns() {
        let sess = session_with(vec![
            msg_item("", MessageRole::User, "do it", &[]),
            msg_item(
                "root",
                MessageRole::Assistant,
                "reading",
                &[("read_file", r#"{"path":"a"}"#)],
            ),
            msg_item("", MessageRole::Tool, "contents", &[]),
            msg_item("root", MessageRole::Assistant, "done", &[]),
            Item::default(), // a non-message item (e.g. a compaction summary)
        ]);
        let got = turns_of(Some(&sess));
        assert_eq!(got.len(), 2, "only assistant messages are turns");
        assert_eq!(got[0].index, 0);
        assert_eq!(got[0].agent, "root");
        assert_eq!(got[0].content, "reading");
        assert_eq!(got[0].tool_calls.len(), 1);
        assert_eq!(got[0].tool_calls[0].name, "read_file");
        assert_eq!(got[1].index, 1);
        assert!(got[1].tool_calls.is_empty());
    }

    #[test]
    fn turns_of_nil_session() {
        assert!(turns_of(None).is_empty());
    }

    #[test]
    fn compare_sessions_by_tool_name() {
        let mk = |tool: &str| {
            session_with(vec![msg_item(
                "",
                MessageRole::Assistant,
                "",
                &[(tool, "{}")],
            )])
        };
        assert!(compare_sessions(Some(&mk("read_file")), Some(&mk("read_file"))).identical());
        assert!(!compare_sessions(Some(&mk("read_file")), Some(&mk("shell"))).identical());
    }

    #[test]
    fn print_result_identical() {
        let r = compare(
            &indexed(vec![turn("", vec![call("read_file", "{}")])]),
            &indexed(vec![turn("", vec![call("read_file", "{}")])]),
        );
        let mut buf = Vec::new();
        print_result(&mut buf, &r, "old", "new").unwrap();
        assert!(String::from_utf8(buf)
            .unwrap()
            .contains("Identical behaviour"));
    }

    #[test]
    fn print_result_divergence_names_both_sides() {
        let out = format_result(
            &compare(
                &indexed(vec![turn("", vec![call("read_file", r#"{"path":"a"}"#)])]),
                &indexed(vec![turn("", vec![call("shell", r#"{"cmd":"x"}"#)])]),
            ),
            "old",
            "new",
        );
        for want in [
            "First divergence at turn 0",
            "read_file",
            "shell",
            "old",
            "new",
            "downstream of the divergence",
        ] {
            assert!(out.contains(want), "missing {want:?} in {out}");
        }
    }

    #[test]
    fn print_result_final_answer_is_labelled() {
        let out = format_result(
            &compare(
                &indexed(vec![turn("all done", vec![])]),
                &indexed(vec![turn("", vec![call("shell", "{}")])]),
            ),
            "old",
            "new",
        );
        assert!(out.contains("no tool calls"));
    }

    // Adapted: Rust strings are valid UTF-8, so Go's `\xff` byte arrives
    // already lossily decoded to U+FFFD.
    #[test]
    fn print_result_control_characters_are_sanitized() {
        let mut bytes: Vec<u8> = (0u8..32).collect();
        bytes.extend_from_slice(b"\x7f\xc3\xa9\xff");
        let raw = String::from_utf8_lossy(&bytes).into_owned();
        let want = format!("{}é\u{FFFD}", " ".repeat(33));
        let out = format_result(
            &compare(
                &indexed(vec![turn("", vec![call(&raw, &raw)])]),
                &indexed(vec![turn("", vec![call("other", "{}")])]),
            ),
            "old",
            "new",
        );
        assert!(out.contains(&format!("     {want}({want})\n")), "{out:?}");
    }

    #[test]
    fn print_result_huge_arguments_are_truncated() {
        let huge = "x".repeat(5000);
        let out = format_result(
            &compare(
                &indexed(vec![turn("", vec![call("write_file", &huge)])]),
                &indexed(vec![turn("", vec![call("shell", "{}")])]),
            ),
            "old",
            "new",
        );
        assert!(
            out.len() < 1000,
            "a large payload must not flood the report"
        );
        assert!(out.contains('…'));
    }

    #[test]
    fn result_is_json_serializable() {
        let r = compare(
            &indexed(vec![turn("", vec![call("read_file", "{}")])]),
            &indexed(vec![turn("", vec![call("shell", "{}")])]),
        );
        let data = serde_json::to_string(&r).unwrap();
        let round: CompareResult = serde_json::from_str(&data).unwrap();
        assert_eq!(round.divergence.unwrap().kind, Kind::ToolCalls);
        assert!(data.contains(r#""kind":"tool_calls""#));
    }

    // Edge cases beyond the Go suite.

    #[test]
    fn arguments_compare_semantically() {
        assert!(same_arguments(
            r#"{"a":1,"b":[1,2]}"#,
            r#"{ "b":[1, 2], "a":1.0 }"#
        ));
        assert!(!same_arguments(r#"{"a":1}"#, r#"{"a":2}"#));
        assert!(!same_arguments("not json", "not  json"));
        assert!(same_arguments("not json", "not json"));
    }

    #[test]
    fn sub_sessions_are_walked_in_place() {
        let sub = session_with(vec![msg_item(
            "child",
            MessageRole::Assistant,
            "",
            &[("shell", "{}")],
        )]);
        let sess = session_with(vec![
            msg_item(
                "root",
                MessageRole::Assistant,
                "",
                &[("transfer_task", "{}")],
            ),
            Item::sub_session(sub),
            msg_item("root", MessageRole::Assistant, "done", &[]),
        ]);
        let got = turns_of(Some(&sess));
        let agents: Vec<_> = got.iter().map(|t| t.agent.as_str()).collect();
        assert_eq!(agents, ["root", "child", "root"]);
        assert_eq!(got[2].index, 2);
    }

    #[test]
    fn many_calls_are_capped() {
        let calls = (0..15).map(|i| call(&format!("t{i}"), "{}")).collect();
        let out = format_result(&compare(&indexed(vec![turn("", calls)]), &[]), "old", "new");
        assert!(out.contains("… and 5 more call(s)"));
        assert!(!out.contains("t10("));
    }
}
