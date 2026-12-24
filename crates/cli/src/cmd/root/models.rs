//! Port of `cmd/root/models.go` (flag surface; listing needs ruagent-model).

use clap::{Args, Subcommand};

use super::flags::{gateway_pre_run, GatewayFlags, RuntimeConfig};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

#[derive(Args, Debug, Clone, Default)]
pub struct ModelsListFlags {
    /// Filter by provider name
    #[arg(
        short = 'p',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub provider: String,
    /// Output format: table, json
    #[arg(long, value_name = "string", default_value = "table")]
    pub format: String,
    /// Include models from all providers, not just those with credentials
    #[arg(short = 'a', long)]
    pub all: bool,
}

#[derive(Args, Debug)]
#[command(
    about = "List available models",
    long_about = "List models available for use with --model flag.

Shows models that can be passed to 'ruagent run --model' or
'ruagent new --model'. By default shows models from providers
you have credentials for. Use --all to include all providers.",
    args_conflicts_with_subcommands = true
)]
pub struct ModelsCmd {
    #[command(subcommand)]
    pub command: Option<ModelsSubcommand>,
    // Go copies the list flags onto the parent for the bare `models` form.
    #[command(flatten)]
    pub list: ModelsListFlags,
    #[command(flatten)]
    pub gateway: GatewayFlags,
}

#[derive(Subcommand, Debug)]
pub enum ModelsSubcommand {
    #[command(
        visible_alias = "ls",
        about = "List available models",
        after_help = "Examples:\n  ruagent models\n  ruagent models list --provider openai\n  ruagent models ls --all\n  ruagent models --format json"
    )]
    List(ModelsListFlags),
}

/// Go `switch f.format`: anything other than "json" renders the table.
pub fn is_json_format(format: &str) -> bool {
    format == "json"
}

impl ModelsCmd {
    pub fn effective_flags(&self) -> &ModelsListFlags {
        match &self.command {
            Some(ModelsSubcommand::List(f)) => f,
            None => &self.list,
        }
    }

    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = RuntimeConfig::from(&self.gateway);
        gateway_pre_run(&mut rc, &userconfig::load)?;
        Err(CliError::not_implemented(
            "models",
            "the model catalog requires ruagent-model",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use clap::FromArgMatches;

    fn models(args: &[&str]) -> std::result::Result<ModelsCmd, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "models"].iter().chain(args))?;
        ModelsCmd::from_arg_matches(m.subcommand_matches("models").unwrap())
    }

    #[test]
    fn bare_form_accepts_list_flags() {
        let c = models(&["--provider", "openai", "--format", "json", "-a"]).unwrap();
        assert_eq!(c.effective_flags().provider, "openai");
        assert!(c.effective_flags().all);
        let c = models(&["ls", "-p", "anthropic"]).unwrap();
        assert_eq!(c.effective_flags().provider, "anthropic");
        assert_eq!(c.effective_flags().format, "table");
        assert!(models(&["list", "extra"]).is_err(), "NoArgs");
    }

    #[test]
    fn unknown_format_falls_back_to_table() {
        assert!(is_json_format("json"));
        assert!(!is_json_format("table"));
        assert!(!is_json_format("yaml"));
    }
}
