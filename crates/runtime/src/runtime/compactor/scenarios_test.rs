//! Port of `pkg/runtime/compactor/scenarios_test.go` (4 `func Test`s).

use std::collections::HashSet;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};

use super::*;
use crate::session::Message;

fn msg(role: MessageRole, content: &str) -> Item {
    Item::message(Message {
        message: ChatMessage {
            role,
            content: content.into(),
            ..Default::default()
        },
        ..Default::default()
    })
}

/// Go `TestScenario_SecondRoundCompaction_PartitionIsExact`: with
/// non-monotonic compaction indices, the second summary's FirstKeptEntry
/// partitions the conversation with nothing both summarized and kept, and
/// nothing lost.
#[test]
fn test_scenario_second_round_compaction_partition_is_exact() {
    let big = "x".repeat(35_000);
    let items = vec![
        msg(MessageRole::User, "m0"),
        msg(MessageRole::Assistant, "m1"),
        msg(MessageRole::User, "m2"),
        msg(MessageRole::Assistant, "m3"),
        Item::summary("old summary", 2),
        msg(MessageRole::User, &format!("{big}m5")),
        msg(MessageRole::Assistant, &format!("{big}m6")),
        msg(MessageRole::User, &format!("{big}m7")),
        msg(MessageRole::Assistant, "m8"),
    ];
    let mut sess = Session::new().with_messages(items.clone());

    let (messages, indices, _) = sess.compaction_input();
    assert_eq!(indices, vec![4, 2, 3, 5, 6, 7, 8]);
    assert!(messages[0].content.contains("Session Summary: old summary"));

    let first_kept = compute_first_kept_entry(&sess, 100_000);
    assert!(
        first_kept > 4,
        "kept tail should start after the old summary item"
    );
    assert!(first_kept < items.len(), "something should be kept");

    sess.apply_compaction(100, 0, Item::summary("new summary", first_kept));

    let (after, after_idx, _) = sess.compaction_input();
    assert!(after[0].content.contains("Session Summary: new summary"));

    let kept: HashSet<&str> = after[1..].iter().map(|m| m.content.as_str()).collect();
    for (i, item) in items.iter().enumerate().skip(first_kept) {
        if let Some(m) = &item.message {
            assert!(
                kept.contains(m.message.content.as_str()),
                "message at session index {i} must be kept verbatim"
            );
        }
    }
    for idx in &after_idx[1..] {
        assert!(
            *idx >= first_kept,
            "no message before FirstKeptEntry may leak into the reconstructed prompt"
        );
    }
}

/// Go `TestScenario_TinySessionCompactsEverything`.
#[test]
fn test_scenario_tiny_session_compacts_everything() {
    let sess = Session::new().with_messages(vec![
        msg(MessageRole::User, "hi"),
        msg(MessageRole::Assistant, "hello"),
    ]);
    assert_eq!(
        compute_first_kept_entry(&sess, 100_000),
        sess.messages.len(),
        "compact-everything sentinel"
    );
}

/// Go `TestScenario_MessagesAppendedDuringCompactionAreKept`.
#[test]
fn test_scenario_messages_appended_during_compaction_are_kept() {
    let mut sess = Session::new().with_messages(vec![
        msg(MessageRole::User, "hi"),
        msg(MessageRole::Assistant, "hello"),
    ]);
    let first_kept = compute_first_kept_entry(&sess, 100_000);
    assert_eq!(first_kept, 2);

    // A steered user message races in before the summary is applied.
    sess.add_message(Message::user("raced steer"));
    sess.apply_compaction(10, 0, Item::summary("sum", first_kept));

    let (msgs, _, _) = sess.compaction_input();
    assert_eq!(msgs.len(), 2, "summary + raced message");
    assert!(msgs[0].content.contains("Session Summary: sum"));
    assert_eq!(
        msgs[1].content, "raced steer",
        "the raced message must be preserved verbatim"
    );
}

/// Go `TestScenario_TightBudgetDropsPriorSummaryFromInput`: documents the
/// current lossy behavior on first attempts (no retry budget, no pinning).
#[test]
fn test_scenario_tight_budget_drops_prior_summary_from_input() {
    let big = "x".repeat(40_000);
    let sess = Session::new().with_messages(vec![
        Item::summary("IMPORTANT old facts", 0),
        msg(MessageRole::User, &format!("{big}recent1")),
        msg(MessageRole::Assistant, &format!("{big}recent2")),
        msg(MessageRole::User, &format!("{big}recent3")),
        msg(MessageRole::Assistant, "tail"),
    ]);
    let (msgs, _, _) = extract_messages(&sess, 16_000, "", 0, "now");
    let saw_old_summary = msgs
        .iter()
        .any(|m| m.content.contains("IMPORTANT old facts"));
    assert!(
        !saw_old_summary,
        "documents current behavior: tight budgets silently drop the prior summary from the summarizer input"
    );
}
