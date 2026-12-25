//! Port of docker-agent `pkg/teamloader` (YAML → team wiring) plus
//! `bootstrap`, `creator`, `embeddedchat`, `codingharness`, `internal/serveteam`.
//!
//! Only the built-in toolset catalog is ported so far; the loader (provider
//! factory, toolset registry, sub-agent wiring) lands once ruagent-configload,
//! ruagent-model and ruagent-tools expose their APIs. See docs/port/cli.md.

pub mod servesafety;
pub mod toolsets;
