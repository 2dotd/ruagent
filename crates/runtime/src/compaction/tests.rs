//! Ports of `pkg/compaction/{compaction,scenarios,threshold_nan}_test.go`.

use super::*;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{MessageFile, MessageImageUrl, MessagePart, Usage};
use ruagent_core::tools::ToolCall;

fn text_part(t: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn msg(role: MessageRole, content: &str) -> Message {
    Message::new(role, content)
}

fn usage_msg(model: &str, prompt: i64, output: i64) -> Message {
    Message {
        role: MessageRole::Assistant,
        content: "ok".into(),
        model: model.into(),
        usage: Some(Usage {
            input_tokens: prompt,
            output_tokens: output,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn approx(a: f64, b: f64, d: f64) {
    assert!((a - b).abs() <= d, "{a} !~ {b} (±{d})");
}

#[test]
fn estimate_message_tokens_table() {
    let cases: Vec<(&str, Message, i64)> = vec![
        ("empty message returns overhead only", Message::default(), 5),
        (
            "text-only message",
            Message {
                content: "Hello, world!".into(),
                ..Default::default()
            },
            8,
        ),
        (
            "multi-content text parts",
            Message {
                multi_content: vec![text_part("first part"), text_part("second part")],
                ..Default::default()
            },
            11,
        ),
        (
            "content mirrored into a multi-content text part is not double-counted",
            Message {
                role: MessageRole::Assistant,
                content: "here you go".into(),
                multi_content: vec![text_part("here you go")],
                ..Default::default()
            },
            8,
        ),
        (
            "only the first multi-content match of Content is treated as the mirror",
            Message {
                content: "same".into(),
                multi_content: vec![text_part("same"), text_part("same")],
                ..Default::default()
            },
            7,
        ),
        (
            "message with tool calls",
            Message {
                tool_calls: vec![ToolCall::function(
                    "",
                    "read_file",
                    r#"{"path":"/tmp/test.txt"}"#,
                )],
                ..Default::default()
            },
            14,
        ),
        (
            "message with reasoning content",
            Message {
                content: "answer".into(),
                reasoning_content: "Let me think about this carefully step by step".into(),
                ..Default::default()
            },
            19,
        ),
        (
            "combined content types",
            Message {
                content: "result".into(),
                reasoning_content: "thinking".into(),
                multi_content: vec![MessagePart {
                    kind: None,
                    text: "extra detail".into(),
                    image_url: None,
                    file: None,
                    document: None,
                }],
                tool_calls: vec![ToolCall::function("", "cmd", r#"{"x":"y"}"#)],
                ..Default::default()
            },
            15,
        ),
        (
            // Adapted: Go uses an inline-data Document; core models attachments as File/ImageUrl.
            "binary attachments get a flat charge",
            Message {
                multi_content: vec![
                    MessagePart {
                        kind: Some(MessagePartType::File),
                        text: String::new(),
                        image_url: None,
                        file: Some(MessageFile {
                            path: "screenshot.png".into(),
                            ..Default::default()
                        }),
                        document: None,
                    },
                    MessagePart {
                        kind: Some(MessagePartType::ImageUrl),
                        text: String::new(),
                        image_url: Some(MessageImageUrl {
                            url: "data:image/png;base64,xyz".into(),
                            detail: None,
                        }),
                        file: None,
                        document: None,
                    },
                ],
                ..Default::default()
            },
            3_005,
        ),
        (
            "provider-reported usage wins over the heuristic",
            Message {
                role: MessageRole::Assistant,
                content: "a".repeat(4_000),
                usage: Some(Usage {
                    input_tokens: 50_000,
                    output_tokens: 900,
                    ..Default::default()
                }),
                ..Default::default()
            },
            905,
        ),
        (
            "reasoning tokens are excluded when reasoning is not stored",
            Message {
                role: MessageRole::Assistant,
                content: "short answer".into(),
                usage: Some(Usage {
                    output_tokens: 5_000,
                    reasoning_tokens: 4_990,
                    ..Default::default()
                }),
                ..Default::default()
            },
            15,
        ),
        (
            "reasoning tokens stay counted when reasoning is stored",
            Message {
                role: MessageRole::Assistant,
                content: "answer".into(),
                reasoning_content: "stored thinking block".into(),
                usage: Some(Usage {
                    output_tokens: 1_000,
                    reasoning_tokens: 800,
                    ..Default::default()
                }),
                ..Default::default()
            },
            1_005,
        ),
        (
            "usage without output tokens falls back to the heuristic",
            Message {
                role: MessageRole::Assistant,
                content: "Hello, world!".into(),
                usage: Some(Usage {
                    input_tokens: 1_000,
                    ..Default::default()
                }),
                ..Default::default()
            },
            8,
        ),
    ];
    for (name, m, want) in cases {
        assert_eq!(estimate_message_tokens(&m), want, "{name}");
    }
}

fn tool_result_7000() -> Message {
    msg(MessageRole::Tool, &"x".repeat(7_000))
}

#[test]
fn new_estimator_no_usage_is_neutral() {
    let e = new_slice_estimator(&[
        msg(MessageRole::User, &"a".repeat(10_000)),
        msg(MessageRole::Assistant, "reply"),
    ]);
    approx(e.scale(), 1.0, 1e-9);
}

#[test]
fn new_estimator_underestimated_scales_up() {
    let e = new_slice_estimator(&[
        msg(MessageRole::User, "question"),
        usage_msg("test/m", 1_000, 100),
        tool_result_7000(),
        usage_msg("test/m", 4_108, 50),
    ]);
    approx(e.scale(), 1.5, 0.01);
    let fresh = msg(MessageRole::Tool, &"y".repeat(3_500));
    approx(e.estimate_message_tokens(&fresh) as f64, 1005.0 * 1.5, 2.0);
    let reported = usage_msg("test/m", 9_999, 200);
    assert_eq!(
        e.estimate_message_tokens(&reported),
        205,
        "provider-reported counts must never be scaled"
    );
}

#[test]
fn new_estimator_floor_and_cap() {
    let low = new_slice_estimator(&[
        usage_msg("test/m", 1_000, 100),
        tool_result_7000(),
        usage_msg("test/m", 1_700, 50),
    ]);
    approx(low.scale(), 0.75, 1e-9);
    let high = new_slice_estimator(&[
        usage_msg("test/m", 1_000, 100),
        tool_result_7000(),
        usage_msg("test/m", 11_100, 50),
    ]);
    approx(high.scale(), 2.0, 1e-9);
}

#[test]
fn new_estimator_small_samples_not_trusted() {
    let e = new_slice_estimator(&[
        usage_msg("test/m", 1_000, 100),
        msg(MessageRole::Tool, &"x".repeat(100)),
        usage_msg("test/m", 11_100, 50),
    ]);
    approx(e.scale(), 1.0, 1e-9);
}

#[test]
fn new_estimator_negative_deltas_discarded() {
    let e = new_slice_estimator(&[
        usage_msg("test/m", 1_000, 100),
        tool_result_7000(),
        usage_msg("test/m", 4_108, 50),
        tool_result_7000(),
        usage_msg("test/m", 500, 50),
    ]);
    approx(e.scale(), 1.5, 0.01);
}

#[test]
fn new_estimator_model_switch_discarded() {
    let e = new_slice_estimator(&[
        usage_msg("openai/gpt-5", 1_000, 100),
        tool_result_7000(),
        usage_msg("anthropic/claude", 11_100, 50),
    ]);
    approx(e.scale(), 1.0, 1e-9);
}

#[test]
fn new_estimator_exact_in_between_subtracted() {
    let inter = Message {
        role: MessageRole::Assistant,
        content: "large reply".into(),
        model: "test/m".into(),
        usage: Some(Usage {
            output_tokens: 5_000,
            ..Default::default()
        }),
        ..Default::default()
    };
    let e = new_slice_estimator(&[
        usage_msg("test/m", 1_000, 100),
        inter,
        tool_result_7000(),
        usage_msg("test/m", 9_113, 50),
    ]);
    approx(e.scale(), 1.5, 0.01);
}

#[test]
fn split_index_for_keep_usage_calibration() {
    let messages = vec![
        msg(MessageRole::User, &"u".repeat(40_000)),
        usage_msg("test/m", 15_000, 100),
        msg(MessageRole::User, &"v".repeat(40_000)),
        usage_msg("test/m", 37_966, 100),
    ];
    assert_eq!(split_index_for_keep(&messages, 23_000), 2);
}

#[test]
fn should_compact_table() {
    let cases: &[(&str, i64, i64, i64, i64, f64, bool)] = &[
        ("below threshold", 5000, 2000, 0, 100000, 0.0, false),
        ("exactly at 90% boundary", 90000, 0, 0, 100000, 0.0, false),
        ("just above 90% threshold", 90001, 0, 0, 100000, 0.0, true),
        (
            "tool results push past threshold",
            70000,
            10000,
            15000,
            100000,
            0.0,
            true,
        ),
        (
            "zero context limit means unlimited",
            999999,
            999999,
            999999,
            0,
            0.0,
            false,
        ),
        (
            "negative context limit means unlimited",
            999999,
            999999,
            999999,
            -1,
            0.0,
            false,
        ),
        ("all zeros", 0, 0, 0, 100000, 0.0, false),
        (
            "custom threshold triggers earlier than default",
            60000,
            0,
            0,
            100000,
            0.5,
            true,
        ),
        (
            "custom threshold not reached",
            40000,
            0,
            0,
            100000,
            0.5,
            false,
        ),
        (
            "threshold of 1 only triggers past the full window",
            99999,
            0,
            0,
            100000,
            1.0,
            false,
        ),
        (
            "zero threshold falls back to the 90% default",
            90001,
            0,
            0,
            100000,
            0.0,
            true,
        ),
        (
            "negative threshold falls back to the 90% default",
            89000,
            0,
            0,
            100000,
            -0.5,
            false,
        ),
        (
            "threshold above 1 falls back to the 90% default",
            90001,
            0,
            0,
            100000,
            1.5,
            true,
        ),
    ];
    for &(name, i, o, a, l, t, want) in cases {
        assert_eq!(should_compact(i, o, a, l, t), want, "{name}");
    }
}

#[test]
fn split_index_for_keep_table() {
    assert_eq!(split_index_for_keep(&[], 1000), 0, "empty messages");
    assert_eq!(
        split_index_for_keep(
            &[
                msg(MessageRole::User, "short"),
                msg(MessageRole::Assistant, "short")
            ],
            100_000
        ),
        2,
        "all messages fit"
    );
    let six: Vec<Message> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .enumerate()
        .map(|(i, c)| {
            msg(
                if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                &c.repeat(40_000),
            )
        })
        .collect();
    assert_eq!(
        split_index_for_keep(&six, 23_000),
        4,
        "recent messages kept"
    );
    assert_eq!(
        split_index_for_keep(
            &[
                msg(MessageRole::User, "u1"),
                msg(MessageRole::Assistant, "a1"),
                msg(MessageRole::Tool, "t1")
            ],
            100_000
        ),
        3,
        "snap to assistant boundary even when a tool result fits"
    );
}

#[test]
fn split_index_for_keep_never_zero_for_non_empty() {
    let cases: Vec<(Vec<Message>, i64)> = vec![
        (vec![msg(MessageRole::User, "hi")], 1_000_000),
        (vec![msg(MessageRole::User, &"x".repeat(10_000))], 1),
        (
            vec![
                msg(MessageRole::User, "u0"),
                msg(MessageRole::Assistant, &"a".repeat(40_000)),
                msg(MessageRole::User, &"b".repeat(40_000)),
            ],
            5_000,
        ),
        (
            vec![
                msg(MessageRole::User, "u0"),
                msg(MessageRole::Assistant, "a0"),
                msg(MessageRole::User, "u1"),
            ],
            1_000_000,
        ),
        (
            vec![
                msg(
                    MessageRole::User,
                    &format!("Session Summary: {}", "s".repeat(80_000)),
                ),
                msg(MessageRole::User, &"u".repeat(40_000)),
                msg(MessageRole::Assistant, &"a".repeat(40_000)),
            ],
            5_000,
        ),
    ];
    for (i, (m, budget)) in cases.iter().enumerate() {
        let got = split_index_for_keep(m, *budget);
        assert!(got >= 1 && got <= m.len(), "case {i}: got {got}");
    }
}

#[test]
fn first_index_in_budget_table() {
    assert_eq!(first_index_in_budget(&[], 1000), 0);
    assert_eq!(
        first_index_in_budget(
            &[
                msg(MessageRole::User, "short"),
                msg(MessageRole::Assistant, "short")
            ],
            1000
        ),
        0
    );
    let four: Vec<Message> = ["a", "b", "c", "d"]
        .iter()
        .enumerate()
        .map(|(i, c)| {
            msg(
                if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                &c.repeat(4000),
            )
        })
        .collect();
    assert_eq!(first_index_in_budget(&four, 2400), 2);
}

#[test]
fn reported_message_tokens_includes_persisted_reasoning() {
    // Adapted: OpenAIResponse is not in core; stored reasoning text plays the same role.
    let mut m = Message {
        reasoning_content: "kept".into(),
        usage: Some(Usage {
            output_tokens: 200,
            reasoning_tokens: 150,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(reported_message_tokens(&m), 200);
    m.reasoning_content.clear();
    assert_eq!(reported_message_tokens(&m), 50);
}

#[test]
fn threshold_tokens() {
    let th = Threshold {
        tokens: 50_000,
        ..Default::default()
    };
    assert_eq!(th.token_limit(200_000), 50_000);
    assert!(!th.should_compact(40_000, 10_000, 0, 200_000));
    assert!(th.should_compact(40_000, 10_000, 1, 200_000));
    approx(th.effective_fraction(200_000), 0.25, 1e-9);

    let th = Threshold {
        tokens: 150_000,
        ..Default::default()
    };
    assert_eq!(th.token_limit(100_000), 100_000);
    assert!(!th.should_compact(100_000, 0, 0, 100_000));
    assert!(th.should_compact(100_001, 0, 0, 100_000));
    approx(th.effective_fraction(100_000), 1.0, 1e-9);

    let th = Threshold {
        tokens: 50_000,
        ..Default::default()
    };
    assert_eq!(th.token_limit(0), 0);
    assert!(!th.should_compact(60_000, 0, 0, 0));
    assert_eq!(th.effective_fraction(0), 0.0);

    let th = Threshold {
        fraction: 0.75,
        ..Default::default()
    };
    assert_eq!(th.token_limit(100_000), 75_000);
    approx(th.effective_fraction(100_000), 0.75, 1e-9);
    assert_eq!(Threshold::default().token_limit(100_000), 90_000);
    assert_eq!(Threshold::default().effective_fraction(100_000), 0.0);

    let th = Threshold {
        fraction: 0.000001,
        ..Default::default()
    };
    assert_eq!(th.token_limit(100_000), 0);
    assert!(!th.should_compact(0, 0, 0, 100_000));
    assert!(th.should_compact(1, 0, 0, 100_000));
}

#[test]
fn scenario_reasoning_exceeds_output_falls_back_to_heuristic() {
    let m = Message {
        role: MessageRole::Assistant,
        content: "x".repeat(350),
        usage: Some(Usage {
            output_tokens: 10,
            reasoning_tokens: 50,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        estimate_message_tokens(&m),
        (350.0 / CHARS_PER_TOKEN) as i64 + PER_MESSAGE_OVERHEAD
    );
}

#[test]
fn scenario_output_only_usage_is_neutral() {
    let e = new_slice_estimator(&[
        msg(MessageRole::User, &"u".repeat(4000)),
        Message {
            role: MessageRole::Assistant,
            content: "a".into(),
            usage: Some(Usage {
                output_tokens: 5,
                ..Default::default()
            }),
            ..Default::default()
        },
        msg(MessageRole::User, &"v".repeat(4000)),
    ]);
    assert_eq!(e.scale(), 1.0);
}

#[test]
fn scenario_compaction_between_anchors() {
    let anchor = |input| Message {
        role: MessageRole::Assistant,
        model: "m".into(),
        usage: Some(Usage {
            input_tokens: input,
            output_tokens: 100,
            ..Default::default()
        }),
        ..Default::default()
    };
    let e = new_slice_estimator(&[
        anchor(50_000),
        msg(MessageRole::Tool, &"t".repeat(4000)),
        anchor(2_000),
    ]);
    assert_eq!(e.scale(), 1.0);
}

#[test]
fn scenario_huge_trailing_tool_result() {
    let m = vec![
        msg(MessageRole::User, "question"),
        Message {
            role: MessageRole::Assistant,
            content: "calling tool".into(),
            tool_calls: vec![ToolCall::default()],
            ..Default::default()
        },
        msg(MessageRole::Tool, &"t".repeat(400_000)),
    ];
    assert_eq!(split_index_for_keep(&m, 20_000), m.len());
}

#[test]
fn scenario_never_orphans_tool_results() {
    let big = "x".repeat(3500);
    let mut m = Vec::new();
    for _ in 0..20 {
        m.push(msg(MessageRole::User, &big));
        m.push(Message {
            role: MessageRole::Assistant,
            content: big.clone(),
            tool_calls: vec![ToolCall::function("c", "", "")],
            ..Default::default()
        });
        m.push(Message::tool_result("c", big.clone(), false));
        m.push(msg(MessageRole::Assistant, &big));
    }
    let mut budget = 500;
    while budget <= 30_000 {
        let idx = split_index_for_keep(&m, budget);
        if idx < m.len() {
            assert_ne!(m[idx].role, MessageRole::Tool, "budget {budget}");
        }
        budget += 777;
    }
}

#[test]
fn scenario_threshold_above_one() {
    assert!(should_compact(91_000, 0, 0, 100_000, 95.0));
    assert!(!should_compact(89_000, 0, 0, 100_000, 95.0));
}

#[test]
fn nan_threshold_falls_back_to_default() {
    assert!(!should_compact(1, 1, 1, 100000, f64::NAN));
    assert!(should_compact(95000, 0, 0, 100000, DEFAULT_THRESHOLD));
}

#[test]
fn edge_unicode_counts_bytes_like_go() {
    // Go len() counts bytes; "é" is 2 bytes → 7 × 2 = 14 bytes → 4 + 5.
    assert_eq!(
        estimate_message_tokens(&msg(MessageRole::User, "ééééééé")),
        9
    );
}

#[test]
fn prompts_are_embedded() {
    assert!(!SYSTEM_PROMPT.trim().is_empty());
    assert!(!USER_PROMPT.trim().is_empty());
}
