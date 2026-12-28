use super::*;
use crate::messages::StreamCancelledMsg;
use ruagent_runtime::runtime::event::Event;

#[test]
fn test_background_agents_count() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    for mode in [AgentInfoMode::Compact, AgentInfoMode::Detailed] {
        let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
        m.set_agent_info_mode(mode);
        m.set_active_agents_only(true);
        m.update(Box::new(Event::stream_started("root-session", "root")));

        assert!(!m.view().contains("Background:"));
        assert!(!m.collapsed_info_line(120).contains("Background:"));

        let bg = |sid: &str, running: bool| -> Msg {
            Box::new(Event::BackgroundAgentStatus {
                ctx: AgentContext::new("reviewer"),
                session_id: sid.to_string(),
                running,
            })
        };

        m.update(bg("child-1", true));
        m.update(bg("child-1", true));
        assert!(ansi_strip(&m.view()).contains("Background: 1 running"));
        assert!(ansi_strip(&m.collapsed_info_line(120)).contains("Background: 1 running"));
        assert_eq!(vec!["root", "reviewer"], roster_owners(&mut m));
        assert_eq!("root", m.working_agent);
        assert_eq!("root", m.session_state.current_agent_name());

        m.update(bg("child-2", true));
        m.update(bg("", true));
        m.update(Box::new(Event::stream_stopped("root-session", "root", "", None)));
        m.update(Box::new(StreamCancelledMsg { show_message: false }));
        assert!(ansi_strip(&m.view()).contains("Background: 2 running"));
        assert!(ansi_strip(&m.collapsed_info_line(120)).contains("Background: 2 running"));
        assert!(m.working_agent.is_empty());
        assert!(m.session_stack.is_empty());

        m.update(bg("unknown", false));
        m.update(bg("child-1", false));
        m.update(bg("child-1", false));
        assert!(ansi_strip(&m.view()).contains("Background: 1 running"));
        m.update(bg("child-2", false));
        assert!(!m.view().contains("Background:"));
        assert!(!m.collapsed_info_line(120).contains("Background:"));
        assert_eq!(vec!["root"], roster_owners(&mut m));
    }
}

#[test]
fn test_background_agents_visibility_and_click_owners() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    m.update(Box::new(Event::BackgroundAgentStatus {
        ctx: AgentContext::new("reviewer"),
        session_id: "child".to_string(),
        running: true,
    }));
    for (i, line) in agent_body(&mut m).iter().enumerate() {
        if line.contains("Background:") {
            assert!(m.agent_line_owners[i].is_empty());
        }
    }
    m.set_section_visibility(SectionVisibility {
        hide_agents: true,
        ..Default::default()
    });
    assert!(!m.view().contains("Background:"));
    assert!(!m.collapsed_info_line(120).contains("Background:"));
}

#[test]
fn test_background_agents_session_reload() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    let sess = Session::new();
    m.load_from_session(&sess);
    m.update(Box::new(Event::BackgroundAgentStatus {
        ctx: AgentContext::new("reviewer"),
        session_id: "child".to_string(),
        running: true,
    }));
    m.load_from_session(&sess);
    assert_eq!(1, m.background_agents.len());
    m.load_from_session(&Session::new());
    assert!(m.background_agents.is_empty());
}

#[test]
fn test_background_agents_wrapped_count_click_targets() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(MIN_WIDTH, &active_agents_roster());
    m.set_section_visibility(SectionVisibility {
        hide_usage: true,
        hide_tools: true,
        hide_todos: true,
        ..Default::default()
    });
    m.set_size(MIN_WIDTH, 8);
    m.update(Box::new(Event::BackgroundAgentStatus {
        ctx: AgentContext::new("reviewer"),
        session_id: "child".to_string(),
        running: true,
    }));
    let _ = m.view();
    assert!(m.cached_needs_scrollbar);
    m.scrollview.scroll_to_bottom();
    let _ = m.view();

    let mut summary_lines = Vec::new();
    for (i, line) in m.cached_lines.iter().enumerate() {
        if ansi_strip(line).contains("Background:") {
            summary_lines.push(i);
            summary_lines.push(i + 1);
        }
    }
    assert_eq!(2, summary_lines.len());
    for row in summary_lines {
        let y = row as i32 - m.scrollview.scroll_offset() as i32;
        assert!(y >= 0 && y < m.height as i32);
        let (kind, name) = m.handle_click_type(m.layout_cfg.padding_left as i32 + 1, y);
        assert_eq!(ClickResult::None, kind);
        assert!(name.is_empty());
    }
}
