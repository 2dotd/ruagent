//! Port of docker-agent `pkg/teamloader/skill_loading.go` (+ its wasm/js
//! sibling). Go gates skill loading on build tags:
//! `//go:build !js || !wasm || !docker_agent_wasm_small` — the constant is
//! true everywhere except the small WASM build. ruagent has no WASM-small
//! build, so the flag is always true here.

/// Go `skillLoadingEnabled`.
///
/// No unit test: this is a compile-time constant mirroring a Go build tag, so
/// an `assert!` on it would be tautological (and trips
/// `clippy::assertions_on_constants`). Go's `skill_loading.go` has no test
/// either.
pub const SKILL_LOADING_ENABLED: bool = true;
