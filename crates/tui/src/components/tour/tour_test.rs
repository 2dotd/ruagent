//! Port of `docker-agent/pkg/tui/components/tour/tour_test.go`.

use ruagent_runtime::runtime::{ResumeRequest, ResumeType};

use crate::components::messages::ToolCallResponseEvent;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::toolconfirmation::RuntimeResumeMsg;
use crate::dialog::{new_command_palette_dialog, new_help_dialog};
use crate::lipgloss;
use crate::messages::{OpenModelPickerMsg, SendMsg, TourFinishedMsg};
use crate::styles;
use crate::tea::{self, Cmd, Msg};

use super::*;

/// Runs a command and returns the message it produces, or None (Go
/// `runCmd`).
fn run_cmd(cmd: Cmd) -> Option<Msg> {
    if cmd.is_none() {
        return None;
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(cmd.run())
}

fn started_tour() -> Model {
    let mut m = new();
    m.set_size(120, 40, 30);
    m.start();
    m
}

#[test]
fn test_new_inactive() {
    let _g = styles::test_lock();
    let mut m = new();

    assert!(!m.is_active());
    assert!(m.layer().is_none());
    assert!(m
        .observe(&tea::msg(SendMsg {
            content: "hello".into(),
            ..Default::default()
        }))
        .is_none());
}

#[test]
fn test_nil_model_safe() {
    let _g = styles::test_lock();
    // Go's nil *Model receiver has no Rust counterpart; the zero value is
    // inactive and must be equally safe.
    let mut m = Model::default();

    assert!(!m.is_active());
    assert!(m
        .observe(&tea::msg(SendMsg {
            content: "hello".into(),
            ..Default::default()
        }))
        .is_none());
    assert!(m.quit().is_none());
}

#[test]
fn test_start_shows_first_step() {
    let _g = styles::test_lock();
    let m = started_tour();

    assert!(m.is_active());
    assert!(m.layer().is_some());
    assert_eq!(m.idx, 0);
    assert!(m.view().contains("Talk to your agent"));
}

#[test]
fn test_observe_send_message_completes_first_step() {
    let _g = styles::test_lock();
    let mut m = started_tour();

    let cmd = m.observe(&tea::msg(SendMsg {
        content: "hello there".into(),
        ..Default::default()
    }));

    assert!(!cmd.is_none(), "sending a message should complete step 1");
    assert!(m.celebrating);
    assert!(m.view().contains("Message away"));

    // The celebration tick advances to the next step.
    let cmd = m.observe(&tea::msg(AdvanceMsg { step: 0 }));
    assert!(cmd.is_none());
    assert_eq!(m.idx, 1);
    assert!(!m.celebrating);
}

#[test]
fn test_observe_slash_command_does_not_complete_first_step() {
    let _g = styles::test_lock();
    let mut m = started_tour();

    assert!(m
        .observe(&tea::msg(SendMsg {
            content: "/model".into(),
            ..Default::default()
        }))
        .is_none());
    assert!(m
        .observe(&tea::msg(SendMsg {
            content: "   ".into(),
            ..Default::default()
        }))
        .is_none());
    assert_eq!(m.idx, 0);
}

#[test]
fn test_observe_stale_advance_ignored() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    assert!(!m
        .observe(&tea::msg(SendMsg {
            content: "hi".into(),
            ..Default::default()
        }))
        .is_none());
    assert!(m.advance().is_none()); // manual jump past the celebration
    assert_eq!(m.idx, 1);

    // The celebration tick from step 0 arrives late: it must not advance.
    assert!(m.observe(&tea::msg(AdvanceMsg { step: 0 })).is_none());
    assert_eq!(m.idx, 1);
}

#[test]
fn test_observe_tool_step_checks() {
    let _g = styles::test_lock();
    // Raw legacy verb: normalization must keep old senders working. In Rust
    // `ResumeRequest::kind` is already a typed, normalized `ResumeType`, so
    // the legacy string is normalized through `ResumeType::parse`.
    let legacy_session = ResumeType::parse("approve-session").expect("legacy verb normalizes");
    let approvals: Vec<(&str, Msg)> = vec![
        (
            "approve",
            tea::msg(RuntimeResumeMsg {
                request: ResumeRequest::approve(),
            }),
        ),
        (
            "approve-tool",
            tea::msg(RuntimeResumeMsg {
                request: ResumeRequest::approve_tool("shell:cmd=ls*"),
            }),
        ),
        (
            "approve-session",
            tea::msg(RuntimeResumeMsg {
                request: ResumeRequest {
                    kind: legacy_session,
                    reason: String::new(),
                    tool_name: String::new(),
                },
            }),
        ),
        (
            "approve-balanced",
            tea::msg(RuntimeResumeMsg {
                request: ResumeRequest::approve_balanced(),
            }),
        ),
    ];
    for (name, msg) in &approvals {
        let mut m = started_tour();
        m.idx = 1;

        assert!(
            !m.observe(msg).is_none(),
            "{name} should complete the tool step"
        );
        assert!(m.celebrating);
    }

    let non_approvals: Vec<(&str, Msg)> = vec![
        (
            "rejection",
            tea::msg(RuntimeResumeMsg {
                request: ResumeRequest::reject("not now"),
            }),
        ),
        ("auto-run tool", tea::msg(ToolCallResponseEvent::default())),
    ];
    for (name, msg) in &non_approvals {
        let mut m = started_tour();
        m.idx = 1;

        assert!(
            m.observe(msg).is_none(),
            "{name} must not complete the tool step"
        );
        assert!(!m.celebrating);
    }
}

#[test]
fn test_observe_palette_step() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    m.idx = 2;

    let help = tea::msg(OpenDialogMsg {
        model: new_help_dialog(Vec::new()),
        originating_event: None,
    });
    assert!(
        m.observe(&help).is_none(),
        "other dialogs must not complete the palette step"
    );

    let palette = tea::msg(OpenDialogMsg {
        model: new_command_palette_dialog(Vec::new()),
        originating_event: None,
    });
    assert!(!m.observe(&palette).is_none());
    assert!(m.celebrating);
}

#[test]
fn test_observe_slash_step() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    m.idx = 3;

    let cmd = m.observe(&tea::msg(OpenModelPickerMsg));
    assert!(!cmd.is_none());
    assert!(m.celebrating);
}

#[test]
fn test_advance_skips_steps() {
    let _g = styles::test_lock();
    let mut m = started_tour();

    for i in 1..m.steps.len() {
        assert!(m.advance().is_none());
        assert_eq!(m.idx, i);
    }

    // Advancing past the last step finishes the tour as completed.
    let msg = run_cmd(m.advance()).expect("finish command");
    assert_eq!(
        msg.downcast_ref::<TourFinishedMsg>(),
        Some(&TourFinishedMsg { completed: true })
    );
    assert!(!m.is_active());
}

#[test]
fn test_quit_reports_not_completed() {
    let _g = styles::test_lock();
    let mut m = started_tour();

    let msg = run_cmd(m.quit()).expect("quit command");

    assert_eq!(
        msg.downcast_ref::<TourFinishedMsg>(),
        Some(&TourFinishedMsg { completed: false })
    );
    assert!(!m.is_active());
    assert!(m.quit().is_none(), "quitting an inactive tour is a no-op");
}

#[test]
fn test_layer_requires_room() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    m.set_size(10, 5, 3);

    assert!(m.layer().is_none(), "no card on tiny terminals");

    m.set_size(80, 24, 18);
    assert!(m.layer().is_some());
}

#[test]
fn test_layer_anchors_bottom_right_of_content() {
    let _g = styles::test_lock();
    let m = started_tour();

    let layer = m.layer().expect("layer");
    let height = lipgloss::height(&layer.content) as i32;
    let width = lipgloss::width(&layer.content) as i32;
    assert_eq!(
        layer.y + height,
        30,
        "card bottom sits on the content area's last row"
    );
    assert_eq!(layer.x + width, 119, "card hugs the right edge");
}

#[test]
fn test_view_read_step_shows_continue_hint() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    m.idx = 4; // "Agents are just YAML" is a read step

    let view = m.view();
    assert!(view.contains("continue"));
    assert!(view.contains("docker agent new"));
}

#[test]
fn test_view_last_step_shows_finish_hint() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    m.idx = m.steps.len() - 1;

    assert!(m.on_last_step());
    assert!(m.view().contains("finish"));
}

#[test]
fn test_progress_label() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    assert_eq!(m.progress_label(), "◉○○○○○");

    assert!(!m
        .observe(&tea::msg(SendMsg {
            content: "hi".into(),
            ..Default::default()
        }))
        .is_none());
    assert_eq!(
        m.progress_label(),
        "●○○○○○",
        "celebrating step counts as done"
    );

    assert!(m.advance().is_none());
    assert_eq!(m.progress_label(), "●◉○○○○");
}

#[test]
fn test_restart_resets_progress() {
    let _g = styles::test_lock();
    let mut m = started_tour();
    m.idx = 3;
    m.celebrating = true;

    m.start();

    assert_eq!(m.idx, 0);
    assert!(!m.celebrating);
    assert!(m.is_active());
}
