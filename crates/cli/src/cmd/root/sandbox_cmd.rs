//! Port of `cmd/root/sandbox_cmd.go` (persistent sandbox network allowlist).

use clap::{Args, Subcommand};

use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

const ERR_SANDBOX_HOST_ABSENT: &str = "host not on sandbox allowlist";

#[derive(Args, Debug)]
#[command(
    about = "Manage docker-agent sandbox settings",
    long_about = "Manage persistent sandbox network allowlist entries shared across runs.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct SandboxCmd {
    #[command(subcommand)]
    pub command: SandboxSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum SandboxSubcommand {
    #[command(
        about = "Add host(s) to the persistent sandbox network allowlist",
        long_about = "Add hosts to the user-level sandbox network allowlist.

Listed hosts are added to the sandbox proxy's allow rules on every
subsequent --sandbox run, in addition to the gateway, the kit-resolved
tool install hosts, and any runtime.network_allowlist declared by the
agent. Each entry is a hostname with an optional \":port\" suffix.

This is the recommended fix for \"Blocked by network policy\" 403s on a
host the auto-installer can't infer (custom MCP endpoint, third-party
API, registry not covered by the aqua resolver):

  ruagent sandbox allow api.example.com"
    )]
    Allow {
        #[arg(value_name = "host", required = true, num_args = 1..)]
        hosts: Vec<String>,
    },
    #[command(about = "Remove a host from the persistent sandbox network allowlist", visible_aliases = ["remove", "rm"])]
    Deny {
        #[arg(value_name = "host")]
        host: String,
    },
    #[command(
        about = "List the persistent sandbox network allowlist",
        visible_alias = "ls"
    )]
    List,
}

impl SandboxCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let out = ctx.out();
        match self.command {
            SandboxSubcommand::Allow { hosts } => {
                let mut added = Vec::new();
                userconfig::update(|cfg| {
                    added = cfg.add_sandbox_hosts(&hosts)?;
                    Ok(())
                })
                .map_err(CliError::usage)?;
                if added.is_empty() {
                    writeln!(out, "All requested hosts were already on the allowlist.")?;
                    return Ok(());
                }
                writeln!(
                    out,
                    "Added {} host(s) to the persistent sandbox allowlist:",
                    added.len()
                )?;
                for h in &added {
                    writeln!(out, "  + {h}")?;
                }
                let skipped = hosts.len().saturating_sub(added.len());
                if skipped > 0 {
                    writeln!(out, "({skipped} already present)")?;
                }
            }
            SandboxSubcommand::Deny { host } => {
                let host = host.trim().to_string();
                match userconfig::update(|cfg| {
                    if cfg.remove_sandbox_host(&host) {
                        Ok(())
                    } else {
                        Err(ERR_SANDBOX_HOST_ABSENT.into())
                    }
                }) {
                    Ok(()) => {
                        writeln!(out, "Removed {host} from the persistent sandbox allowlist.")?
                    }
                    // Idempotent so scripts can deny without pre-checking.
                    Err(e) if e == ERR_SANDBOX_HOST_ABSENT => writeln!(
                        out,
                        "Host {host:?} is not on the persistent sandbox allowlist."
                    )?,
                    Err(e) => return Err(CliError::usage(e)),
                }
            }
            SandboxSubcommand::List => {
                let cfg = userconfig::load()
                    .map_err(|e| CliError::usage(format!("failed to load config: {e}")))?;
                if cfg.sandbox_allowlist.is_empty() {
                    writeln!(out, "Persistent sandbox allowlist is empty.")?;
                    writeln!(out, "\nAdd a host with: ruagent sandbox allow <host>")?;
                    return Ok(());
                }
                writeln!(
                    out,
                    "Persistent sandbox allowlist ({}):\n",
                    cfg.sandbox_allowlist.len()
                )?;
                for h in &cfg.sandbox_allowlist {
                    writeln!(out, "  {h}")?;
                }
            }
        }
        Ok(())
    }
}
