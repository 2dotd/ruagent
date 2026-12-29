//! Port of `slack_test.go`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::animation::{
    Runtime, Scheduler, Subscription, TickMsg, TICK_RATE, TRANSCRIPT_SLACK_ROW_DURATION,
};
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::tea::{self, Cmd, Msg};
use crate::types::{Message, MessageType};

use super::super::common::{shared_message, wrap_view};
use super::super::Model;
use super::{new_model, new_state};

struct SlackScheduler {
    now: Mutex<SystemTime>,
    extra: Mutex<Duration>,
}

impl SlackScheduler {
    fn new(now: SystemTime) -> Self {
        Self {
            now: Mutex::new(now),
            extra: Mutex::new(Duration::ZERO),
        }
    }

    fn set_extra(&self, extra: Duration) {
        *self.extra.lock().unwrap() = extra;
    }
}

impl Scheduler for SlackScheduler {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(&self, d: Duration, make_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>) -> Cmd {
        let now_lock = self.now.lock().unwrap();
        let next = *now_lock + d + *self.extra.lock().unwrap();
        drop(now_lock);
        *self.now.lock().unwrap() = next;
        Cmd::from_fn(move || Some(make_msg(next)))
    }
}

async fn tick_slack(m: &mut Model) {
    let mut sub = Subscription::new(Arc::clone(&m.ar));
    let mut cmd = sub.start();
    if cmd.is_none() {
        cmd = m.ar.continue_();
    }
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("tick msg");
    let raw = msg.downcast_ref::<TickMsg>().expect("TickMsg");
    let (accepted, ok) = m.ar.accept(raw.clone());
    assert!(ok);
    m.update(tea::msg(accepted));
    sub.stop();
}

struct ShrinkingView {
    height: Arc<Mutex<usize>>,
}

impl Sizeable for ShrinkingView {
    fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
        Cmd::none()
    }
}

impl LayoutModel for ShrinkingView {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }
    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }
    fn view(&mut self) -> String {
        let h = *self.height.lock().unwrap();
        if h == 0 {
            return String::new();
        }
        format!("{}x", "x\n".repeat(h - 1))
    }
}

fn add_shrinking_view(m: &mut Model, height: usize) -> Arc<Mutex<usize>> {
    let h = Arc::new(Mutex::new(height));
    let view = ShrinkingView {
        height: Arc::clone(&h),
    };
    let msg = shared_message(Message {
        kind: MessageType::AssistantReasoningBlock,
        sender: "root".to_string(),
        ..Default::default()
    });
    m.messages.push(msg);
    m.views.push(wrap_view(view));
    m.render_dirty = true;
    h
}

#[test]
fn bottom_slack_capped_on_large_shrinkage() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let view_h = add_shrinking_view(&mut m, 30);

    let _ = m.view();
    assert_eq!(m.total_height, 30);
    assert_eq!(m.bottom_slack, 0);

    *view_h.lock().unwrap() = 5;
    m.invalidate_all_items();
    let _ = m.view();

    assert_eq!(m.total_height, 5);
    assert!(m.bottom_slack <= 5);
}

#[tokio::test]
async fn bottom_slack_decays_on_animation_tick() {
    let sched = Arc::new(SlackScheduler::new(UNIX_EPOCH + Duration::from_secs(1)));
    let ar = Runtime::with_scheduler(sched);
    let mut m = Model::new_scrollable_view(ar, 80, 24, new_state(), Vec::new());
    m.set_size(80, 24);

    add_shrinking_view(&mut m, 10);
    let _ = m.view();

    m.bottom_slack = 3;
    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 2);

    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 1);

    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 0);

    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 0);
}

#[tokio::test]
async fn bottom_slack_decay_uses_elapsed_time() {
    let row = TRANSCRIPT_SLACK_ROW_DURATION;
    for gaps in [
        vec![row / 2, row + row / 2 + Duration::from_nanos(1)],
        vec![row * 2],
    ] {
        let sched = Arc::new(SlackScheduler::new(UNIX_EPOCH + Duration::from_secs(1)));
        let ar = Runtime::with_scheduler(Arc::clone(&sched) as Arc<dyn Scheduler>);
        let mut m = Model::new_scrollable_view(ar, 80, 24, new_state(), Vec::new());
        add_shrinking_view(&mut m, 10);
        let _ = m.view();
        m.adjust_bottom_slack(4);
        for gap in gaps {
            sched.set_extra(gap.saturating_sub(TICK_RATE));
            tick_slack(&mut m).await;
        }
        assert_eq!(m.bottom_slack, 2);
        sched.set_extra(Duration::from_secs(3600));
        tick_slack(&mut m).await;
        assert_eq!(m.bottom_slack, 0);
        assert!(!m.slack_animation_sub.is_active());
    }
}

#[tokio::test]
async fn bottom_slack_animation_subscribes_while_decaying() {
    let sched = Arc::new(SlackScheduler::new(UNIX_EPOCH + Duration::from_secs(1)));
    let ar = Runtime::with_scheduler(sched);
    let mut m = Model::new_scrollable_view(ar, 80, 24, new_state(), Vec::new());
    m.set_size(80, 24);

    add_shrinking_view(&mut m, 10);
    let _ = m.view();
    assert!(!m.slack_animation_sub.is_active());

    m.bottom_slack = 2;
    tick_slack(&mut m).await;
    assert!(m.slack_animation_sub.is_active());

    tick_slack(&mut m).await;
    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 0);
    assert!(!m.slack_animation_sub.is_active());
}

#[test]
fn bottom_slack_does_not_leave_empty_viewport_after_shrinkage() {
    let mut m = new_model(80, 10);
    m.set_size(80, 10);
    let view_h = add_shrinking_view(&mut m, 30);
    let _ = m.view();
    assert_eq!(m.total_height, 30);

    *view_h.lock().unwrap() = 2;
    m.invalidate_all_items();
    let out = m.view();
    let content_lines = out.split('\n').filter(|l| !l.trim().is_empty()).count();
    assert!(content_lines > 0);
}

#[test]
fn bottom_slack_is_zero_when_user_has_scrolled_away() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let view_h = add_shrinking_view(&mut m, 30);
    let _ = m.view();

    m.user_has_scrolled = true;
    *view_h.lock().unwrap() = 5;
    m.invalidate_all_items();
    let _ = m.view();
    assert_eq!(m.bottom_slack, 0);
}

#[tokio::test]
async fn bottom_slack_decay_pauses_when_user_scrolls_away() {
    let sched = Arc::new(SlackScheduler::new(UNIX_EPOCH + Duration::from_secs(1)));
    let ar = Runtime::with_scheduler(sched);
    let mut m = Model::new_scrollable_view(ar, 80, 24, new_state(), Vec::new());
    m.set_size(80, 24);
    add_shrinking_view(&mut m, 10);
    let _ = m.view();

    m.bottom_slack = 3;
    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 2);

    m.user_has_scrolled = true;
    tick_slack(&mut m).await;
    assert_eq!(m.bottom_slack, 0);
}

#[test]
fn adjust_bottom_slack_respects_cap_and_floor() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    m.adjust_bottom_slack(100);
    assert_eq!(m.bottom_slack, 5);
    m.adjust_bottom_slack(-100);
    assert_eq!(m.bottom_slack, 0);
    m.bottom_slack = 2;
    m.adjust_bottom_slack(0);
    assert_eq!(m.bottom_slack, 2);
}

#[test]
fn max_bottom_slack_scales_with_viewport_height() {
    // (height, want): tiny → at least 1, height/3, capped at 5.
    for (height, want) in [(3, 1), (12, 4), (24, 5), (100, 5)] {
        let mut m = new_model(80, height);
        m.set_size(80, height);
        assert_eq!(want, m.max_bottom_slack(), "maxBottomSlack(height={height})");
    }
}
