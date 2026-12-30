//! Port of `docker-agent/pkg/tui` (`tui.go` and supporting root modules).

pub mod app;
mod commands;
mod composer;
mod dispatch;
mod handlers;
mod image_support;
mod login;
pub mod model;
mod notification_avoidance;
mod notification_clipboard;
mod program_resume;
mod routing;
mod run_wrapped;
mod scrollbar_pointer;
mod settings;
mod sidebar_resize;
mod tabs;
pub mod terminal;
#[cfg(test)]
mod tests;
mod theme;

pub use app::TuiApp;
pub use model::{
    new, run, with_app_name, with_banner_snow_opt, with_cassette_mode, with_default_working_dir,
    with_disabled_commands, with_explicit_session, with_hide_sidebar_opt, with_image_writer,
    with_lean_mode_opt, with_show_banner_opt, with_startup_banner_animation, with_version,
    AppModel, FocusedPanel, TuiOption,
};
pub use program_resume::{
    with_instance_tabs, with_program_resume, InstanceTab, ProgramResumeSnapshot, ProgramResumeTab,
    ResumeHookFn, ResumeUpdateFn,
};
pub use run_wrapped::run_wrapped;
