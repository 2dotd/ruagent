use std::fs;

use crate::ansi;
use crate::history::History;
use crate::lipgloss::Rect;
use crate::messages::{SendMsg, ThemeChangedMsg};
use crate::styles;
use crate::tea::{self, Key, KeyMod, KeyPressMsg, Msg, KEY_BACKSPACE, KEY_DOWN, KEY_ENTER, KEY_ESC, KEY_UP};

use super::occupancy::TextOccupancy;
use super::{new, with_history, Editor, EditorModel};

fn key_msg(code: u32, modifiers: KeyMod) -> Msg {
    Box::new(KeyPressMsg(Key::new(code, modifiers)))
}

fn rune_msg(c: char) -> Msg {
    Box::new(KeyPressMsg(Key::rune(c)))
}

fn type_str(e: &mut EditorModel, s: &str) {
    for c in s.chars() {
        e.update(rune_msg(c));
    }
}

#[test]
fn text_occupancy_uses_visible_wrapped_glyphs() {
    let mut e = new(vec![]);
    e.set_size(14, 3);
    e.set_value("hello  world");
    let mut cells: Vec<Rect> = Vec::new();
    e.append_occupied_text_cells(&mut cells, 10, 5);
    assert!(!cells.is_empty());
    let (ox, oy) = e.textarea_origin();
    for cell in &cells {
        assert!(cell.min_x >= 10 + ox);
        assert!(cell.min_y >= 5 + oy);
    }
}

#[test]
fn text_occupancy_uses_focused_history_search_viewport() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path().to_str().unwrap()).unwrap();
    h.add("deploy staging").unwrap();
    let mut e = new(vec![with_history(h)]);
    e.set_size(40, 3);
    e.enter_history_search();
    type_str(&mut e, "dep");
    let mut cells = Vec::new();
    e.append_occupied_text_cells(&mut cells, 0, 0);
    assert!(!cells.is_empty(), "expected occupied cells for active search input");
}

#[test]
fn backspace_on_middle_line_keeps_cursor_on_same_line() {
    let mut e = new(vec![]);
    e.set_size(80, 10);
    e.set_value("line1\nline2\nline3");
    e.textarea.move_to_end();
    e.update(key_msg(KEY_UP, KeyMod::NONE));
    assert_eq!(e.textarea.line(), 1);
    assert!(e.handle_grapheme_backspace());
    assert_eq!(e.textarea.line(), 1);
    e.update(rune_msg('X'));
    let val = e.value();
    let lines: Vec<&str> = val.split('\n').collect();
    assert!(lines[1].contains('X'));
}

#[test]
fn multiple_backspaces_then_type() {
    let mut e = new(vec![]);
    e.set_size(80, 10);
    e.set_value("AAA\nBBB\nCCC");
    e.textarea.move_to_end();
    e.update(key_msg(KEY_UP, KeyMod::NONE));
    for _ in 0..3 {
        assert!(e.handle_grapheme_backspace());
    }
    type_str(&mut e, "XXX");
    let val = e.value();
    let lines: Vec<&str> = val.split('\n').collect();
    assert_eq!(lines[0], "AAA");
    assert_eq!(lines[1], "XXX");
    assert_eq!(lines[2], "CCC");
}

#[test]
fn backspace_after_newline_on_soft_wrapped_text() {
    let mut e = new(vec![]);
    e.set_size(20, 10);
    let long_text = "this is a long text that wraps";
    e.set_value(long_text);
    e.textarea.move_to_end();
    e.textarea.insert_string("\nabc");
    assert!(e.handle_grapheme_backspace());
    assert_eq!(e.value(), format!("{long_text}\nab"));
}

#[tokio::test]
async fn alt_enter_submits_follow_up() {
    let dir = tempfile::tempdir().unwrap();
    let h = History::new(dir.path().to_str().unwrap()).unwrap();
    let mut e = new(vec![with_history(h)]);
    e.set_value("do this next");
    e.focus();

    let cmd = e.update(key_msg(KEY_ENTER, KeyMod::ALT));
    let msg = cmd.run().await.expect("expected SendMsg cmd");
    let send = msg.downcast_ref::<SendMsg>().expect("expected SendMsg");
    assert_eq!(send.content, "do this next");
    assert!(send.follow_up);
    assert!(e.value().is_empty());
}

#[test]
fn theme_changed_restyles_search_input() {
    let original = styles::current_theme();
    let dir = tempfile::tempdir().unwrap();
    let h = History::new(dir.path().to_str().unwrap()).unwrap();
    let mut e = new(vec![with_history(h)]);

    let mut theme = styles::default_theme();
    theme.r#ref = "theme-changed-test".to_string();
    theme.colors.text_muted = "#123456".to_string();
    theme.colors.placeholder = "#abcdef".to_string();
    styles::apply_theme(Some(std::sync::Arc::new(theme)));

    e.update(Box::new(ThemeChangedMsg));
    let view = e.view();
    assert!(!view.is_empty());

    styles::apply_theme(Some(original));
}

#[test]
fn resize_keeps_wrapped_draft_tail_in_view() {
    let mut e = new(vec![]);
    e.set_size(160, 3);
    let draft = format!("first {}END", "aaaa bbbb cccc dddd ".repeat(6));
    e.update(Box::new(tea::PasteMsg {
        content: draft.clone(),
    }));
    e.set_size(6, 3);
    assert_eq!(e.value(), draft);
    assert!(ansi::strip(&e.view()).contains("END"));

    e.set_size(160, 3);
    assert!(ansi::strip(&e.view()).contains(&draft));
    e.update(rune_msg('!'));
    assert_eq!(e.value(), format!("{draft}!"));
}

#[test]
fn collect_attachments_handles_files_and_missing_refs() {
    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("first.go");
    let f2 = dir.path().join("second.go");
    fs::write(&f1, "package first").unwrap();
    fs::write(&f2, "package second").unwrap();

    let mut e = new(vec![]);
    assert!(e.collect_attachments("hello world").is_empty());

    let ref1 = format!("@{}", f1.display());
    let ref2 = format!("@{}", f2.display());
    e.register_file(&ref1, f1.to_str().unwrap()).unwrap();
    e.register_file(&ref2, f2.to_str().unwrap()).unwrap();

    let res = e.collect_attachments(&format!("compare {ref1} with {ref2}"));
    assert_eq!(res.len(), 2);
    assert_eq!(res[0].file_path, f1.to_str().unwrap(), "insertion order is kept");
    assert!(e.attachments.is_empty(), "collection clears the attachments");

    let only_none = e.collect_attachments("message without ref");
    assert!(only_none.is_empty());
}

#[test]
fn try_add_file_ref_filters_invalid_and_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("manual.txt");
    fs::write(&f, "content").unwrap();

    let mut e = new(vec![]);
    e.try_add_file_ref("@username");
    assert!(e.is_empty());

    e.try_add_file_ref("@/nonexistent/file.txt");
    assert!(e.is_empty());

    e.try_add_file_ref(&format!("@{}", dir.path().display()));
    assert!(e.is_empty());

    let token = format!("@{}", f.display());
    e.try_add_file_ref(&token);
    assert!(!e.is_empty());
    let before = e.collect_attachments(&token).len();
    e.try_add_file_ref(&token);
    assert_eq!(e.collect_attachments(&token).len(), before);
}

#[test]
fn history_search_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path().to_str().unwrap()).unwrap();
    h.add("deploy staging").unwrap();
    h.add("run tests").unwrap();
    h.add("deploy production").unwrap();

    let mut e = new(vec![with_history(h)]);
    e.set_size(80, 3);
    assert!(!e.history_search.active);

    e.enter_history_search();
    assert!(e.history_search.active);
    assert!(e.value().is_empty());

    type_str(&mut e, "te");
    assert_eq!(e.history_search.query, "te");
    assert_eq!(e.history_search.match_str, "run tests");
    assert!(!e.history_search.failing);

    e.update(key_msg(KEY_BACKSPACE, KeyMod::NONE));
    assert_eq!(e.history_search.query, "t");
    assert_eq!(e.history_search.match_str, "deploy production");

    e.update(key_msg(KEY_ESC, KeyMod::NONE));
    assert!(!e.history_search.active);
}

#[test]
fn history_search_cycling_and_wrap_around() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path().to_str().unwrap()).unwrap();
    h.add("echo 1").unwrap();
    h.add("echo 2").unwrap();
    h.add("echo 3").unwrap();

    let mut e = new(vec![with_history(h)]);
    e.set_size(80, 3);
    e.enter_history_search();
    type_str(&mut e, "echo");
    assert_eq!(e.history_search.match_str, "echo 3");

    e.update(key_msg(KEY_UP, KeyMod::NONE));
    assert_eq!(e.history_search.match_str, "echo 2");
    e.update(key_msg(KEY_UP, KeyMod::NONE));
    assert_eq!(e.history_search.match_str, "echo 1");
    e.update(key_msg(KEY_UP, KeyMod::NONE));
    assert_eq!(e.history_search.match_str, "echo 3");

    e.update(key_msg(KEY_DOWN, KeyMod::NONE));
    assert_eq!(e.history_search.match_str, "echo 1");
    e.update(key_msg(KEY_DOWN, KeyMod::NONE));
    assert_eq!(e.history_search.match_str, "echo 2");
}

#[test]
fn history_search_accept_cancel_and_failing() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path().to_str().unwrap()).unwrap();
    h.add("cmd1").unwrap();
    h.add("cmd2").unwrap();
    h.add("cmd3").unwrap();

    let mut e = new(vec![with_history(h)]);
    e.set_size(80, 3);
    e.set_value("partial input");

    // Cancel with ctrl+g restores original.
    e.enter_history_search();
    type_str(&mut e, "cmd2");
    assert_eq!(e.history_search.match_str, "cmd2");
    e.update(key_msg('g' as u32, KeyMod::CTRL));
    assert!(!e.history_search.active);
    assert_eq!(e.value(), "partial input");

    // Failing + enter restores original.
    e.enter_history_search();
    type_str(&mut e, "zzz");
    assert!(e.history_search.failing);
    e.update(key_msg(KEY_ENTER, KeyMod::NONE));
    assert!(!e.history_search.active);
    assert_eq!(e.value(), "partial input");

    // Accept match + recall up/down.
    e.enter_history_search();
    type_str(&mut e, "cmd2");
    e.update(key_msg(KEY_ENTER, KeyMod::NONE));
    assert_eq!(e.value(), "cmd2");
    e.update(key_msg(KEY_UP, KeyMod::NONE));
    assert_eq!(e.value(), "cmd1");
    e.update(key_msg(KEY_DOWN, KeyMod::NONE));
    assert_eq!(e.value(), "cmd2");
}

#[test]
fn paste_inline_limits_and_normalized_line_endings() {
    let mut e = new(vec![]);
    for text in ["line1\nline2\nline3", &"x".repeat(500)] {
        e.set_value("");
        e.update(Box::new(tea::PasteMsg {
            content: text.to_string(),
        }));
        assert_eq!(e.value(), text);
    }

    e.set_value("");
    e.update(Box::new(tea::PasteMsg {
        content: "line1\r\nline2\rline3".to_string(),
    }));
    assert_eq!(e.value(), "line1\nline2\nline3");
    assert!(!e.value().contains('\r'));
}

#[test]
fn suggestion_set_accept_and_clear_on_type() {
    let mut e = new(vec![]);
    e.set_suggestion("explain this repo");
    assert!(e.has_suggestion());
    assert!(e.accept_suggestion());
    assert_eq!(e.value(), "explain this repo");
    assert!(!e.has_suggestion());

    let mut e2 = new(vec![]);
    e2.set_suggestion("hello");
    assert!(e2.has_suggestion());
    e2.update(rune_msg('a'));
    assert!(!e2.has_suggestion());
}

#[tokio::test]
async fn clipboard_image_lifecycle_and_restore_pending() {
    use super::clipboard_image::ClipboardMsg;
    use crate::messages::{Attachment, RestorePendingMessagesMsg};

    let mut e = new(vec![]);
    let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    e.add_image(Attachment {
        name: "image-1.png".to_string(),
        placeholder: "[image-1.png]".to_string(),
        file_path: String::new(),
        content: String::new(),
        mime_type: "image/png".to_string(),
        data: png_bytes.clone(),
    });
    e.set_value("see [image-1.png]");

    let cmd = e.update(key_msg(KEY_ENTER, KeyMod::NONE));
    let msg = cmd.run().await.expect("expected SendMsg");
    let send = msg.downcast_ref::<SendMsg>().expect("expected SendMsg");
    assert_eq!(send.attachments.len(), 1);
    assert_eq!(send.attachments[0].mime_type, "image/png");
    assert!(e.is_empty());

    // Restore pending messages
    e.update(Box::new(RestorePendingMessagesMsg {
        content: send.content.clone(),
        attachments: send.attachments.clone(),
    }));
    assert_eq!(e.value(), "see [image-1.png]");
    assert_eq!(e.collect_attachments("see [image-1.png]").len(), 1);

    // Failed clipboard read preserves draft
    e.set_value("keep draft");
    e.update(Box::new(ClipboardMsg {
        target: 0,
        id: 99,
        text: String::new(),
        files: Vec::new(),
        data: Vec::new(),
        err: Some("read failed".to_string()),
    }));
    assert_eq!(e.value(), "keep draft");
}

#[tokio::test]
async fn completion_trigger_and_selection_flow() {
    use super::completions::NewCommandCompletion;
    use crate::components::completion::{OpenMsg, SelectedMsg};
    use std::sync::Arc;

    let comp: Arc<dyn super::completions::Completion> =
        Arc::from(NewCommandCompletion(vec![]));
    let mut e = new(vec![super::with_completions(vec![comp])]);
    e.set_size(80, 3);

    let cmd = e.update(rune_msg('/'));
    let msg = cmd.run().await;
    // Batch or OpenMsg is returned
    assert!(msg.is_some());

    // Simulate selection
    let _ = e.update(Box::new(SelectedMsg {
        session: None,
        value: "/help".to_string(),
        execute: None,
        auto_submit: false,
    }));
    assert_eq!(e.value(), "/help");

    // Verify OpenMsg type is constructible with items
    let _ = OpenMsg::default();
}
