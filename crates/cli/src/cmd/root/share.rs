//! Port of `cmd/root/share.go`, `push.go`, `pull.go` (flag surface); the
//! push/pull handlers live in `share_run`.

use clap::{Args, Subcommand};

use super::Ctx;
use crate::error::{CliError, Result};

pub const ENV_ENCRYPT_KEY: &str = "DOCKER_AGENT_ENCRYPT_KEY";

#[derive(Args, Debug)]
#[command(
    about = "Share agents through OCI registries",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct ShareCmd {
    #[command(subcommand)]
    pub command: ShareSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum ShareSubcommand {
    Push(PushCmd),
    Pull(PullCmd),
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Push an agent to an OCI registry",
    long_about = "Push an agent configuration file to an OCI registry.

With --key, the agent YAML is protected and the proof is stored as manifest
annotations; the YAML itself is always pushed in clear. The key is given
inline, or as a path prefixed with file:// (e.g. --key file://~/.ssh/id_ed25519).
The key kind is detected from its contents: PEM or OpenSSH keys (Ed25519,
ECDSA, RSA) are asymmetric, anything else is a raw symmetric secret of at
least 16 bytes (e.g. 'openssl rand -hex 32') that must not contain PEM or
OpenSSH key markers.

  Default (sign):  a signature (private key) or MAC (secret) is recorded.
                   Holders of the public key or secret can check integrity
                   with 'share pull --key'.
  --encrypt:       an encrypted copy of the whole YAML is recorded as well,
                   so holders of the secret or private key can also recover
                   the YAML from the annotation alone. With an asymmetric
                   key this needs the private key and still records a
                   signature, since a copy encrypted to a public key proves
                   nothing about who published it. Ed25519 cannot encrypt."
)]
pub struct PushCmd {
    #[arg(value_name = "agent-file")]
    pub agent_file: String,
    #[arg(value_name = "registry-ref")]
    pub registry_ref: String,
    /// Key used to protect the agent: PEM/OpenSSH key or symmetric secret, inline or as file://<path> (or set DOCKER_AGENT_ENCRYPT_KEY)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub key: String,
    /// Also embed an encrypted copy of the agent in the annotations (requires --key)
    #[arg(long)]
    pub encrypt: bool,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Pull an agent from an OCI registry",
    long_about = "Pull an agent configuration file from an OCI registry.

With --key, the pulled agent YAML is verified against the protection recorded
by 'share push --key': a signature is checked with the same secret or the
matching public key; an encrypted copy (push --encrypt) is decrypted with the
same secret or the matching private key and compared to the YAML. The key is
given inline, or as a path prefixed with file:// (e.g. --key file://~/.ssh/id_ed25519.pub).
With an asymmetric key the artifact must carry a signature. The pull fails if
the artifact is unprotected or the check does not pass."
)]
pub struct PullCmd {
    #[arg(value_name = "registry-ref")]
    pub registry_ref: String,
    /// Force pull even if the configuration already exists locally
    #[arg(long)]
    pub force: bool,
    /// Key used to verify the agent: PEM/OpenSSH key or symmetric secret, inline or as file://<path> (or set DOCKER_AGENT_ENCRYPT_KEY)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub key: String,
}

/// Go `resolvePushKey`'s precondition: the flag wins over the env var.
pub fn effective_key(flag: &str) -> String {
    if flag.is_empty() {
        std::env::var(ENV_ENCRYPT_KEY).unwrap_or_default()
    } else {
        flag.to_string()
    }
}

impl PushCmd {
    pub fn validate(&self) -> Result<()> {
        if self.encrypt && effective_key(&self.key).is_empty() {
            return Err(CliError::usage(format!(
                "--encrypt requires --key or {ENV_ENCRYPT_KEY}"
            )));
        }
        Ok(())
    }
}

impl ShareCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let context = ctx.context.clone();
        match self.command {
            ShareSubcommand::Push(c) => {
                c.validate()?;
                super::share_run::run_push(
                    &context,
                    ctx.out(),
                    &c.agent_file,
                    &c.registry_ref,
                    &c.key,
                    c.encrypt,
                )
            }
            ShareSubcommand::Pull(c) => {
                super::share_run::run_pull(&context, ctx.out(), &c.registry_ref, c.force, &c.key)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use crate::test_support::{lock, EnvGuard};
    use clap::FromArgMatches;

    fn share(args: &[&str]) -> std::result::Result<ShareSubcommand, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "share"].iter().chain(args))?;
        Ok(ShareCmd::from_arg_matches(m.subcommand_matches("share").unwrap())?.command)
    }

    #[test]
    fn args() {
        assert!(share(&["push", "a.yaml"]).is_err());
        assert!(share(&["push", "a.yaml", "org/a:tag"]).is_ok());
        assert!(share(&["pull"]).is_err());
        assert!(share(&["pull", "org/a:tag", "--force"]).is_ok());
        assert!(
            share(&["pull", "org/a:tag", "--encrypt"]).is_err(),
            "--encrypt is push only"
        );
    }

    #[test]
    fn encrypt_requires_key() {
        let _g = lock();
        let _e = EnvGuard::set(ENV_ENCRYPT_KEY, "");
        let ShareSubcommand::Push(c) = share(&["push", "a.yaml", "r", "--encrypt"]).unwrap() else {
            unreachable!()
        };
        assert_eq!(
            c.validate().unwrap_err().to_string(),
            "--encrypt requires --key or DOCKER_AGENT_ENCRYPT_KEY"
        );
        let _k = EnvGuard::set(ENV_ENCRYPT_KEY, "0123456789abcdef");
        assert!(c.validate().is_ok());
        let ShareSubcommand::Push(c) =
            share(&["push", "a.yaml", "r", "--encrypt", "--key", "s"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c.validate().is_ok());
    }
}
