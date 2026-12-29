//! Port of `docker-agent/pkg/tui/dialog/context_test.go`.

use super::{
    context_rows, file_label_width, new_context_dialog, percent_label, render_context_bar,
    scale_tokens, truncate_name, ContextBreakdown, ContextCategory, ContextDialog, ContextFile,
    LiveSession, CONTEXT_SUMMARY_SECTION,
};
use crate::core::layout::Model;
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::internal::testutil::collect_msgs;
use crate::lipgloss;
use crate::messages::{CompactSessionMsg, DropAttachedFileMsg};
use crate::styles;
use crate::tea::{Key, KeyMod, KeyPressMsg, KEY_DOWN, KEY_ENTER, KEY_ESCAPE, KEY_UP};

fn test_breakdown() -> ContextBreakdown {
    ContextBreakdown {
        system_prompt: ContextCategory {
            tokens: 1200,
            items: 3,
        },
        tool_definitions: ContextCategory {
            tokens: 8400,
            items: 23,
        },
        prompt_files: ContextCategory {
            tokens: 600,
            items: 1,
        },
        messages: ContextCategory {
            tokens: 6100,
            items: 12,
        },
        tool_results: ContextCategory {
            tokens: 8200,
            items: 18,
        },
        compaction_summary: ContextCategory {
            tokens: 900,
            items: 1,
        },
        context_limit: 128_000,
        model: "openai/gpt-4o".to_string(),
        ..Default::default()
    }
}

fn test_breakdown_with_files() -> ContextBreakdown {
    let mut b = test_breakdown();
    b.attached_files = vec![
        ContextFile {
            path: "/proj/main.go".to_string(),
            tokens: 2100,
            missing: false,
        },
        ContextFile {
            path: "/proj/docs/readme.md".to_string(),
            tokens: 300,
            missing: false,
        },
        ContextFile {
            path: "/tmp/deleted.txt".to_string(),
            tokens: 0,
            missing: true,
        },
    ];
    b.prompt_file_items = vec![ContextFile {
        path: "/proj/AGENTS.md".to_string(),
        tokens: 600,
        missing: false,
    }];
    b
}

fn test_live_sessions() -> Vec<LiveSession> {
    vec![
        LiveSession {
            session_id: "root-session-1234".to_string(),
            agent_name: "root".to_string(),
            input_tokens: 20_000,
            output_tokens: 5_400,
            context_limit: 128_000,
            current: true,
            ..Default::default()
        },
        LiveSession {
            session_id: "aaaa1111-e89b-12d3".to_string(),
            agent_name: "developer".to_string(),
            input_tokens: 50_000,
            output_tokens: 5_100,
            context_limit: 200_000,
            ..Default::default()
        },
        LiveSession {
            session_id: "bbbb2222-e89b-12d3".to_string(),
            agent_name: "developer".to_string(),
            input_tokens: 1_000,
            output_tokens: 200,
            ..Default::default()
        },
    ]
}

fn key_press(c: char) -> KeyPressMsg {
    KeyPressMsg(Key::rune(c))
}

#[test]
fn new_context_dialog_creates() {
    let _dialog = new_context_dialog(Some(test_breakdown()), Vec::new());
}

#[test]
fn context_dialog_view() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(Some(test_breakdown()), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("Context Window"));
    assert!(view.contains("openai/gpt-4o"));
    assert!(view.contains("limit: 128.0K tokens"));

    assert!(view.contains("System prompt"));
    assert!(view.contains("Tool definitions"));
    assert!(view.contains("Prompt files"));
    assert!(view.contains("Messages"));
    assert!(view.contains("Tool results"));
    assert!(view.contains("Compaction summary"));
    assert!(view.contains("Free space"));

    assert!(view.contains("(23 tools)"));
    assert!(view.contains("(12 messages)"));
    assert!(view.contains("(1 file)"));
    assert!(view.contains("estimates"));

    assert!(view.contains("~25.4K of 128.0K tokens"));
}

#[test]
fn context_dialog_view_unknown_limit() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown();
    b.context_limit = 0;
    b.model = "external-harness".to_string();

    let mut dialog = new_context_dialog(Some(b), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("context limit unknown"));
    assert!(view.contains("tokens estimated"));
    assert!(!view.contains("Free space"));
}

#[test]
fn context_dialog_view_compaction_cap() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown();
    b.context_limit = 16_000;
    b.compaction_model = "local/small".to_string();
    b.compaction_context_limit = 16_000;
    b.primary_context_limit = 128_000;

    let mut dialog = new_context_dialog(Some(b), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("limit: 16.0K tokens"));
    assert!(view.contains("compaction cap: local/small • 16.0K tokens"));
    assert!(!view.contains("128.0K"));
}

#[test]
fn context_dialog_view_compaction_model_not_capping() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown();
    b.compaction_model = "local/big".to_string();
    b.compaction_context_limit = 128_000;
    b.primary_context_limit = 128_000;

    let mut dialog = new_context_dialog(Some(b), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("limit: 128.0K tokens"));
    assert!(!view.contains("compaction cap:"));
}

#[test]
fn context_dialog_view_compaction_only_resolvable_limit() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown();
    b.context_limit = 16_000;
    b.compaction_model = "local/small".to_string();
    b.compaction_context_limit = 16_000;
    b.primary_context_limit = 0;

    let mut dialog = new_context_dialog(Some(b), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("limit: 16.0K tokens (from compaction model)"));
    assert!(!view.contains("compaction cap:"));
}

#[test]
fn context_dialog_empty_breakdown() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(
        Some(ContextBreakdown {
            model: "openai/gpt-4o".to_string(),
            ..Default::default()
        }),
        Vec::new(),
    );
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("Context Window"));
    assert!(view.contains("System prompt"));
}

#[test]
fn context_rows_free_space() {
    let rows = context_rows(&test_breakdown());
    assert_eq!(rows.len(), 7);
    let last = rows.last().unwrap();
    assert!(last.free);
    assert_eq!(last.tokens, 102_600);

    let mut over = test_breakdown();
    over.messages.tokens = 500_000;
    let rows = context_rows(&over);
    assert_eq!(rows.len(), 6);
    for row in rows {
        assert!(!row.free);
    }
}

#[test]
fn context_percent_label() {
    assert_eq!(percent_label(0, 1000), "-");
    assert_eq!(percent_label(10, 0), "-");
    assert_eq!(percent_label(1, 1000), "<1%");
    assert_eq!(percent_label(50, 1000), "5%");
    assert_eq!(percent_label(1000, 1000), "100%");
}

#[test]
fn context_scale_tokens() {
    let mut b = test_breakdown();
    assert_eq!(scale_tokens(&b), 128_000);

    b.messages.tokens = 500_000;
    assert_eq!(scale_tokens(&b), b.total_tokens());

    let mut b = test_breakdown();
    b.context_limit = 0;
    assert_eq!(scale_tokens(&b), b.total_tokens());
}

#[test]
fn render_context_bar_width() {
    let _guard = styles::test_lock();
    let b = test_breakdown();
    let rows = context_rows(&b);

    for width in [1, 10, 40, 80, 200] {
        let bar = render_context_bar(&rows, scale_tokens(&b), width);
        assert_eq!(
            lipgloss::width(&bar) as i32,
            width,
            "bar must span exactly {width} cells"
        );
    }

    assert!(render_context_bar(&rows, 0, 40).is_empty());
    assert!(render_context_bar(&rows, scale_tokens(&b), 0).is_empty());
}

#[test]
fn context_dialog_plain_text() {
    let d_box = new_context_dialog(Some(test_breakdown()), Vec::new());
    let mut d_box = d_box;
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    let text = d.render_plain_text();

    assert!(text.contains("Context Window"));
    assert!(text.contains("openai/gpt-4o"));
    assert!(text.contains("Tool definitions"));
    assert!(text.contains("8.4K"));
    assert!(text.contains("(23 tools)"));
    assert!(text.contains("Free space"));
    assert!(text.contains("estimates"));
    assert!(!text.contains("\x1b["));
}

#[test]
fn context_dialog_plain_text_compaction_cap() {
    let mut b = test_breakdown();
    b.context_limit = 16_000;
    b.compaction_model = "local/small".to_string();
    b.compaction_context_limit = 16_000;
    b.primary_context_limit = 128_000;

    let mut d_box = new_context_dialog(Some(b), Vec::new());
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    let text = d.render_plain_text();

    assert!(text.contains("compaction cap: local/small • 16.0K tokens"));
    assert!(!text.contains("\x1b["));
}

#[test]
fn context_dialog_view_inventory() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(Some(test_breakdown_with_files()), Vec::new());
    let _ = dialog.set_size(120, 50);
    let view = dialog.view();

    assert!(view.contains("Attached files"));
    assert!(view.contains("main.go"));
    assert!(view.contains("readme.md"));
    assert!(view.contains("deleted.txt"));
    assert!(view.contains("(missing)"));
    assert!(view.contains("Prompt files"));
    assert!(view.contains("AGENTS.md"));
    assert!(view.contains("drop"));
}

#[test]
fn context_dialog_view_no_inventory() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(Some(test_breakdown()), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(!view.contains("Attached files"));
    assert!(!view.contains("drop"));
}

#[test]
fn context_dialog_selection_navigation() {
    let _guard = styles::test_lock();
    let mut d_box = new_context_dialog(Some(test_breakdown_with_files()), Vec::new());
    let _ = d_box.set_size(100, 50);
    let _ = d_box.view();

    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    assert_eq!(d.selected, 0);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected, 1);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected, 2);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    assert_eq!(d.selected, 0);
}

#[test]
fn context_dialog_drop_selected() {
    let _guard = styles::test_lock();
    let mut d_box = new_context_dialog(Some(test_breakdown_with_files()), Vec::new());
    let _ = d_box.set_size(100, 50);
    let _ = d_box.view();

    let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let cmd = d_box.update(Box::new(key_press('d')));
    assert!(!cmd.is_none());

    let msgs = collect_msgs(cmd);
    let drop_msg = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<DropAttachedFileMsg>())
        .expect("expected DropAttachedFileMsg");
    assert_eq!(drop_msg.path, "/proj/docs/readme.md");

    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    assert_eq!(d.breakdown.attached_files.len(), 2);
    assert_eq!(d.breakdown.attached_files[0].path, "/proj/main.go");
    assert_eq!(d.breakdown.attached_files[1].path, "/tmp/deleted.txt");
    assert_eq!(d.selected, 1);
}

#[test]
fn context_dialog_drop_last_attachment() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown();
    b.attached_files = vec![ContextFile {
        path: "/proj/only.go".to_string(),
        tokens: 10,
        missing: false,
    }];
    let mut d_box = new_context_dialog(Some(b), Vec::new());
    let _ = d_box.set_size(100, 50);
    let _ = d_box.view();

    let cmd = d_box.update(Box::new(key_press('x')));
    assert!(!cmd.is_none());
    {
        let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
        assert!(d.breakdown.attached_files.is_empty());
        assert_eq!(d.selected, -1);
    }

    let cmd = d_box.update(Box::new(key_press('d')));
    assert!(cmd.is_none());
    let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    {
        let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
        assert_eq!(d.selected, -1);
    }

    let view = d_box.view();
    assert!(!view.contains("Attached files"));
}

#[test]
fn context_dialog_plain_text_inventory() {
    let mut d_box = new_context_dialog(Some(test_breakdown_with_files()), Vec::new());
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    let text = d.render_plain_text();

    assert!(text.contains("Attached files"));
    assert!(text.contains("/proj/main.go"));
    assert!(text.contains("2.1K"));
    assert!(text.contains("/tmp/deleted.txt (missing)"));
    assert!(text.contains("Prompt files"));
    assert!(text.contains("/proj/AGENTS.md"));
    assert!(!text.contains("\x1b["));
}

#[test]
fn truncate_name_cases() {
    assert_eq!(truncate_name("short.go", 24), "short.go");
    assert_eq!(
        truncate_name("a_very_long_file_name_with_suffix.go", 24),
        "a_very_long_file_name_w…"
    );
    assert!(lipgloss::width(&truncate_name("日本語の長いファイル名.md", 10)) <= 10);
}

#[test]
fn file_label_width_clamped() {
    let b = ContextBreakdown {
        attached_files: vec![ContextFile {
            path: "/p/a_very_long_file_name_that_exceeds_the_column_cap.go".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(file_label_width(&b), 24);

    let b = ContextBreakdown {
        attached_files: vec![ContextFile {
            path: "/p/a.go".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(file_label_width(&b), 4);
}

#[test]
fn context_dialog_live_sessions_view() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(Some(test_breakdown()), test_live_sessions());
    let _ = dialog.set_size(120, 50);
    let view = dialog.view();

    assert!(view.contains("Live sessions"));
    assert!(view.contains("root"));
    assert!(view.contains("(current)"));
    assert!(view.contains("developer"));

    assert!(view.contains("aaaa1111"));
    assert!(view.contains("bbbb2222"));

    assert!(view.contains("55.1K of 200.0K (28%)"));
    assert!(view.contains("1.2K tokens, limit unknown"));

    assert!(view.contains("compact"));
}

#[test]
fn context_dialog_live_sessions_view_no_per_row_suffix() {
    let _guard = styles::test_lock();
    let mut rows = test_live_sessions();
    rows[1].compaction_model = "local/small".to_string();
    rows[1].primary_context_limit = 200_000;

    let mut dialog = new_context_dialog(Some(test_breakdown()), rows);
    let _ = dialog.set_size(120, 50);
    let view = dialog.view();

    assert!(!view.contains("capped by"));
    for line in view.lines() {
        if line.contains("aaaa1111") || line.contains("bbbb2222") {
            assert!(!line.contains("capped"));
        }
    }
}

#[test]
fn context_dialog_no_live_sessions() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(Some(test_breakdown()), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(!view.contains("Live sessions"));
    assert!(!view.contains("compact"));
}

#[test]
fn context_dialog_enter_compacts_selected_live_session() {
    let _guard = styles::test_lock();
    let mut d_box = new_context_dialog(Some(test_breakdown()), test_live_sessions());
    let _ = d_box.set_size(120, 50);
    let _ = d_box.view();

    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selected,
        0
    );

    let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let cmd = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    assert!(!cmd.is_none());

    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    assert!(msgs[0].is::<CloseDialogMsg>());
    let compact_msg = msgs[1]
        .downcast_ref::<CompactSessionMsg>()
        .expect("expected CompactSessionMsg");
    assert_eq!(compact_msg.session_id, "bbbb2222-e89b-12d3");
    assert_eq!(compact_msg.agent_name, "developer");
    assert!(compact_msg.additional_prompt.is_empty());
}

#[test]
fn context_dialog_enter_on_main_row_targets_root_session() {
    let _guard = styles::test_lock();
    let mut d_box = new_context_dialog(Some(test_breakdown()), test_live_sessions());
    let _ = d_box.set_size(120, 50);
    let _ = d_box.view();

    let cmd = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    assert!(!cmd.is_none());

    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let compact_msg = msgs[1]
        .downcast_ref::<CompactSessionMsg>()
        .expect("expected CompactSessionMsg");
    assert_eq!(compact_msg.session_id, "root-session-1234");
}

#[test]
fn context_dialog_combined_selection() {
    let _guard = styles::test_lock();
    let mut d_box = new_context_dialog(Some(test_breakdown_with_files()), test_live_sessions());
    let _ = d_box.set_size(120, 50);
    let _ = d_box.view();

    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selectable_count(),
        6
    );

    for _ in 0..3 {
        let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    }
    {
        let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
        assert_eq!(d.selected, 3);
        assert_eq!(d.selected_attached_index(), Some(0));
    }

    let cmd = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    assert!(cmd.is_none());

    let cmd = d_box.update(Box::new(key_press('d')));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    let drop_msg = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<DropAttachedFileMsg>())
        .unwrap();
    assert_eq!(drop_msg.path, "/proj/main.go");
    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .breakdown
            .attached_files
            .len(),
        2
    );

    for _ in 0..3 {
        let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    }
    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selected,
        4
    );

    for _ in 0..6 {
        let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    }
    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selected,
        0
    );
    let cmd = d_box.update(Box::new(key_press('d')));
    assert!(cmd.is_none());
    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .breakdown
            .attached_files
            .len(),
        2
    );
}

#[test]
fn context_dialog_enter_does_not_close() {
    let mut d_box = new_context_dialog(Some(test_breakdown()), Vec::new());
    let _ = d_box.set_size(100, 50);
    let cmd = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    assert!(cmd.is_none());

    let cmd = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    assert!(msgs.iter().any(|m| m.is::<CloseDialogMsg>()));

    let cmd = d_box.update(Box::new(key_press('q')));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    assert!(msgs.iter().any(|m| m.is::<CloseDialogMsg>()));
}

#[test]
fn context_dialog_plain_text_live_sessions() {
    let mut d_box = new_context_dialog(Some(test_breakdown()), test_live_sessions());
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    let text = d.render_plain_text();

    assert!(text.contains("Live sessions"));
    assert!(text.contains("root  root-ses"));
    assert!(text.contains("(current)"));
    assert!(text.contains("developer  aaaa1111  55.1K of 200.0K (28%)"));
    assert!(text.contains("developer  bbbb2222  1.2K tokens, limit unknown"));
    assert!(!text.contains("\x1b["));
}

#[test]
fn context_dialog_view_scales_with_capped_header() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown_with_files();
    b.context_limit = 16_000;
    b.compaction_model = "local/small".to_string();
    b.compaction_context_limit = 16_000;
    b.primary_context_limit = 128_000;

    let mut d_box = new_context_dialog(Some(b), test_live_sessions());
    let _ = d_box.set_size(120, 50);
    let _ = d_box.view();

    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selected,
        0
    );

    for _ in 0..5 {
        let _ = d_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    }
    assert_eq!(
        d_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selected,
        5
    );
}

#[test]
fn context_dialog_view_compaction_summary_text() {
    let _guard = styles::test_lock();
    let mut b = test_breakdown();
    b.latest_compaction_summary =
        "We refactored the parser and fixed the tokenizer bug.".to_string();

    let mut dialog = new_context_dialog(Some(b), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(view.contains("Latest compaction summary"));
    assert!(view.contains("We refactored the parser"));
}

#[test]
fn context_dialog_compaction_summary_wrapping() {
    let _guard = styles::test_lock();
    const WIDTH: i32 = 24;
    let summary = format!(
        "Goal: ship it.\n\nDecisions:\n{}",
        "keep the line math exact ".repeat(4).trim()
    );

    let mut b = test_breakdown();
    b.latest_compaction_summary = summary.clone();
    let mut d_box = new_context_dialog(Some(b), Vec::new());
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();

    let mut lines = Vec::new();
    d.append_compaction_summary(&mut lines, WIDTH);
    assert!(lines.len() > 2);
    assert!(lines[0].is_empty());
    assert!(lines[1].contains(CONTEXT_SUMMARY_SECTION));

    let body = &lines[2..];
    assert!(body.len() > summary.matches('\n').count() + 1);

    let mut trimmed = Vec::with_capacity(body.len());
    for (i, line) in body.iter().enumerate() {
        assert!(
            lipgloss::width(line) as i32 <= WIDTH,
            "body line {i} exceeds wrap width"
        );
        trimmed.push(line.trim_end_matches(' '));
    }

    assert_eq!(&trimmed[..3], &["Goal: ship it.", "", "Decisions:"]);
    assert_eq!(summary.replace('\n', " "), trimmed.join(" "));
}

#[test]
fn context_dialog_view_no_compaction_summary_text() {
    let _guard = styles::test_lock();
    let mut dialog = new_context_dialog(Some(test_breakdown()), Vec::new());
    let _ = dialog.set_size(100, 50);
    let view = dialog.view();

    assert!(!view.contains("Latest compaction summary"));
}

#[test]
fn context_dialog_compaction_summary_keeps_row_lines() {
    let _guard = styles::test_lock();
    let render = |summary: String| -> Box<dyn crate::dialog::common::dialog::Dialog> {
        let mut b = test_breakdown_with_files();
        b.latest_compaction_summary = summary;
        let mut d = new_context_dialog(Some(b), test_live_sessions());
        let _ = d.set_size(100, 16);
        let _ = d.view();
        d
    };

    let mut without_box = render(String::new());
    let mut with_box = render("a long compaction summary ".repeat(20));

    let without_row_lines = without_box
        .as_any_mut()
        .downcast_mut::<ContextDialog>()
        .unwrap()
        .row_lines
        .clone();
    {
        let with_d = with_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap();
        assert_eq!(with_d.row_lines.len(), with_d.selectable_count());
        assert_eq!(without_row_lines, with_d.row_lines);
    }

    assert!(!with_box.view().contains("deleted.txt"));
    for _ in 0..5 {
        let _ = with_box.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    }
    assert_eq!(
        with_box
            .as_any_mut()
            .downcast_mut::<ContextDialog>()
            .unwrap()
            .selected,
        5
    );
    assert!(with_box.view().contains("deleted.txt"));
}

#[test]
fn context_dialog_plain_text_compaction_summary() {
    let mut b = test_breakdown();
    b.latest_compaction_summary = "Line one of the summary.\nLine two, kept verbatim.".to_string();

    let mut d_box = new_context_dialog(Some(b), Vec::new());
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    let text = d.render_plain_text();

    assert!(text.contains("Latest compaction summary"));
    assert!(text.contains("Line one of the summary.\nLine two, kept verbatim."));
    assert!(!text.contains("\x1b["));
}

#[test]
fn context_dialog_plain_text_no_compaction_summary() {
    let mut d_box = new_context_dialog(Some(test_breakdown()), Vec::new());
    let d = d_box.as_any_mut().downcast_mut::<ContextDialog>().unwrap();
    assert!(!d.render_plain_text().contains("Latest compaction summary"));
}
