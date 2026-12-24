//! Port of `cmd/root/doctor.go` (flag surface + `--env-from-file` handling).
//! Credential/DMR probes need ruagent-model (later wave).

use clap::Args;

use super::flags::{gateway_pre_run, GatewayFlags, RuntimeConfig};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

#[derive(Args, Debug, Clone)]
#[command(
    about = "Diagnose model and credential setup",
    long_about = "Diagnose the model and credential setup.

Reports, without ever printing secret values:
  - which model providers have credentials and where each credential comes from
  - whether Docker Model Runner is reachable and which models are pulled
  - which model the 'auto' selection would pick
  - with an agent file: the environment variables it requires and their status
  - with an agent file that uses a claude-code harness: whether the official
    'claude' CLI is installed and logged in (safe metadata only, no tokens)

Exits with a non-zero status when an issue would prevent an agent from running.",
    after_help = "Examples:\n  ruagent doctor\n  ruagent doctor ./agent.yaml\n  ruagent doctor --json"
)]
pub struct DoctorCmd {
    #[arg(value_name = "agent-file|registry-ref", num_args = 0..=1)]
    pub agent_file: Option<String>,
    /// Output in JSON format
    #[arg(long)]
    pub json: bool,
    /// Set environment variables from file
    #[arg(long = "env-from-file", value_name = "strings", value_delimiter = ',', action = clap::ArgAction::Append)]
    pub env_from_file: Vec<String>,
    #[command(flatten)]
    pub gateway: GatewayFlags,
}

impl DoctorCmd {
    pub fn runtime_config(&self) -> RuntimeConfig {
        let mut rc = RuntimeConfig::from(&self.gateway);
        rc.env_files = self.env_from_file.clone();
        rc
    }

    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = self.runtime_config();
        gateway_pre_run(&mut rc, &userconfig::load)?;
        rc.env_provider()
            .map_err(|e| CliError::usage(format!("--env-from-file: {e}")))?;
        Err(CliError::not_implemented(
            "doctor",
            "credential probes require ruagent-model",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use clap::FromArgMatches;

    fn doctor(args: &[&str]) -> std::result::Result<DoctorCmd, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "doctor"].iter().chain(args))?;
        DoctorCmd::from_arg_matches(m.subcommand_matches("doctor").unwrap())
    }

    #[test]
    fn args_and_flags() {
        assert!(doctor(&[]).is_ok());
        assert!(doctor(&["a.yaml", "b.yaml"]).is_err(), "MaximumNArgs(1)");
        let c = doctor(&[
            "a.yaml",
            "--json",
            "--env-from-file",
            "a.env,b.env",
            "--models-gateway",
            "http://gw",
        ])
        .unwrap();
        assert!(c.json);
        let rc = c.runtime_config();
        assert_eq!(rc.env_files, vec!["a.env", "b.env"]);
        assert_eq!(rc.models_gateway, "http://gw");
    }
}
