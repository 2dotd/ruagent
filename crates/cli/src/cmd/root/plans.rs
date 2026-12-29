//! Port of `cmd/root/plans.go`: host-side management of shared plans over
//! the ruagent-runtime plan service (`pkg/plans`).
//!
//! Deviation: cobra validates positional args, required flags and flag
//! groups after parsing; clap would reject them during parsing with its own
//! wording. The positionals and the required/guard flags are therefore
//! parsed leniently and [`PlansSubcommand::validate`] re-implements cobra's
//! checks (same order, same messages). Clap only fails on unknown flags and
//! bad flag values, which [`parse_error`] re-renders in cobra's words.

use std::io::{Read, Write};
use std::sync::Arc;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, Subcommand};
use ruagent_core::Context;
use ruagent_runtime::plans::{
    self, CreateRequest, DeleteRequest, ExportRequest, ExportResult, Plan, PlansError, Ref, Scope,
    Service, SetStatusRequest, UpdateRequest,
};
use ruagent_tools::builtin::plan::MAX_PLAN_CONTENT_SIZE;
use serde::Serialize;

use super::flags::first_arg;
use super::{Ctx, Io};
use crate::error::{CliError, Result};

/// Go `plansSchemaVersion`.
pub const PLANS_SCHEMA_VERSION: &str = "1";
/// Go `plansConflictExitCode`.
pub const PLANS_CONFLICT_EXIT_CODE: i32 = 3;

const ERR_CODE_CONFLICT: &str = "conflict";
const ERR_CODE_NOT_FOUND: &str = "not_found";
const ERR_CODE_INVALID: &str = "invalid_argument";
const ERR_CODE_CORRUPT: &str = "corrupt";
const ERR_CODE_STORAGE: &str = "storage";
const ERR_CODE_UNKNOWN: &str = "error";

/// Go `defaultPlansService`: resolved only after the root command applied
/// --data-dir.
fn default_service() -> Arc<dyn Service> {
    plans::new_service(ruagent_tools::builtin::plan::shared_storage())
}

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

/// Go `planGuardFlags`: exactly one of the two (OneRequired +
/// MutuallyExclusive, checked by [`PlansSubcommand::validate`]).
#[derive(Args, Debug, Clone, Default)]
pub struct PlanGuardFlags {
    /// Version the plan is expected to be at; the write fails with a version conflict (exit code 3) when it changed
    #[arg(
        long = "expected-version",
        value_name = "int",
        allow_hyphen_values = true
    )]
    pub expected_version: Option<i64>,
    /// Write unconditionally, without the optimistic-lock guard
    #[arg(long)]
    pub force: bool,
}

impl PlanGuardFlags {
    /// Go `expected`: `None` for a deliberate --force.
    fn expected(&self) -> std::result::Result<Option<i64>, Failure> {
        if self.force {
            return Ok(None);
        }
        let v = self.expected_version.unwrap_or(0);
        if v < 1 {
            return Err(Failure::Usage(format!(
                "--expected-version must be at least 1, got {v}"
            )));
        }
        Ok(Some(v))
    }

    /// cobra `ValidateFlagGroups` for the guard group.
    fn validate(&self) -> std::result::Result<(), String> {
        const GROUP: &str = "[expected-version force]";
        match (self.expected_version.is_some(), self.force) {
            (false, false) => Err(format!(
                "at least one of the flags in the group {GROUP} is required"
            )),
            (true, true) => Err(format!(
                "if any flags in the group {GROUP} are set none of the others can be; {GROUP} were all set"
            )),
            _ => Ok(()),
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct CreateMetaFlags {
    /// Human-readable plan title
    #[arg(long, value_name = "string")]
    pub title: Option<String>,
    /// Label identifying who wrote the plan
    #[arg(long, value_name = "string")]
    pub author: Option<String>,
    /// Free-form lifecycle status (e.g. draft, in-progress)
    #[arg(long, value_name = "string")]
    pub status: Option<String>,
}

/// `Some` only when the flag was given (Go `Flags().Changed`).
#[derive(Args, Debug, Clone, Default)]
pub struct UpdateMetaFlags {
    /// New plan title (omit to preserve the current one)
    #[arg(long, value_name = "string")]
    pub title: Option<String>,
    /// New author label (omit to preserve the current one)
    #[arg(long, value_name = "string")]
    pub author: Option<String>,
    /// New lifecycle status (omit to preserve the current one)
    #[arg(long, value_name = "string")]
    pub status: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum PlansSubcommand {
    #[command(
        visible_alias = "ls",
        about = "List plans",
        long_about = "List every shared plan with its metadata (content is not included).

Plans that exist but cannot be read are reported as warnings on stderr (in
the \"warnings\" field with --json) so they are never mistaken for missing."
    )]
    List {
        /// cobra.NoArgs: collected so the check can use cobra's wording.
        #[arg(hide = true)]
        args: Vec<String>,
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
        #[arg(value_name = "name")]
        args: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(
        about = "Create a new shared plan",
        long_about = "Create a new shared plan with content from --file (required; use \"-\" to
read stdin). The CLI never prompts for content.

Create is create-only: when a plan with the same name already exists the
command fails with a version conflict (exit code 3) instead of overwriting."
    )]
    Create {
        #[arg(value_name = "name")]
        args: Vec<String>,
        /// File with the plan content ("-" reads stdin); required
        #[arg(long, value_name = "string", allow_hyphen_values = true)]
        file: Option<String>,
        #[command(flatten)]
        meta: CreateMetaFlags,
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
        #[arg(value_name = "name")]
        args: Vec<String>,
        /// File with the new plan content ("-" reads stdin); required
        #[arg(long, value_name = "string", allow_hyphen_values = true)]
        file: Option<String>,
        #[command(flatten)]
        meta: UpdateMetaFlags,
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
        #[arg(value_name = "name> <status")]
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
        #[arg(value_name = "name")]
        args: Vec<String>,
        /// Destination file for the plan content; required
        #[arg(long, value_name = "string")]
        output: Option<String>,
        /// Replace the destination file when it already exists
        #[arg(long)]
        force: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    #[command(
        visible_alias = "rm",
        about = "Delete a shared plan",
        long_about = "Delete a shared plan. The CLI never prompts, so exactly one of
--expected-version or --force must be given: the former fails with exit
code 3 when the plan changed since it was read (leaving it in place), the
latter deletes unconditionally — which is also how a corrupt plan is
recovered."
    )]
    Delete {
        #[arg(value_name = "name")]
        args: Vec<String>,
        #[command(flatten)]
        guard: PlanGuardFlags,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

fn max_args(args: &[String], n: usize) -> std::result::Result<(), String> {
    if args.len() > n {
        return Err(format!(
            "accepts at most {n} arg(s), received {}",
            args.len()
        ));
    }
    Ok(())
}

fn required_flag(value: &Option<String>, name: &str) -> std::result::Result<(), String> {
    if value.is_none() {
        return Err(format!("required flag(s) {name:?} not set"));
    }
    Ok(())
}

impl PlansSubcommand {
    fn name(&self) -> &'static str {
        match self {
            Self::List { .. } => "list",
            Self::Get { .. } => "get",
            Self::Create { .. } => "create",
            Self::Update { .. } => "update",
            Self::Status { .. } => "status",
            Self::Export { .. } => "export",
            Self::Delete { .. } => "delete",
        }
    }

    fn json(&self) -> bool {
        match self {
            Self::List { json, .. }
            | Self::Get { json, .. }
            | Self::Create { json, .. }
            | Self::Update { json, .. }
            | Self::Status { json, .. }
            | Self::Export { json, .. }
            | Self::Delete { json, .. } => *json,
        }
    }

    /// The checks cobra runs before RunE, in cobra's order: positional args,
    /// then required flags, then flag groups (Go `hardenPlansValidation`).
    pub fn validate(&self) -> std::result::Result<(), String> {
        match self {
            Self::List { args, .. } => {
                if let Some(a) = args.first() {
                    return Err(format!("unknown command {a:?} for \"ruagent plans list\""));
                }
                Ok(())
            }
            Self::Get { args, .. } => max_args(args, 1),
            Self::Create { args, file, .. } => {
                if args.len() != 1 {
                    return Err(format!("accepts 1 arg(s), received {}", args.len()));
                }
                required_flag(file, "file")
            }
            Self::Update {
                args, file, guard, ..
            } => {
                max_args(args, 1)?;
                required_flag(file, "file")?;
                guard.validate()
            }
            Self::Status { args, guard, .. } => {
                if args.is_empty() || args.len() > 2 {
                    return Err(format!(
                        "accepts between 1 and 2 arg(s), received {}",
                        args.len()
                    ));
                }
                guard.validate()
            }
            Self::Export { args, output, .. } => {
                max_args(args, 1)?;
                required_flag(output, "output")
            }
            Self::Delete { args, guard, .. } => {
                max_args(args, 1)?;
                guard.validate()
            }
        }
    }
}

impl PlansCmd {
    /// Go `plansValidationError` for the pre-RunE checks; called by the root
    /// before its persistent pre-run, as cobra validates args first.
    pub fn pre_validate(&self, stderr: &mut dyn Write) -> Result<()> {
        match self.command.validate() {
            Ok(()) => Ok(()),
            Err(msg) => Err(validation_error(stderr, msg, self.command.json())),
        }
    }

    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let svc = default_service();
        let context = ctx.context.clone();
        run_with(self.command, svc.as_ref(), ctx.io, &context)
    }
}

/// Go `runPlans` + the subcommand handlers, over an injected service.
fn run_with(
    cmd: PlansSubcommand,
    svc: &dyn Service,
    io: &mut Io<'_>,
    context: &Context,
) -> Result<()> {
    let json = cmd.json();
    if let Err(msg) = cmd.validate() {
        return Err(validation_error(io.stderr, msg, json));
    }
    // telemetry.TrackCommand / TrackCommandError are no-ops until telemetry
    // lands; the sanitized code is still computed (plans_telemetry_error).
    let _sub = cmd.name();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(handle(cmd, svc, io, context));
    let _tracked = plans_telemetry_error(result.as_ref().err());
    match result {
        Ok(()) => Ok(()),
        Err(failure) => {
            print_plans_error(io.stderr, &failure, json);
            Err(CliError::Reported {
                code: plans_exit_code(&failure),
                message: failure.to_string(),
            })
        }
    }
}

/// A plans command failure: a typed service error, a CLI-level input
/// mistake (Go `plansUsageError`), or an unclassified error.
#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(transparent)]
    Service(#[from] PlansError),
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Self::Other(e.to_string())
    }
}

impl From<serde_json::Error> for Failure {
    fn from(e: serde_json::Error) -> Self {
        Self::Other(e.to_string())
    }
}

fn plans_exit_code(f: &Failure) -> i32 {
    match f {
        Failure::Service(PlansError::Conflict { .. }) => PLANS_CONFLICT_EXIT_CODE,
        _ => 1,
    }
}

/// Go `plansValidationError`: without --json the error passes through for
/// plain rendering; with it, a single JSON error object is printed.
fn validation_error(stderr: &mut dyn Write, msg: String, json: bool) -> CliError {
    if !json {
        return CliError::Usage(msg);
    }
    let failure = Failure::Usage(msg);
    print_plans_error(stderr, &failure, true);
    CliError::Reported {
        code: plans_exit_code(&failure),
        message: failure.to_string(),
    }
}

/// Go `plansErrorBody`.
#[derive(Debug, Serialize, PartialEq, Eq)]
struct ErrorBody {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    scope: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_version: Option<i64>,
}

#[derive(Serialize)]
struct ErrorDocument {
    schema_version: &'static str,
    error: ErrorBody,
}

/// Go `plansErrorBodyFor`: classifies by type, never by error text.
fn error_body_for(f: &Failure) -> ErrorBody {
    let mut body = ErrorBody {
        code: ERR_CODE_UNKNOWN,
        message: f.to_string(),
        scope: String::new(),
        name: String::new(),
        op: String::new(),
        expected_version: None,
        current_version: None,
    };
    match f {
        Failure::Service(PlansError::Conflict {
            name,
            expected,
            current,
        }) => {
            // Conflicts only exist for shared plans, the only versioned scope.
            body.code = ERR_CODE_CONFLICT;
            body.scope = plans::SCOPE_SHARED.into();
            body.name = name.clone();
            body.expected_version = Some(*expected);
            body.current_version = Some(*current);
        }
        Failure::Service(PlansError::NotFound { scope, name }) => {
            body.code = ERR_CODE_NOT_FOUND;
            body.scope = scope.0.clone();
            body.name = name.clone();
        }
        Failure::Service(PlansError::Corrupt { scope, name, .. }) => {
            body.code = ERR_CODE_CORRUPT;
            body.scope = scope.0.clone();
            body.name = name.clone();
        }
        Failure::Service(PlansError::Storage { scope, op, .. }) => {
            body.code = ERR_CODE_STORAGE;
            body.scope = scope.0.clone();
            body.op = op.clone();
        }
        Failure::Service(PlansError::Validation(_)) | Failure::Usage(_) => {
            body.code = ERR_CODE_INVALID;
        }
        Failure::Other(_) => {}
    }
    body
}

/// Go `plansTelemetryError`: only the stable code is ever tracked, since
/// raw error text embeds plan names and filesystem paths.
fn plans_telemetry_error(f: Option<&Failure>) -> Option<&'static str> {
    f.map(|f| error_body_for(f).code)
}

fn print_plans_error(w: &mut dyn Write, f: &Failure, json: bool) {
    if json {
        let doc = ErrorDocument {
            schema_version: PLANS_SCHEMA_VERSION,
            error: error_body_for(f),
        };
        if let Ok(s) = serde_json::to_string(&doc) {
            let _ = writeln!(w, "{s}");
        }
        return;
    }
    let _ = writeln!(w, "Error: {f}");
}

/// Go `resolvePlanRef`.
fn resolve_plan_ref(name: &str) -> std::result::Result<Ref, Failure> {
    if name.is_empty() {
        return Err(Failure::Usage("a plan name is required".into()));
    }
    Ok(plans::shared_ref(name))
}

/// Go `readPlanContent`: a regular file (checked on the opened descriptor)
/// or stdin for "-", both bounded by the plan content cap.
fn read_plan_content(stdin: &mut dyn Read, path: &str) -> std::result::Result<String, Failure> {
    if path == "-" {
        return read_bounded_plan_content(stdin)
            .map_err(|e| Failure::Usage(format!("reading plan content from stdin: {e}")));
    }
    let usage = |e: &dyn std::fmt::Display| {
        Failure::Usage(format!("reading plan content from {path:?}: {e}"))
    };
    let mut f = open_content_file(path).map_err(|e| usage(&e))?;
    let info = f.metadata().map_err(|e| usage(&e))?;
    if info.is_dir() {
        return Err(Failure::Usage(format!(
            "plan content path {path:?} is a directory, not a file"
        )));
    }
    if !info.is_file() {
        return Err(Failure::Usage(format!(
            "plan content path {path:?} is not a regular file (e.g. a device or named pipe)"
        )));
    }
    if info.len() > MAX_PLAN_CONTENT_SIZE as u64 {
        return Err(Failure::Usage(format!(
            "reading plan content from {path:?}: content exceeds the maximum plan size ({MAX_PLAN_CONTENT_SIZE} bytes)"
        )));
    }
    read_bounded_plan_content(&mut f).map_err(|e| usage(&e))
}

/// Go `plan.OpenContentFile`: O_NONBLOCK so a FIFO without a writer cannot
/// hang the open; the descriptor is then rejected as non-regular.
fn open_content_file(path: &str) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    opts.open(std::path::Path::new(path))
}

/// Go `readBoundedPlanContent`: reads one byte past the cap to detect an
/// over-cap source without trusting a declared size.
fn read_bounded_plan_content(r: &mut dyn Read) -> std::result::Result<String, String> {
    let mut data = Vec::new();
    r.take(MAX_PLAN_CONTENT_SIZE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > MAX_PLAN_CONTENT_SIZE {
        return Err(format!(
            "content exceeds the maximum plan size ({MAX_PLAN_CONTENT_SIZE} bytes)"
        ));
    }
    String::from_utf8(data).map_err(|e| e.to_string())
}

fn format_plan_version(v: Option<i64>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

fn format_plan_time(t: Option<chrono::DateTime<chrono::Utc>>) -> String {
    t.map_or_else(
        || "-".into(),
        |t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    )
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}

/// Go `writePlansJSON`: two-space indent plus a trailing newline.
fn write_plans_json(w: &mut dyn Write, doc: &impl Serialize) -> std::result::Result<(), Failure> {
    writeln!(w, "{}", serde_json::to_string_pretty(doc)?)?;
    Ok(())
}

#[derive(Serialize)]
struct ListDocument<'a> {
    schema_version: &'static str,
    plans: &'a [Plan],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    warnings: &'a [String],
}

#[derive(Serialize)]
struct PlanDocument<'a> {
    schema_version: &'static str,
    plan: &'a Plan,
}

#[derive(Serialize)]
struct ExportDocument<'a> {
    schema_version: &'static str,
    export: &'a ExportResult,
}

#[derive(Serialize)]
struct RefBody<'a> {
    scope: &'a Scope,
    name: &'a str,
}

#[derive(Serialize)]
struct DeletedDocument<'a> {
    schema_version: &'static str,
    deleted: RefBody<'a>,
}

fn print_plan_mutation(
    w: &mut dyn Write,
    json: bool,
    p: &Plan,
    verb: &str,
) -> std::result::Result<(), Failure> {
    if json {
        return write_plans_json(
            w,
            &PlanDocument {
                schema_version: PLANS_SCHEMA_VERSION,
                plan: p,
            },
        );
    }
    writeln!(
        w,
        "{verb} {} plan {:?} (version {})",
        p.scope,
        p.name,
        format_plan_version(p.version)
    )?;
    Ok(())
}

/// Go `printPlanMetadata`.
fn print_plan_metadata(w: &mut dyn Write, p: &Plan) -> std::io::Result<()> {
    let mut details = Vec::with_capacity(4);
    if !p.title.is_empty() {
        details.push(format!("title: {}", p.title));
    }
    if !p.status.is_empty() {
        details.push(format!("status: {}", p.status));
    }
    details.push(format!("version: {}", format_plan_version(p.version)));
    if p.updated_at.is_some() {
        details.push(format!("updated: {}", format_plan_time(p.updated_at)));
    }
    writeln!(w, "{} plan {:?} ({})", p.scope, p.name, details.join(", "))
}

/// Go `printPlansTable`: tabwriter(minwidth 0, padding 3, ' ').
fn print_plans_table(w: &mut dyn Write, list: &[Plan]) -> std::io::Result<()> {
    if list.is_empty() {
        return writeln!(w, "No plans found.");
    }
    let mut rows: Vec<[String; 6]> =
        vec![["SCOPE", "NAME", "STATUS", "VERSION", "UPDATED", "TITLE"].map(String::from)];
    for p in list {
        rows.push([
            p.scope.to_string(),
            p.name.clone(),
            or_dash(&p.status).to_string(),
            format_plan_version(p.version),
            format_plan_time(p.updated_at),
            or_dash(&p.title).to_string(),
        ]);
    }
    let mut widths = [0usize; 5];
    for row in &rows {
        for (i, w) in widths.iter_mut().enumerate() {
            *w = (*w).max(row[i].chars().count());
        }
    }
    for row in &rows {
        let mut line = String::new();
        for (i, width) in widths.iter().enumerate() {
            line.push_str(&row[i]);
            let pad = width + 3 - row[i].chars().count();
            line.push_str(&" ".repeat(pad));
        }
        line.push_str(&row[5]);
        writeln!(w, "{line}")?;
    }
    Ok(())
}

async fn handle(
    cmd: PlansSubcommand,
    svc: &dyn Service,
    io: &mut Io<'_>,
    ctx: &Context,
) -> std::result::Result<(), Failure> {
    match cmd {
        PlansSubcommand::List { json, .. } => {
            let result = svc.list(ctx).await?;
            if json {
                return write_plans_json(
                    io.stdout,
                    &ListDocument {
                        schema_version: PLANS_SCHEMA_VERSION,
                        plans: &result.plans,
                        warnings: &result.warnings,
                    },
                );
            }
            print_plans_table(io.stdout, &result.plans)?;
            for warning in &result.warnings {
                writeln!(io.stderr, "Warning: {warning}")?;
            }
            Ok(())
        }
        PlansSubcommand::Get { args, json } => {
            let r = resolve_plan_ref(first_arg(&args))?;
            let p = svc.get(ctx, &r).await?;
            if json {
                return write_plans_json(
                    io.stdout,
                    &PlanDocument {
                        schema_version: PLANS_SCHEMA_VERSION,
                        plan: &p,
                    },
                );
            }
            print_plan_metadata(io.stderr, &p)?;
            write!(io.stdout, "{}", p.content)?;
            if !p.content.ends_with('\n') {
                writeln!(io.stdout)?;
            }
            Ok(())
        }
        PlansSubcommand::Create {
            args,
            file,
            meta,
            json,
        } => {
            let content = read_plan_content(io.stdin, file.as_deref().unwrap_or_default())?;
            let p = svc
                .create(
                    ctx,
                    CreateRequest {
                        r#ref: plans::shared_ref(first_arg(&args)),
                        content,
                        title: meta.title.unwrap_or_default(),
                        author: meta.author.unwrap_or_default(),
                        status: meta.status.unwrap_or_default(),
                    },
                )
                .await?;
            print_plan_mutation(io.stdout, json, &p, "Created")
        }
        PlansSubcommand::Update {
            args,
            file,
            meta,
            guard,
            json,
        } => {
            let r = resolve_plan_ref(first_arg(&args))?;
            let expected = guard.expected()?;
            let content = read_plan_content(io.stdin, file.as_deref().unwrap_or_default())?;
            let p = svc
                .update(
                    ctx,
                    UpdateRequest {
                        r#ref: r,
                        content,
                        title: meta.title,
                        author: meta.author,
                        status: meta.status,
                        expected_version: expected,
                    },
                )
                .await?;
            print_plan_mutation(io.stdout, json, &p, "Updated")
        }
        PlansSubcommand::Status { args, guard, json } => {
            let [name, status] = args.as_slice() else {
                return Err(Failure::Usage(
                    "status takes a name and a status: plans status <name> <status>".into(),
                ));
            };
            let r = resolve_plan_ref(name)?;
            let expected = guard.expected()?;
            let p = svc
                .set_status(
                    ctx,
                    SetStatusRequest {
                        r#ref: r,
                        status: status.clone(),
                        expected_version: expected,
                    },
                )
                .await?;
            if json {
                return write_plans_json(
                    io.stdout,
                    &PlanDocument {
                        schema_version: PLANS_SCHEMA_VERSION,
                        plan: &p,
                    },
                );
            }
            writeln!(
                io.stdout,
                "Set status of {} plan {:?} to {:?} (version {})",
                p.scope,
                p.name,
                p.status,
                format_plan_version(p.version)
            )?;
            Ok(())
        }
        PlansSubcommand::Export {
            args,
            output,
            force,
            json,
        } => {
            let r = resolve_plan_ref(first_arg(&args))?;
            let result = svc
                .export(
                    ctx,
                    ExportRequest {
                        r#ref: r,
                        path: output.unwrap_or_default(),
                        force,
                    },
                )
                .await?;
            if json {
                return write_plans_json(
                    io.stdout,
                    &ExportDocument {
                        schema_version: PLANS_SCHEMA_VERSION,
                        export: &result,
                    },
                );
            }
            writeln!(
                io.stdout,
                "Exported {} plan {:?} (version {}) to {} ({} bytes)",
                result.scope,
                result.name,
                format_plan_version(result.version),
                result.path,
                result.bytes_written
            )?;
            Ok(())
        }
        PlansSubcommand::Delete { args, guard, json } => {
            let r = resolve_plan_ref(first_arg(&args))?;
            let expected = guard.expected()?;
            svc.delete(
                ctx,
                DeleteRequest {
                    r#ref: r.clone(),
                    expected_version: expected,
                },
            )
            .await?;
            if json {
                return write_plans_json(
                    io.stdout,
                    &DeletedDocument {
                        schema_version: PLANS_SCHEMA_VERSION,
                        deleted: RefBody {
                            scope: &r.scope,
                            name: &r.name,
                        },
                    },
                );
            }
            writeln!(io.stdout, "Deleted {} plan {:?}", r.scope, r.name)?;
            Ok(())
        }
    }
}

/// True when `args` (root args, program name excluded) invoke `plans`: the
/// first positional after the root's persistent flags.
pub fn is_plans_invocation(args: &[String]) -> bool {
    const VALUE_FLAGS: [&str; 4] = ["--log-file", "--cache-dir", "--config-dir", "--data-dir"];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if VALUE_FLAGS.contains(&a.as_str()) {
            it.next();
            continue;
        }
        if a.starts_with('-') {
            continue;
        }
        return a == "plans";
    }
    false
}

fn context_str(e: &clap::Error, kind: ContextKind) -> Option<String> {
    match e.get(kind)? {
        ContextValue::String(s) => Some(s.clone()),
        ContextValue::Strings(v) => v.first().cloned(),
        _ => None,
    }
}

/// Go `plansJSONRequested` during a flag-parse failure: pflag stops at the
/// first bad flag, so --json only counts when it precedes it.
fn json_before(args: &[String], offender: &str) -> bool {
    let end = args
        .iter()
        .position(|a| a == offender || a.starts_with(&format!("{offender}=")))
        .unwrap_or(args.len());
    args[..end].iter().any(|a| a == "--json")
}

/// Go `plans` `SetFlagErrorFunc(plansValidationError)`: re-renders a clap
/// parse failure inside the plans tree in pflag's words, through the JSON
/// contract when --json was parsed. `None` for help/version displays and
/// errors outside a subcommand's flags, which keep the default rendering.
pub fn parse_error(e: &clap::Error, args: &[String], stderr: &mut dyn Write) -> Option<CliError> {
    let arg = context_str(e, ContextKind::InvalidArg)?;
    let flag = arg.split([' ', '=']).next().unwrap_or_default().to_string();
    let msg = match e.kind() {
        ErrorKind::UnknownArgument if flag.starts_with("--") => format!("unknown flag: {flag}"),
        ErrorKind::UnknownArgument if flag.starts_with('-') => {
            let c = flag
                .trim_start_matches('-')
                .chars()
                .next()
                .unwrap_or_default();
            format!("unknown shorthand flag: '{c}' in {flag}")
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            let value = context_str(e, ContextKind::InvalidValue).unwrap_or_default();
            if value.is_empty() {
                format!("flag needs an argument: {flag}")
            } else {
                format!(
                    "invalid argument {value:?} for {flag:?} flag: strconv.ParseInt: parsing {value:?}: invalid syntax"
                )
            }
        }
        _ => return None,
    };
    Some(validation_error(stderr, msg, json_before(args, &flag)))
}

#[cfg(test)]
#[path = "plans_tests.rs"]
mod tests;
