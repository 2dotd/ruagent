use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::animation::{Runtime, Scheduler, TickMsg};
use crate::ansi;
use crate::lipgloss::{self, Position};
use crate::styles;
use crate::tea::{msg, Cmd, KeyMod, KeyPressMsg, KEY_HOME};

use super::*;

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
            let mut g = self.now.lock().unwrap();
            *g += delay;
            *g
        };
        Cmd::from_fn(move || Some(create_msg(now)))
    }
}

fn run_cmd(cmd: Cmd) -> Option<Msg> {
    tokio::runtime::Runtime::new().unwrap().block_on(cmd.run())
}

fn animation_fixture() -> (Model, Arc<Runtime>, impl FnMut(Cmd) -> Cmd) {
    let mut m = Model::new().with_reserve_scrollbar_space(true);
    m.set_size(12, 4);
    m.set_position(10, 20);
    m.set_content(
        ["0", "1", "2", "3", "4", "5", "6", "7"]
            .map(String::from)
            .to_vec(),
        8,
    );
    let clock_sched = Arc::new(ScrollbarClock::new(UNIX_EPOCH + Duration::from_secs(1)));
    let clock = Runtime::with_scheduler(clock_sched);
    m.set_animation_runtime(Some(Arc::clone(&clock)));
    (m, clock, move |_| Cmd::none())
}

fn step_anim(m: &mut Model, clock: &Arc<Runtime>, cmd: Cmd) -> Cmd {
    assert!(!cmd.is_none());
    let msg_val = run_cmd(cmd).unwrap();
    let tick_msg = msg_val.downcast_ref::<TickMsg>().unwrap();
    let (accepted, ok) = clock.accept(tick_msg.clone());
    assert!(ok, "tick accepted");
    m.update_scrollbar_animation(&accepted);
    clock.continue_()
}

fn compose_reference(m: &mut Model, mut lines: Vec<String>) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let content_width = m.content_width();
    for line in &mut lines {
        let w = ansi::string_width(line);
        if w > content_width {
            *line = ansi::truncate(line, content_width, "");
        } else if w < content_width {
            line.push_str(&" ".repeat(content_width - w));
        }
    }
    let content_view = lines.join("\n");
    if m.needs_scrollbar() {
        let col = " ".repeat(m.gap_width);
        let gap_lines = vec![col; m.height].join("\n");
        let bar_lines = m.scrollbar_lines();
        let bar = if bar_lines.is_empty() {
            vec![" "; m.height].join("\n")
        } else {
            bar_lines.join("\n")
        };
        return lipgloss::join_horizontal(Position::TOP, &[&content_view, &gap_lines, &bar]);
    }
    if m.reserve_scrollbar_space {
        let col = " ".repeat(m.gap_width + scrollbar::WIDTH);
        let blank_lines = vec![col; lines.len()].join("\n");
        return lipgloss::join_horizontal(Position::TOP, &[&content_view, &blank_lines]);
    }
    content_view
}

#[test]
fn compose_matches_join_horizontal() {
    let _g = styles::test_lock();
    for (name, reserve_space, total_height) in [
        ("with scrollbar", false, 100usize),
        ("with scrollbar and reserved space", true, 100),
        ("no scrollbar reserved space", true, 5),
        ("no scrollbar no reserve", false, 5),
    ] {
        let mut m = Model::new().with_reserve_scrollbar_space(reserve_space);
        m.set_size(40, 10);
        let content: Vec<String> = (0..total_height).map(|i| "x".repeat((i % 7) + 1)).collect();
        m.set_content(content.clone(), total_height);
        m.set_scroll_offset(3);
        m.sync_scrollbar();

        let n_lines = m.height.min(content.len() - m.scroll_offset);
        let mut lines = content[m.scroll_offset..m.scroll_offset + n_lines].to_vec();
        if m.needs_scrollbar() {
            lines.resize(m.height, String::new());
        }

        let want = compose_reference(&mut m, lines.clone());
        let got = m.compose(&lines, Some(m.scroll_offset));
        assert_eq!(ansi::strip(&want), ansi::strip(&got), "{name}");
    }
}

#[test]
fn view_is_stable_across_frames() {
    let _g = styles::test_lock();
    let mut m = Model::new().with_reserve_scrollbar_space(true);
    m.set_size(30, 6);
    let content: Vec<String> = (0..50).map(|i| "line".repeat((i % 3) + 1)).collect();
    let len = content.len();
    m.set_content(content, len);
    m.set_scroll_offset(10);

    let first = m.view();
    assert!(!first.is_empty());
    assert_eq!(first, m.view());

    m.set_scroll_offset(11);
    let shifted = m.view();
    assert_ne!(first, shifted);

    m.set_scroll_offset(10);
    assert_eq!(first, m.view());
}

#[test]
fn set_content_invalidates_width_cache() {
    let _g = styles::test_lock();
    let mut m = Model::new();
    m.set_size(20, 4);

    m.set_content(["aa", "bb", "cc", "dd", "ee"].map(String::from).to_vec(), 5);
    let before = m.view();

    m.set_content(
        ["aaaaaaaa", "bbbbbbbb", "cccccccc", "dddddddd", "eeeeeeee"]
            .map(String::from)
            .to_vec(),
        5,
    );
    let after = m.view();

    assert_ne!(before, after);
    assert!(after.contains("aaaaaaaa"));
}

#[test]
fn compose_remeasures_restyled_lines() {
    let _g = styles::test_lock();
    let mut m = Model::new();
    m.set_size(20, 4);
    let content = ["aa", "bb", "cc", "dd", "ee", "ff"]
        .map(String::from)
        .to_vec();
    let len = content.len();
    m.set_content(content, len);
    m.set_scroll_offset(0);
    m.view();

    let restyled = ["aaaa", "bb", "cc", "dd"].map(String::from).to_vec();
    let out = m.view_with_restyled_lines(&restyled);
    for line in out.split('\n') {
        assert_eq!(m.width, ansi::string_width(line));
    }
}

#[test]
fn view_with_padded_lines_reserves_scrollbar_space_for_short_content() {
    let _g = styles::test_lock();
    let mut m = Model::new().with_reserve_scrollbar_space(true);
    m.set_size(20, 5);
    m.set_content(vec!["short".into()], 1);
    let line = format!("short{}", " ".repeat(m.content_width() - "short".len()));
    let got = m.view_with_padded_lines(&[line]);
    let lines: Vec<&str> = got.split('\n').collect();
    assert!(!lines.is_empty());
    assert_eq!(20, ansi::string_width(lines[0]));
    assert!(lines[0].ends_with(&" ".repeat(m.reserved_cols())));
}

#[test]
fn scroll_fade_edges() {
    let _g = styles::test_lock();
    const HEIGHT: usize = 20;
    const WIDTH: usize = 12;

    for (name, content_len, slack, offset, fade_top, fade_bottom, has_bar) in [
        ("top", 50usize, 0usize, 0usize, false, true, true),
        ("middle", 50, 0, 10, true, true, true),
        ("bottom", 50, 0, 30, true, false, true),
        ("fits", HEIGHT, 0, 0, false, false, false),
        ("only slack below", HEIGHT, 10, 0, false, false, true),
    ] {
        let mut m = Model::new();
        m.set_size(WIDTH, HEIGHT);
        m.set_content_with_trailing_slack(Vec::new(), content_len, slack);
        let mut line = "\x1b[4;38;2;240;50;10m界 un\x1b[m".to_string();
        let pad = m.content_width() - ansi::string_width(&line);
        line.push_str(&" ".repeat(pad));
        let content = vec![line.clone(); content_len];
        m.set_content_with_trailing_slack(content.clone(), content_len, slack);
        m.set_scroll_offset(offset);
        let sb_x = m.scrollbar_x();
        m.set_scrollbar_pointer(sb_x, 0);
        let visible = &content[offset..offset + HEIGHT];
        let view = m.view();
        assert_eq!(view, m.view_with_lines(visible), "{name}");
        assert_eq!(view, m.view_with_restyled_lines(visible), "{name}");
        assert_eq!(view, m.view_with_padded_lines(visible), "{name}");
        assert_eq!(view, m.view(), "{name}");
        assert_eq!(offset, m.scroll_offset(), "{name}");

        let rows: Vec<&str> = view.split('\n').collect();
        assert_eq!(rows.len(), HEIGHT, "{name}");
        let bar = m.sb.view_lines().unwrap_or(&[]).to_vec();
        let palette = styles::current_fade_palette();
        for (i, row) in rows.iter().enumerate() {
            let mut want = line.clone();
            if fade_top && i < 3 {
                want = palette.fade_line(&line, 0.5 + 0.125 * (i + 1) as f64);
            } else if fade_bottom && i >= HEIGHT - 3 {
                want = palette.fade_line(&line, 0.5 + 0.125 * (HEIGHT - i) as f64);
            }
            if has_bar {
                want.push(' ');
                want.push_str(&bar[i]);
            }
            assert_eq!(want, *row, "{name} row {i}");
            assert_eq!(WIDTH, ansi::string_width(row), "{name} row {i}");
        }
    }
}

#[test]
fn scroll_fade_tracks_theme_and_restyling() {
    let _g = styles::test_lock();
    let original = styles::current_theme();
    let mut m = Model::new();
    m.set_size(10, 4);
    let content = ["a", "b", "c", "d", "e", "f"].map(String::from).to_vec();
    let len = content.len();
    m.set_content(content.clone(), len);
    m.set_scroll_offset(1);
    let before = m.view();
    let old_palette = m.fade.as_ref().unwrap().palette;

    let mut theme = (*original).clone();
    theme.colors.background = "#ffffff".into();
    theme.colors.text_primary = "#000000".into();
    styles::apply_theme(Some(Arc::new(theme)));

    let after = m.view();
    assert_ne!(old_palette, m.fade.as_ref().unwrap().palette);
    assert_ne!(before, after);
    assert_eq!(ansi::strip(&before), ansi::strip(&after));

    let mut visible = content[1..5].to_vec();
    visible[0] = "\x1b[4;48;2;90;60;30mb\x1b[m".into();
    let out = m.view_with_restyled_lines(&visible);
    assert!(out.contains("\x1b[4;48;2;131;108;86m"));
    assert_eq!(ansi::strip(&after), ansi::strip(&out));
    assert_eq!(after, m.view());

    styles::apply_theme(Some(original));
}

#[test]
fn scroll_fade_disabled() {
    let _g = styles::test_lock();
    const HEIGHT: usize = 4;
    let content = ["a", "\x1b[4;38;2;240;50;10mb\x1b[m", "c", "d", "e", "f"]
        .map(String::from)
        .to_vec();
    let new_view = || {
        let mut m = Model::new();
        m.set_size(10, HEIGHT);
        m.set_content(content.clone(), content.len());
        m.set_scroll_offset(1);
        let sb_x = m.scrollbar_x();
        m.set_scrollbar_pointer(sb_x, 0);
        m
    };
    let mut m = new_view();
    let faded = m.view();
    assert!(m.fade.is_some());

    set_edge_fade_enabled(false);
    let plain = m.view();
    assert_eq!(ansi::strip(&faded), ansi::strip(&plain));
    assert_ne!(faded, plain);
    let bar = m.sb.view_lines().unwrap().to_vec();
    let cw = m.content_width();
    for (i, row) in plain.split('\n').enumerate() {
        let line = &content[i + 1];
        let want = format!(
            "{line}{} {}",
            " ".repeat(cw - ansi::string_width(line)),
            bar[i]
        );
        assert_eq!(want, row);
    }
    assert_eq!(1, m.scroll_offset());
    let mut new_model = new_view();
    assert_eq!(plain, new_model.view());
    assert!(new_model.fade.is_none());

    set_edge_fade_enabled(true);
    assert_eq!(faded, m.view());
    assert_eq!(faded, new_model.view());
}

#[test]
fn scrollbar_paints_fade_in_out_and_reversal() {
    let _g = styles::test_lock();
    let (mut m, clock, _) = animation_fixture();
    let hidden = m.view();
    assert!(!hidden.contains('│'));
    let x = m.scrollbar_x();
    let (handled, mut cmd) = m.update(&msg(MouseMotionMsg(Mouse::at(x - 1, 20, MouseButton::None))));
    assert!(!handled);
    assert_eq!(hidden, m.view());

    cmd = step_anim(&mut m, &clock, cmd);
    let fade_in = m.view();
    assert!(fade_in.contains('│'));
    assert_eq!(
        ansi::strip(&hidden),
        ansi::strip(&fade_in).replace('│', " ")
    );
    cmd = step_anim(&mut m, &clock, cmd);
    assert_ne!(fade_in, m.view());
    cmd = step_anim(&mut m, &clock, cmd);
    let full = m.view();
    assert!(full.contains('│'));
    assert_ne!(fade_in, full);
    while !cmd.is_none() {
        cmd = step_anim(&mut m, &clock, cmd);
    }
    assert_eq!(full, m.view());

    cmd = m.set_scrollbar_pointer(-1, -1);
    assert_eq!(full, m.view());
    cmd = step_anim(&mut m, &clock, cmd);
    let fade_out = m.view();
    assert!(fade_out.contains('│'));
    assert_ne!(full, fade_out);
    assert_eq!(ansi::strip(&full), ansi::strip(&fade_out));

    cmd = step_anim(&mut m, &clock, cmd);
    let nearly_hidden = m.view();
    assert!(nearly_hidden.contains('│'));
    assert_ne!(fade_out, nearly_hidden);
    assert!(m.set_scrollbar_pointer(x, 20).is_none());
    assert_eq!(nearly_hidden, m.view());
    cmd = step_anim(&mut m, &clock, cmd);
    assert_eq!(fade_out, m.view());
    cmd = step_anim(&mut m, &clock, cmd);
    assert_eq!(full, m.view());
    let _ = m.set_scrollbar_pointer(-1, -1);
    while !cmd.is_none() {
        cmd = step_anim(&mut m, &clock, cmd);
    }
    assert_eq!(hidden, m.view());
}

#[test]
fn scrollbar_activity_and_drag_outlive_hover() {
    let _g = styles::test_lock();
    let (mut m, clock, _) = animation_fixture();
    let (_, cmd) = m.update(&msg(WheelCoalescedMsg {
        delta: -1,
        x: 0,
        y: 0,
    }));
    assert!(cmd.is_none());
    let (_, cmd) = m.update(&msg(WheelCoalescedMsg {
        delta: 1,
        x: 0,
        y: 0,
    }));
    let mut cmd = step_anim(&mut m, &clock, cmd);
    assert!(m.view().contains('│'));
    let (_, again) = m.update(&msg(KeyPressMsg::new(KEY_HOME, KeyMod::NONE)));
    assert!(again.is_none());
    while clock.now() < m.visibility.hold_until {
        cmd = step_anim(&mut m, &clock, cmd);
    }
    assert!(m.view().contains('│'));
    while !cmd.is_none() {
        cmd = step_anim(&mut m, &clock, cmd);
    }
    assert!(!m.view().contains('│'));

    let x = m.scrollbar_x();
    let (handled, mut cmd) = m.update(&msg(MouseClickMsg(Mouse::at(x, 20, MouseButton::Left))));
    assert!(handled);
    assert!(m.is_dragging());
    let (handled, again) =
        m.update(&msg(MouseMotionMsg(Mouse::at(x - 7, 21, MouseButton::Left))));
    assert!(handled);
    assert!(again.is_none());
    assert!(m.scroll_offset() > 0);
    while !cmd.is_none() {
        cmd = step_anim(&mut m, &clock, cmd);
    }
    assert!(m.view().contains('│'));
    let (handled, mut cmd) =
        m.update(&msg(MouseReleaseMsg(Mouse::at(x - 7, 21, MouseButton::Left))));
    assert!(handled);
    assert!(!m.is_dragging());
    while !cmd.is_none() {
        cmd = step_anim(&mut m, &clock, cmd);
    }
    assert!(!m.view().contains('│'));
}

#[test]
fn settled_hover_reconciles_geometry_and_content_changes() {
    let _g = styles::test_lock();
    let settle = || {
        let (mut m, clock, _) = animation_fixture();
        let sb_x = m.scrollbar_x();
        let mut cmd = m.set_scrollbar_pointer(sb_x, 20);
        while !cmd.is_none() {
            cmd = step_anim(&mut m, &clock, cmd);
        }
        assert!(!clock.has_active());
        let full = m.view();
        assert!(full.contains('│'));
        (m, clock, full)
    };

    // pointer still over the bar
    {
        let (mut m, _, full) = settle();
        m.set_size(12, 4);
        m.set_position(10, 20);
        m.set_content(
            ["0", "1", "2", "3", "4", "5", "6", "7"]
                .map(String::from)
                .to_vec(),
            8,
        );
        assert_eq!(full, m.view());
    }

    // move
    {
        let (mut m, clock, _) = settle();
        m.set_position(30, 20);
        assert!(!m.view().contains('│'));
        assert!(!clock.has_active());
    }

    // resize
    {
        let (mut m, clock, _) = settle();
        m.set_size(20, 4);
        assert!(!m.view().contains('│'));
        assert!(!clock.has_active());
    }

    // content stops and resumes scrolling
    {
        let (mut m, clock, _) = settle();
        m.set_content(["0", "1"].map(String::from).to_vec(), 2);
        assert!(m.set_scrollbar_pointer(-1, -1).is_none());
        m.set_content(
            ["0", "1", "2", "3", "4", "5", "6", "7"]
                .map(String::from)
                .to_vec(),
            8,
        );
        assert!(!m.view().contains('│'));
        assert!(!clock.has_active());
    }
}

#[test]
fn losing_overflow_resets_in_flight_fade_and_capture() {
    let _g = styles::test_lock();
    let long: Vec<String> = ["0", "1", "2", "3", "4", "5", "6", "7"]
        .map(String::from)
        .to_vec();

    type MutateFn = fn(&mut Model, &[String]);
    let cases: [(&str, MutateFn, MutateFn); 2] = [
        (
            "content fits",
            |m, _| m.set_content(vec!["0".into()], 1),
            |m, long| m.set_content(long.to_vec(), long.len()),
        ),
        (
            "zero height",
            |m, _| m.set_size(12, 0),
            |m, _| m.set_size(12, 4),
        ),
    ];

    for (name, shrink, restore) in cases {
        // during hover fade
        {
            let (mut m, clock, _) = animation_fixture();
            let x = m.scrollbar_x();
            let cmd = m.set_scrollbar_pointer(x, 20);
            step_anim(&mut m, &clock, cmd);
            assert!(m.view().contains('│'), "{name}");
            assert!(m.set_scrollbar_pointer(x - 8, 20).is_none(), "{name}");

            shrink(&mut m, &long);
            assert!(!clock.has_active(), "{name}");
            restore(&mut m, &long);
            assert!(!m.view().contains('│'), "{name}");
            assert!(!clock.has_active(), "{name}");
            assert_eq!(x - 8, m.visibility.x, "{name}");
        }

        // during settled drag
        {
            let (mut m, clock, _) = animation_fixture();
            let x = m.scrollbar_x();
            let (_, mut cmd) = m.update(&msg(MouseClickMsg(Mouse::at(x, 20, MouseButton::Left))));
            while !cmd.is_none() {
                cmd = step_anim(&mut m, &clock, cmd);
            }
            assert!(m.is_dragging(), "{name}");
            assert!(!clock.has_active(), "{name}");

            shrink(&mut m, &long);
            assert!(!m.is_dragging(), "{name}");
            restore(&mut m, &long);
            assert!(!m.is_dragging(), "{name}");
            assert!(!m.view().contains('│'), "{name}");
            let (handled, _) =
                m.update(&msg(MouseMotionMsg(Mouse::at(x - 8, 23, MouseButton::Left))));
            assert!(!handled, "{name}");
            assert_eq!(0, m.scroll_offset(), "{name}");
        }
    }
}

#[test]
fn scrollbar_hover_clamps_to_pane() {
    let (mut m, _, _) = animation_fixture();
    let row = m.y_pos;
    let sb_x = m.scrollbar_x();

    m.set_scrollbar_pointer(sb_x, row);
    assert!(m.pointer_over_scrollbar());

    m.set_scrollbar_pointer(sb_x + 1, row);
    assert!(m.pointer_over_scrollbar());

    m.set_scrollbar_pointer(sb_x + 2, row);
    assert!(!m.pointer_over_scrollbar());
}

#[test]
fn compose_nodiscardview_equivalence() {
    let _g = styles::test_lock();
    let test_lines = [
        String::new(),
        "plain".into(),
        "\x1b[31mred\x1b[0m and \x1b[1;4mbold-underline\x1b[0m".into(),
        "日本語の広い文字と絵文字🎉🚀".into(),
        "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ tail".into(),
        "x".repeat(120),
        format!("\x1b[32m{}\x1b[0m", "g".repeat(80)),
        "tab\tsep".into(),
        "trailing spaces   ".into(),
        "flag 🇫🇷 zwj 👨‍👩‍👧".into(),
    ];

    for (name, reserve_space, width, height, total_height, offset) in [
        ("scrollbar", false, 40usize, 6usize, 60usize, 7usize),
        ("scrollbar+reserve", true, 40, 6, 60, 7),
        ("reserve-no-scrollbar", true, 40, 12, 10, 0),
        ("plain", false, 40, 12, 10, 0),
        ("plain-narrow", false, 8, 3, 3, 0),
        ("scrollbar-narrow", false, 8, 3, 30, 0),
        ("scrollbar-short-window", false, 60, 20, 30, 25),
    ] {
        let mut m = Model::new().with_reserve_scrollbar_space(reserve_space);
        m.set_size(width, height);
        let content: Vec<String> = (0..total_height)
            .map(|i| test_lines[i % test_lines.len()].clone())
            .collect();
        m.set_content(content.clone(), total_height);
        m.set_scroll_offset(offset);
        m.sync_scrollbar();

        let n_lines = if !m.needs_scrollbar() {
            m.height.min(content.len().saturating_sub(m.scroll_offset))
        } else {
            m.height
        };
        let window: Vec<String> = (0..n_lines)
            .map(|i| content.get(m.scroll_offset + i).cloned().unwrap_or_default())
            .collect();

        for base_line in [Some(m.scroll_offset), None] {
            let want = compose_reference(&mut m, window.clone());
            let got = m.compose(&window, base_line);
            assert_eq!(ansi::strip(&want), ansi::strip(&got), "{name}");
        }

        let restyled: Vec<String> = window.iter().map(|l| format!("\x1b[7m{l}\x1b[0m")).collect();
        let want = compose_reference(&mut m, restyled.clone());
        let got = m.compose(&restyled, Some(m.scroll_offset));
        assert_eq!(ansi::strip(&want), ansi::strip(&got), "{name} restyled");

        let want_empty = compose_reference(&mut m, Vec::new());
        let got_empty = m.compose(&[], None);
        assert_eq!(ansi::strip(&want_empty), ansi::strip(&got_empty), "{name} empty");
    }
}
