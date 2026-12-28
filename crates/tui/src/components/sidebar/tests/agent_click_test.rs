use super::*;
use crate::components::tab;
use std::collections::HashMap;

#[test]
fn test_sidebar_handle_click_type_agent() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    ss.set_current_agent_name("agent1");
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.current_agent = "agent1".to_string();
    m.available_agents = vec![
        AgentDetails {
            name: "agent1".to_string(),
            provider: "openai".to_string(),
            model: "gpt-4".to_string(),
            description: "First agent".to_string(),
            thinking: String::new(),
        },
        AgentDetails {
            name: "agent2".to_string(),
            provider: "anthropic".to_string(),
            model: "claude".to_string(),
            description: "Second agent".to_string(),
            thinking: String::new(),
        },
    ];
    m.width = 40;
    m.height = 50;

    let _ = m.view();
    let padding_left = m.layout_cfg.padding_left as i32;

    let mut found_agent1 = false;
    let mut found_agent2 = false;
    for y in 0..m.cached_lines.len() as i32 {
        let (result, agent_name) = m.handle_click_type(padding_left + 2, y);
        if result == ClickResult::Agent {
            if agent_name == "agent1" {
                found_agent1 = true;
            }
            if agent_name == "agent2" {
                found_agent2 = true;
            }
        }
    }
    assert!(found_agent1);
    assert!(found_agent2);
}

#[test]
fn test_sidebar_agent_click_zones_every_rendered_line_mapped() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    ss.set_current_agent_name("agent1");
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.current_agent = "agent1".to_string();
    m.available_agents = vec![
        AgentDetails {
            name: "agent1".to_string(),
            provider: "openai".to_string(),
            model: "gpt-4".to_string(),
            description: "First agent".to_string(),
            thinking: "high".to_string(),
        },
        AgentDetails {
            name: "agent2".to_string(),
            provider: "anthropic".to_string(),
            model: "claude".to_string(),
            description: "Second agent".to_string(),
            thinking: "off".to_string(),
        },
    ];
    m.width = 40;
    m.height = 50;
    m.set_agent_info_mode(AgentInfoMode::Detailed);

    let _ = m.view();

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut owned = 0;
    for owner in &m.agent_line_owners {
        if !owner.is_empty() {
            *counts.entry(owner.clone()).or_default() += 1;
            owned += 1;
        }
    }
    assert!(counts.get("agent1").copied().unwrap_or(0) > 0);
    assert_eq!(3, counts.get("agent2").copied().unwrap_or(0));
    assert_eq!(owned, m.agent_click_zones.len());
}

#[test]
fn test_sidebar_build_agent_click_zones_no_blank_separators() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.agent_line_owners = vec![
        "agent1".to_string(),
        "agent2".to_string(),
        "agent3".to_string(),
    ];

    const AGENT_SECTION_START: usize = 5;
    m.build_agent_click_zones(AGENT_SECTION_START);

    assert_eq!(3, m.agent_click_zones.len());
    assert_eq!(Some(&"agent1".to_string()), m.agent_click_zones.get(&((AGENT_SECTION_START + TAB_HEADER_LINES) as i32)));
    assert_eq!(Some(&"agent2".to_string()), m.agent_click_zones.get(&((AGENT_SECTION_START + TAB_HEADER_LINES + 1) as i32)));
    assert_eq!(Some(&"agent3".to_string()), m.agent_click_zones.get(&((AGENT_SECTION_START + TAB_HEADER_LINES + 2) as i32)));
}

#[test]
fn test_sidebar_build_agent_click_zones_skips_blank_owners() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.agent_line_owners = vec![
        "agent1".to_string(),
        "agent1".to_string(),
        String::new(),
        "agent2".to_string(),
    ];

    m.build_agent_click_zones(0);
    assert_eq!(3, m.agent_click_zones.len());
    assert_eq!(Some(&"agent1".to_string()), m.agent_click_zones.get(&(TAB_HEADER_LINES as i32)));
    assert_eq!(Some(&"agent1".to_string()), m.agent_click_zones.get(&((TAB_HEADER_LINES + 1) as i32)));
    assert!(!m.agent_click_zones.contains_key(&((TAB_HEADER_LINES + 2) as i32)));
    assert_eq!(Some(&"agent2".to_string()), m.agent_click_zones.get(&((TAB_HEADER_LINES + 3) as i32)));
}

#[test]
fn test_tab_header_line_count() {
    let _guard = crate::styles::test_lock();
    let sentinel = "BODY_LINE_0";
    let rendered = tab::render("Agents", sentinel, 40);
    let stripped = ansi_strip(&rendered);
    let body_idx = stripped
        .split('\n')
        .position(|l| l.contains(sentinel))
        .expect("sentinel body line not found");
    assert_eq!(TAB_HEADER_LINES, body_idx);
}
