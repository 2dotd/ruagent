//! Port of `pkg/tui/components/messages`.

mod assistant_content;
mod clipboard;
mod common;
mod copyfeedback;
mod lineutil;
mod model;
mod selection;
mod sticky;
mod sticky_work;
mod urldetect;
mod work_boundaries;
mod work_integration;
mod work_order;
mod work_projection;

pub use clipboard::copy_text_to_clipboard;
pub use common::{
    RoutingDecision, SessionRecoveredEvent, SessionState, ToolCallOutputEvent,
    ToolCallResponseEvent,
};
pub use model::{
    with_tool_renderers, InlineEditCancelledMsg, InlineEditCommittedMsg, Model, OptionFn,
};
pub use sticky::set_sticky_user_message_enabled;

#[cfg(test)]
mod tests;
