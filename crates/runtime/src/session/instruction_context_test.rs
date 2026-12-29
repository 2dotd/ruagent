//! Port of docker-agent `pkg/session/instruction_context_test.go`.

use ruagent_core::chat::{Message as ChatMessage, MessageRole};

use super::*;
use crate::agent::Agent;
use crate::session::store::{SqliteSessionStore, Store};
use crate::session::{Item, Message, Session};

fn available(key: &str, content: &str) -> InstructionSource {
    InstructionSource {
        key: key.into(),
        content: content.into(),
        available: true,
        ..Default::default()
    }
}

fn date(content: &str) -> InstructionSource {
    InstructionSource {
        label: "date".into(),
        ..available("core/date", content)
    }
}

fn assistant_reply() -> Message {
    Message::agent(
        "test",
        ChatMessage {
            role: MessageRole::Assistant,
            content: "reply".into(),
            ..Default::default()
        },
    )
}

fn prompt_file(
    key: &str,
    content: &str,
    changed: &str,
    removed: &str,
    complete: bool,
) -> InstructionSource {
    InstructionSource {
        group: "core/prompt-files".into(),
        changed_content: changed.into(),
        removed_content: removed.into(),
        complete_group: complete,
        ..available(key, content)
    }
}

fn sqlite_store(dir: &tempfile::TempDir) -> SqliteSessionStore {
    SqliteSessionStore::open(dir.path().join("sessions.db")).unwrap()
}

/// Go `TestInstructionContextKeepsInitialPromptStableAndAppendsChanges`.
#[test]
fn test_instruction_context_keeps_initial_prompt_stable_and_appends_changes() {
    let mut sess = Session::new();
    let a = Agent::new("test", "base prompt");
    sess.add_message(Message::user("first"));

    assert!(sess.prepare_instruction_context(&[date("Today's date: 2026-07-15")]));
    let first = sess.get_messages(&a);
    assert_eq!(first.len(), 3);
    assert_eq!(first[1].role, MessageRole::System);
    assert_eq!(first[1].content, "Today's date: 2026-07-15");

    assert!(!sess.prepare_instruction_context(&[date("Today's date: 2026-07-15")]));
    assert_eq!(first, sess.get_messages(&a));

    sess.add_message(assistant_reply());
    assert!(sess.prepare_instruction_context(&[date("Today's date: 2026-07-16")]));
    let updated = sess.get_messages(&a);

    assert_eq!(first[0].content, updated[0].content);
    assert_eq!(
        first[1].content, updated[1].content,
        "the initial snapshot must remain byte-stable"
    );
    assert_eq!(updated.len(), 5);
    assert_eq!(updated[4].role, MessageRole::User);
    assert!(updated[4].content.contains("<system-update>"));
    assert!(updated[4].content.contains("2026-07-16"));
}

/// Go `TestInstructionContextUsesSourceSpecificChangeNarration`.
#[test]
fn test_instruction_context_uses_source_specific_change_narration() {
    let mut sess = Session::new();
    let a = Agent::new("test", "base prompt");
    sess.prepare_instruction_context(&[available("core/date", "Today's date: 2026-07-15")]);
    sess.add_message(Message::user("hello"));
    sess.prepare_instruction_context(&[InstructionSource {
        changed_content: "Today's date is now: 2026-07-16".into(),
        ..available("core/date", "Today's date: 2026-07-16")
    }]);

    let messages = sess.get_messages(&a);
    assert_eq!(messages.len(), 4);
    assert!(messages[3]
        .content
        .contains("Today's date is now: 2026-07-16"));
    assert!(!messages[3].content.contains("turn-start"));
    assert!(!messages[3].content.contains("context under"));
}

/// Go `TestInstructionContextUpdatesOnlyChangedGroupMember`.
#[test]
fn test_instruction_context_updates_only_changed_group_member() {
    let mut sess = Session::new();
    let a = Agent::new("test", "base prompt");
    sess.prepare_instruction_context(&[
        prompt_file(
            "core/prompt-file-a",
            "Instructions from: /a\na1",
            "",
            "removed /a",
            true,
        ),
        prompt_file(
            "core/prompt-file-b",
            "Instructions from: /b\nb1",
            "",
            "removed /b",
            false,
        ),
    ]);
    sess.add_message(Message::user("hello"));
    sess.prepare_instruction_context(&[
        prompt_file(
            "core/prompt-file-a",
            "Instructions from: /a\na2",
            "changed /a",
            "removed /a",
            true,
        ),
        prompt_file(
            "core/prompt-file-b",
            "Instructions from: /b\nb1",
            "",
            "removed /b",
            false,
        ),
    ]);

    let messages = sess.get_messages(&a);
    let update = &messages.last().unwrap().content;
    assert!(update.contains("changed /a"), "{update}");
    assert!(!update.contains("Instructions from: /b"), "{update}");

    sess.add_message(assistant_reply());
    sess.prepare_instruction_context(&[prompt_file(
        "core/prompt-file-a",
        "Instructions from: /a\na2",
        "changed /a",
        "removed /a",
        true,
    )]);
    let messages = sess.get_messages(&a);
    let update = &messages.last().unwrap().content;
    assert!(update.contains("removed /b"), "{update}");
    assert!(!update.contains("Instructions from: /a"), "{update}");
}

/// Go `TestInstructionContextAdvancesEpochAfterCompaction`.
#[test]
fn test_instruction_context_advances_epoch_after_compaction() {
    let mut sess = Session::new();
    let a = Agent::new("test", "base prompt");
    sess.add_message(Message::user("first"));
    sess.prepare_instruction_context(&[available("core/value", "old")]);
    sess.add_message(assistant_reply());
    sess.prepare_instruction_context(&[available("core/value", "new")]);

    sess.apply_compaction(
        0,
        0,
        Item {
            summary: "summary".into(),
            ..Default::default()
        },
    );
    assert!(sess.prepare_instruction_context(&[available("core/value", "new")]));
    let messages = sess.get_messages(&a);

    assert!(messages.len() >= 3);
    assert_eq!(messages[1].content, "new");
    for message in &messages {
        assert!(!message.content.contains("<system-update>"), "{message:?}");
    }
}

/// Go `TestInstructionContextUnavailableReadKeepsCurrentValue`.
#[test]
fn test_instruction_context_unavailable_read_keeps_current_value() {
    let mut sess = Session::new();
    sess.prepare_instruction_context(&[available("core/value", "known")]);

    assert!(!sess.prepare_instruction_context(&[InstructionSource {
        key: "core/value".into(),
        ..Default::default()
    }]));
    let state = sess.instruction_context.as_ref().unwrap();
    assert_eq!(state.current["core/value"].content, "known");
    assert!(state.updates.is_empty());
}

/// Go `TestGetMessagesWithoutInstructionContextUsesLegacyExtras`.
#[test]
fn test_get_messages_without_instruction_context_uses_legacy_extras() {
    let mut sess = Session::new();
    let a = Agent::new("test", "base prompt");
    sess.prepare_instruction_context(&[available("core/date", "old date")]);
    sess.add_message(Message::user("hello"));

    let messages =
        sess.get_messages_without_instruction_context(&a, &[ChatMessage::system("current date")]);
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].content, "base prompt");
    assert_eq!(messages[1].content, "current date");
    assert_eq!(messages[2].content, "hello");
}

/// Go `TestInstructionContextPersistsInSQLite`.
#[tokio::test]
async fn test_instruction_context_persists_in_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = sqlite_store(&dir);

    let mut sess = Session::new().with_id("instruction-context");
    sess.prepare_instruction_context(&[available("core/value", "old")]);
    sess.add_message(Message::user("hello"));
    sess.prepare_instruction_context(&[available("core/value", "new")]);
    store.add_session(&sess).await.unwrap();

    let loaded = store.get_session(&sess.id).await.unwrap();
    let state = loaded.instruction_context.expect("instruction context");
    assert_eq!(state.initial["core/value"].content, "old");
    assert_eq!(state.current["core/value"].content, "new");
    assert_eq!(state.updates.len(), 1);
    assert_eq!(state.updates[0].position, 1);
    store.close().await.unwrap();
}

/// Go `TestInstructionContextEmptySnapshotReloadAllowsLaterUpdates`.
#[tokio::test]
async fn test_instruction_context_empty_snapshot_reload_allows_later_updates() {
    let dir = tempfile::tempdir().unwrap();
    let store = sqlite_store(&dir);

    let mut sess = Session::new().with_id("empty-instruction-context");
    assert!(sess.prepare_instruction_context(&[InstructionSource {
        key: "hooks/session-start".into(),
        available: true,
        ..Default::default()
    }]));
    store.add_session(&sess).await.unwrap();

    let mut loaded = store.get_session(&sess.id).await.unwrap();
    assert!(loaded.instruction_context.is_some());

    assert!(loaded.prepare_instruction_context(&[InstructionSource {
        label: "AGENTS.md".into(),
        ..available("core/agents", "Follow repo rules.")
    }]));
    let state = loaded.instruction_context.as_ref().unwrap();
    assert_eq!(state.current["core/agents"].content, "Follow repo rules.");
    assert_eq!(state.updates.len(), 1);

    // Also guard against cleared maps on an already-constructed state.
    let state = loaded.instruction_context.as_mut().unwrap();
    state.current.clear();
    state.initial.clear();
    assert!(loaded.prepare_instruction_context(&[InstructionSource {
        label: "skills".into(),
        ..available("core/skills", "New skill.")
    }]));
    assert_eq!(
        loaded.instruction_context.as_ref().unwrap().current["core/skills"].content,
        "New skill."
    );
    store.close().await.unwrap();
}

/// Go `TestInstructionContextSnapshotPreservesCheckedBytes`.
#[test]
fn test_instruction_context_snapshot_preserves_checked_bytes() {
    let mut sess = Session::new().with_user_message("hello");
    let mut source = InstructionSource {
        path: "/AGENTS.md".into(),
        group: "core/prompt-files".into(),
        ..available("file", "approved")
    };
    sess.prepare_instruction_context(&[source.clone()]);
    let mut snapshot = sess.instruction_context_snapshot().expect("snapshot");
    assert_eq!(snapshot.initial["file"].path, "/AGENTS.md");
    source.content = "replacement".into();
    sess.prepare_instruction_context(&[source]);
    assert!(snapshot.updates.is_empty());
    assert_eq!(snapshot.current["file"].content, "approved");
    let (messages, count) =
        sess.get_messages_with_instruction_context(&Agent::new("test", "system"), Some(&snapshot));
    assert_eq!(sess.item_count(), count);
    for message in &messages {
        assert!(!message.content.contains("replacement"), "{message:?}");
    }
    assert_eq!(messages[1].content, "approved");
    snapshot.current.remove("file");
    assert!(sess
        .instruction_context_snapshot()
        .unwrap()
        .current
        .contains_key("file"));
}

/// Rust edge case: the hash is Go's `sha256(json.Marshal(content))`,
/// including Go's HTML-safe escapes.
#[test]
fn test_instruction_value_hash_matches_go_json_encoding() {
    assert_eq!(
        go_json_string("a<b>&\u{2028}\n"),
        r#""a\u003cb\u003e\u0026\u2028\n""#
    );
    let a = instruction_value(&available("k", "same"));
    let b = instruction_value(&available("other", "same"));
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.hash.len(), 64);
    assert_ne!(a.hash, instruction_value(&available("k", "different")).hash);
}
