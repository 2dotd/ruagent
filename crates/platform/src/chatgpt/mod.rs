//! Port of docker-agent `pkg/chatgpt`: "Sign in with ChatGPT" authentication
//! for the chatgpt model provider.
//!
//! It performs the same OAuth 2.0 authorization-code + PKCE flow as OpenAI's
//! Codex CLI (issuer https://auth.openai.com, public Codex client ID, fixed
//! localhost callback on port 1455) so a ChatGPT Plus/Pro/Business
//! subscription can be used instead of an OPENAI_API_KEY. The resulting
//! access/refresh tokens authenticate requests against the ChatGPT Codex
//! backend (https://chatgpt.com/backend-api/codex), which serves the gpt-5
//! model family over the Responses API.
//!
//! Credentials are stored in `<config-dir>/chatgpt-auth.json` (owner-only),
//! the same layout Codex CLI uses for `~/.codex/auth.json`, and the access
//! token is refreshed transparently when it approaches expiry.
//!
//! Go source: `docker-agent/pkg/chatgpt/{chatgpt,token,login,lock}.go`.
//! Deviations are documented in `docs/port/platform-chatgpt.md`.

mod browser;
mod claims;
mod error;
mod lock;
mod login;
mod seams;
mod store;
#[cfg(test)]
mod test_support;
mod token;

pub use browser::open_browser;
pub use claims::{parse_claims, TokenClaims};
pub use error::{contains, is_cancelled, is_credentials_changed, is_not_logged_in, Error};
pub use lock::StoreFileLockMode;
pub use login::{login, start_login, LoginResult, LoginSession};
/// Go `chatgpt.SetCredentialsPathForTests`: public test seam for the
/// credentials store location (used by `cmd/root/doctor` tests).
pub use seams::set_credentials_path_for_tests;
pub use store::{
    credentials_path_public, default_credentials_path, has_credentials_file, load, load_snapshot,
    load_snapshot_with_fingerprint, logged_in, logout, logout_context, logout_if_matches_context,
    Credentials, CredentialsFingerprint,
};
pub use token::access_token;

/// Go `chatgpt.ProviderName`: the built-in model provider name backed by
/// this login.
pub const PROVIDER_NAME: &str = "chatgpt";

/// Go `chatgpt.TokenEnvVar`: the virtual environment variable through which
/// the stored login is exposed to the rest of the agent (credential
/// detection, doctor, first_available, ...). It resolves to a fresh access
/// token via the "chatgpt-login" environment source, and can be set
/// explicitly to inject a pre-minted access token (e.g. in CI).
pub const TOKEN_ENV_VAR: &str = "CHATGPT_OAUTH_TOKEN";

/// Go `chatgpt.BaseURL`: the ChatGPT Codex backend served to signed-in
/// accounts. It only exposes the Responses API (/responses).
pub const BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

/// Go `chatgpt.Originator`: identifies the client integration to the Codex
/// backend. The backend rejects requests from unknown originators, so we
/// reuse the Codex CLI value that is valid for every ChatGPT plan.
pub const ORIGINATOR: &str = "codex_cli_rs";
