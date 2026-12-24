//! Port of `cmd/root/new.go` (flag surface; the agent builder needs runtime).

use clap::Args;

use super::flags::{gateway_pre_run, RuntimeConfig, RuntimeConfigFlags};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

#[derive(Args, Debug, Clone)]
#[command(
    about = "Create a new agent configuration",
    long_about = "Create a new agent configuration interactively.

The agent builder will ask questions about what you want the agent to do,
then generate a YAML configuration file you can use with 'ruagent run'.

Optionally provide a description as an argument to skip the initial prompt.",
    after_help = "Examples:\n  ruagent new\n  ruagent new \"a web scraper that extracts product prices\"\n  ruagent new --model openai/gpt-4o \"a code reviewer agent\""
)]
pub struct NewCmd {
    /// [description]
    #[arg(value_name = "description")]
    pub args: Vec<String>,
    /// Model to use, optionally as provider/model where provider is one of: anthropic, openai, google, dmr, or a custom provider from `ruagent setup`. If omitted, provider is auto-selected based on available credentials or gateway
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub model: String,
    /// Maximum number of agentic loop iterations to prevent infinite loops (default: 20 for DMR, unlimited for other providers)
    #[arg(long = "max-iterations", value_name = "int", default_value_t = 0)]
    pub max_iterations: i64,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

impl NewCmd {
    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = RuntimeConfig::from(&self.runtime);
        gateway_pre_run(&mut rc, &userconfig::load)?;
        Err(CliError::not_implemented(
            "new",
            "the agent builder requires ruagent-runtime",
        ))
    }
}
