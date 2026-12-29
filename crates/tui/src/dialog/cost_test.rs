use std::sync::Arc;
use std::time::Duration;

use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage};
use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_runtime::session::{Evaluation, Item, Message, Session};

use crate::components::toolcommon::format_token_count;
use crate::lipgloss;
use crate::styles::{self, color_to_rgb};

use super::{
    cost_percentage_style, format_cost, format_duration, new_cost_dialog, render_usage_line,
    stat_label_width, styled_stat, usage_label_width, CostDialog, Stat, TotalUsage,
};

fn add_assistant_msg(
    sess: &mut Session,
    agent: &str,
    model: &str,
    content: &str,
    cost: f64,
    usage: Usage,
) {
    sess.add_message(Message::agent(
        agent,
        ChatMessage {
            role: MessageRole::Assistant,
            content: content.to_string(),
            model: model.to_string(),
            usage: Some(usage),
            cost,
            ..Default::default()
        },
    ));
}

#[test]
fn new_cost_dialog_creates() {
    let sess = Session::new().shared();
    let _d = new_cost_dialog(sess);
}

#[test]
fn cost_dialog_view() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "World",
        0.003,
        Usage {
            input_tokens: 800,
            output_tokens: 300,
            cached_input_tokens: 200,
            ..Default::default()
        },
    );

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();

    assert!(view.contains("Session Cost"));
    assert!(view.contains("Total"));
    assert!(view.contains("By Agent"));
    assert!(view.contains("By Model"));
    assert!(view.contains("gpt-4o"));
    assert!(view.contains("tokens:"));
    assert!(view.contains("messages:"));
    assert!(view.contains("avg cost/message:"));
}

#[test]
fn cost_dialog_by_agent_aggregation() {
    let mut sess = Session::new();
    for (agent, cost, input, output) in [
        ("root", 0.02, 1000, 200),
        ("developer", 0.10, 4000, 800),
        ("root", 0.03, 1500, 300),
        ("", 0.01, 500, 100),
    ] {
        add_assistant_msg(
            &mut sess,
            agent,
            "gpt-4o",
            "msg",
            cost,
            Usage {
                input_tokens: input,
                output_tokens: output,
                ..Default::default()
            },
        );
    }
    sess.messages.push(Item {
        summary: "compacted".to_string(),
        cost: 0.004,
        ..Default::default()
    });

    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();

    assert_eq!(data.agents.len(), 4);
    assert_eq!(data.agents[0].label, "developer");
    assert!((data.agents[0].cost - 0.10).abs() < 1e-9);
    assert_eq!(data.agents[1].label, "root");
    assert!((data.agents[1].cost - 0.05).abs() < 1e-9);
    assert_eq!(data.agents[1].usage.input_tokens, 2500);
    assert_eq!(data.agents[2].label, "(unattributed)");
    assert!((data.agents[2].cost - 0.01).abs() < 1e-9);
    assert_eq!(data.agents[3].label, "compaction");
    assert!((data.agents[3].cost - 0.004).abs() < 1e-9);
}

#[test]
fn cost_dialog_by_agent_renders_before_by_model() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();
    let by_agent = view.find("By Agent").expect("By Agent");
    let by_model = view.find("By Model").expect("By Model");
    assert!(by_agent < by_model);

    let cd = d.as_any_mut().downcast_mut::<CostDialog>().unwrap();
    let plain = cd.render_plain_text();
    assert!(plain.contains("By Agent"));
    assert!(plain.contains("root"));
    assert!(plain.contains("By Model"));
    assert!(plain.contains("By Message"));
    assert!(plain.find("By Agent").unwrap() < plain.find("By Model").unwrap());
}

#[test]
fn cost_dialog_with_tool_calls() {
    let mut sess = Session::new();
    sess.add_message(Message::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            content: "Let me help you".to_string(),
            model: "claude-sonnet-4-0".to_string(),
            tool_calls: vec![ToolCall {
                id: "call_1".to_string(),
                function: FunctionCall {
                    name: "shell".to_string(),
                    arguments: r#"{"cmd":"ls"}"#.to_string(),
                },
                ..Default::default()
            }],
            usage: Some(Usage {
                input_tokens: 2000,
                output_tokens: 100,
                ..Default::default()
            }),
            cost: 0.01,
            ..Default::default()
        },
    ));

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("claude"));
    assert!(view.contains("$0.01"));
}

#[test]
fn cost_dialog_with_reasoning_tokens() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "o1",
        "Thought deeply",
        0.01,
        Usage {
            input_tokens: 500,
            output_tokens: 200,
            reasoning_tokens: 1500,
            ..Default::default()
        },
    );

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("reasoning:"));
    assert!(view.contains("1.5K"));
}

#[test]
fn cost_dialog_avg_cost_per_token() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.10,
        Usage {
            input_tokens: 1000,
            output_tokens: 1000,
            ..Default::default()
        },
    );

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("avg cost/1K tokens:"));
}

#[test]
fn cost_dialog_model_percentage() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Expensive",
        0.75,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o-mini",
        "Cheap",
        0.25,
        Usage {
            input_tokens: 100,
            output_tokens: 50,
            ..Default::default()
        },
    );

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(120, 50);
    let view = d.view();
    assert!(view.contains("75%"));
    assert!(view.contains("25%"));
}

#[test]
fn cost_dialog_cached_count_aligned_after_percentage() {
    let usage = Usage {
        input_tokens: 100,
        cached_input_tokens: 100,
        ..Default::default()
    };
    let rows = vec![
        TotalUsage {
            usage: usage.clone(),
            label: "short".to_string(),
            cost: 0.04,
            ..Default::default()
        },
        TotalUsage {
            usage,
            label: "long-model-name".to_string(),
            cost: 0.14,
            ..Default::default()
        },
    ];
    let lw = usage_label_width(&rows);
    let single = render_usage_line(&rows[0], 1.0, lw, false);
    let double = render_usage_line(&rows[1], 1.0, lw, false);

    let (single_prefix, _) = single.split_once("cached:").unwrap();
    let (double_prefix, _) = double.split_once("cached:").unwrap();
    assert_eq!(
        lipgloss::width(single_prefix),
        lipgloss::width(double_prefix)
    );
}

#[test]
fn cost_dialog_total_stats_aligned() {
    let stats = vec![
        Stat {
            label: "in:",
            value: "100".to_string(),
        },
        Stat {
            label: "avg cost/message:",
            value: "$0.01".to_string(),
        },
    ];
    let lw = stat_label_width(&stats);
    let short_label = styled_stat(&stats[0], lw);
    let long_label = styled_stat(&stats[1], lw);
    assert_eq!(short_label.find("100"), long_label.find("$0.01"));
}

#[test]
fn cost_dialog_message_cache_miss() {
    let _g = styles::test_lock();
    let line = render_usage_line(
        &TotalUsage {
            usage: Usage {
                input_tokens: 100,
                ..Default::default()
            },
            label: "#1".to_string(),
            model: "gpt-4o".to_string(),
            cost: 0.01,
            ..Default::default()
        },
        0.01,
        2,
        true,
    );
    assert!(line.contains(&styles::current().warning_style.render("cache miss")));
}

#[test]
fn cost_percentage_style_cases() {
    let _g = styles::test_lock();
    let st = styles::current();
    for (name, pct, want) in [
        ("neutral", 0.0, st.text_secondary),
        ("warning", 35.0, st.warning),
        ("error", 100.0, st.error),
    ] {
        let fg = cost_percentage_style(pct).get_foreground();
        let (gr, gg, gb) = color_to_rgb(fg);
        let (wr, wg, wb) = color_to_rgb(want);
        assert!((wr - gr).abs() < 0.01, "{name} r");
        assert!((wg - gg).abs() < 0.01, "{name} g");
        assert!((wb - gb).abs() < 0.01, "{name} b");
    }
}

#[test]
fn cost_dialog_cache_hit_rate() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Cached result",
        0.01,
        Usage {
            input_tokens: 300,
            cached_input_tokens: 700,
            output_tokens: 100,
            ..Default::default()
        },
    );

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(130, 50);
    let view = d.view();
    assert!(view.contains("cache hit rate:"));
    assert!(view.contains("70%"));
    assert!(view.contains("cached:"));
}

#[test]
fn cost_dialog_cache_hit_rate_with_cache_write_tokens() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Cached result with write tokens",
        0.01,
        Usage {
            input_tokens: 300,
            cached_input_tokens: 700,
            cache_write_tokens: 200,
            output_tokens: 100,
            ..Default::default()
        },
    );

    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();
    let rate = data
        .total_stats()
        .into_iter()
        .find(|s| s.label == "cache hit rate:")
        .map(|s| s.value)
        .unwrap_or_default();
    assert_eq!(rate, "70%");
}

#[test]
fn cost_dialog_empty_session() {
    let mut d = new_cost_dialog(Session::new().shared());
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("Session Cost"));
    assert!(view.contains("Total"));
    assert!(view.contains("$0.00"));
}

#[test]
fn cost_dialog_with_compaction_cost() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );
    sess.messages.push(Item {
        summary: "This is a session summary after compaction.".to_string(),
        cost: 0.003,
        ..Default::default()
    });

    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();
    assert!((data.total.cost - 0.008).abs() < 1e-4);
    assert_eq!(data.messages.len(), 2);
    assert!((data.messages[0].cost - 0.005).abs() < 1e-4);
    assert_eq!(data.messages[1].label, "compaction");
    assert!((data.messages[1].cost - 0.003).abs() < 1e-4);
}

#[test]
fn cost_dialog_compaction_model_attribution() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );
    sess.messages.push(Item {
        summary: "Session summary.".to_string(),
        cost: 0.003,
        model: "gpt-4o-mini".to_string(),
        usage: Some(Usage {
            input_tokens: 800,
            output_tokens: 200,
            ..Default::default()
        }),
        ..Default::default()
    });

    let shared = sess.shared();
    let d = CostDialog::new_inner(Arc::clone(&shared));
    let data = d.gather_cost_data();
    assert_eq!(data.models.len(), 2);
    let cm = data
        .models
        .iter()
        .find(|m| m.label == "gpt-4o-mini")
        .expect("compaction model");
    assert!((cm.cost - 0.003).abs() < 1e-4);
    assert_eq!(cm.usage.input_tokens, 800);
    assert_eq!(cm.usage.output_tokens, 200);
    assert_eq!(data.total.usage.input_tokens, 1800);
    assert_eq!(data.total.usage.output_tokens, 700);
    assert!((data.total.cost - 0.008).abs() < 1e-4);

    shared.write().unwrap().messages.push(Item {
        summary: "Old summary.".to_string(),
        cost: 0.001,
        ..Default::default()
    });
    let data = d.gather_cost_data();
    assert_eq!(data.models.len(), 2);
    assert!((data.total.cost - 0.009).abs() < 1e-4);
}

#[test]
fn cost_dialog_compaction_cost_renders_in_view() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );
    sess.messages.push(Item {
        summary: "Session summary.".to_string(),
        cost: 0.002,
        ..Default::default()
    });

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("compaction"));
    assert!(view.contains("$0.0070"));
}

#[test]
fn cost_dialog_with_sub_sessions() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Let me create a sub-session",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 200,
            ..Default::default()
        },
    );

    let mut sub = Session::new();
    add_assistant_msg(
        &mut sub,
        "sub-agent",
        "gpt-4o-mini",
        "Working on it",
        0.001,
        Usage {
            input_tokens: 500,
            output_tokens: 100,
            ..Default::default()
        },
    );
    add_assistant_msg(
        &mut sub,
        "sub-agent",
        "gpt-4o-mini",
        "Done!",
        0.002,
        Usage {
            input_tokens: 600,
            output_tokens: 150,
            ..Default::default()
        },
    );
    sess.add_sub_session(sub);

    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();
    assert!((data.total.cost - 0.008).abs() < 1e-4);
    assert_eq!(data.messages.len(), 5);
    assert_eq!(data.messages[0].label, "#1 [root]");
    assert!(data.messages[1].is_sub_session_marker());
    assert!(data.messages[1].label.contains("sub-session start"));
    assert_eq!(data.messages[2].label, "#2 [sub-agent]");
    assert_eq!(data.messages[3].label, "#3 [sub-agent]");
    assert!(data.messages[4].is_sub_session_marker());
    assert!(data.messages[4].label.contains("sub-session end"));
    assert!(data.messages[4].label.contains("$0.0030"));
}

#[test]
fn cost_dialog_sub_session_renders_in_view() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Creating sub-session",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 200,
            ..Default::default()
        },
    );

    let mut sub = Session::new();
    add_assistant_msg(
        &mut sub,
        "sub-agent",
        "gpt-4o-mini",
        "Sub result",
        0.001,
        Usage {
            input_tokens: 400,
            output_tokens: 80,
            ..Default::default()
        },
    );
    sess.add_sub_session(sub);

    let mut d = new_cost_dialog(sess.shared());
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("sub-session start"));
    assert!(view.contains("sub-session end"));
    assert!(view.contains("sub-agent"));
}

#[test]
fn format_cost_cases() {
    for (cost, expected) in [
        (0.0, "$0.00"),
        (0.00001, "$0.00"),
        (0.0001, "$0.0001"),
        (0.001, "$0.0010"),
        (0.01, "$0.01"),
        (0.1, "$0.10"),
        (1.0, "$1.00"),
        (10.5, "$10.50"),
    ] {
        assert_eq!(format_cost(cost), expected, "format_cost({cost})");
    }
}

#[test]
fn format_cost_negative() {
    assert_eq!(format_cost(-0.01), "-$0.01");
    assert_eq!(format_cost(-0.005), "-$0.0050");
    assert_eq!(format_cost(-1.0), "-$1.00");
    assert_eq!(format_cost(-0.00001), "-$0.00");
}

#[test]
fn format_token_count_cases() {
    for (count, expected) in [
        (0, "0"),
        (100, "100"),
        (999, "999"),
        (1000, "1.0K"),
        (1500, "1.5K"),
        (10000, "10.0K"),
        (999999, "1000.0K"),
        (1000000, "1.0M"),
        (1500000, "1.5M"),
        (10000000, "10.0M"),
    ] {
        assert_eq!(format_token_count(count), expected);
    }
}

#[test]
fn format_duration_cases() {
    for (d, expected) in [
        (Duration::ZERO, "0s"),
        (Duration::from_secs(30), "30s"),
        (Duration::from_secs(59), "59s"),
        (Duration::from_secs(60), "1m"),
        (Duration::from_secs(90), "1m 30s"),
        (Duration::from_secs(300), "5m"),
        (Duration::from_secs(3600), "1h"),
        (Duration::from_secs(5400), "1h 30m"),
        (Duration::from_secs(2 * 3600 + 15 * 60), "2h 15m"),
    ] {
        assert_eq!(format_duration(d), expected);
    }
}

#[test]
fn cost_dialog_refreshes_on_live_session_updates() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "gpt-4o",
        "Hello",
        0.005,
        Usage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        },
    );
    let shared = sess.shared();
    let mut d = new_cost_dialog(Arc::clone(&shared));
    d.set_size(100, 50);
    let view = d.view();
    assert!(view.contains("#1"));
    assert!(!view.contains("#2"));

    add_assistant_msg(
        &mut shared.write().unwrap(),
        "root",
        "gpt-4o",
        "World",
        0.003,
        Usage {
            input_tokens: 800,
            output_tokens: 300,
            ..Default::default()
        },
    );
    let view = d.view();
    assert!(view.contains("#2"));
}

#[test]
fn cost_dialog_usage_only_responses() {
    let mut sess = Session::new();
    let usage = Usage {
        input_tokens: 100,
        output_tokens: 50,
        reasoning_tokens: 50,
        ..Default::default()
    };
    sess.add_message(Message::agent(
        "worker",
        ChatMessage {
            role: MessageRole::Assistant,
            reasoning_content: "thinking".to_string(),
            model: "test/model".to_string(),
            cost: 0.004,
            usage: Some(usage.clone()),
            ..Default::default()
        },
    ));

    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();
    assert!((data.total.cost - 0.004).abs() < 1e-9);
    assert_eq!(data.total.usage, usage);
    assert_eq!(data.agents.len(), 1);
    assert_eq!(data.agents[0].label, "worker");
    assert_eq!(data.models.len(), 1);
    assert_eq!(data.models[0].label, "test/model");
    assert_eq!(data.messages.len(), 1);
}

#[test]
fn cost_dialog_evaluator_breakdown() {
    let mut sess = Session::new();
    add_assistant_msg(
        &mut sess,
        "root",
        "chat-model",
        "answer",
        0.5,
        Usage {
            input_tokens: 100,
            output_tokens: 20,
            ..Default::default()
        },
    );
    sess.add_evaluation(&Evaluation {
        id: "request".to_string(),
        evaluator: "judge".to_string(),
        agent_name: "root".to_string(),
        model: "judge-model".to_string(),
        cost: Some(0.25),
        usage: Some(Usage {
            input_tokens: 10,
            cached_input_tokens: 20,
            cache_write_tokens: 30,
            output_tokens: 5,
            reasoning_tokens: 2,
            ..Default::default()
        }),
        created_at: String::new(),
    });

    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();
    assert!((data.total.cost - 0.75).abs() < 1e-9);
    assert_eq!(data.total.total_input(), 160);
    assert_eq!(data.total.usage.output_tokens, 25);
    assert_eq!(data.total.usage.reasoning_tokens, 2);
    assert_eq!(data.agents.len(), 1);
    assert_eq!(data.agents[0].label, "root");
    assert_eq!(data.evaluators.len(), 1);
    assert_eq!(data.evaluators[0].label, "evaluator: judge [root]");
    assert_eq!(data.models.len(), 2);
    assert_eq!(data.models[1].label, "judge-model");
    assert_eq!(data.messages.len(), 2);
    assert!(data.messages[1].evaluation);
    assert_eq!(data.messages[1].model, "judge-model");

    for rendered in [d.render_plain_text(), d.build_lines(120).join("\n")] {
        assert!(rendered.contains("By Evaluator"));
        assert!(rendered.contains("evaluator: judge [root]"));
        assert!(rendered.contains("(judge-model)"));
    }
}

#[test]
fn cost_dialog_evaluator_unknown_and_zero_cost() {
    for known in [false, true] {
        let mut sess = Session::new();
        sess.add_evaluation(&Evaluation {
            id: "request".to_string(),
            evaluator: "judge".to_string(),
            model: "judge-model".to_string(),
            cost: if known { Some(0.0) } else { None },
            ..Default::default()
        });
        let d = CostDialog::new_inner(sess.shared());
        let data = d.gather_cost_data();
        assert_eq!(data.messages.len(), 1);
        assert_eq!(data.messages[0].unknown_cost, !known);
        assert_eq!(data.models[0].unknown_cost, !known);
        assert_eq!(data.evaluators[0].unknown_cost, !known);
        if known {
            assert_eq!(data.messages[0].cost_text(true), "$0.0000");
            assert!(!d.render_plain_text().contains("unknown"));
        } else {
            assert_eq!(data.messages[0].cost_text(true), "unknown");
            assert!(d.render_plain_text().contains("Total  unknown"));
            assert!(d.build_lines(120).join("\n").contains("unknown"));
            assert!(!d.render_plain_text().contains("$0"));
        }
    }
}

#[test]
fn cost_dialog_evaluator_partial_cost() {
    let mut sess = Session::new();
    sess.add_evaluation(&Evaluation {
        id: "known".to_string(),
        evaluator: "judge".to_string(),
        model: "judge-model".to_string(),
        cost: Some(0.25),
        usage: Some(Usage {
            input_tokens: 10,
            ..Default::default()
        }),
        ..Default::default()
    });
    sess.add_evaluation(&Evaluation {
        id: "unknown".to_string(),
        evaluator: "judge".to_string(),
        model: "judge-model".to_string(),
        cost: None,
        usage: Some(Usage {
            input_tokens: 20,
            ..Default::default()
        }),
        ..Default::default()
    });
    let d = CostDialog::new_inner(sess.shared());
    let data = d.gather_cost_data();
    assert_eq!(data.total.cost_text(false), "$0.25 + unknown");
    assert_eq!(data.models[0].cost_text(true), "$0.25 + unknown");
    assert_eq!(data.evaluators[0].cost_text(true), "$0.25 + unknown");
    assert_eq!(data.total.usage.input_tokens, 30);
    assert!(!d.render_plain_text().contains("avg cost"));
}

/// Go `TestGatherCostDataConcurrentSessionUsageFallback`: with no
/// per-message data the totals come from one `usage()` snapshot, so every
/// writer's (n, 2n) pair is read whole. Go's `SetTokensAndCost` has no
/// `Session` method here; the writer sets both counters and `cost` under
/// one lock, as Go's does.
#[test]
fn gather_cost_data_concurrent_session_usage_fallback() {
    let shared = Session::new().shared();
    let d = Arc::new(CostDialog::new_inner(shared.clone()));
    std::thread::scope(|scope| {
        for i in 0..100 {
            let n = i64::from(i) + 1;
            let s = shared.clone();
            scope.spawn(move || s.write().unwrap().set_usage(n, 2 * n));
            let s = shared.clone();
            scope.spawn(move || {
                let mut s = s.write().unwrap();
                s.set_usage(n, 2 * n);
                s.cost = n as f64;
            });
            let d = d.clone();
            scope.spawn(move || {
                let data = d.gather_cost_data();
                assert_eq!(
                    data.total.usage.output_tokens,
                    2 * data.total.usage.input_tokens,
                    "torn usage pair"
                );
            });
        }
    });
}

/// Go `TestCostDialogCacheIncludesUnknownSubSessionEvaluation`.
#[test]
fn cost_dialog_cache_includes_unknown_sub_session_evaluation() {
    let _g = styles::test_lock();
    let mut parent = Session::new();
    parent.add_sub_session(Session::new());
    let shared = parent.shared();
    let d = CostDialog::new_inner(shared.clone());
    let before = d.cache_key(120);
    {
        let mut parent = shared.write().unwrap();
        let child = parent
            .messages
            .iter_mut()
            .find_map(|i| i.sub_session.as_deref_mut())
            .unwrap();
        child.add_evaluation(&Evaluation {
            id: "unknown".to_string(),
            evaluator: "judge".to_string(),
            model: "judge-model".to_string(),
            ..Default::default()
        });
    }
    assert_ne!(
        before,
        d.cache_key(120),
        "unknown-cost child usage must invalidate the cached breakdown"
    );
    assert!(d.build_lines(120).join("\n").contains("By Evaluator"));
}
