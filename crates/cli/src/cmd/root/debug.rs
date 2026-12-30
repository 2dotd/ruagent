//! Port of `cmd/root/debug.go`, `debug_tool.go`, `debug_auth.go`,
//! `debug_oauth.go` (flag surface; the handlers live in `debug_team`,
//! `debug_oauth` and `debug_auth`). Go registers the runtime config flags as
//! persistent flags on `debug`; clap flattens them into each subcommand so
//! they are accepted after the subcommand name, as in cobra.

use clap::{Args, Subcommand};

use super::flags::{gateway_pre_run, RuntimeConfig, RuntimeConfigFlags};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

#[derive(Args, Debug)]
#[command(
    about = "Debug tools",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct DebugCmd {
    #[command(subcommand)]
    pub command: DebugSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum DebugSubcommand {
    #[command(
        about = "Print the canonical form of an agent's configuration file",
        long_about = "Print the canonical form of an agent's configuration file.\n\nWhen flavors are given (positionally or with --flavor), they are applied in order and the\nresolved config is printed without its 'flavors' section, since the patches are already baked in."
    )]
    Config {
        #[arg(value_name = "agent-file|registry-ref")]
        agent_file: String,
        #[arg(value_name = "flavor")]
        flavors: Vec<String>,
        #[command(flatten)]
        runtime: RuntimeConfigFlags,
    },
    #[command(about = "Debug the toolsets of an agent")]
    Toolsets {
        #[arg(value_name = "agent-file|registry-ref")]
        agent_file: String,
        /// Output in JSON format
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        runtime: RuntimeConfigFlags,
    },
    #[command(
        about = "Call a tool of an agent directly",
        long_about = "Call a tool of an agent directly, without an LLM turn.\n\nParameters must be a JSON object (defaults to {}). Use --agent to select an agent.\nUse 'debug toolsets --json' to inspect tool names and parameter schemas.\n\nTool input transforms, response transforms, and post-tool-use hooks run by default.\nUse --no-hook to skip them.\nCalls have real side effects and bypass other hooks and approval checks.\nTools that require an agent runtime are not supported. Built-in background jobs\ncannot be launched because toolsets are stopped when the command exits.",
        after_help = "Examples:\n  ruagent debug tool agent.yaml read_file '{\"path\":\"README.md\"}'\n  ruagent debug tool agent.yaml shell '{\"cmd\":\"pwd\"}' --agent root --json"
    )]
    Tool {
        #[arg(value_name = "agent-file|registry-ref")]
        agent_file: String,
        #[arg(value_name = "tool-name")]
        tool_name: String,
        #[arg(value_name = "parameters-json")]
        parameters: Option<String>,
        /// Name of the agent (defaults to the team's default agent)
        #[arg(
            short = 'a',
            long,
            value_name = "string",
            default_value = "",
            hide_default_value = true
        )]
        agent: String,
        /// Output the full tool result in JSON format
        #[arg(long)]
        json: bool,
        /// Skip tool input transforms, response transforms, and post-tool-use hooks
        #[arg(long = "no-hook")]
        no_hook: bool,
        #[command(flatten)]
        runtime: RuntimeConfigFlags,
    },
    #[command(about = "Debug the skills of an agent")]
    Skills {
        #[arg(value_name = "agent-file|registry-ref")]
        agent_file: String,
        /// Output in JSON format
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        runtime: RuntimeConfigFlags,
    },
    #[command(about = "Generate a session title from a question")]
    Title {
        #[arg(value_name = "agent-file|registry-ref")]
        agent_file: String,
        question: String,
        /// Override agent model: [agent=]provider/model (repeatable)
        #[arg(long, value_name = "stringArray", action = clap::ArgAction::Append)]
        model: Vec<String>,
        #[command(flatten)]
        runtime: RuntimeConfigFlags,
    },
    #[command(about = "Print Docker authentication information")]
    Auth {
        /// Output in JSON format
        #[arg(long)]
        json: bool,
    },
    #[command(
        about = "OAuth token management",
        subcommand_required = true,
        arg_required_else_help = true
    )]
    Oauth {
        #[command(subcommand)]
        command: OauthSubcommand,
    },
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum OauthSubcommand {
    #[command(about = "List all stored OAuth tokens")]
    List {
        /// Output in JSON format
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Remove a stored OAuth token")]
    Remove {
        #[arg(value_name = "resource-url")]
        resource_url: String,
    },
    #[command(about = "Perform OAuth login for a remote MCP server")]
    Login {
        #[arg(value_name = "agent-file")]
        agent_file: String,
        #[arg(value_name = "mcp-name")]
        mcp_name: String,
        #[command(flatten)]
        runtime: RuntimeConfigFlags,
    },
}

/// Go `debug tool`: parameters must be a JSON object, defaulting to `{}`.
pub fn parse_tool_parameters(
    raw: Option<&str>,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_str::<serde_json::Value>(raw.unwrap_or("{}")) {
        Ok(serde_json::Value::Object(m)) => Ok(m),
        Ok(serde_json::Value::Null) => Err(CliError::usage(
            "parameters must be a JSON object, not null",
        )),
        Ok(other) => Err(CliError::usage(format!(
            "parameters must be a JSON object: got {other}"
        ))),
        Err(e) => Err(CliError::usage(format!(
            "parameters must be a JSON object: {e}"
        ))),
    }
}

fn pre_run(rt: &RuntimeConfigFlags) -> Result<RuntimeConfig> {
    let mut rc = RuntimeConfig::from(rt);
    gateway_pre_run(&mut rc, &userconfig::load)?;
    Ok(rc)
}

impl DebugCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let context = ctx.context.clone();
        match self.command {
            DebugSubcommand::Config {
                agent_file,
                flavors,
                runtime,
            } => {
                let rc = pre_run(&runtime)?;
                super::debug_team::run_config(&context, ctx.out(), &rc, &agent_file, &flavors)
            }
            DebugSubcommand::Toolsets {
                agent_file,
                json,
                runtime,
            } => {
                let rc = pre_run(&runtime)?;
                super::debug_team::run_toolsets(&context, ctx.out(), &rc, &agent_file, json)
            }
            DebugSubcommand::Tool {
                agent_file,
                tool_name,
                parameters,
                agent,
                json,
                no_hook,
                runtime,
            } => {
                let rc = pre_run(&runtime)?;
                let io = &mut *ctx.io;
                super::debug_team::run_tool(
                    &context,
                    &mut *io.stdout,
                    &mut *io.stderr,
                    &rc,
                    super::debug_team::ToolArgs {
                        agent_file: &agent_file,
                        tool_name: &tool_name,
                        parameters: parameters.as_deref(),
                        agent: &agent,
                        json,
                        no_hook,
                    },
                )
            }
            DebugSubcommand::Skills {
                agent_file,
                json,
                runtime,
            } => {
                let rc = pre_run(&runtime)?;
                super::debug_team::run_skills(&context, ctx.out(), &rc, &agent_file, json)
            }
            DebugSubcommand::Title {
                agent_file,
                question,
                model,
                runtime,
            } => {
                let rc = pre_run(&runtime)?;
                super::debug_team::run_title(
                    &context,
                    ctx.out(),
                    &rc,
                    &agent_file,
                    &question,
                    model,
                )
            }
            DebugSubcommand::Auth { json } => {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let out = ctx.out();
                rt.block_on(super::debug_auth::run(&context, out, json))
                    .map_err(CliError::Runtime)
            }
            DebugSubcommand::Oauth { command } => match command {
                OauthSubcommand::List { json } => super::debug_oauth::run_list(ctx.out(), json),
                OauthSubcommand::Remove { resource_url } => {
                    super::debug_oauth::run_remove(ctx.out(), &resource_url)
                }
                OauthSubcommand::Login {
                    agent_file,
                    mcp_name,
                    runtime,
                } => {
                    let rc = pre_run(&runtime)?;
                    super::debug_oauth::run_login(&context, ctx.out(), &rc, &agent_file, &mcp_name)
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use clap::FromArgMatches;

    fn debug(args: &[&str]) -> std::result::Result<DebugSubcommand, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "debug"].iter().chain(args))?;
        Ok(DebugCmd::from_arg_matches(m.subcommand_matches("debug").unwrap())?.command)
    }

    #[test]
    fn arg_counts() {
        assert!(debug(&["config"]).is_err(), "MinimumNArgs(1)");
        assert!(debug(&["config", "a.yaml", "f1", "f2"]).is_ok());
        assert!(debug(&["toolsets", "a.yaml", "b"]).is_err());
        assert!(debug(&["tool", "a.yaml"]).is_err(), "RangeArgs(2,3)");
        assert!(debug(&["tool", "a.yaml", "shell", "{}", "x"]).is_err());
        assert!(debug(&["title", "a.yaml"]).is_err());
        assert!(debug(&["auth", "x"]).is_err(), "NoArgs");
        assert!(debug(&["oauth", "remove"]).is_err());
        assert!(debug(&["oauth", "login", "a.yaml", "github"]).is_ok());
    }

    #[test]
    fn tool_flags_and_runtime_flags_after_subcommand() {
        let DebugSubcommand::Tool {
            agent,
            json,
            no_hook,
            parameters,
            runtime,
            ..
        } = debug(&[
            "tool",
            "a.yaml",
            "shell",
            r#"{"cmd":"pwd"}"#,
            "-a",
            "root",
            "--json",
            "--no-hook",
            "--working-dir",
            "/tmp",
        ])
        .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(agent, "root");
        assert!(json && no_hook);
        assert_eq!(parameters.as_deref(), Some(r#"{"cmd":"pwd"}"#));
        assert_eq!(runtime.working_dir, "/tmp");
    }

    #[test]
    fn tool_parameters() {
        assert!(parse_tool_parameters(None).unwrap().is_empty());
        assert_eq!(parse_tool_parameters(Some(r#"{"a":1}"#)).unwrap()["a"], 1);
        assert_eq!(
            parse_tool_parameters(Some("null")).unwrap_err().to_string(),
            "parameters must be a JSON object, not null"
        );
        for bad in ["[1]", "{", "  ", "\"x\""] {
            assert!(
                parse_tool_parameters(Some(bad))
                    .unwrap_err()
                    .to_string()
                    .starts_with("parameters must be a JSON object: "),
                "{bad}"
            );
        }
    }
}
