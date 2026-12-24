//! Port of `cmd/root/setup.go`: the TTY precondition. The wizard itself needs
//! ruagent-model / Docker Model Runner support (later wave).

use std::io::IsTerminal;

use clap::Args;

use super::Ctx;
use crate::error::{CliError, Result};

/// Go `environment.SecretsDocsURL`.
pub const SECRETS_DOCS_URL: &str = "https://docs.docker.com/ai/docker-agent/guides/secrets/";

#[derive(Args, Debug, Clone)]
#[command(
    about = "Interactively set up a model (built-in provider, local, custom endpoint, or Claude Code)",
    long_about = "Set up a model for ruagent, interactively.

Four paths:
  - Built-in cloud provider: pick a provider ruagent already knows
    (Anthropic, OpenAI, Google, Groq, Hugging Face, ...) and connect it.
    Credentials vary by provider: most paste an API key or token, stored in
    the ruagent env file (~/.config/cagent/.env), while chatgpt signs
    in with your ChatGPT account in the browser instead.
  - Local model: check Docker Model Runner and pull a model. No API key needed.
  - Custom OpenAI-compatible endpoint: for endpoints that are not built in
    (vLLM, LiteLLM, a corporate gateway, ...). Register the endpoint with
    its base URL, API format, and API key variable; the provider is saved
    to your user configuration and its models become usable everywhere via
    --model <name>/<model>.
  - Claude Code harness: use your Claude subscription through the official
    'claude' CLI. Checks that the CLI is installed and logged in (offering
    'claude auth login --claudeai'), then writes a ready-to-run agent file.
    No API key needed; ruagent never reads or copies the CLI's
    credentials.

Ends with the exact command to start chatting. Secret values are never
printed. Check the result anytime with 'ruagent doctor'.",
    after_help = "Examples:\n  ruagent setup"
)]
pub struct SetupCmd {}

pub fn needs_terminal_error() -> CliError {
    CliError::Runtime(format!(
        "ruagent setup is interactive and needs a terminal\n\
         Without one, set a provider API key directly (e.g. export ANTHROPIC_API_KEY=<value>)\n\
         or pull a local model with `docker model pull ai/qwen3`.\n\
         See {SECRETS_DOCS_URL} for every secret source"
    ))
}

impl SetupCmd {
    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            return Err(needs_terminal_error());
        }
        Err(CliError::not_implemented(
            "setup",
            "the setup wizard requires ruagent-model",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_error_mentions_secret_sources() {
        let msg = needs_terminal_error().to_string();
        assert!(msg.starts_with("ruagent setup is interactive and needs a terminal\n"));
        assert!(msg.ends_with(&format!("See {SECRETS_DOCS_URL} for every secret source")));
    }
}
