//! Port of `work_drag_test.go`.

use std::sync::{Arc, Mutex};

use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::tea::{
    self, Cmd, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg,
};
use crate::types::{self, Message, MessageType};

use super::super::common::{block_ptr, lock_block, shared_message, wrap_view};
use super::super::Model;
use super::new_model;

#[derive(Default)]
struct WorkDragState {
    width: usize,
    offset: isize,
    dragging: bool,
}

#[derive(Clone)]
struct WorkDragView {
    state: Arc<Mutex<WorkDragState>>,
}

impl WorkDragView {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(WorkDragState::default())),
        }
    }
}

impl Sizeable for WorkDragView {
    fn set_size(&mut self, width: usize, _height: usize) -> Cmd {
        self.state.lock().unwrap().width = width;
        Cmd::none()
    }
}

impl LayoutModel for WorkDragView {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }
    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }
    fn view(&mut self) -> String {
        "output row\n".repeat(40)
    }
    fn wheel_at(&mut self, _line: usize, _col: usize, delta: isize) -> bool {
        let mut s = self.state.lock().unwrap();
        s.offset = (s.offset + delta).clamp(0, 20);
        true
    }
    fn is_body_dragging(&self) -> bool {
        self.state.lock().unwrap().dragging
    }
    fn mouse_at(&mut self, line: usize, col: usize, msg: Msg) -> (bool, Cmd) {
        let mut s = self.state.lock().unwrap();
        if msg.is::<MouseClickMsg>() {
            s.dragging = s.width > 0 && col == s.width - 1;
        } else if msg.is::<MouseMotionMsg>() {
            if s.dragging {
                s.offset = line as isize;
            }
        } else if msg.is::<MouseReleaseMsg>() && s.dragging {
            s.dragging = false;
            return (true, Cmd::none());
        }
        (s.dragging, Cmd::none())
    }
}

fn new_drag_work_fixture() -> (Model, Arc<Mutex<WorkDragState>>) {
    let mut m = new_model(80, 20);
    m.add_user_message("run it");
    let view = WorkDragView::new();
    let state = Arc::clone(&view.state);
    m.messages.push(shared_message(Message {
        kind: MessageType::ToolCall,
        ..Default::default()
    }));
    m.views.push(wrap_view(view));
    let done = shared_message(types::agent(MessageType::Assistant, "root", "done"));
    let done_view = m.create_message_view(&done);
    m.messages.push(done);
    m.views.push(done_view);
    m.set_compact_work_log(true);
    let _ = m.view();
    assert!(!m.work.ranges.is_empty());
    lock_block(&m.work.ranges[0].block).set_expanded_immediately(true);
    m.render_dirty = true;
    m.invalidate_view();
    let _ = m.view();
    m.scroll_offset = 0;
    (m, state)
}

fn work_scrollbar_probe() -> (usize, usize) {
    let (m, _) = new_drag_work_fixture();
    let block = Arc::clone(&m.work.ranges[0].block);
    let height = m.work.ranges[0].height;
    let cw = m.content_width();
    for line in 0..height {
        for col in 0..cw {
            let (handled, _) = lock_block(&block).mouse_at(
                line,
                col,
                tea::msg(MouseClickMsg(Mouse {
                    x: col as i32,
                    y: line as i32,
                    button: MouseButton::Left,
                    ..Default::default()
                })),
            );
            if handled {
                return (line, col);
            }
        }
    }
    panic!("the expanded child body exposes a scrollbar inside the Work block");
}

fn work_screen(m: &mut Model, line: usize, col: usize) -> (i32, i32) {
    m.update_scroll_state();
    let global = m.work.ranges[0].start + line;
    (
        m.x_pos + col as i32,
        m.y_pos + global as i32 - m.scroll_offset as i32,
    )
}

#[test]
fn compact_work_scrollbar_press_captures_drag_and_forwards_motion_and_release() {
    let (line, col) = work_scrollbar_probe();
    let (mut m, child) = new_drag_work_fixture();
    let block = Arc::clone(&m.work.ranges[0].block);

    let (x, y) = work_screen(&mut m, line, col);
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(m.work.drag.as_ref().map(block_ptr), Some(block_ptr(&block)));
    assert!(child.lock().unwrap().dragging);
    assert!(!m.selection.mouse_button_down);

    let before = child.lock().unwrap().offset;
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x,
        y: y + 4,
        ..Default::default()
    })));
    let after = child.lock().unwrap().offset;
    assert_ne!(before, after);
    assert_eq!(m.work.drag.as_ref().map(block_ptr), Some(block_ptr(&block)));

    m.update(tea::msg(MouseReleaseMsg(Mouse {
        x,
        y: y + 4,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.work.drag.is_none());
    assert!(!child.lock().unwrap().dragging);
    assert!(!m.selection.active);
}

#[test]
fn compact_work_drag_keeps_capture_outside_work_viewport_and_release_ends_it() {
    let (line, col) = work_scrollbar_probe();
    let (mut m, child) = new_drag_work_fixture();
    let (x, y) = work_screen(&mut m, line, col);
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.work.drag.is_some());

    let outside = m.y_pos + m.height as i32 + 5;
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x,
        y: outside,
        ..Default::default()
    })));
    assert!(m.work.drag.is_some());
    assert!(child.lock().unwrap().dragging);

    m.update(tea::msg(MouseReleaseMsg(Mouse {
        x,
        y: outside,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.work.drag.is_none());
    assert!(!child.lock().unwrap().dragging);
}

#[test]
fn compact_work_body_press_outside_scrollbar_is_not_captured() {
    let (mut m, child) = new_drag_work_fixture();
    let block = Arc::clone(&m.work.ranges[0].block);
    let (x, y) = work_screen(&mut m, 2, 6);
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.work.drag.is_none());
    assert!(!lock_block(&block).is_body_dragging());
    assert!(!child.lock().unwrap().dragging);
}
