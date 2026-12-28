//! Port of `base_test.go`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::animation::Runtime;
use crate::ansi;
use crate::components::spinner::{Mode, Spinner};
use crate::components::toolcommon::{icon, new_base_with_collapsed, with_running_time, Renderer};
use crate::core::layout::Model;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::styles;
use crate::types::{Message, ToolStatus};

/// `TestBaseRunningTimeFooter`.
#[test]
fn test_base_running_time_footer() {
    let started = SystemTime::now() - Duration::from_millis(5100);
    let msg = Arc::new(Mutex::new(Message {
        tool_status: ToolStatus::Running,
        started_at: Some(started),
        ..Message::default()
    }));
    let render: Renderer = Arc::new(
        |_msg: &Message,
         _s: &mut Spinner,
         _state: &dyn SessionStateReader,
         _width: isize,
         _height: isize| "tool header\ntool output".to_string(),
    );
    let mut base = new_base_with_collapsed(
        Runtime::new_snapshot_runtime(Duration::ZERO),
        Arc::clone(&msg),
        Arc::new(StaticSessionState::default()),
        Arc::clone(&render),
        Arc::clone(&render),
    );

    // Go loops over [base.View, base.ExpandedView, base.CollapsedView];
    // each view mutates the base, so the calls are spelled out.
    let got = base.view();
    assert_eq!("tool header\ntool output\n  Running for 5s", ansi::strip(&got));
    let got = base.expanded_view();
    assert_eq!("tool header\ntool output\n  Running for 5s", ansi::strip(&got));
    let got = base.collapsed_view();
    assert_eq!("tool header\ntool output\n  Running for 5s", ansi::strip(&got));

    // Go reassigns the `started` variable the message points at; the
    // shared `Arc<Mutex<Message>>` needs an explicit reassignment.
    {
        let mut m = msg.lock().unwrap();
        m.started_at = Some(SystemTime::now() - Duration::from_millis(90100));
    }
    assert!(ansi::strip(&base.view()).contains("Running for 1m30s"));

    msg.lock().unwrap().set_tool_status(ToolStatus::Completed);
    assert_eq!(
        "tool header\ntool output\n  Completed in 1m30s",
        ansi::strip(&base.view())
    );
    msg.lock().unwrap().set_tool_status(ToolStatus::Error);
    assert!(ansi::strip(&base.collapsed_view()).contains("Failed after 1m30s"));
    {
        let mut m = msg.lock().unwrap();
        m.tool_status = ToolStatus::Running;
        m.hide_tool_progress = true;
    }
    assert_eq!("tool header\ntool output", base.view());
}

/// `TestHiddenToolProgressUsesNeutralIcon`.
#[test]
fn test_hidden_tool_progress_uses_neutral_icon() {
    let _g = styles::test_lock();
    for status in [ToolStatus::Pending, ToolStatus::Running] {
        let msg = Message {
            tool_status: status,
            hide_tool_progress: true,
            ..Message::default()
        };
        let mut s = Spinner::new(
            Runtime::new_snapshot_runtime(Duration::ZERO),
            Mode::SpinnerOnly,
            styles::current().spinner_dots_accent_style.clone(),
        );
        let got = icon(&msg, &mut s);
        let want = styles::current()
            .tool_message_style
            .clone()
            .margin_left(2)
            .render("●");
        assert_eq!(want, got);
        assert_eq!("  ●", ansi::strip(&got));
    }
}

/// `TestWithRunningTime`.
#[test]
fn test_with_running_time() {
    let started = SystemTime::now();
    for status in [
        ToolStatus::Pending,
        ToolStatus::Confirmation,
        ToolStatus::Completed,
        ToolStatus::Error,
    ] {
        let msg = Message {
            tool_status: status,
            started_at: Some(started),
            ..Message::default()
        };
        assert_eq!("tool", with_running_time("tool", &msg, 80));
    }
    let mut msg = Message {
        tool_status: ToolStatus::Running,
        ..Message::default()
    };
    assert_eq!("tool", with_running_time("tool", &msg, 80));
    msg.started_at = Some(started);
    assert!(with_running_time("", &msg, 80).is_empty());
    assert!(ansi::strip(&with_running_time("tool", &msg, 80)).contains("Running for 0s"));

    let future = SystemTime::now() + Duration::from_secs(60);
    msg.started_at = Some(future);
    assert!(ansi::strip(&with_running_time("tool", &msg, 80)).contains("Running for 0s"));
    for width in [1isize, 5, 10] {
        for line in with_running_time("x", &msg, width).split('\n') {
            assert!(ansi::string_width(line) <= width as usize);
        }
    }
}