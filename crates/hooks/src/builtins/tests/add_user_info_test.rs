//! Port of `add_user_info_test.go`. Go resolves the expected values via
//! `os/user` and `os.Hostname`; here they come from the platform's env /
//! hostname file, independent of the builtin's own lookup helpers.

use super::support::*;
use crate::builtins::ADD_USER_INFO;
use crate::types::{EventType, Input};

fn non_empty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn expected_user() -> Option<String> {
    non_empty(std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).ok())
}

fn expected_host() -> Option<String> {
    if cfg!(windows) {
        return non_empty(std::env::var("COMPUTERNAME").ok());
    }
    non_empty(std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .or_else(|| non_empty(std::fs::read_to_string("/etc/hostname").ok()))
}

#[tokio::test]
async fn add_user_info_emits_host_and_user() {
    let out = call(&lookup(ADD_USER_INFO), session(""), &[])
        .await
        .unwrap()
        .expect("add_user_info must emit context on a normal host");
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::SESSION_START,
        "add_user_info must target session_start, not turn_start"
    );
    let c = &hso.additional_context;
    if let Some(u) = expected_user() {
        assert!(c.contains(&u), "emitted context must include the current process's username: {c}");
    }
    if let Some(h) = expected_host() {
        assert!(c.contains(&h), "emitted context must include the current host's name: {c}");
    }
}

#[tokio::test]
async fn add_user_info_ignores_input_cwd() {
    // Go passes a nil input; the closest Rust equivalent is an empty one.
    let out = call(&lookup(ADD_USER_INFO), Input::default(), &[]).await.unwrap();
    if let Some(out) = out {
        assert!(!out.hook_specific_output.unwrap().additional_context.is_empty());
    }
}
