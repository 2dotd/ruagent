//! Port of `cmd/root/askpass.go`: the hidden `__askpass` helper sudo runs
//! (through the generated SUDO_ASKPASS wrapper) when the shell toolset's
//! `sudo_askpass` flow is on. The bridge itself lives with the shell tool.

use clap::Args;
use ruagent_tools::builtin::shell::askpass::run_askpass_client;

use super::Ctx;
use crate::error::{CliError, Result};

#[derive(Args, Debug, Clone)]
#[command(about = "Internal sudo askpass helper")]
pub struct AskpassCmd {
    #[arg(value_name = "prompt", num_args = 0..=1)]
    pub prompt: Option<String>,
}

impl AskpassCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let prompt = self.prompt.unwrap_or_default();
        if let Err(e) = run_askpass_client(&prompt, ctx.out()) {
            // stdout carries only the password for sudo; diagnostics go to stderr.
            writeln!(ctx.err(), "docker-agent askpass: {e}")?;
            return Err(CliError::Runtime(e));
        }
        Ok(())
    }
}
