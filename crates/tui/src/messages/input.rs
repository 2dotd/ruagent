//! Port of `docker-agent/pkg/tui/messages/input.go`.

/// Attaches a file directly or opens file picker if empty/directory (`AttachFileMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachFileMsg {
    pub file_path: String,
}

/// Inserts `@filepath` reference into editor (`InsertFileRefMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertFileRefMsg {
    pub file_path: String,
}

/// Starts an interactive shell (`StartShellMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartShellMsg;

/// Opens a URL in the browser (`OpenURLMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenURLMsg {
    pub url: String,
}
