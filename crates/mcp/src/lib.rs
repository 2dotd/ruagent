//! Port of docker-agent `pkg/tools/mcp` (MCP client toolsets) and
//! `pkg/tools/builtin/mcpcatalog`. See `docs/port/mcp.md`.

pub mod apps;
pub mod cancellable_parent;
pub mod client;
pub mod content;
pub mod creator;
pub mod events;
pub mod gateway;
pub mod keyringstore;
pub mod mcpcatalog;
pub mod oauth;
pub(crate) mod oauth_http;
pub mod oauth_login;
pub mod oauthflow;
pub mod pending_oauth;
pub mod prompts;
pub mod remote;
pub mod session_client;
pub mod session_remote;
pub mod skills;
pub(crate) mod skills_manifest;
pub(crate) mod skills_protocol;
pub mod stdio;
pub mod tasks;
pub mod tokenstore;
pub mod toolset;

/// Go `interactive.go` re-exports.
pub use ruagent_tools::interactive;

pub use client::McpClient;
/// Go package-level aliases (oauth_helpers.go:21,24).
pub use oauthflow::AuthorizationServerMetadata;
pub use oauthflow::OAuthToken;
pub use toolset::Toolset;

/// Crate-wide lock serializing tests that mutate process-global state
/// (token-store defaults, config-dir overrides). Shared by `tokenstore`
/// and `keyringstore` tests so a test touching the default store can't
/// interleave with one mutating it. Async-only: every holder here is a
/// `#[tokio::test]`; sync `#[test]`s in these modules don't touch global
/// state.
#[cfg(test)]
pub(crate) mod test_lock {
    use tokio::sync::{Mutex, MutexGuard};

    static LOCK: Mutex<()> = Mutex::const_new(());

    pub async fn lock() -> MutexGuard<'static, ()> {
        LOCK.lock().await
    }
}
