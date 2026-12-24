//! Port of docker-agent `pkg/tools` (non-MCP), `pkg/tools/builtin`,
//! `pkg/permissions`, `pkg/toolapproval`. See `docs/port/tools.md`.

pub mod aijson;
pub mod builtin;
pub mod capabilities;
pub mod catalog;
pub mod deferrals;
pub mod description;
pub mod elicitation;
pub mod errors;
pub mod graph;
pub mod handler;
pub mod interactive;
pub mod lifecycle;
pub mod named;
pub mod permissions;
pub mod result_meta;
pub mod schema;
pub mod start_errors;
pub mod support;
pub mod wrap;
