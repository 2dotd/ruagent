//! Port of `cmd/root/board.go`: runs the Kanban TUI (`ruagent-board`).

use clap::Args;

use super::Ctx;
use crate::error::{CliError, Result};

#[derive(Args, Debug, Clone)]
#[command(
    about = "Orchestrate agents on a Kanban board",
    long_about = "Board is a Kanban TUI for orchestrating agents. Each card launches an agent
in a tmux session on an isolated git worktree, and moving a card forward
through the pipeline (Dev → Review → Push → Done) sends the
destination column's prompt to its agent.

Projects and column prompts are stored in the global config file
(~/.config/cagent/config.yaml) and can be managed from the TUI.",
    after_help = "Examples:\n  ruagent board"
)]
pub struct BoardCmd {}

impl BoardCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        super::run::apply_theme("");
        let context = ctx.context.clone();
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
            .block_on(ruagent_board::tui::run(context))
            .map_err(CliError::Other)
    }
}
