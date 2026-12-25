//! Port of `builtins/add_environment_info.go` and `_other.go`.

use std::path::Path;

use ruagent_core::context::Context;

use super::BuiltinResult;
use ruagent_support::shellpath;
use crate::types::{EventType, Input, Output};

pub const ADD_ENVIRONMENT_INFO: &str = "add_environment_info";

/// cwd/git/OS/arch/shell as session_start context. No-op without a cwd.
pub(crate) fn add_environment_info(_: &Context, input: &Input, _: &[String]) -> BuiltinResult {
    if input.cwd.is_empty() {
        return Ok(None);
    }
    Ok(Output::additional_context(
        EventType::SESSION_START,
        environment_info(&input.cwd),
    ))
}

/// Go `displayOS`.
pub(crate) fn display_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "MacOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

/// Go `displayArch` over GOARCH names (amd64 shows as x64).
pub(crate) fn display_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

/// Go `environmentInfo`: the `<env>` block.
pub(crate) fn environment_info(working_dir: &str) -> String {
    let git = if is_git_repo(working_dir) { "Yes" } else { "No" };
    let (shell, _) = shellpath::detect_shell();
    format!(
        "Here is useful information about the environment you are running in:\n\t<env>\n\tWorking directory: {working_dir}\n\tIs directory a git repo: {git}\n\tOperating System: {}\n\tCPU Architecture: {}\n\tShell: {} ({shell})\n\t</env>",
        display_os(),
        display_arch(),
        shellpath::shell_base_name(&shell),
    )
}

/// Go `isGitRepo`: `dir` or a parent holds a `.git` directory.
pub(crate) fn is_git_repo(dir: &str) -> bool {
    if dir.is_empty() {
        return false;
    }
    let Ok(abs) = std::path::absolute(dir) else {
        return false;
    };
    let mut current: &Path = &abs;
    loop {
        match std::fs::metadata(current.join(".git")) {
            Ok(m) if m.is_dir() => return true,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        match current.parent() {
            Some(p) => current = p,
            None => return false,
        }
    }
}
