//! Port of `docker-agent/pkg/tui/dialog/toolconfirmation/scrollbar_test.go`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_core::tools::{Tool, ToolCall};

use crate::animation::{Runtime, Scheduler, TickMsg};
use crate::ansi;
use crate::components::toolconfirm;
use crate::core::layout::Model;
use crate::dialog::common::base::style_with_width;
use crate::dialog::common::dialog::Dialog;
use crate::dialog::internal::testutil;
use crate::lipgloss;
use crate::service;
use crate::styles;
use crate::tea::{
    self, Cmd, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseMotionMsg, Msg, WindowSizeMsg, KEY_UP,
};

use super::{
    new_tool_confirmation_dialog_inner, ConfirmationSessionState, ToolCallConfirmationEvent,
    ToolConfirmationDialog,
};

struct ScrollbarClock {
    now: Mutex<SystemTime>,
}

impl ScrollbarClock {
    fn new(t: SystemTime) -> Self {
        Self { now: Mutex::new(t) }
    }
}

impl Scheduler for ScrollbarClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(
        &self,
        delay: Duration,
        create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    ) -> Cmd {
        let now = {
            let mut guard = self.now.lock().unwrap();
            *guard += delay;
            *guard
        };
        Cmd::from_fn(move || Some(create_msg(now)))
    }
}

fn overflowing_confirmation(
    ar: Arc<Runtime>,
    width: usize,
    height: usize,
) -> ToolConfirmationDialog {
    let args: Vec<String> = (0..40).map(|i| format!("\"key_{i:02}\": {i}")).collect();
    let event = ToolCallConfirmationEvent {
        tool_call: ToolCall::function("x", "write", format!("{{{}}}", args.join(","))),
        tool_definition: Tool {
            name: "write".to_string(),
            ..Default::default()
        },
        metadata: BTreeMap::new(),
    };
    let state: Arc<dyn ConfirmationSessionState> =
        Arc::new(service::EmbeddedSessionState::default());
    let mut d = new_tool_confirmation_dialog_inner(ar, event, state, Vec::new());
    let _ = d.init();
    let _ = d.update(tea::msg(WindowSizeMsg { width, height }));
    d
}

fn drain_ticks(clock: &Arc<Runtime>, d: &mut ToolConfirmationDialog) {
    let mut cmd = clock.ensure_running();
    for _ in 0..200 {
        if cmd.is_none() {
            break;
        }
        let msg = testutil::run_cmd(cmd).expect("tick msg");
        let tick = msg.downcast::<TickMsg>().expect("tick msg type");
        let (accepted, ok) = clock.accept(*tick);
        assert!(ok);
        let _ = d.update(tea::msg(accepted));
        cmd = clock.continue_();
    }
    assert!(!clock.has_active(), "the dialog's ticks must expire");
}

#[test]
fn test_confirmation_scrollbar_hit_test_follows_wrapped_title() {
    let _g = styles::test_lock();
    let mut wrapped = 0;
    for width in 4..=40 {
        let mut d = overflowing_confirmation(Runtime::new(), width, 60);
        let (_, content_width) = d.dialog_dimensions();
        let title = style_with_width(styles::current().dialog_title_style.clone(), content_width)
            .render(toolconfirm::TITLE);
        if lipgloss::height(&title) > 1 {
            wrapped += 1;
        }
        let needs_scrollbar = d.scrollbar().expect("scrollbar view").needs_scrollbar();
        if !needs_scrollbar {
            continue;
        }
        let (row, _) = d.position();
        let view = d.view();
        let stripped = ansi::strip(&view);
        let lines: Vec<&str> = stripped.split('\n').collect();
        let separator_token = "─".repeat(content_width as usize);
        let mut separator: i32 = -1;
        for (i, line) in lines[1..].iter().enumerate() {
            let index = (i + 1) as i32;
            if line.contains(&separator_token) {
                separator = index;
                break;
            }
        }
        assert!(separator > 0, "width {width}: separator must render");
        let (visible_height, x) = {
            let sv = d.scrollbar().expect("scrollbar view");
            (sv.visible_height(), sv.scrollbar_x())
        };
        let first = row + separator + 2;
        let last = first + visible_height as i32 - 1;
        assert!(
            !d.scroll_view.is_mouse_on_scrollbar(x, first - 1),
            "width {width}: blank row above the arguments"
        );
        assert!(
            d.scroll_view.is_mouse_on_scrollbar(x, first),
            "width {width}: first argument row"
        );
        assert!(
            d.scroll_view.is_mouse_on_scrollbar(x, last),
            "width {width}: last argument row"
        );
        assert!(
            !d.scroll_view.is_mouse_on_scrollbar(x, last + 1),
            "width {width}: row below the arguments"
        );
    }
    assert!(wrapped > 0, "the sweep must cover a wrapped title");
}

#[test]
fn test_confirmation_owns_scrollbar_ticks_hover_and_teardown() {
    let _g = styles::test_lock();
    let clock = Runtime::with_scheduler(Arc::new(ScrollbarClock::new(
        UNIX_EPOCH + Duration::from_secs(1),
    )));
    let mut d = overflowing_confirmation(Arc::clone(&clock), 80, 40);
    assert!(
        d.scrollbar().expect("scrollbar view").needs_scrollbar(),
        "the fixture must overflow"
    );

    let _ = d.view();
    let before = d.scrollbar().expect("scrollbar view").scroll_offset();
    let _ = d.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
    let after = d.scrollbar().expect("scrollbar view").scroll_offset();
    assert!(after < before, "the arguments open scrolled to their end");
    assert!(
        clock.has_active(),
        "keyboard scrolling reveals the scrollbar"
    );
    drain_ticks(&clock, &mut d);

    let x = d.scrollbar().expect("scrollbar view").scrollbar_x();
    let mut y = -1;
    for row in 0..40 {
        if d.scroll_view.is_mouse_on_scrollbar(x, row) {
            y = row;
            break;
        }
    }
    assert_ne!(y, -1);
    let cmd = d.update(tea::msg(MouseMotionMsg(Mouse::at(x, y, MouseButton::None))));
    assert!(!cmd.is_none(), "hover starts the fade-in");
    let _ = d.update(tea::msg(MouseMotionMsg(Mouse::at(0, 0, MouseButton::None))));
    drain_ticks(&clock, &mut d);

    let _ = d.update(tea::msg(MouseMotionMsg(Mouse::at(x, y, MouseButton::None))));
    assert!(clock.has_active());
    d.stop_animation();
    assert!(
        !clock.has_active(),
        "teardown releases the scrollbar subscription"
    );
}
