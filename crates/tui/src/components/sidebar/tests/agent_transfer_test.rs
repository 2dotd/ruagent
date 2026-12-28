use super::*;
use crate::animation::CHAT;
use crate::messages::StreamCancelledMsg;
use ruagent_runtime::runtime::event::Event;
use std::collections::HashSet;

#[test]
fn test_transfer_panel_content_and_placement() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");

    let body = agent_body(&mut m);
    let idx = transfer_relation_index(&mut m);
    assert!(idx >= 0);
    let idx = idx as usize;

    assert_eq!(
        vec![
            "root", "root", "root", "",
            "Scout", "Scout", "Scout", "",
            "Coder", "Coder", "Coder",
            "", "", "", "",
        ],
        m.agent_line_owners
    );
    assert_eq!(15, body.len());
    assert_eq!(body.len() - 2, idx);
    assert!(body[body.len() - 4].trim().is_empty());

    let (top, relation, bottom) = (&body[idx - 1], &body[idx], &body[idx + 1]);
    assert!(top.starts_with(&format!("╭─ {TRANSFER_BOX_TITLE} ")));
    assert!(top.ends_with('╮'));
    assert!(relation.starts_with("│ "));
    assert!(relation.ends_with(" │"));
    assert!(relation.contains("Scout"));
    assert!(relation.contains("Coder"));
    assert!(relation.contains(TRANSFER_DOT));
    assert!(bottom.starts_with('╰'));
    assert!(bottom.ends_with('╯'));

    let cw = m.content_width(false);
    for line in [top, relation, bottom] {
        assert_eq!(cw, ansi_width(line));
    }

    let title = render_agent_panel(&mut m)[0].clone();
    assert!(title.contains("Agents ↔"));
}

#[test]
fn test_transfer_panel_below_roster_any_order() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("Coder", "anthropic", "claude-sonnet-4-6", "high"),
            agent_details("middle", "google", "gemini-flash", "off"),
            agent_details("Scout", "openai", "gpt-5.4-mini", "off"),
        ],
    );
    m.set_agent_switching(true, "Scout", "Coder");

    let body = agent_body(&mut m);
    let idx = transfer_relation_index(&mut m);
    assert!(idx >= 0);
    assert_eq!(
        vec![
            "Coder", "Coder", "Coder", "",
            "middle", "middle", "middle", "",
            "Scout", "Scout", "Scout",
            "", "", "", "",
        ],
        m.agent_line_owners
    );
    assert_eq!(body.len() - 2, idx as usize);

    let count = body.iter().filter(|l| l.contains(TRANSFER_ARROW_HEAD)).count();
    assert_eq!(1, count);
}

#[test]
fn test_transfer_panel_keeps_roster_markers() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.session_state.set_current_agent_name("Coder");
    m.set_agent_switching(true, "Scout", "Coder");

    let idx = transfer_relation_index(&mut m);
    assert!(idx >= 0);
    let idx = idx as usize;
    let (line1, _) = agent_lines(&mut m, "Coder");
    assert!(line1.contains('▶'));

    m.working_agent = "Coder".to_string();
    let (line1, _) = agent_lines(&mut m, "Coder");
    assert!(line1.contains(m.spinner.raw_frame()));

    let box_str = agent_body(&mut m)[idx - 1..=idx + 1].join("\n");
    assert!(!box_str.contains('▶'));
    for frame in CHAT.frames() {
        assert!(!box_str.contains(frame.as_str()));
    }
}

#[test]
fn test_transfer_panel_not_clickable() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    let _ = m.view();

    let relation_y = m
        .cached_lines
        .iter()
        .position(|l| ansi_strip(l).contains(TRANSFER_ARROW_HEAD))
        .expect("box renders in full view") as i32;

    let x = m.layout_cfg.padding_left as i32 + 2;
    for y in [relation_y - 2, relation_y - 1, relation_y, relation_y + 1] {
        let (result, name) = m.handle_click_type(x, y);
        assert_eq!(ClickResult::None, result);
        assert!(name.is_empty());
    }

    let mut clicked = HashSet::new();
    for y in 0..m.cached_lines.len() as i32 {
        let (r, n) = m.handle_click_type(x, y);
        if r == ClickResult::Agent {
            clicked.insert(n);
        }
    }
    assert!(clicked.contains("Scout"));
    assert!(clicked.contains("Coder"));
}

#[test]
fn test_transfer_panel_at_min_width() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(MIN_WIDTH, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");

    let cw = m.content_width(false);
    let body = agent_body(&mut m);
    let idx = transfer_relation_index(&mut m) as usize;
    for line in &body {
        assert!(ansi_width(line) <= cw);
    }
    let relation = &body[idx];
    assert!(relation.contains(TRANSFER_ARROW_HEAD));
    assert!(relation.contains(TRANSFER_DOT));
    assert!(relation.contains("Coder"));
    assert!(relation.contains("Sco…"));
}

#[test]
fn test_transfer_panel_truncates_long_names() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let from = "delegation-orchestrator";
    let to = "implementation-reviewer";
    let mut m = new_agent_panel_sidebar(
        MIN_WIDTH,
        &[
            agent_details(from, "openai", "gpt-5.4", "off"),
            agent_details(to, "anthropic", "claude-sonnet-4-6", "high"),
        ],
    );
    m.set_agent_switching(true, from, to);

    let cw = m.content_width(false);
    let body = agent_body(&mut m);
    let idx = transfer_relation_index(&mut m) as usize;
    for line in &body {
        assert!(ansi_width(line) <= cw);
    }
    assert!(body[idx].contains(TRANSFER_ARROW_HEAD));
    assert!(body[idx].contains('…'));
}

#[test]
fn test_transfer_panel_wide_unicode_names() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let from = "调度协调器智能体";
    let to = "代码实现者智能体";
    let mut m = new_agent_panel_sidebar(
        MIN_WIDTH,
        &[
            agent_details(from, "openai", "gpt-5.4", "off"),
            agent_details(to, "anthropic", "claude-sonnet-4-6", "high"),
        ],
    );
    m.set_agent_switching(true, from, to);

    let cw = m.content_width(false);
    let idx = transfer_relation_index(&mut m) as usize;
    let body = agent_body(&mut m);
    for line in &body {
        assert!(ansi_width(line) <= cw);
    }
    assert!(body[idx].contains(TRANSFER_ARROW_HEAD));
}

#[test]
fn test_transfer_panel_pathological_widths() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    let pres = m.visible_transfer().expect("visible transfer");
    for width in 1..=16 {
        for line in m.render_transfer_panel(&pres, width) {
            assert!(ansi_width(&line) <= width, "width {width}");
        }
    }
}

#[test]
fn test_transfer_collapsed_summary_fits_narrow_widths() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        ("delegation-orchestrator", "implementation-reviewer"),
        ("调度协调器智能体", "代码实现者智能体"),
    ];
    for (from, to) in cases {
        let mut m = new_agent_panel_sidebar(
            MIN_WIDTH,
            &[
                agent_details(from, "openai", "gpt-5.4", "off"),
                agent_details(to, "anthropic", "claude-sonnet-4-6", "high"),
            ],
        );
        m.set_mode(Mode::Collapsed);
        m.session_state.set_current_agent_name("");
        m.working_directory.clear();
        m.set_agent_switching(true, from, to);

        for width in 1..=30 {
            let summary = m.transfer_summary_collapsed(width);
            assert!(ansi_width(&summary) <= width);
        }

        let cw = m.content_width(false);
        let summary = ansi_strip(&m.transfer_summary_collapsed(cw));
        assert!(summary.contains(TRANSFER_ARROW_HEAD));
        assert!(summary.contains('…'));

        let vm = m.compute_collapsed_view_model(cw);
        let rendered = collapsed_view::render_collapsed_view(&vm);
        let lines: Vec<&str> = rendered.split('\n').collect();
        for line in &lines {
            assert!(ansi_width(line) <= cw);
        }
        assert!(m.collapsed_height(m.width) > lines.len());
    }
}

#[test]
fn test_transfer_animation_advances_across_ticks() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");

    let snapshot = |m: &mut Sidebar| -> String {
        let idx = transfer_relation_index(m) as usize;
        let relation = agent_body(m)[idx].clone();
        assert!(relation.contains("Scout"));
        assert!(relation.contains("Coder"));
        assert!(relation.contains(TRANSFER_ARROW_HEAD));
        relation
    };

    let first = snapshot(&mut m);
    let width = ansi_width(&first);
    let mut positions = HashSet::new();
    positions.insert(first);
    for _ in 0..(4 * TRANSFER_RAIL_CELLS) {
        tick_transfer_rail(&mut m);
        let relation = snapshot(&mut m);
        assert_eq!(width, ansi_width(&relation));
        positions.insert(relation);
    }
    assert!(positions.len() >= 3);
}

#[test]
fn test_transfer_animation_tick_keeps_layout_clean() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    let _ = m.view();
    assert!(!*m.layout_dirty.lock().unwrap());
    let lines_before = m.cached_lines.len();

    for _ in 0..2 {
        tick_transfer_rail(&mut m);
    }
    assert!(*m.cache_dirty.lock().unwrap());
    assert!(!*m.layout_dirty.lock().unwrap());

    let _ = m.view();
    assert_eq!(lines_before, m.cached_lines.len());
}

#[test]
fn test_transfer_stack_nested_restore() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("A", "openai", "gpt-5.4", "off"),
            agent_details("B", "anthropic", "opus", "high"),
            agent_details("C", "google", "gemini-flash", "off"),
        ],
    );

    m.set_agent_switching(true, "A", "B");
    for _ in 0..2 {
        tick_transfer_rail(&mut m);
    }
    assert_ne!(0, m.transfer_phase());

    m.set_agent_switching(true, "B", "C");
    assert_eq!(0, m.transfer_phase());
    let idx = transfer_relation_index(&mut m) as usize;
    assert!(agent_body(&mut m)[idx].contains("B ●──► C"));

    for _ in 0..2 {
        tick_transfer_rail(&mut m);
    }
    m.set_agent_switching(false, "C", "B");
    assert_eq!(0, m.transfer_phase());
    assert!(m.transfer_animation.is_active());
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));
    let idx = transfer_relation_index(&mut m) as usize;
    assert!(agent_body(&mut m)[idx].contains("C ●──► B"));

    expire_return(&mut m);
    assert_eq!(TRANSFER_BOX_TITLE, visible_box_title(&mut m));
    let idx = transfer_relation_index(&mut m) as usize;
    assert!(agent_body(&mut m)[idx].contains("A ●──► B"));
    assert!(m.transfer_animation.is_active());

    m.set_agent_switching(false, "B", "A");
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));
    expire_return(&mut m);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
    assert!(!render_agent_panel(&mut m)[0].contains('↔'));
}

#[test]
fn test_transfer_stack_out_of_order_stop() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("A", "openai", "gpt-5.4", "off"),
            agent_details("B", "anthropic", "opus", "high"),
            agent_details("C", "google", "gemini-flash", "off"),
        ],
    );

    m.set_agent_switching(true, "A", "B");
    m.set_agent_switching(true, "B", "C");
    tick_transfer_rail(&mut m);

    m.set_agent_switching(false, "B", "A");
    assert_eq!(1, m.agent_transfers.len());
    assert_eq!("B", m.agent_transfers[0].from);
    assert_eq!("C", m.agent_transfers[0].to);
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));

    expire_return(&mut m);
    let idx = transfer_relation_index(&mut m) as usize;
    assert!(agent_body(&mut m)[idx].contains("B ●──► C"));
    assert!(m.transfer_animation.is_active());

    m.set_agent_switching(false, "C", "B");
    expire_return(&mut m);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
}

#[test]
fn test_transfer_stop_fallback_pop() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    let res = m.set_agent_switching(false, "", "");
    assert!(!res.accepted);
    assert!(res.timers.is_empty());
    assert!(m.agent_transfers.is_empty());
    assert!(m.agent_return.is_none());
    assert!(!m.transfer_animation.is_active());
    assert_eq!(0, m.transfer_phase());

    let res = m.set_agent_switching(false, "Coder", "Scout");
    assert!(!res.accepted);
    assert!(m.agent_transfers.is_empty());
    assert!(m.agent_return.is_none());
    assert!(!m.transfer_animation.is_active());
}

#[test]
fn test_transfer_stale_named_stop_is_noop() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    let res = m.set_agent_switching(false, "Coder", "Scout");
    assert!(res.accepted);
    expire_return(&mut m);

    m.set_agent_switching(true, "Scout", "root");
    let res = m.set_agent_switching(false, "Coder", "Scout");
    assert!(!res.accepted);
    assert!(res.cmd.is_none());
    assert!(res.timers.is_empty());
    assert_eq!(1, m.agent_transfers.len());
    assert_eq!("root", m.agent_transfers[0].to);
    assert!(m.agent_return.is_none());
    assert_eq!(TRANSFER_BOX_TITLE, visible_box_title(&mut m));

    let res = m.set_agent_switching(false, "root", "Coder");
    assert!(!res.accepted);
    assert_eq!(1, m.agent_transfers.len());
    assert!(m.agent_return.is_none());
}

#[test]
fn test_transfer_boundaries_ignored_while_cancelled() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    m.update(Box::new(StreamCancelledMsg { show_message: false }));

    let res = m.set_agent_switching(false, "Coder", "Scout");
    assert!(!res.accepted);
    assert!(m.agent_return.is_none());

    let res = m.set_agent_switching(true, "Scout", "Coder");
    assert!(!res.accepted);
    assert!(m.agent_transfers.is_empty());
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());

    m.update(Box::new(Event::stream_started("root-session", "root")));
    let res = m.set_agent_switching(true, "Scout", "Coder");
    assert!(res.accepted);
    assert_eq!(TRANSFER_BOX_TITLE, visible_box_title(&mut m));
}

#[test]
fn test_transfer_subscription_lifecycle() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    assert!(!m.transfer_animation.is_active());

    m.set_agent_switching(true, "Scout", "Coder");
    assert!(m.transfer_animation.is_active());

    m.set_agent_switching(true, "Coder", "root");
    assert!(m.transfer_animation.is_active());

    m.set_agent_switching(false, "root", "Coder");
    assert!(m.transfer_animation.is_active());

    expire_return(&mut m);
    assert!(m.transfer_animation.is_active());

    m.set_agent_switching(false, "Coder", "Scout");
    assert!(m.transfer_animation.is_active());

    expire_return(&mut m);
    assert!(!m.transfer_animation.is_active());
}

#[test]
fn test_transfer_cleared_on_cancel_reset_and_load() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());

    fn assert_cleared(m: &mut Sidebar) {
        assert!(m.agent_transfers.is_empty());
        assert!(m.agent_return.is_none());
        assert_eq!(-1, transfer_relation_index(m));
        assert!(!m.transfer_animation.is_active());
        assert_eq!(0, m.transfer_phase());
    }

    let fire_stale = |m: &mut Sidebar, gen: i64| {
        for kind in [TransferTimerKind::Min, TransferTimerKind::Max, TransferTimerKind::Return] {
            m.update(Box::new(TransferTimerMsg { gen, kind }));
        }
    };

    m.set_agent_switching(true, "Scout", "Coder");
    let hop_gen = m.agent_transfers[0].gen;
    tick_transfer_rail(&mut m);
    assert!(transfer_relation_index(&mut m) >= 0);
    m.update(Box::new(StreamCancelledMsg { show_message: false }));
    assert_cleared(&mut m);
    fire_stale(&mut m, hop_gen);
    assert_cleared(&mut m);

    m.update(Box::new(Event::stream_started("root-session", "root")));
    m.set_agent_switching(true, "Scout", "Coder");
    m.set_agent_switching(false, "Coder", "Scout");
    let return_gen = m.agent_return.as_ref().unwrap().gen;
    m.reset_stream_tracking();
    assert_cleared(&mut m);
    fire_stale(&mut m, return_gen);
    assert_cleared(&mut m);

    m.set_agent_switching(true, "Scout", "Coder");
    let hop_gen = m.agent_transfers[0].gen;
    m.load_from_session(&Session::new());
    assert_cleared(&mut m);
    fire_stale(&mut m, hop_gen);
    assert_cleared(&mut m);
}

#[test]
fn test_no_transfer_panel_when_idle() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    assert_eq!(-1, transfer_relation_index(&mut m));
    let body = agent_body(&mut m).join("\n");
    assert!(!body.contains(TRANSFER_BOX_TITLE));
    assert!(!body.contains('╭'));
    assert!(!render_agent_panel(&mut m)[0].contains('↔'));
}

// --- Window tests (from agent_transfer_window_test.go) ---

#[test]
fn test_transfer_outbound_stays_until_min_despite_early_activity() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    assert!(transfer_relation_index(&mut m) >= 0);

    m.set_agent_activity("Coder");
    assert!(transfer_relation_index(&mut m) >= 0);
    assert!(m.transfer_animation.is_active());

    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Min);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
    assert_eq!(1, m.agent_transfers.len());
    assert!(render_agent_panel(&mut m)[0].contains('↔'));

    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Max);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
}

#[test]
fn test_transfer_outbound_no_activity_hides_at_max() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");

    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Min);
    assert!(transfer_relation_index(&mut m) >= 0);
    assert!(m.transfer_animation.is_active());

    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Max);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
    assert_eq!(1, m.agent_transfers.len());
}

#[test]
fn test_transfer_outbound_activity_after_min_hides_immediately() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Min);
    assert!(transfer_relation_index(&mut m) >= 0);

    m.set_agent_activity("Coder");
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
}

#[test]
fn test_transfer_activity_for_other_agent_ignored() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Min);

    m.set_agent_activity("Scout");
    m.set_agent_activity("root");
    m.set_agent_activity("");
    assert!(transfer_relation_index(&mut m) >= 0);
    assert!(!m.agent_transfers[0].activity);
}

#[test]
fn test_transfer_stale_timers_of_previous_hop_ignored() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    let stale_gen = m.agent_transfers[0].gen;
    m.set_agent_switching(false, "Coder", "Scout");
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));

    m.update(Box::new(TransferTimerMsg {
        gen: stale_gen,
        kind: TransferTimerKind::Min,
    }));
    m.update(Box::new(TransferTimerMsg {
        gen: stale_gen,
        kind: TransferTimerKind::Max,
    }));
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));

    let stale_return_gen = m.agent_return.as_ref().unwrap().gen;
    m.set_agent_switching(true, "Scout", "Coder");
    assert_eq!(TRANSFER_BOX_TITLE, visible_box_title(&mut m));

    m.update(Box::new(TransferTimerMsg {
        gen: stale_return_gen,
        kind: TransferTimerKind::Return,
    }));
    m.update(Box::new(TransferTimerMsg {
        gen: stale_gen,
        kind: TransferTimerKind::Max,
    }));
    assert_eq!(TRANSFER_BOX_TITLE, visible_box_title(&mut m));
    assert!(m.transfer_animation.is_active());
}

#[test]
fn test_transfer_return_presentation_and_expiry() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "Scout", "Coder");
    m.set_agent_switching(false, "Coder", "Scout");

    assert!(m.agent_transfers.is_empty());
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));
    let idx = transfer_relation_index(&mut m) as usize;
    assert!(agent_body(&mut m)[idx].contains("Coder ●──► Scout"));
    assert!(m.transfer_animation.is_active());

    expire_return(&mut m);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
    assert!(!render_agent_panel(&mut m)[0].contains('↔'));
}

#[test]
fn test_transfer_return_does_not_restore_acked_outer() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.set_agent_switching(true, "root", "Scout");
    fire_hop_timer(&mut m, "root", "Scout", TransferTimerKind::Max);
    assert_eq!(-1, transfer_relation_index(&mut m));

    m.set_agent_switching(true, "Scout", "Coder");
    assert_eq!(TRANSFER_BOX_TITLE, visible_box_title(&mut m));
    m.set_agent_switching(false, "Coder", "Scout");
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));

    expire_return(&mut m);
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
    assert_eq!(1, m.agent_transfers.len());
    assert!(render_agent_panel(&mut m)[0].contains('↔'));
}

#[test]
fn test_transfer_collapsed_summary_shows_relation() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    let width = m.content_width(false);
    assert!(m.transfer_summary_collapsed(width).is_empty());

    m.set_agent_switching(true, "Scout", "Coder");
    let line = ansi_strip(&m.collapsed_info_line(width));
    assert!(line.contains(TRANSFER_BOX_TITLE));
    assert!(line.contains("Scout"));
    assert!(line.contains("Coder"));
    assert!(line.contains(TRANSFER_ARROW_HEAD));

    m.set_agent_activity("Coder");
    fire_hop_timer(&mut m, "Scout", "Coder", TransferTimerKind::Min);
    assert!(m.transfer_summary_collapsed(width).is_empty());
    assert!(!ansi_strip(&m.collapsed_info_line(width)).contains(TRANSFER_ARROW_HEAD));

    m.set_agent_switching(false, "Coder", "Scout");
    let line = ansi_strip(&m.collapsed_info_line(width));
    assert!(line.contains(TRANSFER_RETURN_BOX_TITLE));
    assert!(line.contains(&format!("Coder {TRANSFER_DOT}")));

    expire_return(&mut m);
    assert!(m.transfer_summary_collapsed(width).is_empty());
}

#[test]
fn test_transfer_switch_result_timers() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    let res = m.set_agent_switching(true, "Scout", "Coder");
    assert!(res.accepted);
    assert_eq!(2, res.timers.len());
    assert_eq!(TRANSFER_MIN_VISIBLE, res.timers[0].duration);
    assert_eq!(TRANSFER_MAX_VISIBLE, res.timers[1].duration);

    m.update(Box::new(res.timers[0].msg));
    assert!(transfer_relation_index(&mut m) >= 0);
    m.update(Box::new(res.timers[1].msg));
    assert_eq!(-1, transfer_relation_index(&mut m));

    let stop = m.set_agent_switching(false, "Coder", "Scout");
    assert!(stop.accepted);
    assert_eq!(1, stop.timers.len());
    assert_eq!(TRANSFER_RETURN_VISIBLE, stop.timers[0].duration);
    assert_eq!(TRANSFER_RETURN_BOX_TITLE, visible_box_title(&mut m));
    m.update(Box::new(stop.timers[0].msg));
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(!m.transfer_animation.is_active());
}

#[test]
fn test_transfer_timer_cmd_delivers_payload() {
    let payload = TransferTimerMsg {
        gen: 7,
        kind: TransferTimerKind::Max,
    };
    let timer = TransferTimer {
        duration: std::time::Duration::from_millis(1),
        msg: payload,
    };
    let cmd = timer.cmd();
    let got = run_cmd(cmd).expect("msg");
    let got = got.downcast_ref::<TransferTimerMsg>().expect("TransferTimerMsg");
    assert_eq!(payload, *got);
}

#[test]
fn test_transfer_cleared_when_outermost_stream_stops() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &transfer_roster());
    m.update(Box::new(Event::stream_started("root-session", "Scout")));
    m.set_agent_switching(true, "Scout", "Coder");
    m.update(Box::new(Event::stream_started("sub-session", "Coder")));
    assert!(transfer_relation_index(&mut m) >= 0);

    m.update(Box::new(Event::stream_stopped("sub-session", "Coder", "", None)));
    assert!(transfer_relation_index(&mut m) >= 0);
    assert!(m.transfer_animation.is_active());

    m.set_agent_switching(false, "Coder", "Scout");
    m.update(Box::new(Event::stream_stopped("root-session", "Scout", "", None)));
    assert_eq!(-1, transfer_relation_index(&mut m));
    assert!(m.agent_transfers.is_empty());
    assert!(m.agent_return.is_none());
    assert!(!m.transfer_animation.is_active());
}
