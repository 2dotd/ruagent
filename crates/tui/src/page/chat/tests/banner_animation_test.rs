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

#[allow(clippy::await_holding_lock)] // view comparisons read the global theme
#[tokio::test]
async fn startup_banner_animation_finishes_and_unregisters() {
    let _g = styles::test_lock();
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

#[allow(clippy::await_holding_lock)] // view comparisons read the global theme
#[tokio::test]
async fn startup_banner_animation_cancels_on_hide() {
    let _g = styles::test_lock();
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
    let _g = styles::test_lock();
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

#[allow(clippy::await_holding_lock)] // view comparisons read the global theme
#[tokio::test]
async fn banner_pointer_interaction() {
    let _g = styles::test_lock();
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

#[allow(clippy::await_holding_lock)] // view comparisons read the global theme
#[tokio::test]
async fn banner_snow_ticks_only_while_banner_on_screen() {
    let _g = styles::test_lock();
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
    let _g = styles::test_lock();
    let winter = UNIX_EPOCH + Duration::from_secs(1734652800);
    let (mut p, ar) = banner_page();
    p.banner_snow_enabled = true;
    assert!(!sync_banner_snow(&mut p, winter).is_none());
    cancel_startup_banner(&mut p);
    assert_eq!(ar.active_count(), 0);
    cleanup(&mut p);
}

const WINTER: Duration = Duration::from_secs(1734652800); // 2024-12-20

/// One rendered terminal cell: its grapheme and the SGR foreground in effect
/// (Go `uv.NewStyledString(...).Lines`).
type StyledCell = (String, Option<String>);

fn styled_cells(s: &str) -> Vec<Vec<StyledCell>> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut rows = Vec::new();
    let mut fg: Option<String> = None;
    for line in s.split('\n') {
        let b = line.as_bytes();
        let mut row = Vec::new();
        let mut i = 0;
        let mut text_start = 0;
        let flush = |row: &mut Vec<StyledCell>, text: &str, fg: &Option<String>| {
            for g in text.graphemes(true) {
                row.push((g.to_string(), fg.clone()));
            }
        };
        while i < b.len() {
            let Some(n) = crate::ansi::escape_len(b, i) else {
                i += 1;
                continue;
            };
            flush(&mut row, &line[text_start..i], &fg);
            let seq = &line[i..i + n];
            if let Some(params) = seq.strip_prefix("\x1b[").and_then(|r| r.strip_suffix('m')) {
                let parts: Vec<&str> = params.split([';', ':']).collect();
                let mut k = 0;
                while k < parts.len() {
                    match parts[k] {
                        "" | "0" => fg = None,
                        "39" => fg = None,
                        "38" | "48" => {
                            let take = if parts.get(k + 1) == Some(&"5") { 2 } else { 4 };
                            let end = (k + 1 + take).min(parts.len());
                            if parts[k] == "38" {
                                fg = Some(parts[k..end].join(";"));
                            }
                            k = end;
                            continue;
                        }
                        c if matches!(c.parse::<u8>(), Ok(30..=37 | 90..=97)) => {
                            fg = Some(c.to_string());
                        }
                        _ => {}
                    }
                    k += 1;
                }
            }
            i += n;
            text_start = i;
        }
        flush(&mut row, &line[text_start..], &fg);
        rows.push(row);
    }
    rows
}

fn assert_colors(want_lines: &[String], view: &str, name: &str) {
    let got: std::collections::HashSet<StyledCell> = styled_cells(view)
        .into_iter()
        .flatten()
        .filter(|(_, fg)| fg.is_some())
        .collect();
    for row in styled_cells(&want_lines.join("\n")) {
        for expected in row {
            if expected.0.trim().is_empty() {
                continue;
            }
            assert!(
                expected.1.is_some() && got.contains(&expected),
                "{name}: missing cell {:?} with style {:?}",
                expected.0,
                expected.1
            );
        }
    }
}

#[allow(clippy::await_holding_lock)] // serializes global theme changes across animation awaits
#[tokio::test]
async fn startup_banner_colors_survive_chat_layout() {
    let _g = styles::test_lock();
    let previous = styles::current_theme();
    for name in ["default-light", "default"] {
        let theme = styles::load_theme(name).expect("theme");
        styles::apply_theme(Some(theme));
        let (mut p, ar) = banner_page();
        let view = p.view();
        assert_colors(&tuibanner::render(), &view, name);

        let mut cmd = start_startup_banner(&mut p);
        assert!(!cmd.is_none());
        while p.banner_transition.progress() < 0.7 {
            let msg = cmd.0.take().unwrap().await.unwrap();
            let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
            let (accepted, ok) = ar.accept(tick);
            assert!(ok);
            let _ = p.update(tea::msg(accepted));
            cmd = ar.continue_();
            assert!(!cmd.is_none());
        }
        let chat_width = p.compute_sidebar_layout().chat_width;
        let frame = tuibanner::render_frame(p.banner_transition.progress(), chat_width)
            .expect("frame while running");
        let view = p.view();
        assert_colors(&frame, &view, name);
        cleanup(&mut p);
    }
    styles::apply_theme(Some(previous));
}

#[allow(clippy::await_holding_lock)] // serializes global theme reads across animation awaits
#[tokio::test]
async fn banner_snow_settles_on_wordmark() {
    let _g = styles::test_lock();
    let winter = UNIX_EPOCH + WINTER;
    let (mut p, ar) = banner_page();
    p.banner_snow_enabled = true;
    let mut cmd = sync_banner_snow(&mut p, winter);
    assert!(!cmd.is_none());
    for _ in 0..14 * 30 {
        let msg = cmd.0.take().unwrap().await.unwrap();
        let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
        let (accepted, ok) = ar.accept(tick);
        assert!(ok);
        let _ = p.update(tea::msg(accepted));
        cmd = ar.continue_();
    }
    let view = p.view();
    let frame = composite_banner(&p, &view, &[]);
    p.banner_snow_motion.stop();
    let cells = |s: &str| -> Vec<Vec<String>> {
        styled_cells(s)
            .into_iter()
            .map(|row| row.into_iter().map(|(g, _)| g).collect())
            .collect()
    };
    let plain = cells(&p.view());
    let snowy = cells(&frame);
    let bits = |cell: Option<&String>| -> u8 {
        let Some(cell) = cell else { return 0 };
        let mut chars = cell.chars();
        match (chars.next(), chars.next()) {
            (Some(r), None) if ('⠀'..='⣿').contains(&r) => (r as u32 - '⠀' as u32) as u8,
            _ => 0,
        }
    };
    let dots: [[u8; 4]; 2] = [[1, 2, 4, 64], [8, 16, 32, 128]];
    // top is the highest wordmark dot in each dot column.
    let mut top: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (y, row) in plain.iter().enumerate() {
        for x in 0..row.len() {
            for (dx, col) in dots.iter().enumerate() {
                for (dy, dot) in col.iter().enumerate() {
                    if bits(row.get(x)) & dot != 0 {
                        top.entry(x * 2 + dx).or_insert(y * 4 + dy);
                    }
                }
            }
        }
    }
    let mut capped = false;
    for (y, row) in plain.iter().enumerate() {
        for x in 0..row.len() {
            let glyph = bits(row.get(x));
            if glyph == 0 {
                continue;
            }
            let added = bits(snowy.get(y).and_then(|r| r.get(x))) & !glyph;
            for (dx, col) in dots.iter().enumerate() {
                for (dy, dot) in col.iter().enumerate() {
                    if added & dot != 0 {
                        capped = true;
                        if let Some(&surface) = top.get(&(x * 2 + dx)) {
                            assert!(
                                y * 4 + dy < surface,
                                "snow inside the wordmark at cell {x},{y}"
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(capped, "snow rests on the wordmark's glyphs");
    cleanup(&mut p);
}

#[allow(clippy::await_holding_lock)] // serializes global theme reads across animation awaits
#[tokio::test]
async fn banner_snow_parallax_follows_pointer() {
    let _g = styles::test_lock();
    let winter = UNIX_EPOCH + WINTER;
    let (mut p_base, ar_base) = banner_page();
    p_base.banner_snow_enabled = true;
    let mut cmd_base = sync_banner_snow(&mut p_base, winter);
    assert!(!cmd_base.is_none());

    let (mut p_hover, ar_hover) = banner_page();
    p_hover.banner_snow_enabled = true;
    let mut cmd_hover = sync_banner_snow(&mut p_hover, winter);
    assert!(!cmd_hover.is_none());

    let sl = p_hover.compute_sidebar_layout();
    // Go `chatOrigin`: the chat pane's top-left terminal cell.
    let (ox, oy) = (
        (styles::APP_PADDING + sl.chat_start_x) as i32,
        sl.band_height() as i32,
    );
    // Point near the right edge of the chat pane, outside the wordmark.
    let _ = point_banner(
        &mut p_hover,
        ox + sl.chat_width as i32 - 1,
        oy + sl.chat_height as i32 - 1,
        false,
    );

    async fn step(p: &mut ChatPage, ar: &Arc<AnimationRuntime>, cmd: Cmd) -> Cmd {
        let msg = cmd.0.unwrap().await.unwrap();
        let tick = *msg.downcast::<TickMsg>().expect("TickMsg");
        let (accepted, ok) = ar.accept(tick);
        assert!(ok);
        let _ = p.update(tea::msg(accepted));
        ar.continue_()
    }
    fn render(p: &mut ChatPage) -> String {
        let v = p.view();
        composite_banner(p, &v, &[])
    }
    for _ in 0..15 {
        cmd_base = step(&mut p_base, &ar_base, cmd_base).await;
        cmd_hover = step(&mut p_hover, &ar_hover, cmd_hover).await;
    }
    assert_ne!(
        render(&mut p_base),
        render(&mut p_hover),
        "pointer over pane should shift snow via parallax"
    );

    let _ = leave_banner(&mut p_hover);
    for _ in 0..40 {
        cmd_base = step(&mut p_base, &ar_base, cmd_base).await;
        cmd_hover = step(&mut p_hover, &ar_hover, cmd_hover).await;
    }
    assert_eq!(
        render(&mut p_base),
        render(&mut p_hover),
        "leaving should relax snow parallax back to center"
    );
    cleanup(&mut p_base);
    cleanup(&mut p_hover);
}

/// DEVIATION: Go wraps `messages.Model` in a `View` call counter; the Rust
/// page holds the concrete model, so the test pins the observable contract
/// (no snow for a restored transcript) and `banner_visible`'s use of the
/// non-rendering `messages.empty()` check.
#[test]
fn banner_snow_sync_skips_transcript_render() {
    let _g = styles::test_lock();
    let winter = UNIX_EPOCH + WINTER;
    let (mut p, ar) = banner_page();
    p.banner_snow_enabled = true;
    // Restored sessions keep show_startup_banner while the transcript has content.
    let _ = p.messages.add_shell_output_message("restored");
    assert!(p.show_startup_banner);
    let generation = p.messages.visual_generation();

    for _ in 0..10 {
        assert!(sync_banner_snow(&mut p, winter).is_none());
    }
    assert_eq!(p.messages.visual_generation(), generation);
    assert_eq!(ar.active_count(), 0);
    cleanup(&mut p);
}
