//! Port of `cmd/root/root.go`: the root command, its persistent flags, the
//! command tree, and `Execute`.

pub mod agent_picker;
pub mod alias;
pub mod askpass;
pub mod board;
#[cfg(test)]
mod catalog_fallback_test;
pub mod completion;
pub mod debug;
pub mod debug_auth;
pub mod debug_oauth;
pub mod debug_team;
pub mod dmr;
pub mod doctor;
pub mod eval;
mod eval_run;
#[cfg(test)]
mod evaluator_preflight_test;
pub mod flags;
pub mod getting_started;
pub mod logging;
mod mcp;
#[cfg(test)]
mod mock_script_test;
pub mod models;
pub mod new;
pub mod plans;
mod program_resume;
pub mod record;
mod record_tui;
mod resume_instance;
pub mod resume_preflight;
pub mod run;
#[cfg(test)]
mod run_config_propagation_test;
mod run_event_hooks;
mod run_exec;
pub mod run_listen;
mod run_remote;
mod run_state;
#[cfg(test)]
mod run_theme_test;
#[cfg(test)]
mod run_user_config_test;
#[cfg(test)]
mod run_user_settings_test;
#[cfg(test)]
mod run_working_dir_test;
mod run_worktree;
mod sandbox;
mod sandbox_cloud;
pub mod sandbox_cmd;
pub mod serve;
mod serve_backends;
pub mod sessions;
pub mod setup;
pub mod share;
mod share_run;
pub mod toolsets;
pub mod version;

use std::io::{Read, Write};

use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::compat::{path as pathx, paths};
use crate::error::{CliError, Result, StatusError};

pub const ENV_CONFIG_DIR: &str = "DOCKER_AGENT_CONFIG_DIR";
pub const CAGENT_ENV_CONFIG_DIR: &str = "CAGENT_CONFIG_DIR";
pub const ENV_DATA_DIR: &str = "DOCKER_AGENT_DATA_DIR";
pub const FEEDBACK_LINK: &str = "https://docker.qualtrics.com/jfe/form/SV_cNsCIg92nQemlfw";
pub const ASKPASS_COMMAND_NAME: &str = "__askpass";
const METADATA_SUBCOMMAND_NAME: &str = "docker-cli-plugin-metadata";
const SHELL_COMP_REQUEST_CMD: &str = "__complete";
const SHELL_COMP_NO_DESC_REQUEST_CMD: &str = "__completeNoDesc";

/// Process stdin, injectable for tests (Go `Execute(ctx, stdin, ...)` takes an
/// `io.Reader`; self-update additionally probes whether it is a terminal, see
/// Go `isInteractive` (pkg/selfupdate/selfupdate.go:688)).
///
/// Go probes an `Fd()` accessor + isatty so a wrapped real terminal is still
/// detected; the Rust equivalent is this trait's `is_terminal`, which defaults
/// to false: only a real terminal answers true, so pipes/CI/redirects and test
/// buffers are non-interactive and self-update auto-confirms.
pub trait Stdin: Read {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl Stdin for std::io::Stdin {
    fn is_terminal(&self) -> bool {
        std::io::IsTerminal::is_terminal(self)
    }
}

// Piped/empty stdin (the `std::io::empty()` stand-in used at the Io call
// sites in run.rs and completion.rs tests): never a terminal.
impl Stdin for std::io::Empty {}

/// Process streams, injectable for tests (Go `Execute(ctx, stdin, stdout, stderr, ...)`).
///
/// `stdin`/`stdout` carry a `+ Send` bound: `serve acp` bridges them onto
/// helper threads for the async ACP backend (a `&mut dyn Trait` without it
/// cannot cross a thread). Concrete streams (`std::io::Stdin`, `Vec<u8>`,
/// test buffers) are all `Send`, so construction sites coerce unchanged.
pub struct Io<'a> {
    pub stdin: &'a mut (dyn Stdin + Send + 'a),
    pub stdout: &'a mut (dyn Write + Send + 'a),
    pub stderr: &'a mut dyn Write,
}

/// Go `rootFlags`: persistent flags available to every command.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct RootFlags {
    /// Enable debug logging
    #[arg(short = 'd', long = "debug", global = true)]
    pub debug: bool,
    /// Enable OpenTelemetry tracing
    #[arg(short = 'o', long = "otel", global = true)]
    pub otel: bool,
    /// Path to debug log file (default: ~/.cagent/cagent.debug.log; only used with --debug, host only for sandbox runs)
    #[arg(
        long = "log-file",
        value_name = "string",
        global = true,
        default_value = "",
        hide_default_value = true
    )]
    pub log_file: String,
    /// Override the cache directory (default: ~/Library/Caches/cagent on macOS)
    #[arg(
        long = "cache-dir",
        value_name = "string",
        global = true,
        default_value = "",
        hide_default_value = true
    )]
    pub cache_dir: String,
    /// Override the config directory (default: ~/.config/cagent)
    #[arg(
        long = "config-dir",
        value_name = "string",
        global = true,
        default_value = "",
        hide_default_value = true
    )]
    pub config_dir: String,
    /// Override the data directory (default: ~/.cagent; env: DOCKER_AGENT_DATA_DIR)
    #[arg(
        long = "data-dir",
        value_name = "string",
        global = true,
        default_value = "",
        hide_default_value = true
    )]
    pub data_dir: String,
}

#[derive(Parser, Debug)]
#[command(
    name = "ruagent",
    about = "Docker AI Agent Runner",
    long_about = "Docker AI Agent Runner.\n\nNew to docker agent? Take the hands-on tour: ruagent getting-started",
    after_help = "Examples:\n  ruagent run\n  ruagent run ./agent.yaml\n\nUse \"ruagent [command] --help\" for more information about a command.",
    allow_external_subcommands = true,
    disable_help_subcommand = false
)]
pub struct RootCmd {
    #[command(flatten)]
    pub flags: RootFlags,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    Version(version::VersionCmd),
    Run(Box<run::RunCmd>),
    New(new::NewCmd),
    #[command(name = "getting-started", visible_alias = "tour")]
    GettingStarted(getting_started::GettingStartedCmd),
    Eval(eval::EvalCmd),
    Sessions(sessions::SessionsCmd),
    Share(share::ShareCmd),
    Models(models::ModelsCmd),
    Toolsets(toolsets::ToolsetsCmd),
    Setup(setup::SetupCmd),
    Doctor(doctor::DoctorCmd),
    Debug(debug::DebugCmd),
    Alias(alias::AliasCmd),
    Plans(plans::PlansCmd),
    Sandbox(sandbox_cmd::SandboxCmd),
    Board(board::BoardCmd),
    Serve(serve::ServeCmd),
    #[command(name = "__askpass", hide = true)]
    Askpass(askpass::AskpassCmd),
    Completion(completion::CompletionCmd),
    #[command(external_subcommand)]
    External(Vec<String>),
}

/// cobra groups: (group id, title, commands).
pub const GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "core",
        "Core Commands:",
        &["getting-started", "run", "setup", "share"],
    ),
    (
        "diagnose",
        "Diagnose Commands:",
        &["doctor", "models", "toolsets"],
    ),
    (
        "advanced",
        "Advanced Commands:",
        &[
            "alias", "board", "debug", "eval", "new", "plans", "sandbox", "serve", "sessions",
        ],
    ),
];

pub fn group_of(command: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .find(|(_, _, cmds)| cmds.contains(&command))
        .map(|(id, _, _)| *id)
}

/// Builds the clap command with the cobra-style grouped root help.
pub fn build_command() -> clap::Command {
    let cmd = RootCmd::command();
    let about = |name: &str| {
        cmd.find_subcommand(name)
            .and_then(|c| c.get_about())
            .map(|a| a.to_string())
            .unwrap_or_default()
    };
    let mut body = String::new();
    let mut grouped: Vec<&str> = Vec::new();
    for (_, title, cmds) in GROUPS {
        body.push_str(title);
        body.push('\n');
        for c in *cmds {
            body.push_str(&format!("  {c:<16} {}\n", about(c)));
            grouped.push(c);
        }
        body.push('\n');
    }
    body.push_str("Additional Commands:\n");
    for c in cmd.get_subcommands() {
        let name = c.get_name();
        if c.is_hide_set() || grouped.contains(&name) {
            continue;
        }
        body.push_str(&format!("  {name:<16} {}\n", about(name)));
    }
    body.push_str(&format!("  {:<16} Help about any command\n", "help"));
    let template = format!("{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{body}\nOptions:\n{{options}}{{after-help}}");
    cmd.help_template(template)
}

/// Go `cmd.Flags().Changed(name)`: true only when set on the command line.
#[derive(Clone, Copy)]
pub struct Changed<'a>(pub Option<&'a ArgMatches>);

impl Changed<'_> {
    pub fn get(&self, id: &str) -> bool {
        self.0
            .and_then(|m| m.try_get_raw(id).ok().flatten().map(|_| m.value_source(id)))
            .flatten()
            == Some(ValueSource::CommandLine)
    }
}

/// Per-command execution context.
pub struct Ctx<'a, 'io> {
    pub io: &'a mut Io<'io>,
    pub root: RootFlags,
    pub changed: Changed<'a>,
    pub context: ruagent_core::Context,
}

impl Ctx<'_, '_> {
    pub fn out(&mut self) -> &mut dyn Write {
        &mut *self.io.stdout
    }
    pub fn err(&mut self) -> &mut dyn Write {
        &mut *self.io.stderr
    }
}

/// Go `resolveConfigDir`: flag > env > default.
pub fn resolve_config_dir(flag_value: &str) -> String {
    [
        flag_value.to_string(),
        env(ENV_CONFIG_DIR),
        env(CAGENT_ENV_CONFIG_DIR),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default()
}

pub fn resolve_data_dir(flag_value: &str) -> std::result::Result<String, String> {
    let v = if flag_value.is_empty() {
        env(ENV_DATA_DIR)
    } else {
        flag_value.to_string()
    };
    pathx::expand_home_dir(&v)
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Go root `PersistentPreRunE`.
pub fn root_pre_run(flags: &RootFlags, stderr: &mut dyn Write) -> Result<()> {
    if !flags.cache_dir.is_empty() {
        paths::set_cache_dir(&flags.cache_dir);
    }
    let config_dir = resolve_config_dir(&flags.config_dir);
    if !config_dir.is_empty() {
        paths::set_config_dir(&config_dir);
    }
    let data_dir = resolve_data_dir(&flags.data_dir)
        .map_err(|e| CliError::usage(format!("resolving data directory: {e}")))?;
    if !data_dir.is_empty() {
        paths::set_data_dir(&data_dir);
    }

    let hidden = env("CAGENT_HIDE_TELEMETRY_BANNER") == "1"
        || env("DOCKER_AGENT_HIDE_TELEMETRY_BANNER") == "1";
    if !hidden && is_first_run() {
        let _ = write!(
            stderr,
            "\nWelcome to docker agent! 🚀\n\nFor any feedback, please visit: {FEEDBACK_LINK}\n\n"
        );
    }
    if let Err(e) = logging::setup_logging(flags.debug, &flags.log_file) {
        // Go: streaming debug records to stderr would overwrite the TUI.
        let _ = writeln!(stderr, "Warning: debug logging disabled: {e}");
    }
    // --otel export is wired with the telemetry wave.
    Ok(())
}

/// Atomically creates `<config-dir>/.cagent_first_run`; true only for the
/// process that created it (O_EXCL avoids races between concurrent starts).
pub fn is_first_run() -> bool {
    let dir = paths::config_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.join(".cagent_first_run"))
        .is_ok()
}

pub fn is_askpass_invocation(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == ASKPASS_COMMAND_NAME)
}

/// Invocations that must never trigger a self-update + restart.
pub fn is_management_invocation(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    if matches!(
        first.as_str(),
        METADATA_SUBCOMMAND_NAME
            | SHELL_COMP_REQUEST_CMD
            | SHELL_COMP_NO_DESC_REQUEST_CMD
            | "completion"
            | "version"
            | "help"
            | "--version"
            | ASKPASS_COMMAND_NAME
    ) {
        return true;
    }
    args.iter().any(|a| a == "--help" || a == "-h")
}

pub fn is_resume_instance_invocation(args: &[String]) -> bool {
    for a in args {
        if a == "--" {
            return false;
        }
        if a == "--resume-instance" || a.starts_with("--resume-instance=") {
            return true;
        }
    }
    false
}

/// Go `root.Execute`. `args` excludes the program name.
pub fn execute<I, S>(args: I, io: &mut Io<'_>) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    execute_with_context(ruagent_core::Context::background(), args, io)
}

/// Go `root.Execute` with the process context created by `main`.
pub fn execute_with_context<I, S>(
    context: ruagent_core::Context,
    args: I,
    io: &mut Io<'_>,
) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let args: Vec<String> = args.into_iter().map(Into::into).collect();

    // Go root.Execute: remove the resume capability from the environment
    // before startup can spawn any child (including the updater); a valid
    // token rides on the context and is re-exported only to a re-exec.
    use ruagent_support::programresume as pr;
    let token = std::env::var(pr::TOKEN_ENV).unwrap_or_default();
    std::env::remove_var(pr::TOKEN_ENV);
    let mut context = context;
    let mut re_exec_env = Vec::new();
    if pr::valid_token(&token) {
        context = context.with_value(program_resume::ResumeToken(token.clone()));
        re_exec_env.push(format!("{}={token}", pr::TOKEN_ENV));
    }

    // Go root.Execute: remove the previous update's backup before startup
    // can spawn any child, then the opt-in self-update. Management and
    // --resume-instance invocations never update.
    crate::selfupdate::cleanup();
    if crate::selfupdate::is_enabled()
        && !is_management_invocation(&args)
        && !is_resume_instance_invocation(&args)
    {
        crate::selfupdate::run(io.stdin, io.stderr, &re_exec_env);
    }

    // Go Execute (standalone): DMR talks to the engine the docker CLI would
    // select (context, host, TLS) via `docker model …`.
    let context = dmr::with_dmr_docker_connection(&context).map_err(CliError::Runtime)?;

    let mut argv = vec!["ruagent".to_string()];
    argv.extend(args.iter().cloned());

    let mut cmd = build_command();
    let matches = match cmd.try_get_matches_from_mut(&argv) {
        Ok(m) => m,
        Err(e) => {
            if plans::is_plans_invocation(&args) {
                if let Some(err) = plans::parse_error(&e, &args, io.stderr) {
                    return Err(err);
                }
            }
            return report_clap_error(e, io);
        }
    };
    let root = RootCmd::from_arg_matches(&matches).map_err(|e| CliError::usage(e.to_string()))?;
    let flags = root.flags.clone();

    let Some(command) = root.command else {
        // Default to "run". Only global flags parse without a subcommand;
        // re-parse them under `run` so they count as changed there, as Go's
        // persistent flags do (sandbox dispatch reads --data-dir).
        let root_args: Vec<&str> = args.iter().map(String::as_str).collect();
        let run_matches =
            run_cmd_matches(&root_args).map_err(|e| CliError::usage(e.to_string()))?;
        let run = run::RunCmd::from_arg_matches(&run_matches)
            .map_err(|e| CliError::usage(e.to_string()))?;
        root_pre_run(&flags, io.stderr)?;
        let mut ctx = Ctx {
            io,
            root: flags,
            changed: Changed(Some(&run_matches)),
            context,
        };
        return run.run(&mut ctx);
    };

    if let Command::External(ext) = &command {
        if ext.first().is_some_and(|a| a == "help") {
            write!(io.stdout, "{}", cmd.render_long_help())?;
            return Ok(());
        }
        write!(io.stdout, "{}", cmd.render_help())?;
        return Err(StatusError {
            code: 1,
            status: format!(
                "ERROR: unknown command: {:?}",
                ext.first().map(String::as_str).unwrap_or_default()
            ),
        }
        .into());
    }

    let sub = matches.subcommand().map(|(_, m)| m);
    // cobra validates args before the persistent pre-run.
    if let Command::Plans(p) = &command {
        p.pre_validate(io.stderr)?;
    }
    root_pre_run(&flags, io.stderr)?;
    let mut ctx = Ctx {
        io,
        root: flags,
        changed: Changed(sub),
        context,
    };
    dispatch(command, &mut ctx, sub)
}

fn run_cmd_matches(extra: &[&str]) -> std::result::Result<ArgMatches, clap::Error> {
    let m =
        RootCmd::command().try_get_matches_from(["ruagent", "run"].iter().chain(extra.iter()))?;
    Ok(m.subcommand_matches("run")
        .cloned()
        .expect("run subcommand"))
}

fn leaf_matches(m: Option<&ArgMatches>) -> Option<&ArgMatches> {
    let mut cur = m;
    while let Some((_, next)) = cur.and_then(ArgMatches::subcommand) {
        cur = Some(next);
    }
    cur
}

fn dispatch<'a>(
    command: Command,
    ctx: &mut Ctx<'a, '_>,
    sub: Option<&'a ArgMatches>,
) -> Result<()> {
    ctx.changed = Changed(leaf_matches(sub));
    match command {
        Command::Version(c) => c.run(ctx),
        Command::Run(c) => c.run(ctx),
        Command::New(c) => c.run(ctx),
        Command::GettingStarted(c) => c.run(ctx),
        Command::Eval(c) => c.run(ctx),
        Command::Sessions(c) => c.run(ctx),
        Command::Share(c) => c.run(ctx),
        Command::Models(c) => c.run(ctx),
        Command::Toolsets(c) => c.run(ctx),
        Command::Setup(c) => c.run(ctx),
        Command::Doctor(c) => c.run(ctx),
        Command::Debug(c) => c.run(ctx),
        Command::Alias(c) => c.run(ctx),
        Command::Plans(c) => c.run(ctx),
        Command::Sandbox(c) => c.run(ctx),
        Command::Board(c) => c.run(ctx),
        Command::Serve(c) => c.run(ctx),
        Command::Askpass(c) => c.run(ctx),
        Command::Completion(c) => c.run(ctx, build_command()),
        Command::External(_) => unreachable!("handled in execute"),
    }
}

/// Help/version go to stdout and succeed; parse errors go to stderr with
/// exit code 1 (Go main exits 1 for non-status errors).
fn report_clap_error(e: clap::Error, io: &mut Io<'_>) -> Result<()> {
    use clap::error::ErrorKind;
    match e.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            write!(io.stdout, "{}", e.render())?;
            Ok(())
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            write!(io.stdout, "{}", e.render())?;
            Ok(())
        }
        _ => {
            let msg = e.render().to_string();
            Err(CliError::Usage(
                msg.trim_end().trim_start_matches("error: ").to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{lock, EnvGuard};

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn command_tree_is_valid() {
        build_command().debug_assert();
    }

    #[test]
    fn resolve_config_dir_precedence() {
        let _g = lock();
        let _a = EnvGuard::set(ENV_CONFIG_DIR, "");
        let _b = EnvGuard::set(CAGENT_ENV_CONFIG_DIR, "");
        assert_eq!(resolve_config_dir(""), "");
        let _c = EnvGuard::set(CAGENT_ENV_CONFIG_DIR, "/from-cagent-env");
        assert_eq!(resolve_config_dir(""), "/from-cagent-env");
        let _d = EnvGuard::set(ENV_CONFIG_DIR, "/from-docker-agent-env");
        assert_eq!(resolve_config_dir(""), "/from-docker-agent-env");
        assert_eq!(resolve_config_dir("/from-flag"), "/from-flag");
    }

    #[test]
    fn resolve_data_dir_precedence() {
        let _g = lock();
        let _a = EnvGuard::set(ENV_DATA_DIR, "");
        assert_eq!(resolve_data_dir("").unwrap(), "");
        let _b = EnvGuard::set(ENV_DATA_DIR, "/from-env");
        assert_eq!(resolve_data_dir("").unwrap(), "/from-env");
        assert_eq!(resolve_data_dir("/from-flag").unwrap(), "/from-flag");
    }

    #[test]
    fn is_management_invocation_rows() {
        for args in [
            vec![METADATA_SUBCOMMAND_NAME],
            vec![SHELL_COMP_REQUEST_CMD],
            vec![SHELL_COMP_NO_DESC_REQUEST_CMD],
            vec!["completion", "bash"],
            vec!["version"],
            vec!["help"],
            vec!["--help"],
            vec!["-h"],
            vec!["--version"],
            vec!["run", "--help"],
            vec!["run", "agent.yaml", "-h"],
            vec!["share", "push", "--help"],
        ] {
            assert!(is_management_invocation(&s(&args)), "{args:?}");
        }
        for args in [vec![], vec!["run", "agent.yaml"], vec!["new"]] {
            assert!(!is_management_invocation(&s(&args)), "{args:?}");
        }
    }

    #[test]
    fn askpass_invocation() {
        assert!(is_askpass_invocation(&s(&[ASKPASS_COMMAND_NAME])));
        assert!(is_askpass_invocation(&s(&[
            ASKPASS_COMMAND_NAME,
            "--",
            "[sudo] password:"
        ])));
        assert!(!is_askpass_invocation(&[]));
        assert!(!is_askpass_invocation(&s(&["run"])));
        assert!(!is_askpass_invocation(&s(&["run", ASKPASS_COMMAND_NAME])));
        assert!(is_management_invocation(&s(&[
            ASKPASS_COMMAND_NAME,
            "--",
            "p"
        ])));
    }

    #[test]
    fn resume_instance_invocation() {
        assert!(is_resume_instance_invocation(&s(&[
            "run",
            "--resume-instance",
            "x"
        ])));
        assert!(is_resume_instance_invocation(&s(&[
            "run",
            "--resume-instance=x"
        ])));
        assert!(!is_resume_instance_invocation(&s(&[
            "run",
            "--",
            "--resume-instance"
        ])));
        assert!(!is_resume_instance_invocation(&s(&["run", "agent.yaml"])));
    }

    #[test]
    fn root_help_lists_groups() {
        let help = build_command().render_help().to_string();
        for (_, title, _) in GROUPS {
            assert!(help.contains(title), "{title}\n{help}");
        }
        let adv = help.find("Advanced Commands:").unwrap();
        let debug = help[adv..].find("  debug").map(|i| i + adv).unwrap();
        let additional = help.find("Additional Commands:").unwrap();
        assert!(debug < additional, "debug listed in the advanced group");
        assert!(help.contains("version"));
        assert!(!help.contains("__askpass"), "hidden command not listed");
    }

    #[test]
    fn every_grouped_command_exists() {
        let cmd = build_command();
        for (_, _, cmds) in GROUPS {
            for c in *cmds {
                assert!(cmd.find_subcommand(c).is_some(), "{c}");
            }
        }
    }

    #[test]
    fn getting_started_registered() {
        let cmd = build_command();
        let gs = cmd.find_subcommand("getting-started").expect("registered");
        assert!(gs.get_all_aliases().any(|a| a == "tour"));
        assert_eq!(group_of("getting-started"), Some("core"));
    }

    /// Rust-only (Go has no test for the Execute() self-update hook itself —
    /// cmd/root/selfupdate_test.go covers only isManagementInvocation, which
    /// is ported above). Pins the wiring: enabled + non-management +
    /// non-resume-instance args trigger selfupdate::run, which fails fast on
    /// the dev version (no network) and is swallowed with a stderr line;
    /// management invocations skip the hook entirely.
    #[test]
    fn self_update_hook_runs_when_enabled() {
        let _g = lock();
        let _auto = EnvGuard::set(crate::selfupdate::ENV_AUTO_UPDATE, "true");
        let _reexec = EnvGuard::set(crate::selfupdate::ENV_RE_EXEC_MARKER, "");
        let _backup = EnvGuard::set(crate::selfupdate::ENV_BACKUP_MARKER, "");
        assert_eq!(
            crate::version::VERSION,
            "dev",
            "test assumes an unwrapped dev build (fails fast, no network)"
        );

        // Non-management invocation: the hook fires; the dev version fails
        // the release-version parse before any network call, and run()
        // swallows it with a stderr line. The unknown command still errors.
        let mut stdin = std::io::empty();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
        };
        let err = execute(["selfupdate-hook-probe"], &mut io).unwrap_err();
        assert!(format!("{err:#}").contains("unknown command"), "{err:#}");
        let stderr_str = String::from_utf8_lossy(&stderr);
        assert!(
            stderr_str.contains("self-update failed"),
            "hook must report the swallowed failure: {stderr_str}"
        );

        // Management invocation ("version"): the hook is skipped entirely.
        let mut stderr2 = Vec::new();
        let mut io2 = Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr2,
        };
        execute(["version"], &mut io2).expect("version must run");
        let stderr2_str = String::from_utf8_lossy(&stderr2);
        assert!(
            !stderr2_str.contains("self-update failed"),
            "management invocation must skip the hook: {stderr2_str}"
        );
    }
}
