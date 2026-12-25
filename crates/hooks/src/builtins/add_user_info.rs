//! Port of `builtins/add_user_info.go`.

use ruagent_core::context::Context;

use super::BuiltinResult;
use crate::types::{EventType, Input, Output};

pub const ADD_USER_INFO: &str = "add_user_info";

/// Go `user.Current().Username`; Windows reports `DOMAIN\user`.
pub(crate) fn current_username() -> Option<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if cfg!(windows) {
        let user = var("USERNAME")?;
        return Some(match var("USERDOMAIN") {
            Some(d) => format!("{d}\\{user}"),
            None => user,
        });
    }
    var("USER").or_else(|| var("LOGNAME"))
}

/// Go `os.Hostname`.
pub(crate) fn hostname() -> Option<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if cfg!(windows) {
        return var("COMPUTERNAME");
    }
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| var("HOSTNAME"))
}

/// The OS user and hostname as session_start context. The full name
/// (Go `user.Current().Name`) has no portable std source and is omitted.
pub(crate) fn add_user_info(_: &Context, _: &Input, _: &[String]) -> BuiltinResult {
    let mut lines = Vec::new();
    match current_username() {
        Some(u) => lines.push(format!("User: {u}")),
        None => tracing::debug!("add_user_info: current user unknown; skipping"),
    }
    match hostname() {
        Some(h) => lines.push(format!("Hostname: {h}")),
        None => tracing::debug!("add_user_info: hostname unknown; skipping"),
    }
    if lines.is_empty() {
        return Ok(None);
    }
    Ok(Output::additional_context(
        EventType::SESSION_START,
        format!("Current user:\n\n{}", lines.join("\n")),
    ))
}
