//! Port of `cmd/root/getting_started.go`: requires a TTY, then dispatches to
//! `run --tour`.

use std::io::IsTerminal;

use clap::Args;

use clap::FromArgMatches;

use super::{Changed, Ctx};
use crate::error::{CliError, Result};

#[derive(Args, Debug, Clone)]
#[command(
    about = "Learn ruagent with a hands-on interactive tour",
    long_about = "Learn ruagent by doing: a short interactive tour inside the chat UI.

It walks through sending messages, approving tool calls, the command palette
(Ctrl+k), slash commands, and how agents are configured. About 2 minutes,
skippable at any point with Esc. Replay it anytime with this command or the
/getting-started slash command inside the TUI.",
    after_help = "Examples:\n  ruagent getting-started"
)]
pub struct GettingStartedCmd {}

impl GettingStartedCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        if !std::io::stdout().is_terminal() {
            return Err(CliError::Runtime(
                "the getting-started tour is interactive and needs a terminal".into(),
            ));
        }
        // Go: runCmd.PersistentFlags().Set("tour", "true"), then the run
        // command's pre-run and RunE.
        let m = super::run_cmd_matches(&["--tour"]).map_err(|e| CliError::usage(e.to_string()))?;
        let run =
            super::run::RunCmd::from_arg_matches(&m).map_err(|e| CliError::usage(e.to_string()))?;
        let mut run_ctx = Ctx {
            io: &mut *ctx.io,
            root: ctx.root.clone(),
            changed: Changed(Some(&m)),
            context: ctx.context.clone(),
        };
        run.run(&mut run_ctx)
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::root::build_command;

    #[test]
    fn dispatch_mechanics() {
        let cmd = build_command();
        let run = cmd.find_subcommand("run").unwrap();
        let tour = run
            .get_arguments()
            .find(|a| a.get_long() == Some("tour"))
            .unwrap();
        assert!(tour.is_hide_set());
        let m = build_command()
            .try_get_matches_from(["ruagent", "run", "--tour"])
            .unwrap();
        assert!(m.subcommand_matches("run").unwrap().get_flag("tour"));
    }

    #[test]
    fn registered_on_root_with_alias() {
        let cmd = build_command();
        let gs = cmd.find_subcommand("getting-started").unwrap();
        assert!(gs.get_all_aliases().any(|a| a == "tour"));
        let m = build_command()
            .try_get_matches_from(["ruagent", "tour"])
            .unwrap();
        assert_eq!(m.subcommand_name(), Some("getting-started"));
        assert!(
            build_command()
                .try_get_matches_from(["ruagent", "tour", "x"])
                .is_err(),
            "NoArgs"
        );
    }
}
