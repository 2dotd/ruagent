//! Port of `docker-agent/pkg/tui/messages/scroll.go`.

use crate::tea::{MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, MouseWheelMsg, Msg};

/// Aggregates mouse wheel deltas to reduce render storms (`WheelCoalescedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WheelCoalescedMsg {
    pub delta: i32,
    pub x: i32,
    pub y: i32,
}

/// Translates terminal pointer events to coordinates relative to `(x, y)` (`LocalMouse`).
pub fn local_mouse(msg: Msg, x: i32, y: i32) -> Msg {
    if x == 0 && y == 0 {
        return msg;
    }

    match msg.downcast::<MouseClickMsg>() {
        Ok(mut m) => {
            m.0.x -= x;
            m.0.y -= y;
            m
        }
        Err(msg) => match msg.downcast::<MouseMotionMsg>() {
            Ok(mut m) => {
                m.0.x -= x;
                m.0.y -= y;
                m
            }
            Err(msg) => match msg.downcast::<MouseReleaseMsg>() {
                Ok(mut m) => {
                    m.0.x -= x;
                    m.0.y -= y;
                    m
                }
                Err(msg) => match msg.downcast::<WheelCoalescedMsg>() {
                    Ok(mut m) => {
                        m.x -= x;
                        m.y -= y;
                        m
                    }
                    Err(msg) => match msg.downcast::<MouseWheelMsg>() {
                        Ok(mut m) => {
                            m.0.x -= x;
                            m.0.y -= y;
                            m
                        }
                        Err(msg) => msg,
                    },
                },
            },
        },
    }
}
