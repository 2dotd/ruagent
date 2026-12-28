//! Port of `docker-agent/pkg/tui/dialog/toolconfirmation/transitions_test.go`.

use std::sync::{Arc, Mutex};

use ruagent_runtime::runtime::ResumeRequest;

use crate::animation::Runtime;
use crate::core::layout::Model;
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::common::multi_choice::MultiChoiceResult;
use crate::dialog::internal::testutil;
use crate::messages::WheelCoalescedMsg;
use crate::service::{self, SessionStateReader};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, Msg, QuitMsg, KEY_DOWN,
    KEY_ENTER, KEY_ESCAPE, KEY_PGDOWN, KEY_PGUP, KEY_UP,
};

use super::super::scroll_view::ScrollableMessages;
use super::super::test_support::{new_confirmation_event, TrackedSessionState};
use super::super::tool_rejection_reason::handle_tool_rejection_result;
use super::{new_tool_confirmation_dialog, new_tool_confirmation_dialog_inner, RuntimeResumeMsg};

#[test]
fn test_approval_sequence_and_session_timing() {
    let _g = styles::test_lock();
    let cases: Vec<(&str, ResumeRequest, Option<Vec<bool>>)> = vec![
        ("Y", ResumeRequest::approve(), None),
        ("T", ResumeRequest::approve_tool("shell:cmd=ls*"), None),
        ("B", ResumeRequest::approve_balanced(), Some(vec![false])),
        ("A", ResumeRequest::approve_autonomous(), Some(vec![true])),
    ];
    for (key, request, changes) in cases {
        let upper = key.chars().next().unwrap();
        let lower = upper.to_ascii_lowercase();
        for ch in [upper, lower] {
            for initial_yolo in [false, true] {
                let state = Arc::new(TrackedSessionState::new());
                state.inner.set_yolo_mode(initial_yolo);
                let mut event = new_confirmation_event(&[]);
                event.tool_call.function.arguments = "{\"cmd\":\"ls -la /tmp\"}".to_string();
                let mut d =
                    new_tool_confirmation_dialog(Runtime::new(), event, state.clone(), Vec::new());
                assert!(
                    state.changes().is_empty(),
                    "no session changes before the decision"
                );

                let cmd = d.update(tea::msg(KeyPressMsg::rune(ch)));
                let expected_changes = changes.clone().unwrap_or_default();
                assert_eq!(
                    state.changes(),
                    expected_changes,
                    "session changes happen in Update, before commands run"
                );
                let want_yolo = changes.as_ref().map(|c| c[0]).unwrap_or(initial_yolo);
                assert_eq!(state.yolo_mode(), want_yolo);

                let steps = testutil::sequence_commands(cmd);
                assert_eq!(steps.len(), 2);
                let mut steps = steps.into_iter();
                let close = testutil::run_cmd(steps.next().unwrap())
                    .expect("close dialog msg")
                    .downcast::<CloseDialogMsg>()
                    .unwrap();
                assert_eq!(*close, CloseDialogMsg::default());
                let resume = testutil::run_cmd(steps.next().unwrap())
                    .expect("resume msg")
                    .downcast::<RuntimeResumeMsg>()
                    .unwrap();
                assert_eq!(resume.request, request);
                assert_eq!(
                    state.changes(),
                    expected_changes,
                    "commands must not repeat session mutations"
                );
            }
        }
    }
}

#[test]
fn test_rejection_result() {
    let _g = styles::test_lock();
    let cases: Vec<(&str, MultiChoiceResult, Option<RuntimeResumeMsg>)> = vec![
        (
            "cancel wins",
            MultiChoiceResult {
                is_cancelled: true,
                is_skipped: true,
                value: "ignored".into(),
                ..Default::default()
            },
            None,
        ),
        (
            "skip drops reason",
            MultiChoiceResult {
                is_skipped: true,
                value: "ignored".into(),
                ..Default::default()
            },
            Some(RuntimeResumeMsg {
                request: ResumeRequest::reject(""),
            }),
        ),
        (
            "value unchanged",
            MultiChoiceResult {
                value: "  unchanged  ".into(),
                ..Default::default()
            },
            Some(RuntimeResumeMsg {
                request: ResumeRequest::reject("  unchanged  "),
            }),
        ),
    ];
    for (name, result, want) in cases {
        assert_eq!(handle_tool_rejection_result(result), want, "{name}");
    }
}

struct RecordingScrollView {
    updates: Arc<Mutex<Vec<String>>>,
    next: Option<Box<dyn ScrollableMessages>>,
}

impl ScrollableMessages for RecordingScrollView {
    fn init(&mut self) -> Cmd {
        Cmd::msg("scroll init".to_string())
    }

    fn update(&mut self, msg: Msg) -> (Option<Box<dyn ScrollableMessages>>, Cmd) {
        self.updates.lock().unwrap().push(describe_scroll_msg(&msg));
        (self.next.take(), Cmd::msg("scroll update".to_string()))
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn describe_scroll_msg(msg: &Msg) -> String {
    if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
        return format!("key:{}", key.keystroke());
    }
    if let Some(wheel) = msg.downcast_ref::<WheelCoalescedMsg>() {
        return format!("wheel:{}:{}:{}", wheel.delta, wheel.x, wheel.y);
    }
    "unknown".to_string()
}

#[test]
fn test_confirmation_scroll_forwarding() {
    let _g = styles::test_lock();
    type MsgFactory = Box<dyn Fn() -> Msg>;
    let cases: Vec<(&str, MsgFactory)> = vec![
        (
            "key:up",
            Box::new(|| tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE))),
        ),
        (
            "key:down",
            Box::new(|| tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE))),
        ),
        (
            "key:pgup",
            Box::new(|| tea::msg(KeyPressMsg::new(KEY_PGUP, KeyMod::NONE))),
        ),
        (
            "key:pgdown",
            Box::new(|| tea::msg(KeyPressMsg::new(KEY_PGDOWN, KeyMod::NONE))),
        ),
        (
            "wheel:-3:10:20",
            Box::new(|| {
                tea::msg(WheelCoalescedMsg {
                    delta: -3,
                    x: 10,
                    y: 20,
                })
            }),
        ),
    ];
    for (descriptor, build_msg) in cases {
        let mut d = new_tool_confirmation_dialog_inner(
            Runtime::new(),
            new_confirmation_event(&[]),
            Arc::new(service::EmbeddedSessionState::default()),
            Vec::new(),
        );
        let next_updates: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let scroll_updates: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let next: Box<dyn ScrollableMessages> = Box::new(RecordingScrollView {
            updates: Arc::clone(&next_updates),
            next: None,
        });
        let scroll: Box<dyn ScrollableMessages> = Box::new(RecordingScrollView {
            updates: Arc::clone(&scroll_updates),
            next: Some(next),
        });
        d.scroll_view = scroll;

        let init_cmd = d.init();
        let init_msg = testutil::run_cmd(init_cmd).expect("scroll init msg");
        assert_eq!(*init_msg.downcast::<String>().unwrap(), "scroll init");

        let cmd = d.update(build_msg());
        assert!(!cmd.is_none());
        let update_msg = testutil::run_cmd(cmd).expect("scroll update msg");
        assert_eq!(*update_msg.downcast::<String>().unwrap(), "scroll update");
        assert_eq!(
            *scroll_updates.lock().unwrap(),
            vec![descriptor.to_string()]
        );

        let current = d
            .scroll_view
            .as_any()
            .downcast_ref::<RecordingScrollView>()
            .expect("scroll view must be replaced by next");
        assert!(Arc::ptr_eq(&current.updates, &next_updates));
    }
}

#[test]
fn test_confirmation_ignores_non_actions_and_quits() {
    let _g = styles::test_lock();
    let state = Arc::new(TrackedSessionState::new());
    let mut d = new_tool_confirmation_dialog(
        Runtime::new(),
        new_confirmation_event(&[]),
        state.clone(),
        Vec::new(),
    );
    for msg in [
        tea::msg(KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE)),
        tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)),
        tea::msg(KeyPressMsg::rune('x')),
        tea::msg(MouseClickMsg(Mouse::at(0, 0, MouseButton::Right))),
    ] {
        let cmd = d.update(msg);
        assert!(cmd.is_none());
    }
    let cmd = d.update(tea::msg(KeyPressMsg::new('c' as u32, KeyMod::CTRL)));
    assert!(!cmd.is_none());
    let quit = testutil::run_cmd(cmd).expect("quit msg");
    assert!(quit.is::<QuitMsg>());
    assert!(state.changes().is_empty());
}
