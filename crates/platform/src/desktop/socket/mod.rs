//! Port of `docker-agent/pkg/desktop/socket` (`dial.go`, `dial_unix.go`,
//! `dial_windows.go`): dialers for Docker Desktop sockets and named pipes.

#[cfg(unix)]
#[path = "dial_unix.rs"]
mod dial_platform;
#[cfg(windows)]
#[path = "dial_windows.rs"]
mod dial_platform;

pub use dial_platform::{dial_unix, Conn};

/// Go `stripUnixScheme`.
fn strip_unix_scheme(path: &str) -> &str {
    path.strip_prefix("unix://").unwrap_or(path)
}

#[cfg(test)]
#[path = "dial_test.rs"]
mod dial_test;
