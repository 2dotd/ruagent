//! Deferred ports of docker-agent `pkg/mcp/runtime_config_test.go` (2 tests).
//!
//! Both tests drive the FULL production team loader (`teamloader.Load`) with a
//! live-model provider mock: they need
//! - `modelsdev.NewDatabaseStore` (a models.dev catalogue store) — NOT yet
//!   ported; `crates/platform/src/modelsdev/` has only the in-memory `Store`
//!   subset (confirmed by qw-f1), and
//! - the full `teamloader` (agent model wiring, toolset construction, provider
//!   clients) — not yet ported; `crate::mcp::serveteam` ships the seam trait
//!   (`TeamLoader`) with `ConfigTeamLoader` as the test stand-in.
//!
//! Until those land, the two Go tests stay as ignored stubs so the gap is
//! visible and tracked (see docs/port/serve-mcp.md, pending rows).

/// Go `TestMCPRuntimeConfig_ServerRetainsProviderButOmitsSwitchingAndBudgets`:
/// baseline omissions via tools/call — load-time clients survive, but model
/// switching and wallets do not.
///
/// Blocked on: `modelsdev::DatabaseStore` + full `teamloader::Load` (model
/// wiring); the test also needs an SSE provider mock asserting Bearer token,
/// model id, temperature, max_tokens and per-call fresh conversation.
#[test]
#[ignore = "blocked: modelsdev::DatabaseStore + teamloader::Load not ported yet"]
fn mcp_runtime_config_server_retains_provider_but_omits_switching_and_budgets() {
}

/// Go `TestMCPRuntimeConfig_LoadedClientAndToolCallSessionSettings`: the loaded
/// model keeps token key / provider opts / env+catalogue overrides / encrypted
/// config, and `newToolCallSession` carries the agent's iteration/budget
/// settings; a tool call then reads the workspace through the loaded toolset.
///
/// Blocked on: same as above (plus `createToolHandler` toolset wiring).
#[test]
#[ignore = "blocked: modelsdev::DatabaseStore + teamloader::Load not ported yet"]
fn mcp_runtime_config_loaded_client_and_tool_call_session_settings() {
}
