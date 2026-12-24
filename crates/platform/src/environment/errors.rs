//! Port of `pkg/environment/errors.go`.

use std::fmt::Write;

use super::chatgpt::CHATGPT_TOKEN_ENV_VAR;

/// Documentation page describing every built-in secret source.
pub const SECRETS_DOCS_URL: &str = "https://docs.docker.com/ai/docker-agent/guides/secrets/";

/// Step-by-step tutorial for making a model available.
pub const MODEL_SETUP_DOCS_URL: &str =
    "https://docker.github.io/docker-agent/getting-started/set-up-a-model/";

/// Required variables that no source could supply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequiredEnvError {
    pub missing: Vec<String>,
    /// At least one missing variable is a model-provider credential, so the
    /// message also suggests a local model.
    pub missing_model_credentials: bool,
}

impl std::fmt::Display for RequiredEnvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut msg = String::from("The following environment variables must be set:\n");
        for v in &self.missing {
            let _ = writeln!(msg, " - {v}");
        }
        let example = self
            .missing
            .first()
            .map(String::as_str)
            .unwrap_or("OPENAI_API_KEY");
        msg.push('\n');
        msg.push_str(&secret_sources_help(example));
        if self.missing.iter().any(|m| m == CHATGPT_TOKEN_ENV_VAR) {
            let _ = writeln!(
                msg,
                "\n{CHATGPT_TOKEN_ENV_VAR} is normally supplied by signing in with your ChatGPT account: docker agent setup"
            );
        }
        if self.missing_model_credentials {
            msg.push_str("\nNo API key? Run a local model instead: docker agent run --model dmr/ai/qwen3 ...\n(the model is pulled on first use; `docker model ls` shows models already pulled)\n");
            msg.push_str("Or run `docker agent setup` to configure a provider or local model interactively.\n");
            let _ = writeln!(
                msg,
                "Step-by-step model setup (API key or local): {MODEL_SETUP_DOCS_URL}"
            );
        }
        f.write_str(&msg)
    }
}

impl std::error::Error for RequiredEnvError {}

/// Go `SecretSourcesHelp`: only sources able to supply arbitrary variables
/// (Docker Desktop / credential helper resolve fixed names only).
pub fn secret_sources_help(example_var: &str) -> String {
    let mut b = String::from("Provide them using any of these sources:\n");
    let _ = writeln!(b, " - Shell environment:      export {example_var}=<value>");
    b.push_str(" - Env file:               docker agent run --env-from-file <file> ...\n");
    b.push_str(
        " - Docker Agent env file:  docker agent setup (stores the key in ~/.config/cagent/.env)\n",
    );
    let _ = writeln!(b, "\nSee {SECRETS_DOCS_URL} for details.");
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_secret_sources() {
        let msg = RequiredEnvError {
            missing: vec![
                "ANTHROPIC_API_KEY".into(),
                "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
            ],
            ..Default::default()
        }
        .to_string();
        for want in [
            "environment variables must be set",
            " - ANTHROPIC_API_KEY",
            " - GITHUB_PERSONAL_ACCESS_TOKEN",
            "export ANTHROPIC_API_KEY=<value>",
            "--env-from-file",
            "docker agent setup",
            SECRETS_DOCS_URL,
        ] {
            assert!(msg.contains(want), "missing {want:?}");
        }
        for not in [
            "Docker Desktop",
            "credential_helper",
            "dmr/ai/qwen3",
            MODEL_SETUP_DOCS_URL,
        ] {
            assert!(!msg.contains(not), "unexpected {not:?}");
        }
    }

    #[test]
    fn suggests_local_model_for_model_credentials() {
        let msg = RequiredEnvError {
            missing: vec!["OPENAI_API_KEY".into()],
            missing_model_credentials: true,
        }
        .to_string();
        for want in [
            "--model dmr/ai/qwen3",
            "pulled on first use",
            "docker model ls",
            "docker agent setup",
            MODEL_SETUP_DOCS_URL,
            "https://docker.github.io/docker-agent/getting-started/set-up-a-model/",
        ] {
            assert!(msg.contains(want), "missing {want:?}");
        }
    }

    #[test]
    fn chatgpt_hint_and_default_example() {
        let msg = RequiredEnvError {
            missing: vec![CHATGPT_TOKEN_ENV_VAR.into()],
            ..Default::default()
        }
        .to_string();
        assert!(msg.contains("signing in with your ChatGPT account"));
        let msg = RequiredEnvError::default().to_string();
        assert!(msg.contains("export OPENAI_API_KEY=<value>"));
    }
}
