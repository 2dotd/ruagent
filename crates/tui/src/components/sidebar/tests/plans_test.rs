use super::*;
use crate::messages::{EditSidebarPlanMsg, PlanSidebarDataMsg};
use ruagent_runtime::plans::{shared_ref, ListResult};
use std::collections::HashMap;

fn make_plan_with_ts(name: &str, secs: i64) -> Plan {
    serde_json::from_value(serde_json::json!({
        "scope": "shared",
        "name": name,
        "updated_at": format!("1970-01-01T00:{:02}:{:02}Z", secs / 60, secs % 60),
    }))
    .unwrap()
}

#[test]
fn test_plan_sidebar_recent_order_and_limit() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    for count in [0usize, 1, 5, 8] {
        let mut m = new_plan_sidebar();
        let mut input = Vec::new();
        for i in 0..count {
            let mut p = make_plan_with_ts(&format!("plan-{i}"), (i + 1) as i64);
            p.version = Some((i + 1) as i64);
            input.push(p);
        }
        m.set_plans(PlanSidebarDataMsg {
            result: ListResult {
                plans: input.clone(),
                ..Default::default()
            },
            loading: false,
            err: None,
        });

        assert_eq!(count.min(plans::RECENT_PLAN_LIMIT), m.recent_plans.len());
        for (i, p) in m.recent_plans.iter().enumerate() {
            assert_eq!(format!("plan-{}", count - i - 1), p.name);
        }
        for (i, p) in input.iter().enumerate() {
            assert_eq!(format!("plan-{i}"), p.name);
        }
        let view = ansi_strip(&m.view());
        assert!(view.contains(&format!("All plans ({count})")));
        if count == 0 {
            assert!(view.contains("No plans"));
        }
    }
}

#[test]
fn test_plan_sidebar_ties_and_unknown_dates() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_plan_sidebar();
    let p1 = make_plan("unknown");
    let p2 = make_plan_with_ts("z", 100);
    let p3 = make_plan_with_ts("a", 100);

    m.set_plans(PlanSidebarDataMsg {
        result: ListResult {
            plans: vec![p1, p2, p3],
            ..Default::default()
        },
        loading: false,
        err: None,
    });
    assert_eq!(3, m.recent_plans.len());
    assert_eq!("a", m.recent_plans[0].name);
    assert_eq!("z", m.recent_plans[1].name);
    assert_eq!("unknown", m.recent_plans[2].name);
}

#[test]
fn test_plan_sidebar_clicks_track_canonical_plan_and_version() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_plan_sidebar();
    let mut p1 = make_plan("first");
    p1.title = "Same title".to_string();
    p1.status = "awaiting-special-review".to_string();
    p1.version = Some(4);
    let mut p2 = make_plan("second");
    p2.title = "Same title".to_string();
    p2.version = Some(8);

    m.set_plans(PlanSidebarDataMsg {
        result: ListResult {
            plans: vec![p1, p2],
            ..Default::default()
        },
        loading: false,
        err: None,
    });

    let view = ansi_strip(&m.view());
    assert!(view.contains("awaiting-special-review"));
    let mut found: HashMap<ClickResult, usize> = HashMap::new();
    for (y, line) in view.split('\n').enumerate() {
        let (kind, name) = m.handle_click_type(m.layout_cfg.padding_left as i32 + 1, y as i32);
        if kind == ClickResult::None {
            continue;
        }
        *found.entry(kind).or_default() += 1;
        if kind == ClickResult::Plan {
            let cmd = m.edit_plan(&name, "tab");
            let msg = run_cmd(cmd).expect("msg");
            let edit = msg.downcast_ref::<EditSidebarPlanMsg>().expect("EditSidebarPlanMsg");
            assert_eq!(shared_ref(&name), edit.plan_ref);
            assert_eq!("tab", edit.tab_id);
            if name == "first" {
                assert_eq!(4, edit.expected_version);
            } else {
                assert_eq!("second", name);
                assert_eq!(8, edit.expected_version);
            }
        }
        assert!(!line.trim().is_empty());
    }
    assert_eq!(5, found.get(&ClickResult::Plan).copied().unwrap_or(0));
    assert_eq!(1, found.get(&ClickResult::PlanBrowser).copied().unwrap_or(0));
    assert_eq!(1, found.get(&ClickResult::PlanRefresh).copied().unwrap_or(0));

    let before = m.visual_generation();
    m.set_section_visibility(SectionVisibility::default());
    assert!(m.visual_generation() > before);
    for (y, _) in view.split('\n').enumerate() {
        let (kind, _) = m.handle_click_type(m.layout_cfg.padding_left as i32 + 1, y as i32);
        assert_ne!(ClickResult::Plan, kind);
    }
    assert!(!ansi_strip(&m.view()).contains("All plans"));
}

#[test]
fn test_plan_sidebar_state_and_compact_geometry() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        (
            "loading",
            PlanSidebarDataMsg {
                result: ListResult::default(),
                loading: true,
                err: None,
            },
            "Loading plans",
        ),
        (
            "empty",
            PlanSidebarDataMsg {
                result: ListResult::default(),
                loading: false,
                err: None,
            },
            "No plans",
        ),
        (
            "error",
            PlanSidebarDataMsg {
                result: ListResult::default(),
                loading: false,
                err: Some("unavailable".to_string()),
            },
            "Plans unavailable",
        ),
        (
            "warning",
            PlanSidebarDataMsg {
                result: ListResult {
                    warnings: vec!["corrupt".to_string()],
                    ..Default::default()
                },
                loading: false,
                err: None,
            },
            "could not be read",
        ),
    ];

    for (name, data, text) in cases {
        let mut m = new_plan_sidebar();
        m.set_plans(data);
        assert!(ansi_strip(&m.view()).contains(text), "{name}");
        m.set_mode(Mode::Collapsed);
        for width in [10usize, 40, 100] {
            m.set_size(width, 80);
            let view = ansi_strip(&m.view());
            let lines: Vec<&str> = view.split('\n').collect();
            assert_eq!(lines.len() + 1, m.collapsed_height(width), "{name} w={width}");
            let (kind, _) = m.handle_click_type(m.layout_cfg.padding_left as i32, (lines.len() - 1) as i32);
            assert_eq!(ClickResult::PlanBrowser, kind, "{name} w={width}");
        }
    }
}

#[test]
fn test_plan_sidebar_scrollbar_and_scrolled_rows() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_plan_sidebar();
    m.set_size(30, 6);
    let mut p1 = make_plan("one");
    p1.version = Some(1);
    let mut p2 = make_plan("two");
    p2.version = Some(2);
    m.set_plans(PlanSidebarDataMsg {
        result: ListResult {
            plans: vec![p1, p2],
            ..Default::default()
        },
        loading: false,
        err: None,
    });
    let _ = m.view();
    assert!(m.cached_needs_scrollbar);

    let zones: Vec<(i32, PlanClickZone)> = m
        .plan_click_zones
        .iter()
        .filter(|(_, z)| z.kind == ClickResult::Plan)
        .map(|(&y, z)| (y, z.clone()))
        .collect();
    for (content_y, zone) in zones {
        m.scrollview.set_scroll_offset(content_y as usize);
        let viewport_y = content_y - m.scrollview.scroll_offset() as i32;
        let (kind, name) = m.handle_click_type(m.layout_cfg.padding_left as i32, viewport_y);
        assert_eq!(ClickResult::Plan, kind);
        assert_eq!(zone.name, name);
        let (kind, _) = m.handle_click_type(
            (m.layout_cfg.padding_left + m.content_width(true)) as i32,
            viewport_y,
        );
        assert_eq!(ClickResult::None, kind);
    }
}

#[test]
fn test_plan_sidebar_multiline_metadata_keeps_click_geometry() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_plan_sidebar();
    let mut p = make_plan("release");
    p.title = "first\nsecond\tthird".to_string();
    p.status = "pending\r\nreview".to_string();
    p.version = Some(1);

    m.set_plans(PlanSidebarDataMsg {
        result: ListResult {
            plans: vec![p],
            ..Default::default()
        },
        loading: false,
        err: None,
    });
    let view = ansi_strip(&m.view());
    assert!(view.contains("first second third"));
    assert!(view.contains("pending review"));
    for (y, line) in view.split('\n').enumerate() {
        if line.contains("first second") || line.contains("pending review") {
            let (kind, name) = m.handle_click_type(m.layout_cfg.padding_left as i32, y as i32);
            assert_eq!(ClickResult::Plan, kind);
            assert_eq!("release", name);
        }
    }
}
