use super::*;
use crate::animation::CHAT_SPINNER_FRAME_DURATION;

#[test]
fn test_default_collapsed_and_expansion_reveals_and_maps_visible_child_rows() {
    let _guard = styles::test_lock();
    let (clock, ar) = fake_runtime();
    let child = ChildHandle::new(FakeView::new("zero\none\ntwo\nthree"));
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(60, 20);
    let items = vec![child.item(7)];
    model.set_items(items);

    assert!(!model.is_expanded());
    assert!(
        ansi::strip(&model.view()).starts_with("  Work [+]"),
        "header uses the shared two-cell transcript gutter"
    );
    assert_eq!(1, model.height());
    assert!(model.rows().is_empty());
    assert_eq!(
        0,
        child.lock().views,
        "collapsed rendering must not render hidden children"
    );

    model.set_expanded(true);
    assert_eq!(
        1,
        model.height(),
        "transition begins at the collapsed height"
    );
    advance(&ar, &mut model, &clock, Duration::from_millis(70));
    assert!(model.height() > 1);
    assert!(model.height() <= 6);
    let rows = model.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].start, 2,
        "one blank row separates the header from its first child"
    );
    assert_eq!(rows[0].end, model.height());
    for line in rows[0].start..rows[0].end {
        let (source, local) = model.source_at(line).expect("expected a mapped source row");
        assert_eq!(7, source);
        assert_eq!(line - 2, local);
    }
    assert!(
        !model.wheel_at(0, 2, 1),
        "header isn't a child wheel target"
    );
    assert!(
        !model.wheel_at(1, 2, 1),
        "the header spacer is not a child wheel target"
    );
    assert!(
        !model.wheel_at(2, 0, 1),
        "first left margin does not forward wheel events"
    );
    assert!(
        !model.wheel_at(2, 1, 1),
        "second left margin does not forward wheel events"
    );
    assert!(model.wheel_at(2, 2, 1));
    assert_eq!(
        vec![0],
        child.lock().wheel_cols.clone(),
        "wheel coordinates are translated to the source view"
    );

    while model.disclosure.needs_tick() {
        advance(&ar, &mut model, &clock, Duration::from_millis(30));
    }
    assert_eq!(6, model.height());
    assert_eq!(
        1,
        child.lock().views,
        "body cache prevents redundant child rendering"
    );

    model.set_expanded(false);
    assert_eq!(6, model.height(), "collapse starts from the current height");
    while model.disclosure.needs_tick() {
        advance(&ar, &mut model, &clock, Duration::from_millis(30));
    }
    assert_eq!(1, model.height());
    assert!(model.rows().is_empty());
    model.stop_animation();
    assert_eq!(0, ar.active_count());
}

#[test]
fn test_invalidation_and_status_do_not_double_update_or_stale_header() {
    let _guard = styles::test_lock();
    let (clock, ar) = fake_runtime();
    let child = ChildHandle::new(FakeView::new("first\nsecond"));
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(80, 20);
    let items = vec![child.item(1)];
    model.set_items(items);
    model.set_expanded(true);
    while model.disclosure.needs_tick() {
        advance(&ar, &mut model, &clock, Duration::from_millis(50));
    }
    let _ = model.view();
    assert_eq!(1, child.lock().views);

    model.set_status(Status {
        active: true,
        tool_count: 2,
        ..Default::default()
    });
    assert!(ansi::strip(&model.view()).contains("Working"));
    assert!(ansi::strip(&model.view()).contains("(2 tools)"));
    assert_eq!(
        1,
        child.lock().views,
        "status/header changes must not rerender cached child body"
    );
    advance(&ar, &mut model, &clock, CHAT_SPINNER_FRAME_DURATION);
    assert!(ansi::strip(&model.view()).contains("Working"));
    assert_eq!(
        1,
        child.lock().views,
        "spinner ticks must only recompose the header"
    );

    child.lock().text = "changed\nchild".into();
    model.invalidate();
    assert!(model.view().contains("changed"));
    assert_eq!(2, child.lock().views);

    let replacement = ChildHandle::new(FakeView::new("replacement"));
    let items = vec![replacement.item(1)];
    model.set_items(items);
    assert!(model.view().contains("replacement"));
    assert_eq!(1, replacement.lock().views);
    model.set_status(Status::default());
    model.stop_animation();
    assert_eq!(0, ar.active_count());
}

#[test]
fn test_header_spinner_precedes_working_and_counts_tools() {
    let _guard = styles::test_lock();
    struct Case {
        name: &'static str,
        status: Status,
        expanded: bool,
        want: &'static str,
    }
    let cases = [
        Case {
            name: "reasoning only",
            status: Status::default(),
            expanded: false,
            want: "  Work [+]",
        },
        Case {
            name: "active without tools",
            status: Status {
                active: true,
                ..Default::default()
            },
            expanded: false,
            want: "  %s Working [+]",
        },
        Case {
            name: "active singular",
            status: Status {
                active: true,
                tool_count: 1,
                elapsed: Duration::from_secs(60),
                ..Default::default()
            },
            expanded: false,
            want: "  %s Working [+] (1 tool)",
        },
        Case {
            name: "active plural expanded",
            status: Status {
                active: true,
                tool_count: 2,
                ..Default::default()
            },
            expanded: true,
            want: "  %s Working [-] (2 tools)",
        },
        Case {
            name: "settled singular",
            status: Status {
                tool_count: 1,
                ..Default::default()
            },
            expanded: false,
            want: "  Work [+] (1 tool)",
        },
        Case {
            name: "settled sub-second",
            status: Status {
                elapsed: Duration::from_millis(999),
                ..Default::default()
            },
            expanded: false,
            want: "  Work [+]",
        },
        Case {
            name: "settled plural elapsed",
            status: Status {
                tool_count: 12,
                elapsed: Duration::from_millis(3200),
                ..Default::default()
            },
            expanded: false,
            want: "  Work [+] (12 tools) · 3s",
        },
    ];
    for tc in cases {
        let (_clock, ar) = fake_runtime();
        let mut model = WorkBlock::new(ar);
        model.set_expanded(tc.expanded);
        model.set_status(tc.status.clone());
        let want = tc.want.replace("%s", model.spinner.raw_frame());
        assert_eq!(want, ansi::strip(&model.header()), "{}", tc.name);
        let label = if tc.status.active { "Working" } else { "Work" };
        assert!(
            model.header().contains(&work_header_style().render(label)),
            "{}",
            tc.name
        );
        let indicator = if tc.expanded { " [-]" } else { " [+]" };
        assert!(
            model.header().contains(
                &styles::current()
                    .muted_style
                    .clone()
                    .bold(true)
                    .render(indicator)
            ),
            "{}",
            tc.name
        );
        for width in [0usize, 1, 4, 8, 16, 24] {
            model.set_size(width, 20);
            let header = ansi::strip(&model.header());
            assert!(ansi::string_width(&header) <= width, "{}", tc.name);
            assert!(!header.contains('\n'), "{}", tc.name);
        }
        model.stop_animation();
    }
}

#[test]
fn test_expanded_body_resizes_children_for_both_margins_and_narrow_widths() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let child = ChildHandle::new(FakeView::new("x".repeat(18)));
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(22, 10);
    let items = vec![child.item(1)];
    model.set_items(items);
    model.set_expanded_immediately(true);
    let view = ansi::strip(&model.view());
    let lines: Vec<&str> = view.split('\n').collect();
    let line = lines[2];
    assert_eq!(
        18,
        child.lock().width,
        "child source owns its reduced render width"
    );
    assert_eq!(
        22,
        ansi::string_width(line),
        "visible body line includes left and right margins"
    );
    assert!(line.starts_with(' '));
    assert!(line.ends_with(' '));
    assert_eq!(
        18,
        ansi::string_width(&line[2..20]),
        "the complete source row, not a clipped full-width row, is nested"
    );

    child.lock().text = "x".repeat(6);
    model.set_size(9, 10);
    assert_eq!(7, child.lock().width);
    let resized = ansi::strip(&model.view());
    assert!(
        resized.contains('x'),
        "a resize invalidates prior cached child rendering"
    );
    for rendered_line in resized.split('\n') {
        assert!(ansi::string_width(rendered_line) <= 9);
    }
    assert_eq!(2, child.lock().views);
    model.stop_animation();
}

#[test]
fn test_work_header_theme_uses_accent_and_remains_bold_italic_after_theme_switch() {
    let _guard = styles::test_lock();
    let original = styles::current_theme();
    struct ThemeRestorer(Arc<styles::Theme>);
    impl Drop for ThemeRestorer {
        fn drop(&mut self) {
            styles::apply_theme(Some(Arc::clone(&self.0)));
        }
    }
    let _restorer = ThemeRestorer(original);

    let mut theme = styles::default_theme();
    theme.colors.accent = "#e719a5".into();
    styles::apply_theme(Some(Arc::new(theme)));

    let mut model = WorkBlock::new(Runtime::new());
    model.set_status(Status {
        active: true,
        ..Default::default()
    });
    let header = model.header();
    assert!(header.contains(&work_header_style().render("Working")));
    assert!(work_header_style().get_bold());
    assert!(work_header_style().get_italic());
    let (r, g, b) = styles::color_to_rgb(work_header_style().get_foreground());
    assert_eq!("#e719a5", styles::rgb_to_hex(r, g, b));

    styles::apply_theme(Some(Arc::new(styles::default_theme())));
    let mut changed = WorkBlock::new(Runtime::new());
    changed.set_status(Status {
        active: true,
        ..Default::default()
    });
    let changed_header = changed.header();
    assert!(changed_header.contains(&work_header_style().render("Working")));
    assert!(work_header_style().get_bold());
    assert!(work_header_style().get_italic());
    let (r, g, b) = styles::color_to_rgb(work_header_style().get_foreground());
    assert_ne!("#e719a5", styles::rgb_to_hex(r, g, b));
    changed.stop_animation();
    model.stop_animation();
}

#[test]
fn test_thinking_style_disclosure_toggles_at_indicator() {
    let _guard = styles::test_lock();
    for active in [false, true] {
        let ar = Runtime::new();
        let child = ChildHandle::new(FakeView::new("child body"));
        let mut model = WorkBlock::new(Arc::clone(&ar));
        let items = vec![child.item(1)];
        model.set_items(items);
        model.set_status(Status {
            active,
            tool_count: 1,
            ..Default::default()
        });
        let header = ansi::strip(&model.header());
        let prefix = header.split_once("[+]").map(|(p, _)| p).unwrap_or("");
        let col = ansi::string_width(prefix) + 1;
        assert!(model.is_toggle_at(0, col));
        model.toggle_at(0, col);
        assert!(model.expanded());
        assert!(ansi::strip(&model.header()).contains("[-] (1 tool)"));
        model.set_size(81, 20);
        assert!(model.view().contains("child body"));
        model.toggle_at(0, col);
        assert!(!model.expanded());
        assert!(ansi::strip(&model.header()).contains("[+] (1 tool)"));
        model.set_size(80, 20);
        assert!(!model.view().contains("child body"));
        model.stop_animation();
    }
}

#[test]
fn test_section_spacing_preserves_child_row_mappings() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let child = ChildHandle::new(FakeView::new("first child line\nlast child line"));
    let next = ChildHandle::new(FakeView::new("next item"));
    let mut model = WorkBlock::new(Arc::clone(&ar));
    let items = vec![child.item(8), next.item(9)];
    model.set_items(items);
    model.set_expanded_immediately(true);
    let view = ansi::strip(&model.view());
    assert!(!view.contains("Earlier reply"));
    assert!(view.contains("last child line"));
    assert!(
        view.contains("\n\n"),
        "each source section has a consistent blank line before the next"
    );
    let first_line = view.find("first child line").expect("first line");
    let last_line = view.find("last child line").expect("last line");
    assert!(last_line > first_line);
    let first_row = view[..first_line].matches('\n').count();
    let last_row = view[..last_line].matches('\n').count();
    let (source, local) = model.source_at(first_row).expect("mapped first row");
    assert_eq!(8, source);
    assert_eq!(0, local);
    let lines: Vec<&str> = view.split('\n').collect();
    assert!(
        lines[first_row].starts_with(' '),
        "expanded child output has a left gutter"
    );
    assert_eq!(
        model.width,
        ansi::string_width(lines[first_row]),
        "expanded child rows fill both gutters without clipping"
    );
    let (source, local) = model
        .source_at(last_row)
        .expect("the final source line remains in the child hit range");
    assert_eq!(8, source);
    assert_eq!(1, local);
    let rows = model.rows();
    assert_eq!(2, rows[0].start);
    assert_eq!(
        rows[0].end + 1,
        rows[1].start,
        "one blank row separates source sections"
    );
    model.stop_animation();
    ar.stop();
}

#[test]
fn test_child_toggle_uses_source_owned_column_and_does_not_hit_margins() {
    let _guard = styles::test_lock();
    let child = ChildHandle::new(FakeView::new("toggle child"));
    let mut model = WorkBlock::new(Runtime::new());
    model.set_size(40, 10);
    let items = vec![child.item(7)];
    model.set_items(items);
    model.set_expanded_immediately(true);
    let rows = model.rows();
    assert_eq!(1, rows.len());
    let line = rows[0].start;
    assert!(
        !model.is_toggle_at(line, 0),
        "left margin does not fall through to child toggle"
    );
    assert!(
        !model.is_toggle_at(line, 1),
        "second left margin cell stays inert"
    );
    assert!(
        model.is_toggle_at(line, 2),
        "child column zero moves inside the composite"
    );
    model.toggle_at(line, 2);
    assert_eq!(vec![0], child.lock().toggle_cols.clone());
    assert_eq!(1, child.lock().toggle_count);
    assert!(
        !model.is_toggle_at(line, 39),
        "right margin does not fall through to child toggle"
    );
    model.stop_animation();
}

#[test]
fn test_fold_candidate_is_bounded_inert_and_uses_canonical_duration() {
    let _guard = styles::test_lock();
    let (clock, ar) = fake_runtime();
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(40, 20);
    model.fold_candidate(
        12,
        "first response line\nsecond response line\nthird response line\nfourth response line",
    );
    let initial = ansi::strip(&model.view());
    assert!(initial.contains("first response line"));
    assert!(initial.contains("third response line"));
    assert!(!initial.contains("fourth response line"));
    assert_eq!(3, model.fold_rows);
    assert!(
        model.source_at(1).is_none(),
        "excerpt lines are inert rather than mapped to hidden source content"
    );
    assert_eq!(SHORT_DURATION, model.fold.duration());
    advance(&ar, &mut model, &clock, SHORT_DURATION);
    assert!(!ansi::strip(&model.view()).contains("first response line"));
    model.stop_animation();
    assert_eq!(0, ar.active_count());
}

#[test]
fn test_width_change_settles_disclosure_and_bounds_header() {
    let _guard = styles::test_lock();
    let child = ChildHandle::new(FakeView::new("body ".repeat(10)));
    let mut model = WorkBlock::new(Runtime::new());
    let items = vec![child.item(0)];
    model.set_items(items);
    model.set_expanded(true);
    model.set_size(18, 10);
    let view = model.view();
    let first = view.split('\n').next().unwrap();
    assert!(ansi::string_width(&ansi::strip(first)) <= 18);
    assert!(!model.disclosure.needs_tick());
    model.stop_animation();
}

#[test]
fn test_invalidate_source_and_set_items_reuse_unchanged_rendered_children() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let first = ChildHandle::new(FakeView::new("first child"));
    let second = ChildHandle::new(FakeView::new("second child"));
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(80, 20);
    let items = vec![first.item(1), second.item(2)];
    model.set_items(items);
    model.set_expanded(true);
    model.set_size(81, 20); // resize settles the disclosure to its expanded target
    assert!(model.view().contains("first child"));
    assert_eq!(1, first.lock().views);
    assert_eq!(1, second.lock().views);

    first.lock().text = "first updated".into();
    model.invalidate_source(1);
    assert!(model.view().contains("first updated"));
    assert_eq!(2, first.lock().views);
    assert_eq!(
        1,
        second.lock().views,
        "targeted invalidation preserves unrelated child render cache"
    );

    let items = vec![second.item(2), first.item(1)];
    model.set_items(items);
    assert!(model.view().contains("first updated"));
    assert_eq!(
        2,
        first.lock().views,
        "reordered unchanged pointer reuses its output"
    );
    assert_eq!(1, second.lock().views, "same-pointer output remains cached");

    let replacement = ChildHandle::new(FakeView::new("replacement child"));
    let items = vec![replacement.item(2), first.item(1)];
    model.set_items(items);
    assert!(model.view().contains("replacement child"));
    assert_eq!(1, replacement.lock().views, "replaced pointer renders once");
    assert_eq!(
        2,
        first.lock().views,
        "unchanged sibling remains cached after pointer replacement"
    );
    model.stop_animation();
    ar.stop();
}

#[test]
fn test_set_items_growing_long_loop_list_remains_collapsed_and_lazy() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let mut model = WorkBlock::new(Arc::clone(&ar));
    let mut items: Vec<Item> = Vec::with_capacity(1001);
    let mut children: Vec<ChildHandle<FakeView>> = Vec::with_capacity(1000);
    for i in 0..1000 {
        let child = ChildHandle::new(FakeView::new("hidden source child"));
        items.push(child.item(i));
        children.push(child);
    }
    model.set_size(100, 30);
    model.set_items(items.clone());
    assert_eq!(1, model.height());
    assert!(model.rows().is_empty());
    for child in &children {
        assert_eq!(
            0,
            child.lock().views,
            "collapsed work list must not render hidden chronology"
        );
    }
    items.push(ChildHandle::new(FakeView::new("new")).item(1000));
    model.set_items(items);
    assert_eq!(1, model.height());
    assert!(model.rows().is_empty());
    for child in &children {
        assert_eq!(0, child.lock().views);
    }
    model.stop_animation();
    ar.stop();
}

#[test]
fn test_stop_animation_clears_cancelled_fold_preview() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.fold_candidate(3, "candidate being folded");
    assert!(ansi::strip(&model.view()).contains("candidate being folded"));
    model.stop_animation();
    assert!(!ansi::strip(&model.view()).contains("candidate being folded"));
    assert!(!model.needs_tick());
    ar.stop();
}

#[test]
fn test_wrapped_reasoning_inside_expanded_work_has_no_disclosure() {
    let _guard = styles::test_lock();
    for width in [80usize, 12, 8, 4, 3] {
        let ar = Runtime::new();
        let child = reasoning_child(&ar, "wrapped", &"- reasoning content\n".repeat(12));
        let mut block = WorkBlock::new(Arc::clone(&ar));
        block.set_size(width, 0);
        let items = vec![child.item(7)];
        block.set_items(items);
        block.set_expanded_immediately(true);
        let rows = block.rows();
        assert_eq!(1, rows.len());
        let view = ansi::strip(&block.view());
        let lines: Vec<&str> = view.split('\n').collect();
        for (line, content) in lines
            .iter()
            .enumerate()
            .take(rows[0].end)
            .skip(rows[0].start)
        {
            assert!(
                !content.contains('['),
                "hosted reasoning shows no nested disclosure at width {width}"
            );
            for col in 0..width {
                assert!(
                    !block.is_toggle_at(line, col),
                    "hosted reasoning content at ({line},{col}) does not toggle"
                );
            }
        }
        // Narrow frames leave no room for reasoning text below width 8, so only wider blocks must show every wrapped line.
        if width >= 8 {
            let content = (rows[0].start..rows[0].end)
                .filter(|&line| !lines[line].trim().is_empty())
                .count();
            assert!(
                content >= 12,
                "every wrapped reasoning line stays visible at width {width}"
            );
        }
        block.stop_animation();
        child.lock().stop_animation();
        ar.stop();
    }
}
