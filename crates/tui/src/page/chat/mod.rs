//! Port of `docker-agent/pkg/tui/page/chat`.

pub mod app;
mod async_input;
mod banner;
#[allow(clippy::module_inception)]
mod chat;
mod effects;
mod generated_media;
mod hittest;
mod input_handlers;
mod render;
mod runtime_events;
mod sidebar_grip;
#[cfg(test)]
mod tests;

pub use app::{ChatApp, GeneratedFileRef, ResolvedGeneratedFile, TitleUpdateError};
pub use banner::{
    composite_banner, leave_banner, point_banner, reset_banner, sync_banner_snow,
    sync_banner_snow_enabled,
};
pub use chat::{
    cancel_startup_banner, cleanup, defer_startup_prompts, finish_startup_prompts,
    is_title_editing, new, release_startup_prompts, reserve_startup_prompts, start_startup_banner,
    startup_cancelled, watch_git_branch, with_banner_interaction, with_banner_snow,
    with_command_parser, with_hide_sidebar, with_interrupt_mode, with_layout_settings,
    with_lean_mode, with_markdown_display, with_run_lifecycle, with_send_mode, with_show_banner,
    with_tool_renderers, ChatPage, KeyMap, Page, PageOption, SidebarSettings,
};
pub use effects::{Effects, GlobalMsg};
pub use hittest::{HitTest, MouseTarget};
pub use sidebar_grip::{
    cancel_sidebar_drag, clear_sidebar_grip_hover, is_resizing_sidebar, reset_sidebar_grip,
    sidebar_drag_image_mask,
};
