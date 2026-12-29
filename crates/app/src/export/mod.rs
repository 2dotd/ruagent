//! Port of `pkg/app/export`: HTML export of sessions (`html.go` →
//! [`html`], its embedded `export.{css,html,js}` assets alongside), and the
//! goldmark Markdown rendering it uses ([`markdown`]).

mod html;
mod markdown;

pub use html::{generate, session_to_file, to_file, ExportError, Message, SessionData, ToolCall};
