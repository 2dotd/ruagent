//! Port of docker-agent `pkg/teamloader` (YAML → team wiring) plus
//! `bootstrap`, `creator`, `embeddedchat`, `codingharness`, `internal/serveteam`.
//!
//! Module map (Go → Rust):
//!
//! | Go file | Rust module |
//! |---|---|
//! | `diff.go` | [`diff`] |
//! | `expander.go` | [`expander`] |
//! | `filter.go` | [`filter`] |
//! | `readonly.go` | [`readonly`] |
//! | `instructions.go` | [`instructions`] |
//! | `model_override.go` | [`model_override`] |
//! | `registry.go` | [`registry`] |
//! | `cache.go` (path resolution) | [`cache`] |
//! | `skill_loading.go` | [`skill_loading`] |
//! | `teamloader.go` (pure helpers + `loadOptions` seam) | [`loader`] |
//! | `teamloader.go` (Load pipeline), `strict.go`, … | pending — see `docs/port/teamloader.md` |
//!
//! The loader pipeline (`Load`, `LoadWithConfig`, agent wiring, external
//! agents, evaluators, …) lands once the sibling-crate gaps listed in the
//! port ledger are closed. See `docs/port/cli.md` for the built-in
//! toolset catalog already ported here.

pub mod bootstrap;
pub mod cache;
pub mod codingharness;
pub mod creator;
pub mod defaults;
pub mod diff;
pub mod expander;
mod external;
pub mod filter;
pub mod instructions;
pub mod load;
pub mod loader;
pub mod model_override;
pub mod readonly;
pub mod registry;
pub mod servesafety;
pub mod skill_loading;
pub mod toolsets;

#[cfg(test)]
pub mod testutil;
