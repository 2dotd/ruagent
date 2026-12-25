//! Port of `pkg/tui/input`: coalesces mouse wheel events.
//!
//! `WheelCoalescedMsg` belongs to `tui/messages`, which lives in the app
//! crate (not yet ported); it is defined here until then.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::tea::{msg, MouseButton, MouseWheelMsg, Msg};

const WHEEL_FLUSH_INTERVAL: Duration = Duration::from_millis(16);

/// Aggregated wheel delta (negative = up) at the last pointer position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelCoalescedMsg {
    pub delta: i32,
    pub x: i32,
    pub y: i32,
}

type Sender = Arc<dyn Fn(Msg) + Send + Sync>;

#[derive(Default)]
struct State {
    pending: i32,
    last_x: i32,
    last_y: i32,
    scheduled: bool,
    send: Option<Sender>,
}

/// Aggregates wheel events into one delta per flush interval.
#[derive(Clone, Default)]
pub struct WheelCoalescer {
    state: Arc<Mutex<State>>,
}

impl WheelCoalescer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wires the sender used to emit coalesced events.
    pub fn set_sender(&self, send: impl Fn(Msg) + Send + Sync + 'static) {
        self.state.lock().unwrap().send = Some(Arc::new(send));
    }

    /// Consumes a wheel message; returns true when it was coalesced. Must be
    /// called inside a tokio runtime (the flush is a spawned timer).
    pub fn handle(&self, m: &MouseWheelMsg) -> bool {
        let Some(delta) = wheel_delta(m) else {
            return false;
        };
        let mut st = self.state.lock().unwrap();
        st.pending += delta;
        st.last_x = m.0.x;
        st.last_y = m.0.y;
        if st.scheduled {
            return true;
        }
        st.scheduled = true;
        drop(st);
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(WHEEL_FLUSH_INTERVAL).await;
            this.flush();
        });
        true
    }

    fn flush(&self) {
        let (pending, x, y, send) = {
            let mut st = self.state.lock().unwrap();
            let r = (st.pending, st.last_x, st.last_y, st.send.clone());
            st.pending = 0;
            st.scheduled = false;
            r
        };
        if pending == 0 {
            return;
        }
        if let Some(send) = send {
            send(msg(WheelCoalescedMsg { delta: pending, x, y }));
        }
    }
}

fn wheel_delta(m: &MouseWheelMsg) -> Option<i32> {
    match m.0.button {
        MouseButton::WheelUp => Some(-1),
        MouseButton::WheelDown => Some(1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tea::Mouse;

    #[tokio::test(start_paused = true)]
    async fn coalesces_within_interval() {
        let c = WheelCoalescer::new();
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        c.set_sender(move |m| g.lock().unwrap().push(*m.downcast_ref::<WheelCoalescedMsg>().unwrap()));
        for _ in 0..3 {
            assert!(c.handle(&MouseWheelMsg(Mouse::at(1, 2, MouseButton::WheelDown))));
        }
        assert!(c.handle(&MouseWheelMsg(Mouse::at(4, 5, MouseButton::WheelUp))));
        assert!(!c.handle(&MouseWheelMsg(Mouse::at(0, 0, MouseButton::Left))));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(*got.lock().unwrap(), vec![WheelCoalescedMsg { delta: 2, x: 4, y: 5 }]);
        // Opposite deltas cancel out: nothing is sent.
        c.handle(&MouseWheelMsg(Mouse::at(0, 0, MouseButton::WheelUp)));
        c.handle(&MouseWheelMsg(Mouse::at(0, 0, MouseButton::WheelDown)));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
