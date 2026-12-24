//! Port of `cmd/root/plans.go` (flag surface, write-guard and argument
//! validation). The plan service lives in ruagent-runtime (`pkg/plans`).
//!
//! Deviation: Go re-renders clap-level parse failures as the `--json` error
//! object; here those stay plain clap errors until the service lands.

use clap::{ArgGroup, Args, Subcommand};

use super::flags::first_arg;
use super::Ctx;
use crate::error::{CliError, Result};

/// Go `plansConflictExitCode`.
pub const PLANS_CONFLICT_EXIT_CODE: i32 = 3;

#[derive(Args, Debug)]
#[command(
    about = "Manage shared plans",
    long_about = "Manage the plans agents collaborate on, from the host: the named,
versioned documents of the plan toolset, collaborated on across sessions.

Mutations guard against concurrent edits: pass --expected-version <n> (the
version from a previous get or list) to fail with exit code 3 when the plan
changed in the meantime, or pass --force to deliberately write without the
guard. The CLI never prompts.

Every subcommand accepts --json for stable machine-readable output on stdout;
failures are then reported as a single JSON object on stderr.",
    after_help = "Examples:
  ruagent plans list
  ruagent plans create release --file ./plan.md --title \"Release plan\"
  ruagent plans get release
  ruagent plans update release --file ./plan.md --expected-version 1
  ruagent plans status release done --expected-version 2
  ruagent plans export release --output ./plan.md
  ruagent plans delete release --expected-version 3",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct PlansCmd {
    #[command(subcommand)]
    pub command: PlansSubcommand,
}

/// Go `planGuardFlags`: exactly one of the two (OneRequired + MutuallyExclusive).
#[derive(Args, Debug, Clone, Default)]
#[command(group(ArgGroup::new("guard").args(["expected_version", "force"]).required(true).multiple(false)))]
pub struct PlanGuardFlags {
    /// Version the plan is expected to be at; the write fails with a version conflict (exit code 3) when it changed
    #[arg(
        long = "expected-version",
        value_name = "int",
        default_value_t = 0,
        allow_hyphen_values = true
    )]
    pub expected_version: i64,
    /// Write unconditionally, without the optimistic-lock guard
    #[arg(long)]
    pub force: bool,
}

impl PlanGuardFlags {
    /// Go `expected`: `None` for a deliberate --force.
    pub fn expected(&self) -> Result<Option<i64>> {
        if self.force {
            return Ok(None);
        }
        if self.expected_version < 1 {
            return Err(CliError::usage(format!(
                "--expected-version must be at least 1, got {}",
                self.expected_version
            )));
        }
        Ok(Some(self.expected_version))
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct PlanMetaFlags {
    /// Human-readable plan title
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub title: String,
    /// Label identifying who wrote the plan
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub author: String,
    /// Free-form lifecycle status (e.g. draft, in-progress)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub status: String,
}

#[derive(Subcommand, Debug)]
pub enum PlansSubcommand {
    #[command(visible_alias = "ls", about = "List plans")]
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(
        about = "Print a plan's content and metadata",
        long_about = "Print a plan: its content goes to stdout and a concise metadata line goes
to stderr, so redirecting stdout captures the content alone (use export for a
byte-exact file copy)."
    )]
    Get {
        #[arg(value_name = "name", num_args = 0..=1)]
        args: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Create a new shared plan")]
    Create {
        #[arg(value_name = "name")]
        name: String,
        /// File with the plan content ("-" reads stdin); required
        #[arg(
            long,
            value_name = "string",
            required = true,
            allow_hyphen_values = true
        )]
        file: String,
        #[command(flatten)]
        meta: PlanMetaFlags,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(
        about = "Replace the content of an existing shared plan",
        long_about = "Replace the content of an existing shared plan with the contents of --file
(required; use \"-\" to read stdin). Update never creates a plan.

Metadata flags that are omitted keep their previous value; passing them
(including an empty value) overwrites it.

Exactly one of --expected-version or --force must be given: the former fails
with exit code 3 when the plan changed since it was read, the latter
deliberately replaces it unconditionally."
    )]
    Update {
        #[arg(value_name = "name", num_args = 0..=1)]
        args: Vec<String>,
        /// File with the new plan content ("-" reads stdin); required
        #[arg(
            long,
            value_name = "string",
            required = true,
            allow_hyphen_values = true
        )]
        file: String,
        #[command(flatten)]
        meta: PlanMetaFlags,
        #[command(flatten)]
        guard: PlanGuardFlags,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(
        about = "Set the status of an existing shared plan",
        long_about = "Set a shared plan's free-form status (e.g. \"in-progress\", \"blocked\",
\"done\") without touching its body. Setting the status is a write and bumps
the version.

Exactly one of --expected-version or --force must be given."
    )]
    Status {
        #[arg(value_name = "name> <status", num_args = 1..=2, required = true)]
        args: Vec<String>,
        #[command(flatten)]
        guard: PlanGuardFlags,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(
        about = "Write a plan's content to a file",
        long_about = "Write a plan's content, byte-exact, to --output (required). Parent
directories are created and the write is atomic, so a reader never observes
a partial export. An existing destination is refused and left untouched
unless --force is given, which replaces an existing regular file atomically."
    )]
    Export {
        #[arg(value_name = "name", num_args = 0..=1)]
        args: Vec<String>,
        /// Destination file for the plan content; required
        #[arg(long, value_name = "string", required = true)]
        output: String,
        /// Replace the destination file when it already exists
        #[arg(long)]
        force: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(visible_alias = "rm", about = "Delete a shared plan")]
    Delete {
        #[arg(value_name = "name", num_args = 0..=1)]
        args: Vec<String>,
        #[command(flatten)]
        guard: PlanGuardFlags,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

/// Go `resolvePlanRef`.
pub fn resolve_plan_ref(name: &str) -> Result<String> {
    if name.is_empty() {
        return Err(CliError::usage("a plan name is required"));
    }
    Ok(name.to_string())
}

impl PlansSubcommand {
    /// The validation Go runs in each handler before calling the service.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::List { .. } => Ok(()),
            Self::Get { args, .. } | Self::Export { args, .. } => {
                resolve_plan_ref(first_arg(args)).map(drop)
            }
            Self::Create { name, .. } => resolve_plan_ref(name).map(drop),
            Self::Update { args, guard, .. } | Self::Delete { args, guard, .. } => {
                resolve_plan_ref(first_arg(args))?;
                guard.expected().map(drop)
            }
            Self::Status { args, guard, .. } => {
                if args.len() != 2 {
                    return Err(CliError::usage(
                        "status takes a name and a status: plans status <name> <status>",
                    ));
                }
                resolve_plan_ref(&args[0])?;
                guard.expected().map(drop)
            }
        }
    }
}

impl PlansCmd {
    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        self.command.validate()?;
        Err(CliError::not_implemented(
            "plans",
            "the plan service requires ruagent-runtime (pkg/plans)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use clap::FromArgMatches;

    fn plans(args: &[&str]) -> std::result::Result<PlansSubcommand, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "plans"].iter().chain(args))?;
        Ok(PlansCmd::from_arg_matches(m.subcommand_matches("plans").unwrap())?.command)
    }

    #[test]
    fn guard_is_one_required_and_mutually_exclusive() {
        assert!(
            plans(&["delete", "p"]).is_err(),
            "one of the guard flags is required"
        );
        assert!(plans(&["delete", "p", "--force", "--expected-version", "2"]).is_err());
        assert!(plans(&["delete", "p", "--force"])
            .unwrap()
            .validate()
            .is_ok());
        assert!(plans(&["rm", "p", "--expected-version", "2"])
            .unwrap()
            .validate()
            .is_ok());
    }

    #[test]
    fn expected_version_must_be_positive() {
        for v in ["0", "-1"] {
            let err = plans(&["delete", "p", "--expected-version", v])
                .unwrap()
                .validate()
                .unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("--expected-version must be at least 1, got {v}")
            );
        }
    }

    #[test]
    fn name_required() {
        let err = plans(&["get"]).unwrap().validate().unwrap_err();
        assert_eq!(err.to_string(), "a plan name is required");
        assert!(plans(&["get", "a", "b"]).is_err(), "MaximumNArgs(1)");
        assert!(plans(&["create"]).is_err());
        assert!(plans(&["list", "x"]).is_err());
    }

    #[test]
    fn required_flags() {
        assert!(plans(&["create", "p"]).is_err(), "--file is required");
        assert!(
            plans(&["create", "p", "--file", "-"]).is_ok(),
            "- reads stdin"
        );
        assert!(plans(&["update", "p", "--force"]).is_err());
        assert!(plans(&["export", "p"]).is_err(), "--output is required");
        assert!(
            plans(&["export", "p", "--output", "x.md", "--force"]).is_ok(),
            "export --force is not a guard"
        );
    }

    #[test]
    fn status_args() {
        let err = plans(&["status", "p", "--force"])
            .unwrap()
            .validate()
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "status takes a name and a status: plans status <name> <status>"
        );
        assert!(plans(&["status", "p", "done", "--force"])
            .unwrap()
            .validate()
            .is_ok());
        assert!(plans(&["status", "p", "done", "x", "--force"]).is_err());
    }
}
