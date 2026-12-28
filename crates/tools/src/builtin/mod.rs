//! Port of `pkg/tools/builtin/**`. `agent`/`modelpicker` → crates/runtime,
//! `mcpcatalog` → crates/mcp, `rag` → rag crate.

pub mod api;
pub mod backgroundjobs;
pub mod calculator;
pub mod datetime;
pub mod deferred;
pub mod environment;
pub mod fetch;
pub mod file;
pub mod filesystem;
pub mod git;
pub mod handoff;
pub mod lsp;
pub mod memory;
pub mod modelpicker;
pub mod openapi;
pub mod openurl;
pub mod plan;
pub mod random;
pub mod scheduler;
pub mod sessioncontext;
pub mod shell;
pub mod skills;
pub mod structuredoutput;
pub mod tasks;
pub mod think;
pub mod todo;
pub mod transfertask;
pub mod userprompt;
pub mod webhook;
