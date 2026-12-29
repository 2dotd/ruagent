//! Port of `cmd/root/new.go` (the agent builder).
//!
//! Staged: the TUI is not ported, so the creator agent runs through the CLI
//! runner's prompt loop, mirroring `run` (`run_exec.rs`). Deviations:
//! - Go's `session.WithTitle("New agent")` is overwritten by the runner's
//!   `set_title("Running agent")` — same deviation as `run`.
//! - The creator agent's `welcome_message` is not printed: the runner shows
//!   its own static banner (`print_welcome_message`).
//! - `applyTheme`, the telemetry hooks, the program-status probe and the
//!   image-writer setup are TUI-only and not ported.
//! - Go defers `stopToolSets(ctx, t)`; the runner's run is finite and the
//!   loader's disposal registry is not surfaced to commands yet (same as
//!   `run`), so toolsets are not disposed here.
//! - `runner::run` reads stdin to EOF when there are no user messages and
//!   stdin is not a TTY; Go's `--`-style "-" message sentinel is a runner
//!   detail, so a literal `"-"` argument would be read as stdin.

use std::io::{BufReader, IsTerminal};
use std::sync::Arc;

use clap::Args;
use ruagent_core::Context;
use ruagent_runtime::session::store::InMemorySessionStore;
use ruagent_runtime::session::{capture_local_working_dir, Session};
use ruagent_runtime::team::Team;
use ruagent_teamloader::creator;

use super::flags::{gateway_pre_run, RuntimeConfig, RuntimeConfigFlags};
use super::run::runtime_opts;
use super::run_exec::{loader_runtime_config, APP_NAME};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::runner::{self, printer::Printer, Input, RunError};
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
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = RuntimeConfig::from(&self.runtime);
        gateway_pre_run(&mut rc, &userconfig::load)?;
        // Go's runNewCommand reaches into runtime.New/runTUI; the loader and
        // runner futures may be non-Send (the auto-model closure), so the
        // whole command gets a dedicated multi-thread runtime — same bridge
        // as `run` (run_exec.rs).
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        tokio_rt.block_on(run_new(self, ctx, rc))
    }
}

/// Go `runNewCommand` after flag parsing and the telemetry hooks.
async fn run_new(cmd: NewCmd, ctx: &mut Ctx<'_, '_>, rc: RuntimeConfig) -> Result<()> {
    let gctx = Context::background();

    let load_result = creator::load(&gctx, &loader_runtime_config(&rc)?, &cmd.model)
        .await
        .map_err(|e| CliError::Runtime(format!("{e:#}")))?;
    let Some(team) = load_result.team else {
        return Err(CliError::Runtime("creator produced no team".into()));
    };

    // The creator runs in the user's checkout and writes the generated agent
    // YAML there; capture that workspace as the session's provenance.
    let working_dir = capture_local_working_dir(&rc.working_dir)
        .map_err(|e| CliError::Runtime(format!("{e:#}")))?;

    let agt = team
        .default_agent()
        .map_err(|e| CliError::Runtime(format!("{e:#}")))?;
    let rt = runtime_opts(
        &team,
        Arc::new(InMemorySessionStore::new()),
        agt.name(),
        &working_dir,
    )
    .build()
    .map_err(|e| CliError::Runtime(format!("creating runtime: {e}")))?;
    let rt = Arc::new(rt);

    // Go builds the session directly (not from the agent's YAML): the title,
    // the DMR max-iterations guard, pre-approved tools and the captured
    // working directory.
    let max_iterations = new_session_max_iterations(cmd.max_iterations, Some(&team));
    let sess = Session::new()
        .with_title("New agent")
        .with_max_iterations(clamp_i32(max_iterations))
        .with_tools_approved(true)
        .with_working_dir(working_dir)
        .shared();

    // Go: args become the session's first user message (and the app's first
    // message); without args the TUI prompts. The runner's prompt loop stands
    // in for the TUI.
    let messages: Vec<String> = if cmd.args.is_empty() {
        Vec::new()
    } else {
        vec![cmd.args.join(" ")]
    };

    let io = &mut *ctx.io;
    let stdout_tty = std::io::stdout().is_terminal();
    let stdin_tty = std::io::stdin().is_terminal();
    let mut printer = Printer::new(&mut *io.stdout, stdout_tty);
    // Go sets `session.WithToolsApproved(true)` and the TUI never prompts;
    // the staged runner needs the same effect through its config flag.
    let cfg = runner::Config {
        app_name: APP_NAME.into(),
        auto_approve: true,
        hide_tool_calls: false,
        output_json: false,
        // Go's creator run leaves --last / --attach unset.
        ..Default::default()
    };
    let mut reader = BufReader::new(&mut *io.stdin);

    let res = runner::run(
        &gctx,
        &mut printer,
        &cfg,
        &*rt,
        sess,
        &messages,
        Input {
            reader: &mut reader,
            is_tty: stdin_tty,
        },
        None,
    )
    .await;
    printer.println("");

    match res {
        Ok(()) => Ok(()),
        Err(RunError::Runtime(e)) => Err(CliError::Runtime(e)),
        Err(RunError::Usage(e)) => Err(CliError::usage(e)),
    }
}

/// `dmrDefaultMaxIterations` is the omitted `--max-iterations` guard for a
/// DMR creator model. Local models loop more often; 0 stays unlimited
/// elsewhere.
const DMR_DEFAULT_MAX_ITERATIONS: i64 = 20;

/// Go `newSessionMaxIterations`: keeps an explicit non-zero flag. Zero
/// selects the DMR guard above and stays unlimited for every other provider.
fn new_session_max_iterations(explicit: i64, t: Option<&Team>) -> i64 {
    if explicit != 0 {
        return explicit;
    }
    for name in creator_model_providers(t) {
        if name.eq_ignore_ascii_case("dmr") {
            return DMR_DEFAULT_MAX_ITERATIONS;
        }
    }
    0
}

/// Go `creatorModelProviders`: lists the providers on the creator's default
/// agent. A nil team (or an unreadable default agent) yields no providers.
fn creator_model_providers(t: Option<&Team>) -> Vec<String> {
    let Some(t) = t else {
        return Vec::new();
    };
    let Ok(agt) = t.default_agent() else {
        return Vec::new();
    };
    let mut names = Vec::with_capacity(agt.effective_models().len());
    for model in agt.effective_models() {
        let name = model.id().provider;
        if !name.is_empty() {
            names.push(name);
        }
    }
    names
}

/// Go's `int` maps 1:1 to `i64` here; the session stores `i32` (loader
/// `clamp_i32` semantics).
fn clamp_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

#[cfg(test)]
#[path = "new_tests.rs"]
mod new_tests;
