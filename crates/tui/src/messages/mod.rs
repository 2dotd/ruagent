//! Port of docker-agent `pkg/tui/messages` — all TUI message types organized by domain.

pub mod agent;
pub mod edit;
pub mod input;
pub mod mcp;
pub mod plans;
pub mod scroll;
pub mod session;
pub mod settings;
pub mod tabs;
pub mod theme;
pub mod toggle;
pub mod tour;
pub mod visible_replies;

pub use agent::*;
pub use edit::*;
pub use input::*;
pub use mcp::*;
pub use plans::*;
pub use scroll::*;
pub use session::*;
pub use settings::*;
pub use tabs::*;
pub use theme::*;
pub use toggle::*;
pub use tour::*;
pub use visible_replies::*;

/// Invalidates views after changing the diff layout (`ToggleDiffViewMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToggleDiffViewMsg;

/// Invalidates cached image rows after capability or preference changes (`ImageRenderingChangedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImageRenderingChangedMsg;

/// Reports completed display transforms (`MarkdownTransformedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarkdownTransformedMsg;
