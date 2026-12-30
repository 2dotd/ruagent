//! Port of docker-agent `pkg/session/branch.go` (`BranchSession`,
//! `ForkSession`, fork/branch title generation, item cloning helpers).
//!
//! Deviations:
//! - Go's nil-parent error (`parent session is nil`) is unrepresentable in
//!   Rust: the API takes `&Session`, so there is no nil to reject.
//! - Go clones items through a fallible type switch; every Rust `Item`
//!   variant deep-clones via `Clone`, so cloning cannot fail. Empty Go items
//!   error; an all-`None` Rust `Item` clones as-is (never constructed by
//!   this crate).

use ruagent_core::chat::MessageRole;
use ruagent_core::{Error as CoreError, Result};

use super::{Item, Session};

/// Go `forkSuffixRe`: `^(.*?)[ \t]*\(fork (\d+)\)$`, anchored at the end.
/// Returns the base-title byte length and the fork number, or `None` when
/// the title does not end in a `(fork N)` suffix. Mid-title `(fork N)`
/// occurrences are never treated as a suffix.
fn fork_suffix(title: &str) -> Option<(usize, i64)> {
    let bytes = title.as_bytes();
    if bytes.last() != Some(&b')') {
        return None;
    }
    let close = bytes.len() - 1;
    // Digits immediately before the closing paren.
    let mut digits_start = close;
    while digits_start > 0 && bytes[digits_start - 1].is_ascii_digit() {
        digits_start -= 1;
    }
    if digits_start == close {
        return None; // no digits
    }
    // "(fork " is six ASCII bytes immediately before the digits.
    if digits_start < 6 || &bytes[digits_start - 6..digits_start] != b"(fork " {
        return None;
    }
    // The lazy `(.*?)` base gives the shortest prefix whose remainder still
    // matches: strip the [ \t]* run before the marker.
    let mut base_end = digits_start - 6;
    while base_end > 0 && (bytes[base_end - 1] == b' ' || bytes[base_end - 1] == b'\t') {
        base_end -= 1;
    }
    // Go re-parses with Sscanf and requires n >= 1; leading zeros parse the
    // same in both.
    let n: i64 = title[digits_start..close].parse().ok()?;
    if n < 1 {
        return None;
    }
    Some((base_end, n))
}

/// Go `generateBranchTitle`.
pub fn generate_branch_title(parent_title: &str) -> String {
    if parent_title.is_empty() {
        return String::new();
    }

    // "(branch N)" where N >= 2, found from the right.
    if let Some(idx) = parent_title.rfind("(branch ") {
        let suffix = &parent_title[idx..];
        if let Some(n) = parse_branch_number(suffix) {
            if n >= 2 {
                let base = parent_title[..idx].trim_end_matches([' ', '\t']);
                return format!("{base} (branch {})", n + 1);
            }
        }
    }

    // "(branched)" is equivalent to branch 1.
    if let Some(base) = parent_title.strip_suffix("(branched)") {
        let base = base.trim_end_matches([' ', '\t']);
        return format!("{base} (branch 2)");
    }

    format!("{parent_title} (branched)")
}

/// Parses the `N` of a `(branch …)` suffix the way Go's `Sscanf("(branch %d)")`
/// does: an optional sign then digits, with trailing content ignored.
fn parse_branch_number(suffix: &str) -> Option<i64> {
    let inner = suffix.strip_prefix("(branch ")?;
    let bytes = inner.as_bytes();
    let mut end = 0;
    if bytes.first().is_some_and(|b| *b == b'-' || *b == b'+') {
        end = 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == 0 || (end == 1 && (bytes[0] == b'-' || bytes[0] == b'+')) {
        return None; // sign with no digits: Sscanf errors
    }
    inner[..end].parse().ok()
}

/// Go `generateForkTitle`.
pub fn generate_fork_title(parent_title: &str) -> String {
    if parent_title.is_empty() {
        return String::new();
    }
    if let Some((base_end, n)) = fork_suffix(parent_title) {
        let base = &parent_title[..base_end];
        return format!("{base} (fork {})", n + 1);
    }
    format!("{parent_title} (fork 1)")
}

/// Go `NextForkTitle`: the next free fork number across the parent title and
/// all sibling titles sharing the base.
pub fn next_fork_title(parent_title: &str, sibling_titles: &[String]) -> String {
    if parent_title.is_empty() {
        return String::new();
    }
    let base_title = match fork_suffix(parent_title) {
        Some((base_end, _)) => parent_title[..base_end].to_string(),
        None => parent_title.to_string(),
    };
    // Go builds `^<quoted base>[ \t]*\(fork (\d+)\)$`; replicate by matching
    // the suffix shape against each sibling with the same base.
    let mut highest: i64 = 0;
    for t in sibling_titles {
        if !t.starts_with(&base_title) {
            continue;
        }
        // rest must be [ \t]*"(fork N)" with nothing after it.
        let rest = &t[base_title.len()..];
        let rest = rest.trim_start_matches([' ', '\t']);
        if let Some(n) = parse_fork_number(rest) {
            if n > highest {
                highest = n;
            }
        }
    }
    format!("{base_title} (fork {})", highest + 1)
}

/// Parses the `N` of a `[ \t]*(fork N)`-shaped string (the whole input must
/// match).
fn parse_fork_number(s: &str) -> Option<i64> {
    let s = s.strip_prefix("(fork ")?.strip_suffix(')')?;
    let n: i64 = s.parse().ok()?;
    if n < 1 {
        return None;
    }
    Some(n)
}

/// Go `cloneSessionItem`: a deep copy safe to mutate without touching the
/// original. Message rows get fresh database IDs (`id = 0`); live-attached
/// sub-sessions become embedded history on the minted session.
pub(super) fn clone_session_item(item: &Item) -> Item {
    // Go cloneSessionItem: a sub-session item never carries a verbatim copy —
    // it is re-minted as a fresh top-level-style session (new ids, copied
    // metadata), so persisting a branch can never collide with the live
    // child's rows.
    if let Some(sub) = &item.sub_session {
        return Item {
            sub_session: Some(Box::new(clone_sub_session(sub))),
            ..Default::default()
        };
    }
    let mut cloned = item.clone();
    if let Some(m) = &mut cloned.message {
        // Branched messages must get fresh database IDs when persisted.
        m.id = 0;
    }
    // A branched/forked session is newly minted: embedded children count
    // toward its own usage reporting (Go `TestBranchSession_LiveSubSession…`).
    cloned.live_attached = false;
    cloned
}

/// Go `cloneSubSession`: mints a fresh top-level-style sub-session from the
/// parent's sub-session, copying metadata (title derivation included) and
/// deep-cloning items.
fn clone_sub_session(src: &Session) -> Session {
    let mut cloned = Session::new();
    copy_session_metadata(&mut cloned, src, &|t| t.to_string());
    cloned.created_at = src.created_at;
    cloned.messages = src.messages.iter().map(clone_session_item).collect();
    recalculate_session_totals(&mut cloned);
    cloned
}

/// Go `copySessionMetadata`. AgentName, ParentID and DelegationLineage are
/// deliberately not copied: a branch/fork is a fresh top-level session.
fn copy_session_metadata(dst: &mut Session, src: &Session, title_fn: &dyn Fn(&str) -> String) {
    let parent = src.title_state();
    let title = title_fn(&parent.title);
    dst.set_derived_title(&title, parent);
    dst.tools_approved = src.tools_approved;
    dst.safety_policy = src.safety_policy;
    dst.prior_safety_policy = src.prior_safety_policy;
    dst.hide_tool_results = src.hide_tool_results;
    dst.working_dir = src.working_dir.clone();
    dst.send_user_message = src.send_user_message;
    dst.max_iterations = src.max_iterations;
    // Safety / context rails configured deliberately by the user must not be
    // silently zeroed on a fork or branch.
    dst.max_consecutive_tool_calls = src.max_consecutive_tool_calls;
    dst.max_old_tool_call_tokens = src.max_old_tool_call_tokens;
    dst.max_tool_result_tokens = src.max_tool_result_tokens;
    dst.starred = src.starred;
    dst.permissions = src.permissions.clone();
    dst.attributes = src.attributes.clone();
    // Go `cloneStringMap`: an owned copy.
    dst.agent_model_overrides = src.agent_model_overrides.clone();
    dst.custom_models_used = src.custom_models_used.clone();
    dst.attached_files = src.attached_files.clone();
}

/// Go `setParentIDs`: every (nested) sub-session points at its new owner.
fn set_parent_ids(sess: &mut Session) {
    for item in &mut sess.messages {
        if let Some(sub) = &mut item.sub_session {
            sub.parent_id = sess.id.clone();
            set_parent_ids(sub);
        }
    }
}

/// Go `recalculateSessionTotals`: token totals from assistant message usage.
fn recalculate_session_totals(sess: &mut Session) {
    let mut input = 0i64;
    let mut output = 0i64;
    for msg in sess.get_all_messages() {
        if msg.message.role != MessageRole::Assistant {
            continue;
        }
        if let Some(u) = &msg.message.usage {
            input += u.input_tokens;
            output += u.output_tokens;
        }
    }
    sess.set_usage(input, output);
}

fn branch_session_with_title(
    parent: &Session,
    branch_at_position: usize,
    title_fn: &dyn Fn(&str) -> String,
) -> Result<Session> {
    if branch_at_position > parent.messages.len() {
        return Err(CoreError::Other(anyhow::anyhow!(
            "branch position {branch_at_position} out of range"
        )));
    }

    let mut branched = Session::new();
    copy_session_metadata(&mut branched, parent, title_fn);

    branched.messages = parent.messages[..branch_at_position]
        .iter()
        .map(clone_session_item)
        .collect();

    set_parent_ids(&mut branched);
    recalculate_session_totals(&mut branched);
    Ok(branched)
}

/// Go `BranchSession`: messages up to (but not including)
/// `branch_at_position` are deep-cloned into a new session titled
/// `"<title> (branched)"` / `"(branch N)"`.
pub fn branch_session(parent: &Session, branch_at_position: usize) -> Result<Session> {
    branch_session_with_title(parent, branch_at_position, &generate_branch_title)
}

/// Go `ForkSession`: like [`branch_session`] but with fork-numbered titles
/// (`"<title> (fork 1)"`, `"(fork 2)"`, …).
pub fn fork_session(parent: &Session, branch_at_position: usize) -> Result<Session> {
    branch_session_with_title(parent, branch_at_position, &generate_fork_title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::title::{TitleSource, TitleState};
    use crate::session::{Item, Message};
    use ruagent_core::chat::{Message as ChatMessage, MessagePartType, MessageRole};

    fn user_msg(content: &str) -> Message {
        Message::user(content)
    }

    fn error_item(message: &str, code: &str) -> Item {
        Item::error(super::super::Error {
            message: message.into(),
            code: code.into(),
            ..Default::default()
        })
    }

    // Go TestGenerateBranchTitle.
    #[test]
    fn generate_branch_title_cases() {
        let cases: &[(&str, &str)] = &[
            ("", ""),
            ("My Session", "My Session (branched)"),
            ("My Session (branched)", "My Session (branch 2)"),
            ("My Session (branch 2)", "My Session (branch 3)"),
            ("My Session (branch 99)", "My Session (branch 100)"),
            (
                "branch analysis session",
                "branch analysis session (branched)",
            ),
            ("My Session (branch", "My Session (branch (branched)"),
            ("My Session (branch 1)", "My Session (branch 1) (branched)"),
            ("(branched)", " (branch 2)"),
            ("My (branched) Session", "My (branched) Session (branched)"),
            ("会話\t (branched)", "会話 (branch 2)"),
            ("My Session  (branched)", "My Session (branch 2)"),
        ];
        for (input, expected) in cases {
            assert_eq!(generate_branch_title(input), *expected, "input: {input:?}");
        }
    }

    // Go TestGenerateForkTitle.
    #[test]
    fn generate_fork_title_cases() {
        let cases: &[(&str, &str)] = &[
            ("", ""),
            ("My Session", "My Session (fork 1)"),
            ("My Session (fork 1)", "My Session (fork 2)"),
            ("My Session (fork 2)", "My Session (fork 3)"),
            ("My Session (fork 99)", "My Session (fork 100)"),
            ("fork analysis session", "fork analysis session (fork 1)"),
            ("My Session (fork", "My Session (fork (fork 1)"),
            ("My Session (branched)", "My Session (branched) (fork 1)"),
            ("My Session  (fork 1)", "My Session (fork 2)"),
            // Regression: mid-title "(fork N)" is not a suffix.
            ("Q1 (fork 2) Analysis", "Q1 (fork 2) Analysis (fork 1)"),
            ("My Session (notes)", "My Session (notes) (fork 1)"),
        ];
        for (input, expected) in cases {
            assert_eq!(generate_fork_title(input), *expected, "input: {input:?}");
        }
    }

    // Go TestNextForkTitle.
    #[test]
    fn next_fork_title_cases() {
        let cases: &[(&str, &[&str], &str)] = &[
            ("", &["Other"], ""),
            ("My Session", &[], "My Session (fork 1)"),
            (
                "My Session",
                &["My Session (fork 1)", "Unrelated", "My Session (fork 2)"],
                "My Session (fork 3)",
            ),
            (
                "My Session (fork 2)",
                &["My Session (fork 1)", "My Session (fork 2)"],
                "My Session (fork 3)",
            ),
            (
                "My Session",
                &["My Session (fork 1)", "My Session (fork 5)"],
                "My Session (fork 6)",
            ),
            (
                "Q1 Analysis",
                &["Q1 (fork 2) Analysis"],
                "Q1 Analysis (fork 1)",
            ),
        ];
        for (parent, siblings, expected) in cases {
            let sibs: Vec<String> = siblings.iter().map(|s| s.to_string()).collect();
            assert_eq!(
                next_fork_title(parent, &sibs),
                *expected,
                "parent: {parent:?}"
            );
        }
    }

    // Go TestCloneSessionItem (the fallible empty-item case is a documented
    // deviation; the rest ports 1:1).
    #[test]
    fn clone_session_item_copies() {
        // message item clones successfully
        let item = Item::message(user_msg("test"));
        let cloned = clone_session_item(&item);
        assert_eq!(cloned.message.as_ref().unwrap().message.content, "test");

        // summary item clones successfully
        let item = Item {
            summary: "test summary".into(),
            first_kept_entry: 3,
            cost: 0.01,
            model: "gpt-4o-mini".into(),
            usage: Some(ruagent_core::chat::Usage {
                input_tokens: 10,
                ..Default::default()
            }),
            ..Default::default()
        };
        let cloned = clone_session_item(&item);
        assert_eq!(cloned.summary, "test summary");
        assert_eq!(
            cloned.first_kept_entry, 3,
            "the kept-tail boundary must survive branching"
        );
        assert!((cloned.cost - 0.01).abs() < 1e-9);
        assert_eq!(cloned.model, "gpt-4o-mini");
        let usage = cloned.usage.expect("usage copied");
        assert_eq!(usage.input_tokens, 10);

        // error item clones into a distinct value
        let item = error_item("boom", "model_error");
        let mut cloned = clone_session_item(&item);
        cloned.error.as_mut().unwrap().message = "mutated".into();
        assert_eq!(item.error.as_ref().unwrap().message, "boom");
    }

    // Go TestBranchSession.
    #[test]
    fn branch_session_cases() {
        // negative position: usize, unrepresentable (documented deviation).
        // position beyond messages returns error
        let parent = Session::new().with_user_message("test");
        assert!(branch_session(&parent, 2).is_err());

        // position equal to messages length: no error
        assert!(branch_session(&parent, 1).is_ok());

        // branches across a persisted error item (regression)
        let mut parent = Session::new();
        parent.add_message(user_msg("hi"));
        parent.add_error(error_item("boom", "model_error").error.unwrap());
        parent.add_message(user_msg("again"));
        let branched = branch_session(&parent, 3).unwrap();
        assert_eq!(branched.messages.len(), 3);
        assert!(branched.messages[1].error.is_some());
        assert_eq!(branched.messages[1].error.as_ref().unwrap().message, "boom");
        // Deep copy: mutating the branch must not touch the parent.
        let mut branched = branched;
        branched.messages[1].error.as_mut().unwrap().message = "mutated".into();
        assert_eq!(parent.messages[1].error.as_ref().unwrap().message, "boom");

        // valid branch copies messages up to position
        let mut parent = Session::new()
            .with_id("parent-id")
            .with_title("Parent Title");
        parent.add_message(user_msg("msg1"));
        parent.add_message(user_msg("msg2"));
        parent.add_message(user_msg("msg3"));
        let branched = branch_session(&parent, 2).unwrap();
        assert_ne!(parent.id, branched.id);
        assert_eq!(branched.title, "Parent Title (branched)");
        assert_eq!(branched.messages.len(), 2);
        assert_eq!(
            branched.messages[0]
                .message
                .as_ref()
                .unwrap()
                .message
                .content,
            "msg1"
        );
        assert_eq!(
            branched.messages[1]
                .message
                .as_ref()
                .unwrap()
                .message
                .content,
            "msg2"
        );

        // preserves the safety policy
        let mut parent = Session::new().with_safety_policy(crate::session::SafetyPolicy::Balanced);
        parent.add_message(user_msg("hi"));
        let branched = branch_session(&parent, 1).unwrap();
        assert_eq!(
            branched.safety_policy,
            crate::session::SafetyPolicy::Balanced
        );
        assert_eq!(
            branched.get_safety_policy(),
            crate::session::SafetyPolicy::Balanced
        );

        // preserves the yolo-toggle memory
        let mut parent = Session::new().with_safety_policy(crate::session::SafetyPolicy::Balanced);
        parent.toggle_yolo(); // autonomous, remembering balanced
        parent.add_message(user_msg("hi"));
        let mut branched = branch_session(&parent, 1).unwrap();
        assert_eq!(
            branched.get_safety_policy(),
            crate::session::SafetyPolicy::Autonomous
        );
        branched.toggle_yolo();
        assert_eq!(
            branched.get_safety_policy(),
            crate::session::SafetyPolicy::Balanced,
            "the branch must keep the parent's toggle-back destination"
        );

        // deep-copies pointer fields in MultiContent (Rust Clone is always
        // deep; verify the branch does not alias the parent's parts)
        let mut parent = Session::new();
        parent.add_message(Message {
            message: ChatMessage {
                role: MessageRole::User,
                multi_content: vec![
                    ruagent_core::chat::MessagePart {
                        kind: Some(MessagePartType::Text),
                        text: "with attachment".into(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                    ruagent_core::chat::MessagePart {
                        kind: Some(MessagePartType::File),
                        file: Some(ruagent_core::chat::MessageFile {
                            path: "/tmp/parent.txt".into(),
                            ..Default::default()
                        }),
                        text: String::new(),
                        image_url: None,
                        document: None,
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        });
        let mut branched = branch_session(&parent, 1).unwrap();
        branched.messages[0]
            .message
            .as_mut()
            .unwrap()
            .message
            .multi_content[1]
            .file
            .as_mut()
            .unwrap()
            .path = "/tmp/branched.txt".into();
        assert_eq!(
            parent.messages[0]
                .message
                .as_ref()
                .unwrap()
                .message
                .multi_content[1]
                .file
                .as_ref()
                .unwrap()
                .path,
            "/tmp/parent.txt",
            "File must be deep-copied"
        );
    }

    // Go TestForkSession.
    #[test]
    fn fork_session_cases() {
        let parent = Session::new().with_user_message("test");
        assert!(fork_session(&parent, 2).is_err());

        let mut parent = Session::new()
            .with_id("parent-id")
            .with_title("Parent Title");
        parent.add_message(user_msg("msg1"));
        parent.add_message(user_msg("msg2"));
        parent.add_message(user_msg("msg3"));
        let forked = fork_session(&parent, 2).unwrap();
        assert_ne!(parent.id, forked.id);
        assert_eq!(forked.title, "Parent Title (fork 1)");
        assert_eq!(forked.messages.len(), 2);
        assert_eq!(
            forked.messages[0].message.as_ref().unwrap().message.content,
            "msg1"
        );
        assert_eq!(
            forked.messages[1].message.as_ref().unwrap().message.content,
            "msg2"
        );

        // fork of a fork increments the counter
        let mut parent = Session::new().with_title("Parent Title (fork 2)");
        parent.add_message(user_msg("hi"));
        let forked = fork_session(&parent, 1).unwrap();
        assert_eq!(forked.title, "Parent Title (fork 3)");

        // position zero produces an empty fork
        let mut parent = Session::new().with_title("Parent Title");
        parent.add_message(user_msg("only"));
        let forked = fork_session(&parent, 0).unwrap();
        assert!(forked.messages.is_empty());
        assert_eq!(forked.title, "Parent Title (fork 1)");

        // copies safety-rail limits onto the fork (regression)
        let mut parent = Session::new()
            .with_title("Parent Title")
            .with_max_iterations(42);
        parent.add_message(user_msg("hi"));
        parent.max_consecutive_tool_calls = 17;
        parent.max_old_tool_call_tokens = 9000;
        parent.max_tool_result_tokens = 4000;
        let forked = fork_session(&parent, 1).unwrap();
        assert_eq!(forked.max_iterations, 42);
        assert_eq!(forked.max_consecutive_tool_calls, 17);
        assert_eq!(forked.max_old_tool_call_tokens, 9000);
        assert_eq!(forked.max_tool_result_tokens, 4000);
    }

    // Go TestBranchSession_LiveSubSessionBecomesEmbedded.
    #[test]
    fn live_sub_session_becomes_embedded() {
        let mut parent = Session::new();
        parent.add_message(user_msg("hi"));
        let mut child = Session::new().with_parent_id(parent.id.clone());
        child.add_message(Message::agent(
            "",
            ChatMessage {
                role: MessageRole::Assistant,
                content: "done".into(),
                cost: 0.05,
                ..Default::default()
            },
        ));
        parent.add_live_sub_session(child);
        assert_eq!(
            parent.embedded_sub_session_cost(),
            0.0,
            "the live-attached child is excluded on the parent"
        );

        for mint in [
            (|p: &Session| branch_session(p, 2)) as fn(&Session) -> Result<Session>,
            (|p: &Session| fork_session(p, 2)) as fn(&Session) -> Result<Session>,
        ] {
            let minted = mint(&parent).unwrap();
            assert_eq!(minted.messages.len(), 2);
            assert!(minted.messages[1].sub_session.is_some());
            assert!(
                (minted.embedded_sub_session_cost() - 0.05).abs() < 1e-9,
                "the minted session embeds the child, so its cost is included"
            );
            assert!(
                (minted.own_cost() + minted.embedded_sub_session_cost() - 0.05).abs() < 1e-9,
                "own + embedded must carry the child's cost"
            );
        }
    }

    // Go TestDerivedTitleOwnership_CloneForkBranch (branch/fork half; the
    // Clone half is Session's derived Clone).
    #[test]
    fn derived_title_ownership_branch_fork() {
        let mut parent = Session::new();
        parent.set_title_state(TitleState {
            title: "Auto Parent".into(),
            source: TitleSource::Auto,
            refined: true,
            version: 1,
            ..Default::default()
        });

        let cloned = parent.clone();
        assert_eq!(parent.title_state(), cloned.title_state());

        let branched = branch_session(&parent, 0).unwrap();
        assert_eq!(branched.title_state().source, TitleSource::Auto);
        assert!(branched.title_state().refined);

        parent.set_title("Manual Parent");
        let forked = fork_session(&parent, 0).unwrap();
        assert_eq!(forked.title_state().source, TitleSource::Manual);
    }

    // Port-added (no Go test): Go's copySessionMetadata (branch.go:228)
    // copies neither ExtraToolSets nor ClientTools, so a branch or fork
    // starts without them; Session.Clone (branch.go:115-116) keeps both.
    #[test]
    fn branch_drops_client_tools_and_extra_tool_sets_but_clone_keeps_them() {
        use crate::testutil::StaticToolSet;
        use ruagent_core::tools::{Tool, ToolSet};
        use std::sync::Arc;

        let extra: Arc<dyn ToolSet> = StaticToolSet::new(Vec::new());
        let mut parent = Session::new().with_extra_tool_sets(vec![extra.clone()]);
        parent.client_tools = vec![Tool {
            name: "pick_date".into(),
            ..Default::default()
        }];
        parent.add_message(user_msg("hello"));

        for branched in [
            branch_session(&parent, 1).unwrap(),
            fork_session(&parent, 1).unwrap(),
        ] {
            assert!(branched.client_tools.is_empty());
            assert!(branched.extra_tool_sets.0.is_empty());
        }

        let cloned = parent.clone();
        assert_eq!(cloned.client_tools.len(), 1);
        assert_eq!(cloned.extra_tool_sets, parent.extra_tool_sets);
    }
}
