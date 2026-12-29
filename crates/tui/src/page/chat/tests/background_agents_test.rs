use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, AgentDetails, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::lipgloss;
use crate::messages::{LayoutSettings, SidebarPosition};
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::{ChatPage, Page as _, QueuedMessage};
use super::{new_layout_test_page, MockChatApp};

#[test]
fn background_agent_status_preserves_foreground_state() {
    for working in [false, true] {
        let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
        let sess = app.session().unwrap();
        let ss = super::new_session_state(&sess);
        ss.set_current_agent_name("root");
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            Arc::clone(&ss),
            vec![],
        );
        let _ = p.set_size(140, 40);
        p.msg_cancel = Some(Context::background().child());
        p.working = working;
        p.message_queue = vec![QueuedMessage {
            content: "queued".to_string(),
            ..Default::default()
        }];

        for running in [true, false] {
            let (handled, _) = p.handle_runtime_event(&tea::msg(Event::BackgroundAgentStatus {
                ctx: AgentContext::new("worker"),
                session_id: "child".to_string(),
                running,
            }));
            assert!(handled);
            assert_eq!(p.working, working);
            assert!(p.msg_cancel.is_some());
            assert_eq!(p.stream_depth, 0);
            assert_eq!(p.message_queue.len(), 1);
            assert_eq!(ss.current_agent_name(), "root");
            let view = ansi::strip(&p.sidebar.view());
            if running {
                assert!(view.contains("Background: 1 running"), "view={view}");
            } else {
                assert!(!view.contains("Background:"), "view={view}");
            }
        }
    }
}

#[test]
fn background_agent_count_relayouts_sidebar_band() {
    for position in [SidebarPosition::Top, SidebarPosition::Bottom] {
        let mut p = new_layout_test_page(position);
        let _ = p.set_layout_settings(LayoutSettings {
            sidebar_position: position,
            hide_usage: true,
            hide_tools: true,
            hide_todos: true,
            ..Default::default()
        });
        let _ = p.set_size(40, 40);
        let before = p.compute_sidebar_layout();
        let _ = p.update(tea::msg(Event::BackgroundAgentStatus {
            ctx: AgentContext::new("worker"),
            session_id: "child".to_string(),
            running: true,
        }));
        let during = p.compute_sidebar_layout();
        assert_ne!(before, during);
        assert_eq!(during, p.applied_layout);
        assert!(ansi::strip(&p.sidebar.view()).contains("Background: 1 running"));

        let _ = p.update(tea::msg(Event::BackgroundAgentStatus {
            ctx: AgentContext::new("worker"),
            session_id: "child".to_string(),
            running: false,
        }));
        assert_eq!(before, p.compute_sidebar_layout());
        assert_eq!(before, p.applied_layout);
    }
}

#[test]
fn background_agent_count_band_height_matches_rendering() {
    for position in [SidebarPosition::Top, SidebarPosition::Bottom] {
        let mut p = new_layout_test_page(position);
        p.session_state.set_current_agent_name("root");
        p.sidebar
            .set_agent_info("root", "anthropic/claude-sonnet-5-5", "", 0, "", 0);
        p.sidebar.set_team_info(vec![
            AgentDetails {
                name: "root".to_string(),
                ..Default::default()
            },
            AgentDetails {
                name: "worker".to_string(),
                ..Default::default()
            },
        ]);
        let _ = p.set_layout_settings(LayoutSettings {
            sidebar_position: position,
            hide_session_path: true,
            hide_usage: true,
            hide_tools: true,
            hide_todos: true,
            ..Default::default()
        });
        let _ = p.set_size(37, 40);
        for running in [false, true, false] {
            let _ = p.update(tea::msg(Event::BackgroundAgentStatus {
                ctx: AgentContext::new("worker"),
                session_id: "child".to_string(),
                running,
            }));
            let sl = p.compute_sidebar_layout();
            assert_eq!(
                sl.sidebar_height,
                lipgloss::height(&p.render_collapsed_sidebar(&sl))
            );
            let expected_h = p.height;
            assert_eq!(expected_h, lipgloss::height(&p.view()));
        }
    }
}
