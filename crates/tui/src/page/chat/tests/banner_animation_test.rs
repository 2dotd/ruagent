use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::{Runtime as AnimationRuntime, Scheduler, TickMsg};
use crate::banner as tuibanner;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::messages::SidebarPosition;
use crate::styles;
use crate::tea::{self, Cmd, Msg};

use super::super::app::ChatApp;
use super::super::banner::{composite_banner, leave_banner, point_banner, sync_banner_snow};
use super::super::chat::{
    cancel_startup_banner, cleanup, start_startup_banner, with_hide_sidebar, ChatPage, Page as _,
};
use super::{new_session_state, MockChatApp};

struct BannerScheduler {
    now: Mutex<SystemTime>,
}

impl BannerScheduler {
    fn new() -> Self {
        Self {
            now: Mutex::new(UNIX_EPOCH + Duration::from_secs(1)),
        }
    }
}

impl Scheduler for BannerScheduler {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(
        &self,
        delay: Duration,
        create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    ) -> Cmd {
        let mut g = self.now.lock().unwrap();
        *g += delay;
        let t = *g;
        drop(g);
        Cmd::from_fn(move || Some(create_msg(t)))
    }
}

fn banner_page() -> (ChatPage, Arc<AnimationRuntime>) {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let ar = AnimationRuntime::with_scheduler(Arc::new(BannerScheduler::new()));
    let mut p = ChatPage::new(
        Arc::clone(&ar),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![with_hide_sidebar()],
    );
    let _ = p.set_size(100, 20);
    (p, ar)
}

#[tokio::test]
async fn startup_banner_animation_finishes_and_unregisters() {
    let (mut p, ar) = banner_page();
    let sl = p.compute_sidebar_layout();
    let static_view = p.view();
    let mut cmd = start_startup_banner(&mut p);
    assert!(!cmd.is_none());
    assert_eq!(ar.active_count(), 1);
    let first = p.view();
    assert_ne!(static_view, first);

    let mut frames = 0;
    while ar.has_active() {
        assert!(!cmd.is_none());
        let msg = cmd.0.unwrap().await.unwrap();
        let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
        let (accepted_tick, ok) = ar.accept(tick);
        assert!(ok);
        let _ = p.update(tea::msg(accepted_tick.clone()));
        assert!(accepted_tick.is_dirty());
        cmd = ar.continue_();
        frames += 1;
        assert!(frames < 100);
    }
    assert!(frames > 2);
    assert_eq!(static_view, p.view());
    assert_eq!(p.banner_transition.duration(), Duration::from_secs(2));
    assert_eq!(ar.active_count(), 0);
    let _ = sl;
    cleanup(&mut p);
}

type PageCase<'a> = (&'a str, Box<dyn FnOnce(&mut ChatPage)>);

#[tokio::test]
async fn startup_banner_animation_cancels_on_hide() {
    let cases: Vec<PageCase<'_>> = vec![
        ("setting", Box::new(|p| p.set_show_banner(false))),
        (
            "resize width",
            Box::new(|p| {
                let _ = p.set_size(tuibanner::WIDTH - 1, 20);
            }),
        ),
        (
            "resize height",
            Box::new(|p| {
                let _ = p.set_size(100, tuibanner::HEIGHT - 1);
            }),
        ),
        (
            "user message",
            Box::new(|p| {
                let _ = p.update(tea::msg(Event::user_message("hello", "", vec![], 0)));
            }),
        ),
        (
            "welcome message",
            Box::new(|p| {
                let _ = p.update(tea::msg(Event::AgentInfo {
                    ctx: AgentContext::new("root"),
                    session_id: String::new(),
                    model: String::new(),
                    description: String::new(),
                    welcome_message: "welcome".to_string(),
                    context_limit: 0,
                }));
            }),
        ),
        (
            "assistant content",
            Box::new(|p| {
                let _ = p.update(tea::msg(Event::AgentChoice {
                    ctx: AgentContext::new("root"),
                    session_id: String::new(),
                    message_id: String::new(),
                    content: "hello".to_string(),
                }));
            }),
        ),
        ("tab or pane hidden", Box::new(|p| cancel_startup_banner(p))),
        ("cleanup", Box::new(|p| cleanup(p))),
    ];

    for (name, hide) in cases {
        let (mut p, ar) = banner_page();
        let tick_cmd = start_startup_banner(&mut p);
        assert!(!tick_cmd.is_none(), "{name}");
        hide(&mut p);
        assert!(!p.banner_transition.running(), "{name}");
        assert_eq!(ar.active_count(), 0, "{name}");
        let msg = tick_cmd.0.unwrap().await.unwrap();
        let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
        let (_, ok) = ar.accept(tick);
        assert!(!ok, "{name}: stale tick must not restart animation");
        cleanup(&mut p);
    }
}

#[test]
fn startup_banner_not_started_when_not_visible() {
    let cases: Vec<PageCase<'_>> = vec![
        ("hidden", Box::new(|p| p.set_show_banner(false))),
        (
            "too narrow",
            Box::new(|p| {
                let _ = p.set_size(tuibanner::WIDTH - 1, 20);
            }),
        ),
        (
            "too short",
            Box::new(|p| {
                let _ = p.set_size(100, tuibanner::HEIGHT - 1);
            }),
        ),
        (
            "welcome",
            Box::new(|p| {
                let _ = p.update(tea::msg(Event::AgentInfo {
                    ctx: AgentContext::new("root"),
                    session_id: String::new(),
                    model: String::new(),
                    description: String::new(),
                    welcome_message: "welcome".to_string(),
                    context_limit: 0,
                }));
            }),
        ),
    ];

    for (name, setup) in cases {
        let (mut p, ar) = banner_page();
        setup(&mut p);
        assert!(start_startup_banner(&mut p).is_none(), "{name}");
        assert_eq!(ar.active_count(), 0, "{name}");
        cleanup(&mut p);
    }
}

#[tokio::test]
async fn banner_pointer_interaction() {
    for position in [
        SidebarPosition::Left,
        SidebarPosition::Right,
        SidebarPosition::Top,
        SidebarPosition::Bottom,
    ] {
        let (mut p, ar) = banner_page();
        p.banner_interactive = true;
        p.hide_sidebar = false;
        p.layout_settings.sidebar_position = position;
        let _ = p.set_size(160, 35);
        let sl = p.compute_sidebar_layout();
        let chat_y =
            if sl.mode != super::super::chat::SidebarLayoutMode::Vertical && !sl.band_at_bottom {
                sl.sidebar_height
            } else {
                0
            };
        let x = (styles::APP_PADDING + sl.chat_start_x + sl.chat_width / 2) as i32;
        let y = (chat_y + (sl.chat_height - tuibanner::HEIGHT) / 2 + 2) as i32;
        let static_frame = {
            let v = p.view();
            composite_banner(&p, &v, &[])
        };
        let mut cmd = point_banner(&mut p, x, y, false);
        assert!(!cmd.is_none());
        let msg = cmd.0.unwrap().await.unwrap();
        let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
        let (accepted, ok) = ar.accept(tick);
        assert!(ok);
        let _ = p.update(tea::msg(accepted));
        let moved_frame = {
            let v = p.view();
            composite_banner(&p, &v, &[])
        };
        assert_ne!(static_frame, moved_frame);
        assert!(p.banner_motion.is_active());

        let _ = leave_banner(&mut p);
        for _ in 0..100 {
            cmd = ar.continue_();
            if cmd.is_none() {
                break;
            }
            let msg = cmd.0.unwrap().await.unwrap();
            let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
            let (accepted, ok) = ar.accept(tick);
            assert!(ok);
            let _ = p.update(tea::msg(accepted));
        }
        assert!(!p.banner_motion.is_active());
        let final_frame = {
            let v = p.view();
            composite_banner(&p, &v, &[])
        };
        assert_eq!(static_frame, final_frame);
        cleanup(&mut p);
    }
}

#[tokio::test]
async fn banner_snow_ticks_only_while_banner_on_screen() {
    let winter = UNIX_EPOCH + Duration::from_secs(1734652800); // 2024-12-20 (December)
    let summer = UNIX_EPOCH + Duration::from_secs(1719792000); // 2024-07-01 (July)

    let (mut p, ar) = banner_page();
    let static_frame = {
        let v = p.view();
        composite_banner(&p, &v, &[])
    };

    assert!(sync_banner_snow(&mut p, winter).is_none());
    assert_eq!(ar.active_count(), 0);

    p.banner_snow_enabled = true;
    assert!(sync_banner_snow(&mut p, summer).is_none());
    assert_eq!(ar.active_count(), 0);

    let cmd = sync_banner_snow(&mut p, winter);
    assert!(!cmd.is_none());
    assert_eq!(ar.active_count(), 1);
    assert!(sync_banner_snow(&mut p, winter).is_none());
    let snowy = {
        let v = p.view();
        composite_banner(&p, &v, &[])
    };
    assert_ne!(static_frame, snowy);

    let msg = cmd.0.unwrap().await.unwrap();
    let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
    let (accepted, ok) = ar.accept(tick);
    assert!(ok);
    let _ = p.update(tea::msg(accepted.clone()));
    assert!(accepted.is_dirty());

    for _ in 0..14 {
        let next = ar.continue_();
        let msg = next.0.unwrap().await.unwrap();
        let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
        let (accepted, ok) = ar.accept(tick);
        assert!(ok);
        let _ = p.update(tea::msg(accepted));
    }
    let later = {
        let v = p.view();
        composite_banner(&p, &v, &[])
    };
    assert_ne!(snowy, later);

    let _ = p.update(tea::msg(Event::user_message("hello", "", vec![], 0)));
    assert!(sync_banner_snow(&mut p, winter).is_none());
    assert_eq!(ar.active_count(), 0);
    cleanup(&mut p);
}

#[test]
fn banner_snow_stops_when_cancelled() {
    let winter = UNIX_EPOCH + Duration::from_secs(1734652800);
    let (mut p, ar) = banner_page();
    p.banner_snow_enabled = true;
    assert!(!sync_banner_snow(&mut p, winter).is_none());
    cancel_startup_banner(&mut p);
    assert_eq!(ar.active_count(), 0);
    cleanup(&mut p);
}
