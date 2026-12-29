//! Port of `docker-agent/pkg/tui/dialog/plan_browser_test.go`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_runtime::plans::{shared_ref, ListResult, Plan, Scope};

use super::{
    is_plan_browser, is_plan_dialog, new_plan_browser_dialog, new_plan_status_dialog,
    PlanBrowserDataMsg, PlanBrowserDialog, PlanDeleteConfirmDialog, PlanNameDialog,
    PlanStatusDialog,
};
use crate::components::notification::{ShowMsg, Type as NotificationType};
use crate::core::layout::Model;
use crate::dialog::common::dialog::{CloseDialogMsg, OpenDialogMsg};
use crate::dialog::internal::testutil::collect_msgs;
use crate::dialog::plan_detail::new_plan_detail_dialog;
use crate::lipgloss;
use crate::messages::{
    CreatePlanMsg, DeletePlanMsg, EditPlanMsg, ExportPlanMsg, OpenPlanDetailMsg, RefreshPlansMsg,
    SetPlanStatusMsg,
};
use crate::styles;
use crate::tea::{
    Key, KeyMod, KeyPressMsg, Msg, WindowSizeMsg, KEY_DOWN, KEY_ENTER, KEY_ESCAPE, KEY_UP,
};

fn letter_key(c: char) -> KeyPressMsg {
    KeyPressMsg(Key::rune(c))
}

fn test_plan_listing() -> ListResult {
    let now = SystemTime::now();
    ListResult {
        plans: vec![
            Plan {
                scope: Scope::shared(),
                name: "release".to_string(),
                title: "Release plan for 2025".to_string(),
                author: "architect".to_string(),
                status: "in-progress".to_string(),
                content: String::new(),
                version: Some(3),
                updated_at: Some((now - Duration::from_secs(2 * 3600)).into()),
            },
            Plan {
                scope: Scope::shared(),
                name: "db-migration".to_string(),
                title: "Database migration".to_string(),
                author: String::new(),
                status: "draft".to_string(),
                content: String::new(),
                version: Some(1),
                updated_at: Some((now - Duration::from_secs(30 * 60)).into()),
            },
        ],
        warnings: Vec::new(),
    }
}

fn new_test_plan_browser(result: ListResult) -> PlanBrowserDialog {
    let mut d_box = new_plan_browser_dialog(result);
    let _ = d_box.init();
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    let any_box: Box<dyn std::any::Any> = d_box;
    *any_box.downcast::<PlanBrowserDialog>().unwrap()
}

fn first_msg_of_type<T: 'static>(msgs: &[Msg]) -> Option<&T> {
    msgs.iter().find_map(|m| m.downcast_ref::<T>())
}

#[test]
fn plan_browser_empty_list() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(ListResult::default());
    let view = d.view();
    assert!(view.contains("No plans yet"));
    assert!(view.contains("Plans (0)"));

    assert!(d
        .update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))))
        .is_none());
    assert!(d.update(Box::new(letter_key('x'))).is_none());
    assert!(d.update(Box::new(letter_key('d'))).is_none());
}

#[test]
fn plan_browser_renders_scope_identity_status_version_time_title() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let view = d.view();
    assert!(view.contains("shared"));
    assert!(view.contains("release"));
    assert!(view.contains("in-progress"));
    assert!(view.contains("v3"));
    assert!(view.contains("2h ago"));
    assert!(view.contains("Release plan"));
}

#[test]
fn plan_browser_rows_truncate_safely() {
    let _guard = styles::test_lock();
    let long = Plan {
        scope: Scope::shared(),
        name: "very-long-name-".repeat(10),
        title: "An extremely long title that cannot fit ".repeat(20),
        author: String::new(),
        status: "status".repeat(10),
        content: String::new(),
        version: Some(123_456),
        updated_at: Some(SystemTime::now().into()),
    };
    let mut d = new_test_plan_browser(ListResult {
        plans: vec![long.clone()],
        warnings: Vec::new(),
    });

    let row = d.render_plan(&long, false, 80);
    assert!(lipgloss::width(&row) <= 80);

    for line in d.view().split('\n') {
        assert!(lipgloss::width(line) <= 120);
    }
}

#[test]
fn plan_browser_navigation() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    assert_eq!(d.selected, 0);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected, 1);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected, 1);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    assert_eq!(d.selected, 0);
}

#[test]
fn plan_browser_filter() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let _ = d.update(Box::new(letter_key('/')));
    assert!(d.filtering);
    let _ = d.update(Box::new(letter_key('r')));
    let _ = d.update(Box::new(letter_key('e')));
    let _ = d.update(Box::new(letter_key('l')));
    assert_eq!(d.filtered.len(), 1);
    assert_eq!(d.filtered[0].name, "release");

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    assert!(!d.filtering);
    assert!(cmd.is_none());

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<CloseDialogMsg>(&msgs).is_some());
}

#[test]
fn plan_browser_filter_no_matches() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let _ = d.update(Box::new(letter_key('/')));
    let _ = d.update(Box::new(letter_key('z')));
    let _ = d.update(Box::new(letter_key('z')));
    assert!(d.filtered.is_empty());
    assert!(d.view().contains("No plans match the filter"));
}

#[test]
fn plan_browser_enter_opens_detail() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    let msg = first_msg_of_type::<OpenPlanDetailMsg>(&msgs).unwrap();
    assert_eq!(msg.plan_ref, shared_ref("release"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    let msg = first_msg_of_type::<OpenPlanDetailMsg>(&msgs).unwrap();
    assert_eq!(msg.plan_ref, shared_ref("db-migration"));
}

#[test]
fn plan_browser_refresh_and_export_keys() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let cmd = d.update(Box::new(letter_key('r')));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<RefreshPlansMsg>(&msgs).is_some());

    let cmd = d.update(Box::new(letter_key('x')));
    let msgs = collect_msgs(cmd);
    let export = first_msg_of_type::<ExportPlanMsg>(&msgs).unwrap();
    assert_eq!(export.plan_ref, shared_ref("release"));
}

#[test]
fn plan_browser_status_flow() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let cmd = d.update(Box::new(letter_key('s')));
    let mut msgs = collect_msgs(cmd);
    let mut open_msg = msgs.remove(0).downcast::<OpenDialogMsg>().unwrap();
    let sd = open_msg
        .model
        .as_any_mut()
        .downcast_mut::<PlanStatusDialog>()
        .unwrap();
    assert_eq!(sd.version, 3);
    assert!(sd.view().contains("release"));
    assert!(sd.view().contains("v3"));

    sd.input.set_value("done");
    let cmd = sd.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<CloseDialogMsg>(&msgs).is_some());
    let status_msg = first_msg_of_type::<SetPlanStatusMsg>(&msgs).unwrap();
    assert_eq!(status_msg.plan_ref, shared_ref("release"));
    assert_eq!(status_msg.status, "done");
    assert_eq!(status_msg.expected_version, 3);
}

#[test]
fn plan_browser_status_empty_rejected() {
    let _guard = styles::test_lock();
    let mut sd_box = new_plan_status_dialog("release", "", 3);
    let sd = sd_box
        .as_any_mut()
        .downcast_mut::<PlanStatusDialog>()
        .unwrap();
    sd.input.set_value("   ");

    let cmd = sd.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<SetPlanStatusMsg>(&msgs).is_none());
    let note = first_msg_of_type::<ShowMsg>(&msgs).unwrap();
    assert_eq!(note.kind, NotificationType::Error);
}

#[test]
fn plan_browser_versionless_mutation_refused() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(ListResult {
        plans: vec![Plan {
            scope: Scope::shared(),
            name: "release".to_string(),
            ..Default::default()
        }],
        warnings: Vec::new(),
    });

    for r in ['s', 'd', 'e'] {
        let cmd = d.update(Box::new(letter_key(r)));
        let msgs = collect_msgs(cmd);
        let note = first_msg_of_type::<ShowMsg>(&msgs).unwrap();
        assert!(note.text.contains("no version is known"));
        assert!(first_msg_of_type::<OpenDialogMsg>(&msgs).is_none());
        assert!(first_msg_of_type::<SetPlanStatusMsg>(&msgs).is_none());
        assert!(first_msg_of_type::<DeletePlanMsg>(&msgs).is_none());
        assert!(first_msg_of_type::<EditPlanMsg>(&msgs).is_none());
    }
}

#[test]
fn plan_browser_delete_flow() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let cmd = d.update(Box::new(letter_key('d')));
    let mut msgs = collect_msgs(cmd);
    let mut open_msg = msgs.remove(0).downcast::<OpenDialogMsg>().unwrap();
    let confirm = open_msg
        .model
        .as_any_mut()
        .downcast_mut::<PlanDeleteConfirmDialog>()
        .unwrap();

    let view = confirm.view();
    assert!(view.contains("release"));
    assert!(view.contains("version 3"));

    let cmd = confirm.update(Box::new(letter_key('n')));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<DeletePlanMsg>(&msgs).is_none());
    assert!(first_msg_of_type::<CloseDialogMsg>(&msgs).is_some());

    let cmd = confirm.update(Box::new(letter_key('y')));
    let msgs = collect_msgs(cmd);
    let delete_msg = first_msg_of_type::<DeletePlanMsg>(&msgs).unwrap();
    assert_eq!(delete_msg.plan_ref, shared_ref("release"));
    assert_eq!(delete_msg.expected_version, 3);
}

#[test]
fn plan_browser_new_flow() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let cmd = d.update(Box::new(letter_key('n')));
    let mut msgs = collect_msgs(cmd);
    let mut open_msg = msgs.remove(0).downcast::<OpenDialogMsg>().unwrap();
    let name_dialog = open_msg
        .model
        .as_any_mut()
        .downcast_mut::<PlanNameDialog>()
        .unwrap();

    for r in "my-plan".chars() {
        let _ = name_dialog.update(Box::new(letter_key(r)));
    }
    let cmd = name_dialog.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    let create_msg = first_msg_of_type::<CreatePlanMsg>(&msgs).unwrap();
    assert_eq!(create_msg.name, "my-plan");
}

#[test]
fn plan_browser_edit_key() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let cmd = d.update(Box::new(letter_key('e')));
    let msgs = collect_msgs(cmd);
    let edit_msg = first_msg_of_type::<EditPlanMsg>(&msgs).unwrap();
    assert_eq!(edit_msg.plan_ref, shared_ref("release"));
    assert_eq!(edit_msg.expected_version, 3);
}

#[test]
fn plan_browser_data_msg_replaces_rows_and_keeps_selection() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(test_plan_listing());
    let updated = ListResult {
        plans: vec![
            Plan {
                scope: Scope::shared(),
                name: "another".to_string(),
                version: Some(1),
                ..Default::default()
            },
            Plan {
                scope: Scope::shared(),
                name: "release".to_string(),
                status: "done".to_string(),
                version: Some(4),
                ..Default::default()
            },
        ],
        warnings: Vec::new(),
    };
    let _ = d.update(Box::new(PlanBrowserDataMsg { result: updated }));

    assert_eq!(d.filtered.len(), 2);
    let p = d.selected_plan().unwrap();
    assert_eq!(p.name, "release");
    assert_eq!(p.version, Some(4));
    assert!(!d.view().contains("db-migration"));
}

fn many_plans_listing(n: usize) -> ListResult {
    ListResult {
        plans: (0..n)
            .map(|i| Plan {
                scope: Scope::shared(),
                name: format!("plan-{i:02}"),
                version: Some(1),
                ..Default::default()
            })
            .collect(),
        warnings: Vec::new(),
    }
}

#[test]
fn plan_browser_data_msg_preserves_scroll_offset() {
    let _guard = styles::test_lock();
    let listing = many_plans_listing(40);
    let mut d = new_test_plan_browser(listing);
    let viewport = d.scrollview.visible_height();
    assert!(40 > viewport);

    d.selected = 30;
    d.ensure_selected_visible();
    let offset = d.scrollview.scroll_offset();
    assert!(offset > 0);

    let _ = d.update(Box::new(PlanBrowserDataMsg {
        result: many_plans_listing(40),
    }));
    assert_eq!(d.scrollview.scroll_offset(), offset);
    assert_eq!(d.selected_plan().unwrap().name, "plan-30");
}

#[test]
fn plan_browser_data_msg_clamps_scroll_offset_when_rows_shrink() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(many_plans_listing(40));
    let viewport = d.scrollview.visible_height();

    d.selected = 19;
    d.scrollview.set_scroll_offset(13);
    assert_eq!(d.scrollview.scroll_offset(), 13);

    let shrunk = many_plans_listing(20);
    let _ = d.update(Box::new(PlanBrowserDataMsg { result: shrunk }));

    let want_max = 20usize.saturating_sub(viewport);
    assert!(d.scrollview.scroll_offset() <= want_max);
    assert_eq!(d.selected_plan().unwrap().name, "plan-19");
    assert!(d.selected >= d.scrollview.scroll_offset());
    assert!(d.selected < d.scrollview.scroll_offset() + viewport);
}

#[test]
fn plan_browser_filter_resets_scroll_offset() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_browser(many_plans_listing(40));
    d.scrollview.set_scroll_offset(13);

    let _ = d.update(Box::new(letter_key('/')));
    let _ = d.update(Box::new(letter_key('p')));
    assert_eq!(d.scrollview.scroll_offset(), 0);
}

#[test]
fn plan_browser_updated_ages_advance() {
    let _guard = styles::test_lock();
    let base = UNIX_EPOCH + Duration::from_secs(1_715_000_000);
    let listing = ListResult {
        plans: vec![Plan {
            scope: Scope::shared(),
            name: "release".to_string(),
            version: Some(1),
            updated_at: Some(base.into()),
            ..Default::default()
        }],
        warnings: Vec::new(),
    };
    let mut d = new_test_plan_browser(listing);

    d.now = Box::new(move || base + Duration::from_secs(30));
    assert!(d.view().contains("30s ago"));

    d.now = Box::new(move || base + Duration::from_secs(3 * 60));
    assert!(d.view().contains("3m ago"));
}

#[test]
fn plan_browser_warnings_shown() {
    let _guard = styles::test_lock();
    let mut result = test_plan_listing();
    result.warnings = vec![r#"skipped "broken": corrupt"#.to_string()];
    let mut d = new_test_plan_browser(result);
    assert!(d.view().contains("could not be read"));
}

#[test]
fn plan_dialog_markers() {
    let _guard = styles::test_lock();
    let mut browser = new_plan_browser_dialog(ListResult::default());
    assert!(is_plan_dialog(&mut *browser));
    assert!(is_plan_browser(&mut *browser));

    let mut detail = new_plan_detail_dialog(Plan {
        scope: Scope::shared(),
        name: "release".to_string(),
        ..Default::default()
    });
    assert!(is_plan_dialog(&mut *detail));
    assert!(!is_plan_browser(&mut *detail));
    assert_eq!(detail.plan_ref(), Some("release"));
}
