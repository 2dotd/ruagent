//! Port of `pkg/leantui/ui`: the shared lean-TUI rendering vocabulary.
//!
//! Rule from `ui/doc.go`: this package may use the shared TUI rendering
//! vocabulary but must NOT import runtime or driver packages; the parent
//! translates events. The Go boundary test (`boundary_test.go`) is enforced
//! structurally here: `ruagent-leantui` does not depend on any runtime or
//! app crate (see `crates/leantui/Cargo.toml`).

pub mod autocomplete;
pub mod commands;
pub mod editor;
pub mod elicitation;
pub mod image;
pub mod keys;
pub mod render;
pub mod renderer;
pub mod rowalign;
pub mod screen;
pub mod settings;
pub mod status;
pub mod style;
pub mod terminal;
pub mod text;
pub mod tool;
pub mod toolstate;
pub mod transcript;
pub mod usage;
pub mod writefile;
