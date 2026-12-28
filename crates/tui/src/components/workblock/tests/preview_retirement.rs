use super::*;

#[test]
fn test_reasoning_preview_persists_after_reasoning_and_work_settle() {
    let _guard = styles::test_lock();
    for count in [0usize, 1, 2, 3, 5] {
        let (clock, ar) = fake_runtime();
        let mut m = WorkBlock::new(Arc::clone(&ar));
        let child = reasoning_child(&ar, "r", "");
        let lines: Vec<String> = (0..count).map(|i| format!("thought-{i}")).collect();
        child.lock().set_reasoning(&lines.join("\n\n"));
        let items = vec![child.item(1)];
        m.set_items(items);
        assert_eq!(
            1 + count.min(3),
            m.height(),
            "replayed reasoning uses only actual rows"
        );
        child.lock().set_reasoning_active(true);
        m.set_status(Status {
            active: true,
            waiting: "Waiting".into(),
            ..Default::default()
        });
        m.invalidate_source(1);
        if count > 0 {
            assert_eq!(
                4,
                m.height(),
                "live preview reserves its bounded rows even for one line"
            );
        }
        child.lock().set_reasoning_active(false);
        m.invalidate_source(1);
        assert_eq!(1 + count.min(3), m.height());
        assert!(m.status().active);
        m.set_status(Status::default());
        advance(&ar, &mut m, &clock, Duration::from_secs(1));
        assert_eq!(1 + count.min(3), m.height());
        assert!(!m.needs_tick());
        assert_eq!(0, ar.active_count());
        assert!(m.rows().is_empty(), "preview is inert");
        let start = count.saturating_sub(3);
        for line in &lines[start..] {
            assert!(ansi::strip(&m.view()).contains(line.as_str()));
        }
        m.set_expanded_immediately(true);
        for line in &lines {
            assert_eq!(
                1,
                ansi::strip(&m.view()).matches(line.as_str()).count(),
                "expanded history never duplicates the preview"
            );
        }
        m.set_expanded_immediately(false);
        assert_eq!(1 + count.min(3), m.height());
        m.stop_animation();
        ar.stop();
    }
}

#[test]
fn test_retained_reasoning_survives_resize_expand_and_hide() {
    let _guard = styles::test_lock();
    for change in ["resize", "expand", "hide"] {
        let ar = Runtime::new();
        let mut m = WorkBlock::new(Arc::clone(&ar));
        let child = reasoning_child(&ar, "r", "displayable history");
        let items = vec![child.item(1)];
        m.set_items(items);
        match change {
            "resize" => {
                m.set_size(40, 20);
            }
            "expand" => m.set_expanded_immediately(true),
            "hide" => {
                m.stop_animation();
                let _ = m.resume_animation();
            }
            _ => unreachable!(),
        }
        assert!(!m.preview_retire.running());
        assert_eq!(0, ar.active_count());
        m.set_expanded_immediately(false);
        assert_eq!(2, m.height());
        assert!(ansi::strip(&m.view()).contains("displayable history"));
        m.stop_animation();
        ar.stop();
    }
}
