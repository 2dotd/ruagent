use crate::messages::{ShowAgentDetailsMsg, SwitchAgentMsg};
use crate::tea::{KeyMod, MouseButton};

use super::new_test_chat_page;

#[test]
fn agent_click_cmd_left_click_switches() {
    let p = new_test_chat_page();
    let cmd = p.agent_click_cmd("helper", MouseButton::Left, KeyMod::NONE);
    assert!(!cmd.is_none());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let msg = rt.block_on(cmd.0.unwrap()).unwrap();
    let sw = msg
        .downcast_ref::<SwitchAgentMsg>()
        .expect("SwitchAgentMsg");
    assert_eq!(sw.agent_name, "helper");
}

#[test]
fn agent_click_cmd_left_click_on_current_agent_still_switches() {
    let p = new_test_chat_page();
    let cmd = p.agent_click_cmd("root", MouseButton::Left, KeyMod::NONE);
    assert!(!cmd.is_none());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let msg = rt.block_on(cmd.0.unwrap()).unwrap();
    assert!(msg.is::<SwitchAgentMsg>());
}

#[test]
fn agent_click_cmd_right_click_opens_details() {
    let p = new_test_chat_page();
    let cmd = p.agent_click_cmd("helper", MouseButton::Right, KeyMod::NONE);
    assert!(!cmd.is_none());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let msg = rt.block_on(cmd.0.unwrap()).unwrap();
    let det = msg
        .downcast_ref::<ShowAgentDetailsMsg>()
        .expect("ShowAgentDetailsMsg");
    assert_eq!(det.agent_name, "helper");
}

#[test]
fn agent_click_cmd_ctrl_left_click_opens_details() {
    let p = new_test_chat_page();
    let cmd = p.agent_click_cmd("helper", MouseButton::Left, KeyMod::CTRL);
    assert!(!cmd.is_none());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let msg = rt.block_on(cmd.0.unwrap()).unwrap();
    let det = msg
        .downcast_ref::<ShowAgentDetailsMsg>()
        .expect("ShowAgentDetailsMsg");
    assert_eq!(det.agent_name, "helper");
}

#[test]
fn agent_click_cmd_empty_agent_no_cmd() {
    let p = new_test_chat_page();
    assert!(p
        .agent_click_cmd("", MouseButton::Left, KeyMod::NONE)
        .is_none());
}

#[test]
fn agent_click_cmd_other_button_no_cmd() {
    let p = new_test_chat_page();
    assert!(p
        .agent_click_cmd("helper", MouseButton::Middle, KeyMod::NONE)
        .is_none());
}
