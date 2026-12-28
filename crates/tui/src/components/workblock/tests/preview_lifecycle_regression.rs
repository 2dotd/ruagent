use super::*;
use crate::lipgloss::Style;

struct PreviewSource {
    fake: FakeView,
    lines: Vec<String>,
}

impl Sizeable for PreviewSource {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.fake.set_size(width, height)
    }
}

impl LayoutModel for PreviewSource {
    fn init(&mut self) -> Cmd {
        self.fake.init()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.fake.update(msg)
    }

    fn view(&mut self) -> String {
        self.fake.view()
    }

    fn wheel_at(&mut self, line: usize, col: usize, delta: isize) -> bool {
        self.fake.wheel_at(line, col, delta)
    }

    fn is_toggle_at(&self, line: usize, col: usize) -> bool {
        self.fake.is_toggle_at(line, col)
    }

    fn toggle_at(&mut self, line: usize, col: usize) {
        self.fake.toggle_at(line, col)
    }

    fn set_hovered_at(&mut self, line: isize, hovered: bool) -> bool {
        self.fake.set_hovered_at(line, hovered)
    }

    fn preview_lines(&mut self) -> Option<(Vec<String>, bool)> {
        Some((self.lines.clone(), false))
    }

    fn reasoning_active(&self) -> bool {
        true
    }

    fn adopt_work_owner(&mut self, _owner: u64) {}

    fn release_work_owner(&mut self, _owner: u64) {}
}

#[test]
fn test_live_preview_reveal_keeps_deadline_geometry_and_shifted_rows() {
    let _guard = styles::test_lock();
    for width in [3usize, 12, 60] {
        let (clock, ar) = fake_runtime();
        let mut m = WorkBlock::new(Arc::clone(&ar));
        m.set_size(width, 20);
        let child = reasoning_child(&ar, "preview", "a");
        child.lock().set_reasoning_active(true);
        let items = vec![child.item(1)];
        m.set_items(items);
        m.set_status(Status {
            active: true,
            ..Default::default()
        });
        child.lock().append_reasoning("\n\nb");
        m.invalidate_source(1);
        assert!(m.preview_fade.running());
        assert_eq!(vec![PREVIEW_SETTLED, Some(ar.now())], m.preview_reveal_at);
        let reveal_b = ar.now();
        assert_eq!(
            4,
            m.height(),
            "live preview reserves its bounded row budget"
        );
        let generation = m.visual_generation();
        advance(&ar, &mut m, &clock, Duration::from_millis(80));
        assert!(m.visual_generation() > generation);
        child.lock().append_reasoning("c\n\nd\n\ne");
        m.invalidate_source(1);
        assert_eq!(
            Some(reveal_b),
            m.preview_reveal_at[0],
            "a growing row never restarts its reveal"
        );
        let now = ar.now();
        assert_eq!(
            vec![Some(now), Some(now)],
            m.preview_reveal_at[1..].to_vec(),
            "distinct arrivals start their own reveal"
        );
        assert_eq!(4, m.height());
        let view = m.view();
        for row in view.split('\n').skip(1) {
            assert_eq!(
                width,
                ansi::string_width(row),
                "opacity never changes width, even at narrow widths"
            );
        }
        advance(&ar, &mut m, &clock, Duration::from_secs(1));
        assert!(!m.preview_fade.running());
        child.lock().append_reasoning("\n\nf");
        m.invalidate_source(1);
        assert_eq!(
            vec![PREVIEW_SETTLED, PREVIEW_SETTLED, Some(ar.now())],
            m.preview_reveal_at,
            "shifted tail rows do not re-fade"
        );
        m.set_status(Status::default());
        advance(&ar, &mut m, &clock, Duration::from_secs(1));
        assert!(!m.needs_tick());
        assert_eq!(
            0,
            ar.active_count(),
            "completed preview releases its transition and spinner"
        );
        m.stop_animation();
        ar.stop();
    }
}

#[test]
fn test_preview_lifecycle_snaps_on_resize_hide_expand_and_replay() {
    let _guard = styles::test_lock();
    for stop in ["resize", "hide", "expand", "settle"] {
        let ar = Runtime::new();
        let mut m = WorkBlock::new(Arc::clone(&ar));
        let child = reasoning_child(&ar, "preview", "a");
        child.lock().set_reasoning_active(true);
        let items = vec![child.item(1)];
        m.set_items(items);
        assert_eq!(
            0,
            ar.active_count(),
            "replayed reasoning is immediately settled"
        );
        m.set_status(Status {
            active: true,
            waiting: "Waiting for approval".into(),
            ..Default::default()
        });
        child.lock().append_reasoning("\n\nb");
        m.invalidate_source(1);
        assert!(m.preview_fade.running());
        match stop {
            "resize" => {
                m.set_size(20, 10);
            }
            "hide" => m.stop_animation(),
            "expand" => m.set_expanded_immediately(true),
            "settle" => {
                m.set_status(Status::default());
                m.set_size(20, 10);
            }
            _ => unreachable!(),
        }
        assert!(!m.preview_fade.running());
        assert_eq!(0, ar.active_count());
        assert!(
            !m.needs_tick(),
            "waiting status alone must not request ticks"
        );
        if stop == "hide" {
            child.lock().append_reasoning("\n\nthree");
            m.invalidate_source(1);
            let _ = m.resume_animation();
            assert_eq!(
                0,
                ar.active_count(),
                "hidden arrivals and waiting resume do not start stale animations"
            );
        }
        m.stop_animation();
        ar.stop();
    }
}

#[test]
fn test_live_preview_does_not_shrink_between_chunks_or_restart_on_unchanged_invalidation() {
    let _guard = styles::test_lock();
    let (clock, ar) = fake_runtime();
    let mut m = WorkBlock::new(Arc::clone(&ar));
    let child = ChildHandle::new(PreviewSource {
        fake: FakeView::default(),
        lines: vec!["first".into()],
    });
    let items = vec![child.item(1)];
    m.set_items(items);
    m.set_status(Status {
        active: true,
        ..Default::default()
    });
    assert_eq!(4, m.height());
    child.lock().lines = vec!["first".into(), "second".into()];
    m.invalidate_source(1);
    advance(&ar, &mut m, &clock, Duration::from_millis(80));
    let elapsed = m.preview_fade.elapsed();
    m.invalidate_source(1);
    let items = vec![child.item(1)];
    m.set_items(items);
    assert_eq!(
        elapsed,
        m.preview_fade.elapsed(),
        "projection rebuilds and unchanged invalidations preserve the clock"
    );
    child.lock().lines.clear();
    m.invalidate_source(1);
    assert_eq!(
        4,
        m.height(),
        "transient empty markdown tail cannot shrink live geometry"
    );
    assert!(
        ansi::strip(&m.view()).contains("first"),
        "a transient empty tail retains paint until retirement"
    );
    child.lock().lines = vec!["last".into()];
    m.invalidate_source(1);
    assert_eq!(4, m.height());
    m.set_status(Status::default());
    advance(&ar, &mut m, &clock, Duration::from_secs(1));
    assert_eq!(
        2,
        m.height(),
        "settlement retains the latest actual row without live padding"
    );
    assert!(ansi::strip(&m.view()).contains("last"));
    assert_eq!(0, ar.active_count());
    m.stop_animation();
    ar.stop();
}

// A source reset/deletion is authoritative, unlike a pause for tools. Preserve
// its paint only for retirement, then release both text and reserved rows.
#[test]
fn test_empty_and_deleted_preview_sources_retire_without_losing_paint() {
    let _guard = styles::test_lock();
    for mutation in ["empty", "delete", "replace"] {
        let (clock, ar) = fake_runtime();
        let mut m = WorkBlock::new(Arc::clone(&ar));
        let child = reasoning_child(&ar, "r", "one\n\ntwo\n\nthree");
        child.lock().set_reasoning_active(true);
        let items = vec![child.item(1)];
        m.set_items(items);
        m.set_status(Status {
            active: true,
            waiting: "Waiting".into(),
            ..Default::default()
        });
        advance(&ar, &mut m, &clock, Duration::from_secs(1));
        let before = ansi::strip(&m.view());
        match mutation {
            "empty" => {
                child.lock().clear_reasoning();
                m.invalidate_source(1);
            }
            "delete" => {
                m.set_items(Vec::new());
            }
            "replace" => {
                let replacement = reasoning_child(&ar, "empty", "");
                replacement.lock().set_reasoning_active(true);
                let items = vec![replacement.item(1)];
                m.set_items(items);
            }
            _ => unreachable!(),
        }
        assert_eq!(
            before,
            ansi::strip(&m.view()),
            "retirement keeps the last painted rows"
        );
        assert!(m.preview_retire.running());
        let deadline = ar.now() + m.preview_retire.duration() - m.preview_retire.elapsed();
        advance(&ar, &mut m, &clock, Duration::from_millis(80));
        m.invalidate();
        assert_eq!(
            deadline,
            ar.now() + m.preview_retire.duration() - m.preview_retire.elapsed(),
            "unchanged empty sources cannot restart retirement"
        );
        advance(&ar, &mut m, &clock, Duration::from_secs(1));
        assert_eq!(
            1,
            m.height(),
            "empty sources cannot retain blank rows forever"
        );
        assert!(!m.needs_tick());
        m.stop_animation();
        let _ = m.resume_animation();
        m.set_size(12, 4);
        assert_eq!(
            1,
            m.height(),
            "resume/resize cannot resurrect cleared content"
        );
        ar.stop();
    }
}

#[test]
fn test_clearing_only_active_child_falls_back_to_settled_history_preview() {
    let _guard = styles::test_lock();
    let (clock, ar) = fake_runtime();
    let mut m = WorkBlock::new(Arc::clone(&ar));
    let history = reasoning_child(&ar, "history", "settled history");
    let live = reasoning_child(&ar, "live", "live tail");
    live.lock().set_reasoning_active(true);
    let items = vec![history.item(1), live.item(2)];
    m.set_items(items);
    m.set_status(Status {
        active: true,
        waiting: "Waiting".into(),
        ..Default::default()
    });
    advance(&ar, &mut m, &clock, Duration::from_secs(1));
    live.lock().clear_reasoning();
    m.invalidate_source(2);
    assert!(
        ansi::strip(&m.view()).contains("settled history"),
        "source clearing exposes the remaining displayable tail"
    );
    advance(&ar, &mut m, &clock, Duration::from_secs(1));
    assert_eq!(2, m.height(), "settled history uses only its actual row");
    assert_eq!(vec!["settled history".to_string()], m.preview_lines);
    m.invalidate();
    assert_eq!(2, m.height());
    m.stop_animation();
    ar.stop();
}

// A distinct row arriving mid-reveal must fade in over its own full duration
// instead of joining the in-flight row near full opacity. The in-flight row
// keeps its deadline, and a header status refresh at that deadline neither
// restarts nor cancels the late row. The overflow cue stays independent.
#[test]
fn test_late_preview_row_reveals_over_its_own_duration() {
    let _guard = styles::test_lock();
    let (clock, ar) = fake_runtime();
    let mut m = WorkBlock::new(Arc::clone(&ar));
    m.set_size(60, 20);
    let child = reasoning_child(&ar, "late", "one\n\ntwo\n\nthree");
    child.lock().set_reasoning_active(true);
    let items = vec![child.item(1)];
    m.set_items(items);
    m.set_status(Status {
        active: true,
        ..Default::default()
    });
    advance(&ar, &mut m, &clock, Duration::from_secs(1));
    assert!(!m.preview_fade.running());

    // Rows are compared by their opening SGR so source padding does not matter.
    let styled = |s: &Style, text: &str| -> String {
        let rendered = s.clone().render("X");
        let (prefix, _) = rendered.split_once('X').unwrap_or((&rendered, ""));
        format!("{prefix}{text}")
    };
    let style = styles::current().muted_style.clone().italic(true);
    let plain = |text: &str| styled(&style, text);
    let faint = |text: &str| styled(&style.clone().faint(true), text);
    let at = |text: &str, opacity: f64| {
        styled(
            &fade_preview(style.clone(), opacity, &styles::current()),
            text,
        )
    };

    child.lock().append_reasoning("\n\nfour");
    m.invalidate_source(1);
    let start = ar.now();
    let old_deadline = start + SHORT_DURATION;
    assert!(
        row_containing(&m.view(), "four").contains(&at("four", 0.0)),
        "an arrival starts at the background"
    );
    assert!(
        row_containing(&m.view(), "two").contains(&faint("two")),
        "overflow cue marks the first row only"
    );

    advance(&ar, &mut m, &clock, Duration::from_millis(250));
    child.lock().append_reasoning(" grows");
    m.invalidate_source(1);
    child.lock().append_reasoning("\n\nfive");
    m.invalidate_source(1);
    let late = ar.now();
    assert_eq!(
        Some(start),
        m.preview_reveal_at[1],
        "the in-flight row keeps its clock"
    );
    assert_eq!(Some(late), m.preview_reveal_at[2]);
    assert!(
        row_containing(&m.view(), "five").contains(&at("five", 0.0)),
        "a late row does not pop in at the shared opacity"
    );

    advance(&ar, &mut m, &clock, old_deadline - ar.now());
    assert!(ar.now() >= old_deadline);
    m.set_status(Status {
        active: true,
        tool_count: 1,
        ..Default::default()
    });
    assert_eq!(
        Some(late),
        m.preview_reveal_at[2],
        "a status refresh at the old deadline does not restart the late row"
    );
    assert!(
        m.preview_fade.running(),
        "the late row keeps the lease past the old deadline"
    );
    assert!(
        row_containing(&m.view(), "four grows").contains(&plain("four grows")),
        "the in-flight row settles at its own deadline"
    );
    let progress = (ar.now() - late).as_secs_f64() / SHORT_DURATION.as_secs_f64();
    assert!(
        row_containing(&m.view(), "five").contains(&at("five", ease_out_cubic(progress))),
        "the late row is still revealing"
    );
    assert!(
        row_containing(&m.view(), "three").contains(&faint("three")),
        "overflow cue is independent of reveal"
    );

    advance(&ar, &mut m, &clock, late + SHORT_DURATION - ar.now());
    assert!(!m.preview_fade.running());
    assert!(row_containing(&m.view(), "five").contains(&plain("five")));
    m.stop_animation();
    ar.stop();
}
