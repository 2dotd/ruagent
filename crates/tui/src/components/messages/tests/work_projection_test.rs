//! Port of `work_projection_test.go`.

use std::collections::HashSet;

use crate::messages::VisibleReplies;
use crate::types::{AssistantMedia, Message, MessageType, ToolStatus};

use super::super::common::{lock_msg, shared_message, SharedMessage};
use super::super::work_projection::{
    project_work_with_visible_replies, resolve_session_opener, WorkProjection,
};

fn work_projection_messages(types_list: &[MessageType]) -> Vec<SharedMessage> {
    types_list
        .iter()
        .map(|&kind| {
            shared_message(Message {
                kind,
                ..Default::default()
            })
        })
        .collect()
}

fn with_prose(items: Vec<SharedMessage>, sources: &[usize]) -> Vec<SharedMessage> {
    for &source in sources {
        lock_msg(&items[source]).content = "answer".to_string();
    }
    items
}

fn project(items: &[SharedMessage], visible: VisibleReplies) -> WorkProjection {
    let opener = resolve_session_opener(items, None);
    project_work_with_visible_replies(items, visible, opener.as_ref(), &HashSet::new())
}

#[test]
fn project_work_visible_replies_limits_prose_answers_per_exchange() {
    let mut types_list = vec![MessageType::User];
    let mut answers = Vec::new();
    for _ in 0..7 {
        answers.push(types_list.len());
        types_list.push(MessageType::Assistant);
        types_list.push(MessageType::ToolCall);
    }

    for (name, policy, visible) in [
        ("latest", VisibleReplies::Latest, 1usize),
        ("three", VisibleReplies::Three, 3),
        ("five", VisibleReplies::Five, 5),
        ("all", VisibleReplies::All, 7),
        ("empty defaults to three", VisibleReplies::parse(""), 3),
        (
            "unknown defaults to three",
            VisibleReplies::parse("future"),
            3,
        ),
    ] {
        let items = with_prose(work_projection_messages(&types_list), &answers);
        let projection = project(&items, policy);
        assert_eq!(projection.exchanges.len(), 1, "{name}");
        let exchange = &projection.exchanges[0];
        let want_response = &answers[answers.len() - visible..];
        assert_eq!(exchange.response, want_response, "{name}");
        for source in 1..items.len() {
            if want_response.contains(&source) {
                assert!(!projection.by_source.contains_key(&source), "{name}");
            } else {
                assert_eq!(
                    projection.by_source.get(&source).copied(),
                    Some(0),
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn project_work_visible_replies_counts_groups_not_parts() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
            MessageType::AssistantReasoningBlock,
            MessageType::ToolCall,
            MessageType::Assistant,
            MessageType::Assistant,
            MessageType::Assistant,
        ]),
        &[1, 2, 4, 7, 8, 9],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].work, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(projection.exchanges[0].response, vec![7, 8, 9]);
}

#[test]
fn project_work_visible_replies_pins_opener_outside_the_limit() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
        ]),
        &[0, 2, 4, 6],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].response, vec![0, 6]);
    assert_eq!(projection.exchanges[0].work, vec![1, 2, 3, 4, 5]);
}

#[test]
fn project_work_visible_replies_resets_at_human_exchanges() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::Assistant,
            MessageType::Assistant,
            MessageType::User,
            MessageType::Assistant,
            MessageType::User,
            MessageType::Assistant,
            MessageType::Assistant,
        ]),
        &[0, 1, 3, 5, 6],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges.len(), 3);
    assert_eq!(projection.exchanges[0].response, vec![0, 1]);
    assert_eq!(projection.exchanges[1].response, vec![3]);
    assert_eq!(projection.exchanges[2].response, vec![5, 6]);
}

#[test]
fn project_work_answers_without_prose_always_stay_visible() {
    let items = work_projection_messages(&[
        MessageType::User,
        MessageType::Assistant,
        MessageType::ToolCall,
        MessageType::Assistant,
    ]);
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].response, vec![1, 3]);
    assert_eq!(projection.exchanges[0].work, vec![2]);
}

#[test]
fn project_work_leaves_interactions_and_terminal_messages_outside() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Error,
            MessageType::Cancelled,
        ]),
        &[1],
    );
    lock_msg(&items[2]).tool_status = ToolStatus::Confirmation;
    let original: Vec<Message> = items.iter().map(|m| lock_msg(m).clone()).collect();
    let projection = project(&items, VisibleReplies::Three);
    assert_eq!(projection.exchanges[0].response, vec![1]);
    assert!(projection.exchanges[0].work.is_empty());
    assert!(!projection.by_source.contains_key(&2));
    assert!(!projection.by_source.contains_key(&3));
    assert!(!projection.by_source.contains_key(&4));
    for (i, item) in items.iter().enumerate() {
        assert_eq!(lock_msg(item).kind, original[i].kind);
        assert_eq!(lock_msg(item).content, original[i].content);
    }
}

#[test]
fn project_work_results_do_not_split_answer_groups() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::ShellOutput,
            MessageType::ToolResult,
            MessageType::Assistant,
        ]),
        &[1, 4],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges.len(), 1);
    assert_eq!(projection.exchanges[0].work, vec![2, 3]);
    assert_eq!(projection.exchanges[0].response, vec![1, 4]);
}

#[test]
fn project_work_without_messages_has_no_exchanges() {
    let got = project(&[], VisibleReplies::Three);
    assert!(got.exchanges.is_empty());
    assert!(got.by_source.is_empty());
}

#[test]
fn project_work_visible_replies_work_arrivals_do_not_evict_latest_answer() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::AssistantReasoningBlock,
            MessageType::ToolCall,
            MessageType::ToolResult,
            MessageType::Assistant,
        ]),
        &[1, 5],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].work, vec![1, 2, 3, 4]);
    assert_eq!(projection.exchanges[0].response, vec![5]);
}

#[test]
fn project_work_visible_replies_retains_newest_answer_until_another_answer() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::AssistantReasoningBlock,
            MessageType::ToolCall,
            MessageType::ToolResult,
        ]),
        &[1],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].work, vec![2, 3, 4]);
    assert_eq!(projection.exchanges[0].response, vec![1]);
}

#[test]
fn project_work_visible_replies_ignores_empty_and_media_only_reply_groups() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
        ]),
        &[1, 6],
    );
    lock_msg(&items[4]).assistant_media = vec![AssistantMedia {
        fallback: "generated image".to_string(),
        ..Default::default()
    }];
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].work, vec![1, 2, 5]);
    assert_eq!(projection.exchanges[0].response, vec![3, 4, 6]);
}

#[test]
fn project_work_visible_replies_keeps_empty_part_with_its_prose_group() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::Assistant,
        ]),
        &[2],
    );
    let projection = project(&items, VisibleReplies::Latest);
    assert_eq!(projection.exchanges[0].response, vec![1, 2]);
}

#[test]
fn project_work_keeps_identified_reply_parts_across_work() {
    let items = with_prose(
        work_projection_messages(&[
            MessageType::User,
            MessageType::Assistant,
            MessageType::ToolCall,
            MessageType::Assistant,
            MessageType::Assistant,
        ]),
        &[1, 3, 4],
    );
    lock_msg(&items[1]).message_id = "one".to_string();
    lock_msg(&items[3]).message_id = "one".to_string();
    lock_msg(&items[4]).message_id = "two".to_string();
    let got = project(&items, VisibleReplies::Latest);
    assert_eq!(got.exchanges[0].work, vec![1, 2, 3]);
    assert_eq!(got.exchanges[0].response, vec![4]);

    lock_msg(&items[4]).message_id = "one".to_string();
    let got = project(&items, VisibleReplies::Latest);
    assert_eq!(got.exchanges[0].work, vec![2]);
    assert_eq!(got.exchanges[0].response, vec![1, 3, 4]);
}
