//! Port of docker-agent `pkg/tools` (non-MCP), `pkg/tools/builtin`,
//! `pkg/permissions`, `pkg/toolapproval`. See `docs/port/tools.md`.

pub mod a2a;
pub mod aijson;
pub mod builtin;
pub mod capabilities;
pub mod catalog;
pub mod codemode;
pub mod deferrals;
pub mod description;
pub mod disposal;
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
pub mod skills;
pub mod start_coordinator;
pub mod start_errors;
pub mod startable;
pub mod status;
pub mod support;
pub mod toolsetpath;
pub mod toon;
pub mod workingdir;
pub mod wrap;
