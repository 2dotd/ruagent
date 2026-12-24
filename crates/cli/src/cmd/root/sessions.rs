//! Port of `cmd/root/sessions.go` (flag surface). The session store lives in
//! ruagent-runtime.

use clap::{Args, Subcommand};

use super::Ctx;
use crate::error::{CliError, Result};

#[derive(Args, Debug)]
#[command(
    about = "Inspect recorded sessions",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct SessionsCmd {
    #[command(subcommand)]
    pub command: SessionsSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum SessionsSubcommand {
    Diff(SessionsDiffCmd),
}

#[derive(Args, Debug, Clone)]
#[command(about = "Compare the behaviour of two recorded sessions")]
pub struct SessionsDiffCmd {
    #[arg(value_name = "session-a")]
    pub session_a: String,
    #[arg(value_name = "session-b")]
    pub session_b: String,
    /// Path to the session database (default: <data-dir>/session.db)
    #[arg(
        short = 's',
        long = "session-db",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub session_db: String,
    /// Emit the comparison as JSON
    #[arg(long)]
    pub json: bool,
    /// Exit non-zero when the two sessions diverge
    #[arg(long = "fail-on-divergence")]
    pub fail_on_divergence: bool,
}

impl SessionsCmd {
    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        Err(CliError::not_implemented(
            "sessions diff",
            "the session store requires ruagent-runtime",
        ))
    }
}
