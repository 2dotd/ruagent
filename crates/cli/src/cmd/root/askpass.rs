//! Port of `cmd/root/askpass.go`: hidden sudo askpass helper. The client side
//! of the askpass socket lives with the shell tool (ruagent-tools).

use clap::Args;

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
        // stdout carries only the password for sudo; diagnostics go to stderr.
        let err = CliError::not_implemented("askpass", "the askpass client requires ruagent-tools");
        writeln!(ctx.err(), "ruagent askpass: {err}")?;
        Err(err)
    }
}
