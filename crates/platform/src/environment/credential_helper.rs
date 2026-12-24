//! Port of `pkg/environment/credential_helper.go`.

use async_trait::async_trait;
use ruagent_core::Context;

use super::chatgpt::credential_presence_only;
use super::cmd_provider::run_command;
use super::docker_desktop::DOCKER_DESKTOP_TOKEN_ENV;
use super::Provider;

/// Runs a user-configured command to obtain `DOCKER_TOKEN`.
#[derive(Debug, Clone)]
pub struct CredentialHelperProvider {
    command: String,
    args: Vec<String>,
}

impl CredentialHelperProvider {
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        CredentialHelperProvider {
            command: command.into(),
            args,
        }
    }
}

#[async_trait]
impl Provider for CredentialHelperProvider {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        if credential_presence_only(ctx) || name != DOCKER_DESKTOP_TOKEN_ENV {
            return None;
        }
        run_command(ctx, "credential helper", &self.command, &self.args)
            .await
            .filter(|v| !v.is_empty())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn credential_helper_get() {
        type Case<'a> = (&'a str, &'a str, &'a [&'a str], &'a str, Option<&'a str>);
        let cases: &[Case<'_>] = &[
            (
                "ignores non-DOCKER_TOKEN vars",
                "echo",
                &["test-token"],
                "OTHER_VAR",
                None,
            ),
            (
                "success",
                "echo",
                &["my-secret-token"],
                DOCKER_DESKTOP_TOKEN_ENV,
                Some("my-secret-token"),
            ),
            (
                "trims whitespace",
                "echo",
                &["  token-with-spaces  "],
                DOCKER_DESKTOP_TOKEN_ENV,
                Some("token-with-spaces"),
            ),
            (
                "empty output",
                "echo",
                &[""],
                DOCKER_DESKTOP_TOKEN_ENV,
                None,
            ),
            (
                "command fails",
                "false",
                &["-NoProfile", "-Command", "exit 1"],
                DOCKER_DESKTOP_TOKEN_ENV,
                None,
            ),
            (
                "command not found",
                "nonexistent-command-12345",
                &[],
                DOCKER_DESKTOP_TOKEN_ENV,
                None,
            ),
        ];
        for (name, cmd, args, env, want) in cases {
            let p =
                CredentialHelperProvider::new(*cmd, args.iter().map(|s| s.to_string()).collect());
            assert_eq!(
                p.get(&Context::background(), env).await.as_deref(),
                *want,
                "{name}"
            );
        }
    }
}
