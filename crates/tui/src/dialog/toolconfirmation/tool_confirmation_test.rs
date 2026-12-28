//! Port of `docker-agent/pkg/tui/dialog/toolconfirmation/tool_confirmation_test.go`.

use std::sync::Arc;

use ruagent_runtime::runtime::ResumeRequest;

use crate::animation::Runtime;
use crate::ansi;
use crate::core::layout::Model;
use crate::dialog::common::base::content_end_row;
use crate::dialog::common::dialog::{Dialog, OpenDialogMsg};
use crate::dialog::internal::testutil;
use crate::lipgloss;
use crate::service::{self, SessionStateReader};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, WindowSizeMsg};

use super::super::test_support::new_confirmation_event;
use super::{
    new_tool_confirmation_dialog, option_row_text, OptionSegment, RuntimeResumeMsg,
    ToolConfirmationDialog, TOOL_CONFIRM_MIN_OPTION_WIDTH,
};

fn metadata_dialog(metadata: &[(&str, &str)]) -> Box<dyn Dialog> {
    new_tool_confirmation_dialog(
        Runtime::new(),
        new_confirmation_event(metadata),
        Arc::new(service::SessionState::new(None)),
        Vec::new(),
    )
}

fn inner_dialog(dialog: &mut Box<dyn Dialog>) -> &mut ToolConfirmationDialog {
    dialog
        .as_any_mut()
        .downcast_mut::<ToolConfirmationDialog>()
        .expect("tool confirmation dialog")
}

fn locate_in_view(d: &mut ToolConfirmationDialog, needle: &str) -> Option<(i32, i32)> {
    let (dialog_row, dialog_col) = d.position();
    let view = ansi::strip(&d.view());
    for (i, line) in view.split('\n').enumerate() {
        if let Some((before, _)) = line.split_once(needle) {
            return Some((
                dialog_row + i as i32,
                dialog_col + ansi::string_width(before) as i32,
            ));
        }
    }
    None
}

fn click_cell(d: &mut ToolConfirmationDialog, y: i32, x: i32) -> Cmd {
    d.handle_mouse_click(MouseClickMsg(Mouse::at(x, y, MouseButton::Left)))
}

fn expected_option_resume(action: &str) -> Option<ResumeRequest> {
    Some(match action {
        "Y" => ResumeRequest::approve(),
        "T" => ResumeRequest::approve_tool("shell"),
        "B" => ResumeRequest::approve_balanced(),
        "A" => ResumeRequest::approve_autonomous(),
        _ => return None,
    })
}

fn assert_option_click(
    d: &mut ToolConfirmationDialog,
    seg: &OptionSegment,
    y: i32,
    x: i32,
    width: i32,
) {
    let msgs = testutil::collect_msgs(click_cell(d, y, x));
    if seg.action == "N" {
        assert!(
            testutil::has_msg::<OpenDialogMsg>(&msgs),
            "width {width}: click on {:?} must open the rejection-reason dialog",
            seg.action
        );
        return;
    }
    let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs).unwrap_or_else(|| {
        panic!(
            "width {width}: click on {:?} must dispatch a resume",
            seg.action
        )
    });
    let expected = expected_option_resume(&seg.action)
        .unwrap_or_else(|| panic!("no resume for {:?}", seg.action));
    assert_eq!(
        resume.request, expected,
        "width {width}: click on {:?} dispatched another segment's decision",
        seg.action
    );
}

#[test]
fn test_tool_confirmation_dialog_renders_metadata() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[("danger", "high"), ("reason", "policy-x")]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(view.contains("Metadata"));
    assert!(view.contains("danger: high"));
    assert!(view.contains("reason: policy-x"));
}

#[test]
fn test_tool_confirmation_dialog_no_metadata_section_when_empty() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(!view.contains("Metadata"));
}

#[test]
fn test_tool_confirmation_dialog_metadata_keys_sorted() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[("zebra", "1"), ("apple", "2"), ("mango", "3")]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    let apple = view.find("apple:").expect("apple key rendered");
    let mango = view.find("mango:").expect("mango key rendered");
    let zebra = view.find("zebra:").expect("zebra key rendered");
    assert!(apple < mango, "keys must render in sorted order");
    assert!(mango < zebra, "keys must render in sorted order");
}

#[test]
fn test_tool_confirmation_dialog_renders_safety_warning() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[
        ("blast_radius", "high"),
        ("category", "fs-delete"),
        (
            "reason",
            "Command matches destructive operation: rm -rf <path>",
        ),
    ]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(
        view.contains("Destructive command"),
        "warning block must name what it's warning about"
    );
    assert!(
        view.contains("high blast radius"),
        "warning block must name the severity in prose"
    );
    assert!(
        view.contains("Command matches destructive operation: rm -rf <path>"),
        "the matched-pattern reason must surface as supporting context"
    );
    assert!(
        !view.contains("blast_radius:"),
        "raw blast_radius key must not appear; the warning block replaces it"
    );
    assert!(
        !view.contains("category: fs-delete"),
        "raw category key must not appear when blast_radius is in play"
    );
    assert!(
        !view.contains("Metadata"),
        "the plain Metadata section must not render when only convention keys are present"
    );
}

#[test]
fn test_tool_confirmation_dialog_safety_label_never_renders_raw() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[
        ("safety_label", "destructive"),
        ("blast_radius", "high"),
        (
            "reason",
            "Command matches destructive operation: rm -rf <path>",
        ),
    ]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(view.contains("Destructive command"));
    assert!(
        !view.contains("safety_label:"),
        "programmatic classifier state must not render as a raw pair"
    );
}

#[test]
fn test_tool_confirmation_dialog_unknown_radius_is_not_destructive() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[
        ("safety_label", "unknown"),
        ("blast_radius", "unknown"),
        (
            "reason",
            "Shell command is not positively recognised by the safety classifier.",
        ),
    ]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(view.contains("Unrecognised command"));
    assert!(!view.contains("Destructive command"));
}

#[test]
fn test_tool_confirmation_dialog_renders_safety_warning_plus_extra_metadata() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[
        ("blast_radius", "medium"),
        ("reason", "rm without recursion flag"),
        ("team_policy", "review-required"),
        ("ticket", "SEC-1234"),
    ]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(
        view.contains("medium blast radius"),
        "warning block consumes blast_radius"
    );
    assert!(
        view.contains("rm without recursion flag"),
        "warning block consumes reason"
    );
    assert!(
        view.contains("team_policy: review-required"),
        "non-convention keys still render as plain pairs"
    );
    assert!(view.contains("ticket: SEC-1234"));
}

#[test]
fn test_tool_confirmation_dialog_reason_outside_safety_verdict_renders_plain() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[("reason", "policy-x")]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(view.contains("Metadata"));
    assert!(
        view.contains("reason: policy-x"),
        "without blast_radius, reason is just a regular metadata key"
    );
    assert!(
        !view.contains("Destructive command"),
        "no warning block without a blast_radius classification"
    );
}

#[test]
fn test_tool_confirmation_dialog_embedded_session_state() {
    let _g = styles::test_lock();
    let state = Arc::new(service::EmbeddedSessionState::default());
    let mut dialog = new_tool_confirmation_dialog(
        Runtime::new(),
        new_confirmation_event(&[]),
        state.clone(),
        Vec::new(),
    );
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let view = ansi::strip(&dialog.view());
    assert!(view.contains("shell"));
    assert!(view.contains("Do you want to allow this tool call?"));

    assert!(!state.yolo_mode());
    let cmd = dialog.update(tea::msg(KeyPressMsg::rune('a')));
    assert!(!cmd.is_none());
    assert!(
        state.yolo_mode(),
        "approving all tools must flip the embedder's session-wide approval"
    );
}

#[test]
fn test_tool_confirmation_dialog_click_on_y_fires_at_every_width() {
    let _g = styles::test_lock();
    for width in 60..=130 {
        let mut dialog = metadata_dialog(&[]);
        let _ = dialog.update(tea::msg(WindowSizeMsg { width, height: 30 }));
        let d = inner_dialog(&mut dialog);
        let (y, x) = locate_in_view(d, "Y yes").unwrap_or_else(|| {
            panic!("width {width}: 'Y yes' must be visible on some options row")
        });
        let msgs = testutil::collect_msgs(click_cell(d, y, x));
        let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs)
            .unwrap_or_else(|| panic!("width {width}: click on 'Y' at col {x} must fire"));
        assert_eq!(
            resume.request,
            ResumeRequest::approve(),
            "width {width}: 'Y' must approve the single call"
        );
    }
}

#[test]
fn test_tool_confirmation_dialog_wrapped_layout_clicks_dispatch() {
    let _g = styles::test_lock();
    let state = Arc::new(service::EmbeddedSessionState::default());
    let mut dialog = new_tool_confirmation_dialog(
        Runtime::new(),
        new_confirmation_event(&[]),
        state.clone(),
        Vec::new(),
    );
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 80,
        height: 30,
    }));
    let d = inner_dialog(&mut dialog);

    let (_, content_width) = d.dialog_dimensions();
    let rows = d.option_rows(content_width);
    assert!(rows.len() > 1, "width 80 must wrap the options block");
    for row in &rows {
        assert!(
            ansi::string_width(&option_row_text(row)) <= content_width as usize,
            "rows must break at segment separators, never overflow"
        );
    }
    assert_eq!(
        rows.len(),
        lipgloss::height(&d.render_options(content_width)),
        "each laid-out row must render as exactly one line"
    );

    let (b_y, b_x) = locate_in_view(d, "B balanced").expect("the Balanced segment must be visible");
    let (a_y, a_x) =
        locate_in_view(d, "A all tools").expect("the all-tools segment must be visible");
    assert_ne!(
        b_y, a_y,
        "the wrapped layout must spread segments across rows"
    );

    let msgs = testutil::collect_msgs(click_cell(d, b_y, b_x));
    let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs)
        .expect("click on 'B balanced' must dispatch a resume");
    assert_eq!(resume.request, ResumeRequest::approve_balanced());

    assert!(!state.yolo_mode());
    let msgs = testutil::collect_msgs(click_cell(d, a_y, a_x));
    let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs)
        .expect("click on 'A all tools' on the wrapped row must dispatch a resume");
    assert_eq!(resume.request, ResumeRequest::approve_autonomous());
    assert!(
        state.yolo_mode(),
        "the all-tools click must flip the session-wide approval"
    );
}

#[test]
fn test_tool_confirmation_dialog_middle_row_click_in_narrow_split_pane() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 45,
        height: 30,
    }));
    let d = inner_dialog(&mut dialog);

    let (_, content_width) = d.dialog_dimensions();
    let rows = d.option_rows(content_width);
    assert!(
        rows.len() >= 3,
        "width 45 must lay the options out on at least three rows"
    );
    let middle = &rows[1];
    assert_eq!(
        middle[0].action, "T",
        "the always-allow segment must sit on a middle row"
    );

    let (t_y, t_x) =
        locate_in_view(d, &option_row_text(middle)).expect("the middle row must be visible");
    let msgs = testutil::collect_msgs(click_cell(d, t_y, t_x));
    let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs)
        .expect("click on the middle row's action key must dispatch a resume");
    assert_eq!(
        resume.request,
        ResumeRequest::approve_tool("shell"),
        "the middle-row click must grant this tool, not a neighbouring row's decision"
    );
}

#[test]
fn test_tool_confirmation_dialog_tiny_widths_keep_rows_aligned_and_clickable() {
    let _g = styles::test_lock();
    for width in 0..60 {
        let mut dialog = metadata_dialog(&[]);
        let _ = dialog.update(tea::msg(WindowSizeMsg { width, height: 30 }));
        let d = inner_dialog(&mut dialog);

        let (_, content_width) = d.dialog_dimensions();
        assert!(
            content_width >= TOOL_CONFIRM_MIN_OPTION_WIDTH,
            "width {width}: the layout width must clamp to fit a minimal segment"
        );
        let rows = d.option_rows(content_width);
        assert!(
            !rows.is_empty(),
            "width {width}: the options must always lay out"
        );
        for row in &rows {
            assert!(
                ansi::string_width(&option_row_text(row)) <= content_width as usize,
                "width {width}: no row may exceed the clamped layout width"
            );
        }
        assert_eq!(
            rows.len(),
            lipgloss::height(&d.render_options(content_width)),
            "width {width}: each logical row must render as exactly one physical line"
        );

        let (dialog_row, dialog_col) = d.position();
        let view = d.view();
        let dialog_height = lipgloss::height(&view) as i32;
        let rendered_lines: Vec<String> =
            ansi::strip(&view).split('\n').map(str::to_string).collect();
        let end_y = content_end_row(dialog_row, dialog_height);
        for (i, row) in rows.iter().enumerate() {
            let y = end_y - (rows.len() as i32 - 1) + i as i32;
            let line = &rendered_lines[(y - dialog_row) as usize];
            let row_text = option_row_text(row);
            let byte_start = line.find(&row_text).unwrap_or_else(|| {
                panic!(
                    "width {width}: row {i} must render whole on the physical line the hit-map expects"
                )
            });
            let x = dialog_col + ansi::string_width(&line[..byte_start]) as i32;

            for seg in row {
                assert_option_click(d, seg, y, x + seg.start_x, width as i32);
                assert_option_click(d, seg, y, x + seg.end_x - 1, width as i32);
            }
            let last = row.last().expect("non-empty row");
            assert!(
                click_cell(d, y, x - 1).is_none(),
                "width {width}: the cell before row {i} must be dead"
            );
            assert!(
                click_cell(d, y, x + last.end_x).is_none(),
                "width {width}: the cell after row {i} must be dead"
            );
            for seg in row.iter().skip(1) {
                assert!(
                    click_cell(d, y, x + seg.start_x - 1).is_none(),
                    "width {width}: the separator gap on row {i} must be dead"
                );
            }
        }
    }
}

#[test]
fn test_tool_confirmation_dialog_oversize_segment_truncates_label() {
    let _g = styles::test_lock();
    let long_word = format!("very-long-binary-name-{}", "x".repeat(100));
    let mut event = new_confirmation_event(&[]);
    event.tool_call.function.arguments = format!("{{\"cmd\":\"{long_word} --flag\"}}");

    let mut dialog = new_tool_confirmation_dialog(
        Runtime::new(),
        event,
        Arc::new(service::SessionState::new(None)),
        Vec::new(),
    );
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 80,
        height: 30,
    }));
    let d = inner_dialog(&mut dialog);

    let want_pattern = format!("shell:cmd={long_word}*");
    assert_eq!(d.permission_pattern, want_pattern);

    let (_, content_width) = d.dialog_dimensions();
    let rows = d.option_rows(content_width);
    for row in &rows {
        assert!(
            ansi::string_width(&option_row_text(row)) <= content_width as usize,
            "the oversize label must truncate so no row exceeds the content width"
        );
    }
    assert_eq!(
        rows.len(),
        lipgloss::height(&d.render_options(content_width)),
        "each laid-out row must render as exactly one line"
    );
    assert!(
        ansi::strip(&d.render_options(content_width)).contains("…"),
        "the truncated label must show an ellipsis"
    );

    let (t_y, t_x) = locate_in_view(d, "T always allow")
        .expect("the truncated segment must keep its key and label prefix visible");
    let msgs = testutil::collect_msgs(click_cell(d, t_y, t_x));
    let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs)
        .expect("click on the truncated segment must dispatch a resume");
    assert_eq!(
        resume.request,
        ResumeRequest::approve_tool(want_pattern),
        "the granted pattern must be the full untruncated pattern"
    );
}

#[test]
fn test_tool_confirmation_dialog_gap_clicks_are_dead_zones() {
    let _g = styles::test_lock();
    let mut dialog = metadata_dialog(&[]);
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 120,
        height: 30,
    }));
    let d = inner_dialog(&mut dialog);

    let (_, content_width) = d.dialog_dimensions();
    assert_eq!(
        d.option_rows(content_width).len(),
        1,
        "width 120 keeps all segments on one row"
    );

    let (n_y, n_x) = locate_in_view(d, "N no").expect("N no visible");
    assert!(!click_cell(d, n_y, n_x).is_none(), "click on 'N' must fire");
    assert!(
        !click_cell(d, n_y, n_x + 3).is_none(),
        "click on N's label must fire"
    );
    assert!(
        click_cell(d, n_y, n_x - 1).is_none(),
        "gap click must be a dead zone"
    );
    assert!(
        click_cell(d, n_y, n_x - 2).is_none(),
        "gap click must be a dead zone"
    );

    let (a_y, a_x) = locate_in_view(d, "A all tools").expect("A all tools visible");
    assert_eq!(
        n_y, a_y,
        "single-line layout keeps every segment on one row"
    );
    assert!(!click_cell(d, a_y, a_x).is_none(), "click on 'A' must fire");
    let label_width = ansi::string_width("A all tools") as i32;
    assert!(
        !click_cell(d, a_y, a_x + label_width - 1).is_none(),
        "click on the last label cell must fire"
    );
    assert!(
        click_cell(d, a_y, a_x + label_width).is_none(),
        "click past the line must be a no-op"
    );
}

#[test]
fn test_tool_confirmation_dialog_balanced_clears_yolo_mode() {
    let _g = styles::test_lock();
    let state = Arc::new(service::EmbeddedSessionState::default());
    state.set_yolo_mode(true);
    let mut dialog = new_tool_confirmation_dialog(
        Runtime::new(),
        new_confirmation_event(&[]),
        state.clone(),
        Vec::new(),
    );
    let _ = dialog.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));

    let cmd = dialog.update(tea::msg(KeyPressMsg::rune('b')));
    assert!(!cmd.is_none());
    assert!(
        !state.yolo_mode(),
        "choosing Balanced must drop the session-wide yolo flag"
    );

    let msgs = testutil::collect_msgs(cmd);
    let resume = testutil::find_msg::<RuntimeResumeMsg>(&msgs)
        .expect("Balanced must dispatch a resume request");
    assert_eq!(resume.request, ResumeRequest::approve_balanced());
}
