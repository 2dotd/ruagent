use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, AgentDetails, Event};
use ruagent_runtime::session::Session;

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::banner as tuibanner;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::lipgloss;
use crate::messages::{LayoutSettings, SidebarInfoMode, SidebarPosition};
use crate::tea;

use crate::components::sidebar::{AgentInfoMode, SectionVisibility};

use super::super::chat::{
    agent_info_mode, section_visibility, with_layout_settings, ChatPage, Page as _, SidebarLayout,
    SidebarLayoutMode, TOGGLE_COLUMN_WIDTH,
};
use super::{new_layout_test_page, new_session_state};

#[test]
fn new_chat_page_shows_banner_before_agent_info() {
    let sess = Arc::new(std::sync::RwLock::new(Session::default()));
    let ss = new_session_state(&sess);
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        None,
        ss,
        vec![],
    );
    let _ = p.set_size(160, 40);

    assert!(p.show_startup_banner);
    assert!(ansi::strip(&p.view()).contains(tuibanner::LINES[0]));
}

#[test]
fn startup_banner_hidden_when_chat_is_too_small() {
    for (w, h) in [
        (tuibanner::WIDTH - 1, tuibanner::HEIGHT),
        (tuibanner::WIDTH, tuibanner::HEIGHT - 1),
    ] {
        let mut p = new_layout_test_page(SidebarPosition::Right);
        p.show_startup_banner = true;
        let sl = SidebarLayout {
            chat_width: w,
            chat_height: h,
            ..Default::default()
        };
        assert!(!p.banner_visible(&sl));
    }
}

#[test]
fn startup_banner_hidden_when_disabled() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    p.show_startup_banner = true;
    p.set_show_banner(false);
    let _ = p.set_size(p.width, p.height);
    let sl = p.compute_sidebar_layout();
    assert!(!p.banner_visible(&sl));

    p.set_show_banner(true);
    let sl = p.compute_sidebar_layout();
    assert!(p.banner_visible(&sl));
    assert!(ansi::strip(&p.view()).contains(tuibanner::LINES[0]));
}

#[test]
fn empty_agent_info_does_not_reactivate_startup_banner() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    p.show_startup_banner = false;
    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentInfo {
        ctx: AgentContext::new("root"),
        session_id: String::new(),
        model: "model".to_string(),
        description: String::new(),
        welcome_message: String::new(),
        context_limit: 0,
    }));
    assert!(handled);
    assert!(!p.show_startup_banner);
}

#[test]
fn agent_welcome_message_controls_startup_banner() {
    for (welcome, want_banner) in [("", true), ("Welcome to the agent", false)] {
        let mut p = new_layout_test_page(SidebarPosition::Right);
        let _ = p.set_size(160, 40);
        let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentInfo {
            ctx: AgentContext::new("root"),
            session_id: String::new(),
            model: "model".to_string(),
            description: String::new(),
            welcome_message: welcome.to_string(),
            context_limit: 0,
        }));
        assert!(handled);
        assert_eq!(p.show_startup_banner, want_banner);
        let out = ansi::strip(&p.view());
        if want_banner {
            assert!(out.contains(tuibanner::LINES[0]));
        } else {
            assert!(out.contains(welcome));
            assert!(!out.contains(tuibanner::LINES[0]));
        }
    }
}

#[test]
fn compute_sidebar_layout_right_default() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    let sl = p.compute_sidebar_layout();

    assert_eq!(sl.mode, SidebarLayoutMode::Vertical);
    assert!(!sl.sidebar_on_left);
    assert_eq!(sl.chat_start_x, 0);
    assert_eq!(sl.handle_x, sl.chat_width);
    assert_eq!(sl.sidebar_start_x, sl.chat_width + TOGGLE_COLUMN_WIDTH);
    assert!(sl.is_in_sidebar((sl.sidebar_start_x + 1) as i32));
    assert!(!sl.is_in_sidebar(2));
}

#[test]
fn compute_sidebar_layout_left() {
    let mut p = new_layout_test_page(SidebarPosition::Left);
    let sl = p.compute_sidebar_layout();

    assert_eq!(sl.mode, SidebarLayoutMode::Vertical);
    assert!(sl.sidebar_on_left);
    assert_eq!(sl.sidebar_start_x, 0);
    assert_eq!(sl.handle_x, sl.sidebar_width - TOGGLE_COLUMN_WIDTH);
    assert_eq!(sl.chat_start_x, sl.sidebar_width);
    assert_eq!(sl.inner_width, sl.sidebar_width + sl.chat_width);
    assert!(sl.is_in_sidebar(0));
    assert!(sl.is_in_sidebar((sl.handle_x - 1) as i32));
    assert!(!sl.is_in_sidebar(sl.handle_x as i32));
    assert!(!sl.is_in_sidebar((sl.chat_start_x + 5) as i32));
    assert!(sl.is_on_handle(sl.handle_x as i32));
}

#[test]
fn compute_sidebar_layout_top() {
    let mut top = new_layout_test_page(SidebarPosition::Top);
    let sl = top.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::CollapsedNarrow);
    assert!(!sl.band_at_bottom);
    assert_eq!(sl.band_y(), 0);
    assert_eq!(sl.chat_width, sl.inner_width);
    assert_eq!(sl.chat_height, top.height - sl.sidebar_height);
    assert!(sl.is_in_band(0));
    assert!(!sl.is_in_band(sl.sidebar_height as i32));
    assert_eq!(sl.band_content_y(1), 1);
}

#[test]
fn compute_sidebar_layout_bottom() {
    let mut bottom = new_layout_test_page(SidebarPosition::Bottom);
    let sl = bottom.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::CollapsedNarrow);
    assert!(sl.band_at_bottom);
    assert_eq!(sl.band_y(), sl.chat_height as i32);
    assert!(!sl.is_in_band(0), "chat rows are not in the band");
    assert!(sl.is_in_band(sl.chat_height as i32));
    assert!(sl.is_in_band((sl.chat_height + sl.sidebar_height - 1) as i32));
    assert!(!sl.is_in_band((sl.chat_height + sl.sidebar_height) as i32));
    assert_eq!(sl.band_content_y((sl.chat_height + 1) as i32), 0);
}

#[test]
fn compute_sidebar_layout_narrow_window_keeps_configured_band_edge() {
    let mut right = new_layout_test_page(SidebarPosition::Right);
    right.width = 80;
    let sl = right.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::CollapsedNarrow);
    assert!(!sl.band_at_bottom);

    let mut bottom = new_layout_test_page(SidebarPosition::Bottom);
    bottom.width = 80;
    let sl = bottom.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::CollapsedNarrow);
    assert!(sl.band_at_bottom);
}

#[test]
fn compute_sidebar_layout_left_collapses_to_top_band() {
    let mut p = new_layout_test_page(SidebarPosition::Left);
    p.sidebar.set_collapsed(true);
    let sl = p.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::Collapsed);
    assert!(!sl.band_at_bottom);
    assert!(sl.show_toggle());
}

#[test]
fn set_layout_settings_forwards_info_mode_to_sidebar() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    p.session_state.set_current_agent_name("root");
    p.sidebar.set_team_info(vec![AgentDetails {
        name: "root".to_string(),
        provider: "openai".to_string(),
        model: "gpt-4".to_string(),
        thinking: "high".to_string(),
        ..Default::default()
    }]);
    let _ = p.set_size(160, 40);
    assert!(
        !ansi::strip(&p.view()).contains("Eff high"),
        "the default layout renders the compact roster"
    );

    let _ = p.set_layout_settings(LayoutSettings {
        sidebar_info_mode: SidebarInfoMode::Detailed,
        ..Default::default()
    });
    assert!(
        ansi::strip(&p.view()).contains("Eff high"),
        "detailed mode renders the labeled agent cards"
    );

    let _ = p.set_layout_settings(LayoutSettings::default());
    assert!(
        !ansi::strip(&p.view()).contains("Eff high"),
        "switching back live restores the compact roster"
    );
}

#[test]
fn set_layout_settings_forwards_active_agents_only_to_sidebar() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    p.session_state.set_current_agent_name("root");
    p.sidebar.set_team_info(vec![
        AgentDetails {
            name: "root".to_string(),
            provider: "openai".to_string(),
            model: "gpt-4".to_string(),
            ..Default::default()
        },
        AgentDetails {
            name: "idle".to_string(),
            provider: "openai".to_string(),
            model: "gpt-4o".to_string(),
            ..Default::default()
        },
    ]);
    let _ = p.set_size(160, 40);
    assert!(
        ansi::strip(&p.view()).contains("idle"),
        "the default layout renders the whole team"
    );

    let _ = p.set_layout_settings(LayoutSettings {
        active_agents_only: true,
        ..Default::default()
    });
    assert!(
        !ansi::strip(&p.view()).contains("idle"),
        "the filter hides agents without session participation"
    );

    let _ = p.set_layout_settings(LayoutSettings::default());
    assert!(
        ansi::strip(&p.view()).contains("idle"),
        "switching the filter off live restores the whole team"
    );
}

#[test]
fn with_layout_settings_applies_info_mode() {
    let sess = Arc::new(std::sync::RwLock::new(Session::default()));
    let ss = new_session_state(&sess);
    ss.set_current_agent_name("root");
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        None,
        ss,
        vec![with_layout_settings(LayoutSettings {
            sidebar_info_mode: SidebarInfoMode::Detailed,
            ..Default::default()
        })],
    );
    p.sidebar.set_team_info(vec![AgentDetails {
        name: "root".to_string(),
        provider: "openai".to_string(),
        model: "gpt-4".to_string(),
        thinking: "high".to_string(),
        ..Default::default()
    }]);
    let _ = p.set_size(160, 40);
    assert!(ansi::strip(&p.view()).contains("Eff high"));
}

#[test]
fn set_layout_settings_before_sizing_returns_none() {
    let sess = Arc::new(std::sync::RwLock::new(Session::default()));
    let ss = new_session_state(&sess);
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        None,
        ss,
        vec![],
    );
    let cmd = p.set_layout_settings(LayoutSettings {
        sidebar_position: SidebarPosition::Top,
        ..Default::default()
    });
    assert!(cmd.is_none());
    assert_eq!(p.layout_settings.sidebar_position, SidebarPosition::Top);
}

fn sidebar_title_line(view: &str) -> Option<usize> {
    ansi::strip(view)
        .split('\n')
        .position(|line| line.contains("New session"))
}

#[test]
fn view_renders_every_position() {
    for position in [
        SidebarPosition::Right,
        SidebarPosition::Left,
        SidebarPosition::Top,
        SidebarPosition::Bottom,
    ] {
        let mut p = new_layout_test_page(position);
        let _ = p.set_size(160, 40);
        let view = p.view();
        assert_eq!(lipgloss::height(&view), 40);
        assert!(sidebar_title_line(&view).is_some());
    }
}

#[test]
fn view_places_band_at_configured_edge() {
    let mut top = new_layout_test_page(SidebarPosition::Top);
    let _ = top.set_size(160, 40);
    let top_view = top.view();
    let top_idx = sidebar_title_line(&top_view).unwrap();
    assert!(top_idx < top.compute_sidebar_layout().sidebar_height);

    let mut bottom = new_layout_test_page(SidebarPosition::Bottom);
    let _ = bottom.set_size(160, 40);
    let bottom_view = bottom.view();
    let bottom_idx = sidebar_title_line(&bottom_view).unwrap();
    assert!(bottom_idx >= bottom.compute_sidebar_layout().chat_height);
}

#[test]
fn startup_banner_is_centered_in_empty_chat() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    p.show_startup_banner = true;
    let _ = p.set_size(p.width, p.height);
    let sl = p.compute_sidebar_layout();

    let view = p.messages_view(&sl);
    let lines: Vec<&str> = view.split('\n').collect();
    assert_eq!(lines.len(), sl.chat_height);

    let first_banner_line = lines
        .iter()
        .position(|line| ansi::strip(line).contains(tuibanner::LINES[0]))
        .expect("banner line");
    assert_eq!(
        first_banner_line,
        (sl.chat_height - tuibanner::LINES.len()) / 2
    );
    let stripped = ansi::strip(lines[first_banner_line]);
    let col = stripped.find(tuibanner::LINES[0]).unwrap();
    assert_eq!(
        ansi::string_width(&stripped[..col]),
        (sl.chat_width - tuibanner::WIDTH) / 2
    );
}

/// Go passes the zero value `""`; the Rust enum's default (and the parse of
/// an empty string) is `Right`.
#[test]
fn compute_sidebar_layout_zero_value_defaults_to_right() {
    assert_eq!(SidebarPosition::parse(""), SidebarPosition::Right);
    let mut p = new_layout_test_page(SidebarPosition::default());
    let sl = p.compute_sidebar_layout();

    assert_eq!(sl.mode, SidebarLayoutMode::Vertical);
    assert!(!sl.sidebar_on_left);
}

#[test]
fn set_layout_settings_forwards_visibility_to_sidebar() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    let _ = p.set_layout_settings(LayoutSettings {
        sidebar_position: SidebarPosition::Left,
        hide_usage: true,
        ..Default::default()
    });

    assert_eq!(p.layout_settings.sidebar_position, SidebarPosition::Left);
    let sl = p.compute_sidebar_layout();
    assert!(sl.sidebar_on_left);
}

#[test]
fn section_visibility_maps_all_fields() {
    assert_eq!(
        SectionVisibility::default(),
        section_visibility(LayoutSettings::default()),
        "the default layout hides nothing"
    );
    assert_eq!(
        SectionVisibility {
            hide_session_path: true,
            hide_usage: true,
            hide_agents: true,
            hide_tools: true,
            hide_todos: true,
            ..Default::default()
        },
        section_visibility(LayoutSettings {
            hide_session_path: true,
            hide_usage: true,
            hide_agents: true,
            hide_tools: true,
            hide_todos: true,
            ..Default::default()
        })
    );
}

#[test]
fn agent_info_mode_maps_values() {
    assert_eq!(
        agent_info_mode(SidebarInfoMode::default()),
        AgentInfoMode::Compact,
        "the zero value maps to compact"
    );
    assert_eq!(
        agent_info_mode(SidebarInfoMode::Compact),
        AgentInfoMode::Compact
    );
    assert_eq!(
        agent_info_mode(SidebarInfoMode::Detailed),
        AgentInfoMode::Detailed
    );
    assert_eq!(
        agent_info_mode(SidebarInfoMode::parse("bogus")),
        AgentInfoMode::Compact,
        "unknown values map to compact"
    );
}
