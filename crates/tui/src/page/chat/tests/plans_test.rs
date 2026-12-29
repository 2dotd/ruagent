use ruagent_runtime::plans::{shared_ref, ListResult, Plan};

use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::messages::{
    EditSidebarPlanMsg, LayoutSettings, PlanSidebarDataMsg, ShowPlanBrowserMsg, SidebarPosition,
};
use crate::styles;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg};

use super::super::chat::Page as _;
use super::super::hittest::{HitTest, MouseTarget};
use super::new_layout_test_page;

#[tokio::test]
async fn plan_sidebar_click_routes_direct_edit() {
    for position in [SidebarPosition::Left, SidebarPosition::Right] {
        let mut p = new_layout_test_page(position);
        p.set_routing_id("origin".to_string());
        let _ = p.set_layout_settings(LayoutSettings {
            sidebar_position: position,
            show_plans: true,
            hide_usage: true,
            hide_agents: true,
            hide_tools: true,
            hide_todos: true,
            ..Default::default()
        });
        let _ = p.set_size(160, 40);
        let _ = p.update(tea::msg(PlanSidebarDataMsg {
            result: ListResult {
                plans: vec![Plan {
                    name: "release".to_string(),
                    version: Some(7),
                    ..Default::default()
                }],
                ..Default::default()
            },
            err: None,
            loading: false,
        }));
        let sl = p.compute_sidebar_layout();
        let view = ansi::strip(&p.sidebar.view());
        let mut found = false;
        for (y, line) in view.split('\n').enumerate() {
            let Some(byte_idx) = line.find("release") else {
                continue;
            };
            found = true;
            let col = line[..byte_idx].chars().count();
            let x = (styles::APP_PADDING + sl.sidebar_start_x + col) as i32;
            let y_i = y as i32;
            {
                let mut hit = HitTest::new(&mut p).unwrap();
                assert_eq!(hit.at(x, y_i), MouseTarget::SidebarPlan);
                assert_eq!(hit.plan_name, "release");
            }
            let cmd = p.handle_mouse_click(MouseClickMsg(Mouse::at(x, y_i, MouseButton::Left)));
            assert!(!cmd.is_none());
            let msg = cmd.0.unwrap().await.unwrap();
            let edit = msg
                .downcast_ref::<EditSidebarPlanMsg>()
                .expect("EditSidebarPlanMsg");
            assert_eq!(edit.plan_ref, shared_ref("release"));
            assert_eq!(edit.expected_version, 7);
            assert_eq!(edit.tab_id, "origin");

            let cmd_right =
                p.handle_mouse_click(MouseClickMsg(Mouse::at(x, y_i, MouseButton::Right)));
            assert!(cmd_right.is_none());
        }
        assert!(found);
    }
}

#[tokio::test]
async fn plan_sidebar_band_click_opens_browser() {
    for position in [SidebarPosition::Top, SidebarPosition::Bottom] {
        let mut p = new_layout_test_page(position);
        let _ = p.set_layout_settings(LayoutSettings {
            sidebar_position: position,
            show_plans: true,
            hide_agents: true,
            hide_tools: true,
            hide_todos: true,
            ..Default::default()
        });
        let _ = p.set_size(90, 40);
        let _ = p.update(tea::msg(PlanSidebarDataMsg {
            result: ListResult {
                plans: vec![Plan {
                    name: "release".to_string(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            err: None,
            loading: false,
        }));
        let sl = p.compute_sidebar_layout();
        let view = ansi::strip(&p.sidebar.view());
        let mut found = false;
        for (row, line) in view.split('\n').enumerate() {
            let Some(byte_idx) = line.find("Plans (1)") else {
                continue;
            };
            found = true;
            let col = line[..byte_idx].chars().count();
            let x = (styles::APP_PADDING + col) as i32;
            let mut y = sl.band_y() + row as i32;
            if sl.band_at_bottom {
                y += 1;
            }
            {
                let mut hit = HitTest::new(&mut p).unwrap();
                assert_eq!(hit.at(x, y), MouseTarget::SidebarPlanBrowser);
            }
            let cmd = p.handle_mouse_click(MouseClickMsg(Mouse::at(x, y, MouseButton::Left)));
            assert!(!cmd.is_none());
            let msg = cmd.0.unwrap().await.unwrap();
            assert!(msg.is::<ShowPlanBrowserMsg>());
        }
        assert!(found);
    }
}
