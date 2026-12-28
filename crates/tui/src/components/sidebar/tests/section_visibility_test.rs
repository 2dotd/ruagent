use super::*;
use ruagent_core::tools::ToolCallResult;
use std::collections::HashMap;

fn new_visibility_test_sidebar() -> TestSidebar {
    let mut s = new_test_sidebar();
    s.session_state.set_current_agent_name("root");
    s.set_team_info(vec![agent_details("root", "openai", "gpt-4", "")]);
    s.set_toolset_info(12, false);
    s.record_usage_tokens("session-1", "root", 500, 500);
    s
}

fn rendered_sections(s: &mut TestSidebar) -> String {
    ansi_strip(&s.render_sections(40).join("\n"))
}

fn section_title_gap(lines: &[String], title: &str) -> isize {
    for (i, line) in lines.iter().enumerate() {
        if !ansi_strip(line).contains(title) {
            continue;
        }
        let mut gap = 0isize;
        let mut j = i as isize - 1;
        while j >= 0 && ansi_strip(&lines[j as usize]).trim().is_empty() {
            gap += 1;
            j -= 1;
        }
        return gap;
    }
    -1
}

#[test]
fn test_render_sections_all_visible_by_default() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    let out = rendered_sections(&mut s);
    assert!(out.contains("Token Usage"));
    assert!(out.contains("Agent"));
    assert!(out.contains("Tools"));
    assert!(out.contains("12 tools available"));
}

#[test]
fn test_render_sections_hide_usage() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    s.set_section_visibility(SectionVisibility {
        hide_usage: true,
        ..Default::default()
    });
    let out = rendered_sections(&mut s);
    assert!(!out.contains("Token Usage"));
    assert!(out.contains("Tools"));
}

#[test]
fn test_render_sections_hide_tools() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    s.set_section_visibility(SectionVisibility {
        hide_tools: true,
        ..Default::default()
    });
    let out = rendered_sections(&mut s);
    assert!(!out.contains("12 tools available"));
    assert!(out.contains("Token Usage"));
}

#[test]
fn test_render_sections_hide_session_path() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    s.working_directory = "~/projects/myapp".to_string();
    s.git_branch_name = "main".to_string();

    let out = rendered_sections(&mut s);
    assert!(out.contains("~/projects/myapp (main)"));
    let visible_lines = s.render_sections(40).len();

    s.set_section_visibility(SectionVisibility {
        hide_session_path: true,
        ..Default::default()
    });
    let out = rendered_sections(&mut s);
    assert!(!out.contains("~/projects/myapp"));
    assert!(!out.contains("(main)"));
    assert!(out.contains("Session"));
    assert!(out.contains("Token Usage"));

    let hidden_lines = s.render_sections(40).len();
    assert_eq!(visible_lines - 2, hidden_lines);
}

#[test]
fn test_render_sections_hide_agents_clears_click_zones() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    let _ = s.render_sections(40);
    assert!(!s.agent_click_zones.is_empty());

    s.set_section_visibility(SectionVisibility {
        hide_agents: true,
        ..Default::default()
    });
    let out = rendered_sections(&mut s);
    assert!(!out.contains("openai/gpt-4"));
    assert!(s.agent_click_zones.is_empty());
}

#[test]
fn test_collapsed_view_model_hide_usage() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    let vm = s.compute_collapsed_view_model(60);
    assert!(!vm.usage_summary.is_empty());

    s.set_section_visibility(SectionVisibility {
        hide_usage: true,
        ..Default::default()
    });
    let vm = s.compute_collapsed_view_model(60);
    assert!(vm.usage_summary.is_empty());
}

#[test]
fn test_collapsed_view_model_hide_session_path() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    s.working_directory = "~/projects/myapp".to_string();

    let vm = s.compute_collapsed_view_model(60);
    assert!(!vm.working_dir.is_empty());

    s.set_section_visibility(SectionVisibility {
        hide_session_path: true,
        ..Default::default()
    });
    let vm = s.compute_collapsed_view_model(60);
    assert!(vm.working_dir.is_empty());
    assert!(!vm.usage_summary.is_empty());

    let rendered = ansi_strip(&collapsed_view::render_collapsed_view(&vm));
    assert!(!rendered.contains("myapp"));
    assert!(rendered.contains(&ansi_strip(&vm.usage_summary)));
}

#[test]
fn test_collapsed_view_hidden_path_leaves_no_blank_row() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    s.working_directory = "~/projects/myapp".to_string();
    s.git_branch_name.clear();

    let with_path = s.compute_collapsed_view_model(60).line_count();

    s.set_section_visibility(SectionVisibility {
        hide_session_path: true,
        hide_usage: true,
        ..Default::default()
    });
    let vm = s.compute_collapsed_view_model(60);
    assert_eq!(with_path - 1, vm.line_count());
    let rendered = collapsed_view::render_collapsed_view(&vm);
    let lines: Vec<&str> = rendered.split('\n').collect();
    assert_eq!(vm.line_count() - 1, lines.len());
    for line in lines {
        assert!(!ansi_strip(line).trim().is_empty());
    }
}

#[test]
fn test_collapsed_info_line_shows_agents_tools_todos() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    let todos = serde_json::json!([
        {"id": "1", "description": "first", "status": "completed"},
        {"id": "2", "description": "second", "status": "pending"},
    ]);
    s.set_todos(Some(&ToolCallResult {
        output: String::new(),
        is_error: false,
        meta: Some(todos),
        ..Default::default()
    }))
    .unwrap();

    let info = ansi_strip(&s.collapsed_info_line(60));
    assert!(info.contains("▶ root"));
    assert!(info.contains("12 tools"));
    assert!(info.contains("1/2 todos"));

    let vm = s.compute_collapsed_view_model(60);
    assert!(!vm.info_line.is_empty());
}

#[test]
fn test_collapsed_info_line_shows_team_roster() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_test_sidebar();
    s.session_state.set_current_agent_name("root");
    s.set_team_info(vec![
        agent_details("root", "openai", "gpt-4", ""),
        agent_details("planner", "openai", "gpt-4", ""),
        agent_details("reviewer", "openai", "gpt-4", ""),
    ]);
    s.set_agent_info("root", "openai/gpt-4", "", 0, "", 0);

    let info = ansi_strip(&s.collapsed_info_line(120));
    assert!(info.contains("▶ root openai/gpt-4"));
    assert!(info.contains("planner"));
    assert!(info.contains("reviewer"));
    assert!(!info.contains("+2"));
}

#[test]
fn test_collapsed_info_line_honors_visibility() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    let todos = serde_json::json!([{"id": "1", "description": "first", "status": "pending"}]);
    s.set_todos(Some(&ToolCallResult {
        output: String::new(),
        is_error: false,
        meta: Some(todos),
        ..Default::default()
    }))
    .unwrap();

    s.set_section_visibility(SectionVisibility {
        hide_agents: true,
        hide_todos: true,
        ..Default::default()
    });
    let info = ansi_strip(&s.collapsed_info_line(60));
    assert!(!info.contains("▶ root"));
    assert!(!info.contains("todos"));
    assert!(info.contains("12 tools"));

    s.set_section_visibility(SectionVisibility {
        hide_agents: true,
        hide_tools: true,
        hide_todos: true,
        ..Default::default()
    });
    assert!(s.collapsed_info_line(60).is_empty());
}

#[test]
fn test_collapsed_line_count_grows_with_info_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    let with_info = s.compute_collapsed_view_model(60).line_count();
    s.set_section_visibility(SectionVisibility {
        hide_agents: true,
        hide_tools: true,
        hide_todos: true,
        ..Default::default()
    });
    let without_info = s.compute_collapsed_view_model(60).line_count();
    assert_eq!(without_info + 1, with_info);
}

#[test]
fn test_render_sections_section_gap() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    for gap in [1usize, 2, 3] {
        s.set_section_gap(gap);
        let lines = s.render_sections(40);
        assert_eq!(gap as isize, section_title_gap(&lines, "Token Usage"));
        assert_eq!(gap as isize, section_title_gap(&lines, "Tools"));
    }
}

#[test]
fn test_render_sections_section_gap_keeps_agent_click_zones() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_visibility_test_sidebar();
    s.set_section_gap(3);
    let lines = s.render_sections(40);

    assert!(!s.agent_click_zones.is_empty());
    let mut zones_by_agent: HashMap<String, Vec<usize>> = HashMap::new();
    for (&line_idx, agent_name) in &s.agent_click_zones {
        let idx = line_idx as usize;
        assert!(idx < lines.len());
        zones_by_agent
            .entry(agent_name.clone())
            .or_default()
            .push(idx);
    }
    for (agent_name, mut zone) in zones_by_agent {
        zone.sort();
        assert!(ansi_strip(&lines[zone[0]]).contains(&agent_name));
        for (i, &z) in zone.iter().enumerate().skip(1) {
            assert_eq!(zone[0] + i, z);
        }
    }
}

#[test]
fn test_set_section_gap_noop_when_unchanged() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_test_sidebar();
    let _ = s.render_sections(40);
    *s.cache_dirty.lock().unwrap() = false;

    s.set_section_gap(DEFAULT_SECTION_GAP);
    assert!(!*s.cache_dirty.lock().unwrap());

    s.set_section_gap(1);
    assert!(*s.cache_dirty.lock().unwrap());
}

#[test]
fn test_set_section_visibility_noop_when_unchanged() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_test_sidebar();
    let _ = s.render_sections(40);
    *s.cache_dirty.lock().unwrap() = false;

    s.set_section_visibility(SectionVisibility::default());
    assert!(!*s.cache_dirty.lock().unwrap());

    s.set_section_visibility(SectionVisibility {
        hide_todos: true,
        ..Default::default()
    });
    assert!(*s.cache_dirty.lock().unwrap());
}

#[test]
fn test_set_mirrored_padding_swaps_edge_padding() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_test_sidebar();
    let defaults = LayoutConfig::default();

    s.set_mirrored_padding(true);
    assert_eq!(defaults.padding_right, s.layout_cfg.padding_left);
    assert_eq!(defaults.padding_left, s.layout_cfg.padding_right);

    *s.cache_dirty.lock().unwrap() = false;
    s.set_mirrored_padding(true);
    assert!(!*s.cache_dirty.lock().unwrap());

    s.set_mirrored_padding(false);
    assert_eq!(defaults, s.layout_cfg);
}
