//! Port of `pkg/toolinstall/platform.go` plus Go `runtime.GOOS/GOARCH` names.

use std::fs::Metadata;
use std::path::Path;

/// Go `runtime.GOOS` spelling of the host OS (aqua templates use these).
pub fn goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// Go `runtime.GOARCH` spelling of the host architecture.
pub fn goarch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        "powerpc64" => "ppc64",
        other => other,
    }
}

pub(crate) fn executable_name(name: &str) -> String {
    let is_exe = Path::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if cfg!(windows) && !is_exe {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

pub(crate) fn is_executable(info: &Metadata) -> bool {
    if !info.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        info.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
