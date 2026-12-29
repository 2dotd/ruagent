//! Port of `docker-agent/pkg/tui/dialog/plan_detail_test.go`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_runtime::plans::{shared_ref, Plan, Scope};

use super::{new_plan_detail_dialog, PlanDetailDialog};
use crate::core::layout::Model;
use crate::dialog::common::dialog::{CloseDialogMsg, OpenDialogMsg};
use crate::dialog::internal::testutil::collect_msgs;
use crate::dialog::plan_browser::{PlanDeleteConfirmDialog, PlanDetailDataMsg, PlanStatusDialog};
use crate::lipgloss;
use crate::messages::{EditPlanMsg, ExportPlanMsg, RefreshPlansMsg};
use crate::styles;
use crate::tea::{Key, KeyMod, KeyPressMsg, Msg, WindowSizeMsg, KEY_DOWN, KEY_ESCAPE, KEY_PGDOWN};

fn shared_detail_plan() -> Plan {
    Plan {
        scope: Scope::shared(),
        name: "release".to_string(),
        title: "Release plan".to_string(),
        author: "architect".to_string(),
        status: "in-progress".to_string(),
        content: "# Release\n\nStep one.".to_string(),
        version: Some(3),
        updated_at: Some((SystemTime::now() - Duration::from_secs(3600)).into()),
    }
}

fn new_test_plan_detail(p: Plan) -> PlanDetailDialog {
    let mut d_box = new_plan_detail_dialog(p);
    let _ = d_box.init();
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    let any_box: Box<dyn std::any::Any> = d_box;
    *any_box.downcast::<PlanDetailDialog>().unwrap()
}

fn first_msg_of_type<T: 'static>(msgs: &[Msg]) -> Option<&T> {
    msgs.iter().find_map(|m| m.downcast_ref::<T>())
}

fn letter_key(c: char) -> KeyPressMsg {
    KeyPressMsg(Key::rune(c))
}

#[test]
fn plan_detail_renders_shared_metadata() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_detail(shared_detail_plan());
    let view = d.view();
    assert!(view.contains("shared — collaborative, versioned"));
    assert!(view.contains("release"));
    assert!(view.contains("in-progress"));
    assert!(view.contains("v3"));
    assert!(view.contains("architect"));
    assert!(view.contains("1h ago"));
    assert!(view.contains("Step one."));
}

#[test]
fn plan_detail_scrolls_long_content() {
    let _guard = styles::test_lock();
    let mut p = shared_detail_plan();
    let mut body = String::new();
    for i in 0..200 {
        body.push_str("line ");
        body.push_str(&"x".repeat(i % 10));
        body.push('\n');
    }
    p.content = body;
    let mut d = new_test_plan_detail(p);

    let before = d.view();
    assert_eq!(d.scrollview.scroll_offset(), 0);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.scrollview.scroll_offset(), 1);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_PGDOWN, KeyMod::NONE))));
    assert!(d.scrollview.scroll_offset() > 1);

    let after = d.view();
    assert_eq!(lipgloss::height(&before), lipgloss::height(&after));
}

#[test]
fn plan_detail_keys_emit_intents() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_detail(shared_detail_plan());

    let cmd = d.update(Box::new(letter_key('r')));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<RefreshPlansMsg>(&msgs).is_some());

    let cmd = d.update(Box::new(letter_key('x')));
    let msgs = collect_msgs(cmd);
    let export_msg = first_msg_of_type::<ExportPlanMsg>(&msgs).unwrap();
    assert_eq!(export_msg.plan_ref, shared_ref("release"));

    let cmd = d.update(Box::new(letter_key('e')));
    let msgs = collect_msgs(cmd);
    let edit_msg = first_msg_of_type::<EditPlanMsg>(&msgs).unwrap();
    assert_eq!(edit_msg.expected_version, 3);

    let cmd = d.update(Box::new(letter_key('s')));
    let mut msgs = collect_msgs(cmd);
    let mut open_msg = msgs.remove(0).downcast::<OpenDialogMsg>().unwrap();
    assert!(open_msg.model.as_any_mut().is::<PlanStatusDialog>());

    let cmd = d.update(Box::new(letter_key('d')));
    let mut msgs = collect_msgs(cmd);
    let mut open_msg = msgs.remove(0).downcast::<OpenDialogMsg>().unwrap();
    assert!(open_msg.model.as_any_mut().is::<PlanDeleteConfirmDialog>());

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert!(first_msg_of_type::<CloseDialogMsg>(&msgs).is_some());
}

#[test]
fn plan_detail_data_msg_applies_only_matching_plan() {
    let _guard = styles::test_lock();
    let mut d = new_test_plan_detail(shared_detail_plan());

    let mut other = shared_detail_plan();
    other.name = "other".to_string();
    other.status = "done".to_string();
    let _ = d.update(Box::new(PlanDetailDataMsg { plan: other }));
    assert!(d.view().contains("in-progress"));

    let mut updated = shared_detail_plan();
    updated.status = "done".to_string();
    updated.version = Some(4);
    updated.content = "new content".to_string();
    let _ = d.update(Box::new(PlanDetailDataMsg { plan: updated }));
    let view = d.view();
    assert!(view.contains("done"));
    assert!(view.contains("v4"));
    assert!(view.contains("new content"));
}

#[test]
fn plan_detail_updated_age_advances() {
    let _guard = styles::test_lock();
    let mut p = shared_detail_plan();
    let base = UNIX_EPOCH + Duration::from_secs(1_715_000_000);
    p.updated_at = Some(base.into());
    let mut d = new_test_plan_detail(p);

    d.now = Box::new(move || base + Duration::from_secs(45 * 60));
    assert!(d.view().contains("45m ago"));

    d.now = Box::new(move || base + Duration::from_secs(2 * 3600));
    assert!(d.view().contains("2h ago"));
}
