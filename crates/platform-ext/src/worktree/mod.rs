//! Port of `pkg/worktree` — throwaway git worktrees for agent isolation.
//!
//! Source: `../docker-agent/pkg/worktree/` (worktree.go, include.go,
//! namesgenerator/). WIP batches: namesgenerator lands first, then mod.rs
//! (worktree.go), include.rs, tests.rs.

mod namesgenerator;

pub use namesgenerator::get_random_name;
