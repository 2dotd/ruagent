//! Port of `cmd/root/plans_test.go` and `plans_unix_test.go`.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use clap::FromArgMatches;
use ruagent_core::{Context, Error as CoreError};
use ruagent_runtime::plans::{self, CreateRequest, Plan, PlansError, Service, UpdateRequest};
use ruagent_tools::builtin::plan::{
    self as plan, FilesystemStorage, Storage, Summary, UpsertRequest, MAX_PLAN_CONTENT_SIZE,
};
use serde::Deserialize;
use tempfile::TempDir;

use super::*;
use crate::cmd::root::{build_command, Io, Stdin};

struct TestStdin<R: Read + Send>(R);

impl<R: Read + Send> Read for TestStdin<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl<R: Read + Send> Stdin for TestStdin<R> {}

/// Go `stdinMustNotBeRead`.
struct MustNotRead(Arc<AtomicBool>);

impl Read for MustNotRead {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        self.0.store(true, Ordering::SeqCst);
        Ok(0)
    }
}

/// Go `newPlansTestService`: hermetic, over a temp directory.
fn new_service() -> (Arc<dyn Service>, TempDir) {
    let dir = TempDir::new().unwrap();
    let svc = plans::new_service(Arc::new(FilesystemStorage::new(dir.path())));
    (svc, dir)
}

struct Outcome {
    stdout: String,
    stderr: String,
    err: Option<CliError>,
}

impl Outcome {
    fn ok(&self) {
        assert!(
            self.err.is_none(),
            "unexpected error: {:?}; stderr: {}",
            self.err,
            self.stderr
        );
    }

    fn err_string(&self) -> String {
        self.err.as_ref().expect("expected an error").to_string()
    }

    /// Go `requirePlansStatusCode`.
    fn status(&self, want: i32) {
        let err = self.err.as_ref().expect("expected an error");
        assert_eq!(err.exit_code(), want, "err: {err:?}");
    }
}

/// Go `executePlansIn`: the plans tree with an injected service.
fn execute_in(svc: &dyn Service, stdin: &mut (dyn Stdin + Send), args: &[&str]) -> Outcome {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let err = {
        let mut io = Io {
            stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
        };
        match build_command().try_get_matches_from(["ruagent", "plans"].iter().chain(args)) {
            Err(e) => Some(
                parse_error(&e, &argv, io.stderr).unwrap_or_else(|| CliError::usage(e.to_string())),
            ),
            Ok(m) => {
                let cmd =
                    PlansCmd::from_arg_matches(m.subcommand_matches("plans").unwrap()).unwrap();
                run_with(cmd.command, svc, &mut io, &Context::background()).err()
            }
        }
    };
    Outcome {
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
        err,
    }
}

fn execute_stdin(svc: &dyn Service, stdin: &str, args: &[&str]) -> Outcome {
    execute_in(
        svc,
        &mut TestStdin(Cursor::new(stdin.as_bytes().to_vec())),
        args,
    )
}

/// Go `executePlans`.
fn execute(svc: &dyn Service, args: &[&str]) -> Outcome {
    execute_stdin(svc, "", args)
}

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn create_req(name: &str, content: &str) -> CreateRequest {
    CreateRequest {
        r#ref: plans::shared_ref(name),
        content: content.into(),
        title: String::new(),
        author: String::new(),
        status: String::new(),
    }
}

/// Go `mustCreatePlan`.
fn must_create(svc: &dyn Service, req: CreateRequest) -> Plan {
    block(svc.create(&Context::background(), req)).unwrap()
}

/// Go `mustGetPlan`.
fn must_get(svc: &dyn Service, name: &str) -> Plan {
    block(svc.get(&Context::background(), &plans::shared_ref(name))).unwrap()
}

fn get(svc: &dyn Service, name: &str) -> plans::Result<Plan> {
    block(svc.get(&Context::background(), &plans::shared_ref(name)))
}

fn update_v1(svc: &dyn Service, name: &str, content: &str) {
    block(svc.update(
        &Context::background(),
        UpdateRequest {
            r#ref: plans::shared_ref(name),
            content: content.into(),
            title: None,
            author: None,
            status: None,
            expected_version: Some(1),
        },
    ))
    .unwrap();
}

/// Go `writePlanContentFile`.
fn content_file(dir: &TempDir, content: &str) -> String {
    let path = dir.path().join(format!("content-{}.md", rand_suffix()));
    std::fs::write(&path, content).unwrap();
    path.to_string_lossy().into_owned()
}

fn rand_suffix() -> u64 {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::SeqCst)
}

#[derive(Deserialize, Debug, Default)]
struct TestError {
    code: String,
    message: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    op: String,
    expected_version: Option<i64>,
    current_version: Option<i64>,
}

/// Go `decodePlansError`: stderr is exactly one JSON object.
fn decode_error(stderr: &str) -> TestError {
    assert_eq!(
        stderr.matches('\n').count(),
        1,
        "stderr must be a single JSON line: {stderr:?}"
    );
    #[derive(Deserialize)]
    struct Doc {
        schema_version: String,
        error: TestError,
    }
    let doc: Doc = serde_json::from_str(stderr)
        .unwrap_or_else(|e| panic!("stderr must be JSON: {stderr:?}: {e}"));
    assert_eq!(doc.schema_version, "1");
    assert!(!doc.error.code.is_empty());
    assert!(!doc.error.message.is_empty());
    doc.error
}

#[derive(Deserialize)]
struct ListDoc {
    schema_version: String,
    plans: Vec<Plan>,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Deserialize)]
struct PlanDoc {
    schema_version: String,
    plan: Plan,
}

fn plant(dir: &Path, file: &str, content: &[u8]) -> PathBuf {
    let p = dir.join(file);
    std::fs::write(&p, content).unwrap();
    p
}

// --- Registration ---

#[test]
fn plans_command_registered_on_root() {
    let cmd = build_command();
    let plans = cmd.find_subcommand("plans").expect("plans registered");
    let subs: Vec<&str> = plans.get_subcommands().map(|c| c.get_name()).collect();
    for want in [
        "list", "get", "create", "update", "status", "export", "delete",
    ] {
        assert!(subs.contains(&want), "missing {want}: {subs:?}");
    }
}

// --- List ---

#[test]
fn plans_list_empty_json() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["list", "--json"]);
    out.ok();
    assert!(out.stderr.is_empty());
    let doc: ListDoc = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc.schema_version, "1");
    assert!(doc.plans.is_empty());
    assert!(doc.warnings.is_empty());
    assert!(out.stdout.contains(r#""plans": []"#), "{}", out.stdout);
}

#[test]
fn plans_list_human_shows_metadata_and_sends_warnings_to_stderr() {
    let (svc, dir) = new_service();
    let mut req = create_req("alpha", "body");
    req.title = "Alpha plan".into();
    req.status = "draft".into();
    must_create(svc.as_ref(), req);
    plant(dir.path(), "bad.json", b"{nope");

    let out = execute(svc.as_ref(), &["list"]);
    out.ok();
    let header = regex::Regex::new(r"SCOPE\s+NAME\s+STATUS\s+VERSION\s+UPDATED\s+TITLE").unwrap();
    let row = regex::Regex::new(r"shared\s+alpha\s+draft\s+1\s+\S+\s+Alpha plan").unwrap();
    assert!(header.is_match(&out.stdout), "{}", out.stdout);
    assert!(row.is_match(&out.stdout), "{}", out.stdout);
    assert!(
        !out.stdout.contains("\x1b["),
        "human output must be ANSI-free"
    );
    assert!(out.stderr.contains("Warning:"));
    assert!(out.stderr.contains("bad"));
    assert!(!out.stdout.contains("Warning"));
}

#[test]
fn plans_list_json_metadata_and_warnings() {
    let (svc, dir) = new_service();
    let mut req = create_req("alpha", "body");
    req.title = "Alpha plan".into();
    req.author = "alice".into();
    req.status = "draft".into();
    must_create(svc.as_ref(), req);
    plant(dir.path(), "bad.json", b"{nope");

    let out = execute(svc.as_ref(), &["list", "--json"]);
    out.ok();
    assert!(
        out.stderr.is_empty(),
        "JSON mode must not write warnings to stderr"
    );
    let doc: ListDoc = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc.plans.len(), 1);
    let shared = &doc.plans[0];
    assert_eq!(shared.scope.0, plans::SCOPE_SHARED);
    assert_eq!(shared.name, "alpha");
    assert_eq!(shared.title, "Alpha plan");
    assert_eq!(shared.author, "alice");
    assert_eq!(shared.status, "draft");
    assert_eq!(shared.version, Some(1));
    assert!(shared.content.is_empty(), "list is metadata only");
    assert_eq!(doc.warnings.len(), 1);
    assert!(doc.warnings[0].contains("bad"));
}

// --- Get ---

#[test]
fn plans_get_shared_human() {
    let (svc, _d) = new_service();
    let mut req = create_req("release", "# release\n\nstep 1\n");
    req.title = "Release".into();
    req.status = "draft".into();
    must_create(svc.as_ref(), req);

    let out = execute(svc.as_ref(), &["get", "release"]);
    out.ok();
    assert_eq!(out.stdout, "# release\n\nstep 1\n");
    assert!(
        out.stderr.contains(r#"shared plan "release""#),
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("title: Release"));
    assert!(out.stderr.contains("status: draft"));
    assert!(out.stderr.contains("version: 1"));
}

#[test]
fn plans_get_shared_json() {
    let (svc, _d) = new_service();
    let mut req = create_req("release", "the body");
    req.title = "Release".into();
    req.author = "alice".into();
    req.status = "draft".into();
    must_create(svc.as_ref(), req);

    let out = execute(svc.as_ref(), &["get", "release", "--json"]);
    out.ok();
    assert!(
        out.stderr.is_empty(),
        "JSON mode keeps metadata in the document, not on stderr"
    );
    let doc: PlanDoc = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc.schema_version, "1");
    assert_eq!(doc.plan.scope.0, "shared");
    assert_eq!(doc.plan.name, "release");
    assert_eq!(doc.plan.content, "the body");
    assert_eq!(doc.plan.title, "Release");
    assert_eq!(doc.plan.author, "alice");
    assert_eq!(doc.plan.status, "draft");
    assert_eq!(doc.plan.version, Some(1));
    assert!(doc.plan.updated_at.is_some());
    assert!(out.stdout.contains(r#""updated_at""#));
    assert!(!out.stdout.contains(r#""updatedAt""#));
}

#[test]
fn plans_get_requires_name() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["get", "--json"]);
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("a plan name is required"));
}

#[test]
fn plans_get_not_found_json() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["get", "missing", "--json"]);
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "not_found");
    assert_eq!(body.scope, "shared");
    assert_eq!(body.name, "missing");
}

#[test]
fn plans_get_not_found_human() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["get", "missing"]);
    out.status(1);
    assert!(out.stdout.is_empty());
    assert!(
        out.stderr.contains(r#"shared plan "missing" not found"#),
        "{}",
        out.stderr
    );
    assert_eq!(out.stderr.matches("not found").count(), 1);
    assert!(
        out.err.as_ref().unwrap().is_reported(),
        "main must not render it again"
    );
}

#[test]
fn plans_get_invalid_name() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["get", "UPPER", "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(
        body.message.contains("invalid plan name"),
        "{}",
        body.message
    );
}

#[test]
fn plans_get_corrupt() {
    let (svc, dir) = new_service();
    plant(dir.path(), "broken.json", b"{not json");
    let out = execute(svc.as_ref(), &["get", "broken", "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(
        body.code, "corrupt",
        "a corrupt plan must never read as missing"
    );
    assert_eq!(body.scope, "shared");
    assert_eq!(body.name, "broken");
}

// --- Create ---

#[test]
fn plans_create_from_file() {
    let (svc, dir) = new_service();
    let file = content_file(&dir, "plan body");
    let out = execute(
        svc.as_ref(),
        &[
            "create", "release", "--file", &file, "--title", "Release", "--author", "alice",
            "--status", "draft",
        ],
    );
    out.ok();
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout, "Created shared plan \"release\" (version 1)\n");
    let p = must_get(svc.as_ref(), "release");
    assert_eq!(p.content, "plan body");
    assert_eq!(p.title, "Release");
    assert_eq!(p.author, "alice");
    assert_eq!(p.status, "draft");
}

#[test]
fn plans_create_from_stdin() {
    let (svc, _d) = new_service();
    let out = execute_stdin(
        svc.as_ref(),
        "piped body",
        &["create", "p", "--file", "-", "--json"],
    );
    out.ok();
    let doc: PlanDoc = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc.schema_version, "1");
    assert_eq!(doc.plan.content, "piped body");
    assert_eq!(doc.plan.version, Some(1));
}

#[test]
fn plans_create_stdin_at_size_limit() {
    let (svc, _d) = new_service();
    let content = "a".repeat(MAX_PLAN_CONTENT_SIZE);
    let out = execute_stdin(
        svc.as_ref(),
        &content,
        &["create", "p", "--file", "-", "--json"],
    );
    out.ok();
    let doc: PlanDoc = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc.plan.version, Some(1));
    assert_eq!(
        must_get(svc.as_ref(), "p").content.len(),
        MAX_PLAN_CONTENT_SIZE
    );
}

#[test]
fn plans_create_file_at_size_limit() {
    let (svc, dir) = new_service();
    let file = content_file(&dir, &"b".repeat(MAX_PLAN_CONTENT_SIZE));
    execute(svc.as_ref(), &["create", "p", "--file", &file]).ok();
    assert_eq!(
        must_get(svc.as_ref(), "p").content.len(),
        MAX_PLAN_CONTENT_SIZE
    );
}

#[test]
fn plans_create_stdin_over_size_limit() {
    let (svc, _d) = new_service();
    let content = "a".repeat(MAX_PLAN_CONTENT_SIZE + 1);
    let out = execute_stdin(
        svc.as_ref(),
        &content,
        &["create", "p", "--file", "-", "--json"],
    );
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("stdin"));
    assert!(body.message.contains("exceeds the maximum plan size"));
    assert!(
        get(svc.as_ref(), "p").is_err(),
        "the refused create must not store a plan"
    );
}

#[test]
fn plans_create_empty_stdin() {
    let (svc, _d) = new_service();
    let out = execute_stdin(svc.as_ref(), "", &["create", "p", "--file", "-", "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("content must not be empty"));
}

#[test]
fn plans_create_oversized_file() {
    let (svc, dir) = new_service();
    let big = plant(dir.path(), "big.md", &vec![0u8; MAX_PLAN_CONTENT_SIZE + 1]);
    let out = execute(
        svc.as_ref(),
        &["create", "p", "--file", big.to_str().unwrap(), "--json"],
    );
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("exceeds the maximum plan size"));
}

#[test]
fn plans_create_directory_as_file() {
    let (svc, _d) = new_service();
    let other = TempDir::new().unwrap();
    let out = execute(
        svc.as_ref(),
        &[
            "create",
            "p",
            "--file",
            other.path().to_str().unwrap(),
            "--json",
        ],
    );
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(
        body.message.contains("is a directory, not a file"),
        "{}",
        body.message
    );
}

#[test]
fn plans_create_requires_file_without_prompting() {
    let (svc, _d) = new_service();
    let read = Arc::new(AtomicBool::new(false));
    let out = execute_in(
        svc.as_ref(),
        &mut TestStdin(MustNotRead(read.clone())),
        &["create", "p"],
    );
    assert!(
        out.err_string().contains(r#""file" not set"#),
        "{}",
        out.err_string()
    );
    assert!(
        !read.load(Ordering::SeqCst),
        "stdin must not be read when --file is not given"
    );
}

#[test]
fn plans_create_existing_name_conflicts() {
    let (svc, dir) = new_service();
    must_create(svc.as_ref(), create_req("p", "original"));
    let file = content_file(&dir, "clobber");
    let out = execute(svc.as_ref(), &["create", "p", "--file", &file, "--json"]);
    out.status(PLANS_CONFLICT_EXIT_CODE);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "conflict");
    assert_eq!(body.name, "p");
    assert_eq!(body.current_version, Some(1));
    assert!(body.message.contains("already exists"));
    assert!(body.message.contains("update"));
    assert!(!body.message.contains("force"));
    assert_eq!(
        must_get(svc.as_ref(), "p").content,
        "original",
        "a conflicting create must not overwrite"
    );
}

#[test]
fn plans_create_existing_name_conflict_human() {
    let (svc, dir) = new_service();
    must_create(svc.as_ref(), create_req("p", "original"));
    let file = content_file(&dir, "clobber");
    let out = execute(svc.as_ref(), &["create", "p", "--file", &file]);
    out.status(PLANS_CONFLICT_EXIT_CODE);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("already exists"));
    assert!(out.stderr.contains("update"));
    assert!(
        !out.stderr.contains("force"),
        "create has no --force; the human message must not suggest one"
    );
}

#[test]
fn plans_create_existing_revision_zero_file_conflicts() {
    let (svc, dir) = new_service();
    let original = r#"{"name":"planted","content":"precious content"}"#;
    let planted = plant(dir.path(), "planted.json", original.as_bytes());
    let other = TempDir::new().unwrap();
    let file = content_file(&other, "clobber");

    let out = execute(
        svc.as_ref(),
        &["create", "planted", "--file", &file, "--json"],
    );
    out.status(PLANS_CONFLICT_EXIT_CODE);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "conflict");
    assert_eq!(body.name, "planted");
    assert_eq!(body.expected_version, Some(0));
    assert_eq!(body.current_version, Some(0));
    assert!(body.message.contains("already exists"));
    assert_eq!(
        std::fs::read_to_string(&planted).unwrap(),
        original,
        "the refused create must leave the existing file byte-identical"
    );

    let out = execute(
        svc.as_ref(),
        &["create", "fresh", "--file", &file, "--json"],
    );
    out.ok();
    assert!(out.stdout.contains(r#""version": 1"#), "{}", out.stdout);
}

#[test]
fn plans_create_validation() {
    let (svc, _d) = new_service();
    let files = TempDir::new().unwrap();

    let empty = content_file(&files, "");
    let out = execute(svc.as_ref(), &["create", "p", "--file", &empty, "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("content must not be empty"));

    let missing = files.path().join("missing.md");
    let out = execute(
        svc.as_ref(),
        &["create", "p", "--file", missing.to_str().unwrap(), "--json"],
    );
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("reading plan content"));

    let file = content_file(&files, "x");
    let out = execute(
        svc.as_ref(),
        &["create", "../escape", "--file", &file, "--json"],
    );
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(
        body.message.contains("invalid plan name"),
        "{}",
        body.message
    );
}

// --- Update ---

#[test]
fn plans_update_success() {
    let (svc, _d) = new_service();
    let mut req = create_req("p", "v1");
    req.title = "Original".into();
    req.status = "draft".into();
    must_create(svc.as_ref(), req);
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "v2");

    let out = execute(
        svc.as_ref(),
        &[
            "update",
            "p",
            "--file",
            &file,
            "--expected-version",
            "1",
            "--author",
            "bob",
        ],
    );
    out.ok();
    assert_eq!(out.stdout, "Updated shared plan \"p\" (version 2)\n");
    let p = must_get(svc.as_ref(), "p");
    assert_eq!(p.content, "v2");
    assert_eq!(
        p.title, "Original",
        "omitted metadata flags preserve the previous value"
    );
    assert_eq!(p.author, "bob");
    assert_eq!(p.status, "draft");

    let out = execute(
        svc.as_ref(),
        &[
            "update",
            "p",
            "--file",
            &file,
            "--expected-version",
            "2",
            "--title",
            "",
        ],
    );
    out.ok();
    assert!(out.stdout.contains("version 3"));
    assert!(must_get(svc.as_ref(), "p").title.is_empty());
}

#[test]
fn plans_update_stale_conflict() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "v1"));
    update_v1(svc.as_ref(), "p", "v2");
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "stale write");

    let out = execute(
        svc.as_ref(),
        &[
            "update",
            "p",
            "--file",
            &file,
            "--expected-version",
            "1",
            "--json",
        ],
    );
    out.status(PLANS_CONFLICT_EXIT_CODE);
    assert!(
        out.stdout.is_empty(),
        "JSON mode must keep stdout free of prose"
    );
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "conflict");
    assert_eq!(body.scope, "shared");
    assert_eq!(body.name, "p");
    assert_eq!(body.expected_version, Some(1));
    assert_eq!(body.current_version, Some(2));
    assert_eq!(
        must_get(svc.as_ref(), "p").content,
        "v2",
        "the losing write must not touch the plan"
    );
}

#[test]
fn plans_update_force() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "v1"));
    update_v1(svc.as_ref(), "p", "v2");
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "forced");
    let out = execute(svc.as_ref(), &["update", "p", "--file", &file, "--force"]);
    out.ok();
    assert!(out.stdout.contains("version 3"));
    assert_eq!(must_get(svc.as_ref(), "p").content, "forced");
}

#[test]
fn plans_update_requires_guard() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "v1"));
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "v2");
    let out = execute(svc.as_ref(), &["update", "p", "--file", &file]);
    assert!(out
        .err_string()
        .contains("at least one of the flags in the group [expected-version force] is required"));
    assert_eq!(must_get(svc.as_ref(), "p").content, "v1");
}

#[test]
fn plans_update_not_found() {
    let (svc, _d) = new_service();
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "x");
    let out = execute(
        svc.as_ref(),
        &["update", "ghost", "--file", &file, "--force", "--json"],
    );
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "not_found");
    assert_eq!(body.name, "ghost");
}

#[test]
fn plans_mutations_expected_version_must_be_positive() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "v1"));
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "v2");
    for args in [
        vec!["update", "p", "--file", &file, "--expected-version", "0"],
        vec!["status", "p", "done", "--expected-version", "-1"],
        vec!["delete", "p", "--expected-version", "0"],
    ] {
        let mut args = args;
        args.push("--json");
        let out = execute(svc.as_ref(), &args);
        out.status(1);
        let body = decode_error(&out.stderr);
        assert_eq!(body.code, "invalid_argument", "args {args:?}");
        assert!(
            body.message
                .contains("--expected-version must be at least 1"),
            "args {args:?}"
        );
    }
}

// --- Status ---

#[test]
fn plans_status_success() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "body"));
    let out = execute(
        svc.as_ref(),
        &["status", "p", "in-progress", "--expected-version", "1"],
    );
    out.ok();
    assert_eq!(
        out.stdout,
        "Set status of shared plan \"p\" to \"in-progress\" (version 2)\n"
    );
    let p = must_get(svc.as_ref(), "p");
    assert_eq!(p.status, "in-progress");
    assert_eq!(
        p.content, "body",
        "setting the status must preserve the body"
    );
}

#[test]
fn plans_status_stale_conflict() {
    let (svc, _d) = new_service();
    let mut req = create_req("p", "body");
    req.status = "draft".into();
    must_create(svc.as_ref(), req);
    update_v1(svc.as_ref(), "p", "v2");
    let out = execute(
        svc.as_ref(),
        &["status", "p", "done", "--expected-version", "1", "--json"],
    );
    out.status(PLANS_CONFLICT_EXIT_CODE);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "conflict");
    assert_eq!(body.current_version, Some(2));
    assert_eq!(
        must_get(svc.as_ref(), "p").status,
        "draft",
        "the losing status write must not touch the plan"
    );
}

#[test]
fn plans_status_validation() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "body"));

    let out = execute(svc.as_ref(), &["status", "p", "", "--force", "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("status must not be empty"));

    let out = execute(svc.as_ref(), &["status", "p", "--force", "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("plans status <name> <status>"));
}

#[test]
fn plans_metadata_large_labels_accepted() {
    let (svc, _d) = new_service();
    let big_title = "t".repeat(5 << 10);
    let big_author = "a".repeat(5 << 10);
    let big_status = "s".repeat(5 << 10);
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "body");
    execute(
        svc.as_ref(),
        &[
            "create",
            "p",
            "--file",
            &file,
            "--title",
            &big_title,
            "--author",
            &big_author,
            "--status",
            &big_status,
        ],
    )
    .ok();

    let bigger_status = "z".repeat(6 << 10);
    execute(
        svc.as_ref(),
        &["status", "p", &bigger_status, "--expected-version", "1"],
    )
    .ok();

    let new_file = content_file(&files, "new body");
    execute(
        svc.as_ref(),
        &[
            "update",
            "p",
            "--file",
            &new_file,
            "--expected-version",
            "2",
        ],
    )
    .ok();

    let p = must_get(svc.as_ref(), "p");
    assert_eq!(p.title, big_title);
    assert_eq!(p.author, big_author);
    assert_eq!(p.status, bigger_status);
    assert_eq!(p.content, "new body");
}

// --- Export ---

#[test]
fn plans_export_shared() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("release", "the body"));
    let out_dir = TempDir::new().unwrap();
    let dest = out_dir.path().join("nested").join("plan.md");
    let dest_s = dest.to_str().unwrap();
    let out = execute(svc.as_ref(), &["export", "release", "--output", dest_s]);
    out.ok();
    assert!(out.stderr.is_empty());
    assert_eq!(
        out.stdout,
        format!("Exported shared plan \"release\" (version 1) to {dest_s} (8 bytes)\n")
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "the body");
}

#[test]
fn plans_export_json() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("release", "the body"));
    let out_dir = TempDir::new().unwrap();
    let dest = out_dir.path().join("plan.md");
    let dest_s = dest.to_str().unwrap();
    let out = execute(
        svc.as_ref(),
        &["export", "release", "--output", dest_s, "--json"],
    );
    out.ok();
    #[derive(Deserialize)]
    struct Doc {
        schema_version: String,
        export: plans::ExportResult,
    }
    let doc: Doc = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc.schema_version, "1");
    assert_eq!(doc.export.scope.0, "shared");
    assert_eq!(doc.export.name, "release");
    assert_eq!(doc.export.path, dest_s);
    assert_eq!(doc.export.version, Some(1));
    assert_eq!(doc.export.bytes_written, "the body".len());
    assert!(out.stdout.contains(r#""bytes_written""#));
    assert!(!out.stdout.contains(r#""bytesWritten""#));
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "the body");
}

#[test]
fn plans_export_not_found() {
    let (svc, _d) = new_service();
    let out_dir = TempDir::new().unwrap();
    let dest = out_dir.path().join("plan.md");
    let out = execute(
        svc.as_ref(),
        &[
            "export",
            "ghost",
            "--output",
            dest.to_str().unwrap(),
            "--json",
        ],
    );
    out.status(1);
    assert_eq!(decode_error(&out.stderr).code, "not_found");
    assert!(!dest.exists());
}

#[test]
fn plans_export_requires_output() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "body"));
    let out = execute(svc.as_ref(), &["export", "p"]);
    assert!(
        out.err_string().contains(r#""output" not set"#),
        "{}",
        out.err_string()
    );
}

#[test]
fn plans_export_refuses_existing_destination() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("release", "new body"));
    let out_dir = TempDir::new().unwrap();
    let dest = plant(out_dir.path(), "plan.md", b"precious");
    let out = execute(
        svc.as_ref(),
        &[
            "export",
            "release",
            "--output",
            dest.to_str().unwrap(),
            "--json",
        ],
    );
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("already exists"));
    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        "precious",
        "a refused export must preserve the destination"
    );
}

#[test]
fn plans_export_force_replaces_existing_file() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("release", "new body"));
    let out_dir = TempDir::new().unwrap();
    let dest = plant(out_dir.path(), "plan.md", b"old");
    let out = execute(
        svc.as_ref(),
        &[
            "export",
            "release",
            "--output",
            dest.to_str().unwrap(),
            "--force",
        ],
    );
    out.ok();
    assert!(out.stderr.is_empty());
    assert!(out.stdout.contains("Exported shared plan \"release\""));
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new body");
}

// --- Delete ---

#[test]
fn plans_delete_with_expected_version() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "body"));
    let out = execute(svc.as_ref(), &["delete", "p", "--expected-version", "1"]);
    out.ok();
    assert_eq!(out.stdout, "Deleted shared plan \"p\"\n");
    match get(svc.as_ref(), "p") {
        Err(PlansError::NotFound { name, .. }) => assert_eq!(name, "p"),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn plans_delete_json() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "body"));
    let out = execute(svc.as_ref(), &["delete", "p", "--force", "--json"]);
    out.ok();
    let doc: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc["schema_version"], "1");
    assert_eq!(doc["deleted"]["scope"], "shared");
    assert_eq!(doc["deleted"]["name"], "p");
}

#[test]
fn plans_delete_stale_conflict_preserves_plan() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "v1"));
    update_v1(svc.as_ref(), "p", "v2");
    let out = execute(
        svc.as_ref(),
        &["delete", "p", "--expected-version", "1", "--json"],
    );
    out.status(PLANS_CONFLICT_EXIT_CODE);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "conflict");
    assert_eq!(body.current_version, Some(2));
    assert_eq!(must_get(svc.as_ref(), "p").content, "v2");
}

#[test]
fn plans_delete_safety_requires_guard_or_force() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "body"));
    let out = execute(svc.as_ref(), &["delete", "p"]);
    assert!(out
        .err_string()
        .contains("at least one of the flags in the group [expected-version force] is required"));
    let out = execute(
        svc.as_ref(),
        &["delete", "p", "--expected-version", "1", "--force"],
    );
    assert!(
        out.err_string().contains("none of the others can be"),
        "{}",
        out.err_string()
    );
    assert!(
        get(svc.as_ref(), "p").is_ok(),
        "the refused deletes must not remove the plan"
    );
}

#[test]
fn plans_delete_not_found() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["delete", "ghost", "--force", "--json"]);
    out.status(1);
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "not_found");
    assert_eq!(body.name, "ghost");
}

// --- Validation errors in JSON mode ---

#[test]
fn plans_validation_json_contract() {
    let (svc, _d) = new_service();
    let files = TempDir::new().unwrap();
    let file = content_file(&files, "body");
    let cases: [(&str, Vec<&str>, &str); 8] = [
        (
            "missing required --file",
            vec!["create", "p", "--json"],
            r#""file" not set"#,
        ),
        (
            "missing required --output",
            vec!["export", "p", "--json"],
            r#""output" not set"#,
        ),
        (
            "missing guard flag",
            vec!["delete", "p", "--json"],
            "at least one of the flags in the group [expected-version force] is required",
        ),
        (
            "mutually exclusive guard flags",
            vec![
                "update",
                "p",
                "--file",
                &file,
                "--expected-version",
                "1",
                "--force",
                "--json",
            ],
            "none of the others can be",
        ),
        (
            "too many args",
            vec!["get", "a", "b", "--json"],
            "accepts at most 1 arg(s), received 2",
        ),
        (
            "unexpected arg",
            vec!["list", "nope", "--json"],
            r#"unknown command "nope""#,
        ),
        (
            "unknown flag",
            vec!["list", "--json", "--frobnicate"],
            "unknown flag: --frobnicate",
        ),
        (
            "invalid flag value",
            vec!["delete", "p", "--json", "--expected-version", "abc"],
            r#"invalid argument "abc""#,
        ),
    ];
    for (name, args, want) in cases {
        let out = execute(svc.as_ref(), &args);
        out.status(1);
        assert!(
            out.stdout.is_empty(),
            "{name}: JSON mode must keep stdout free of prose"
        );
        let body = decode_error(&out.stderr);
        assert_eq!(body.code, "invalid_argument", "{name}");
        assert!(body.message.contains(want), "{name}: {}", body.message);
        assert!(!out.stderr.contains("Error:"), "{name}");
        assert!(!out.stderr.contains("Usage:"), "{name}");
    }
}

#[test]
fn plans_validation_unknown_flag_before_json_is_plain_text() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["list", "--frobnicate", "--json"]);
    assert!(
        out.err_string().contains("unknown flag: --frobnicate"),
        "{}",
        out.err_string()
    );
    assert!(out.stdout.is_empty());
    assert!(
        !out.stderr.contains("schema_version"),
        "an unparsed --json cannot enable the JSON contract"
    );
}

#[test]
fn plans_validation_human_mode_keeps_plain_rendering() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["get", "a", "b"]);
    assert!(out
        .err_string()
        .contains("accepts at most 1 arg(s), received 2"));
    assert!(!out.stderr.contains("schema_version"));
    assert!(
        out.stderr.matches("accepts at most").count() <= 1,
        "the error must not be rendered twice"
    );
}

fn execute_root(args: &[&str]) -> Outcome {
    let mut stdin = std::io::empty();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let err = {
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
        };
        crate::execute(args.iter().copied(), &mut io).err()
    };
    Outcome {
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
        err,
    }
}

#[test]
fn plans_validation_json_through_root_command() {
    for args in [
        vec!["plans", "get", "a", "b", "--json"],
        vec!["plans", "list", "--json", "--frobnicate"],
    ] {
        let out = execute_root(&args);
        out.status(1);
        assert!(out.stdout.is_empty(), "{args:?}");
        assert_eq!(
            decode_error(&out.stderr).code,
            "invalid_argument",
            "{args:?}"
        );
        assert!(out.err.as_ref().unwrap().is_reported());
    }
}

#[test]
fn root_command_flag_error_stays_default() {
    // Deviation: clap's own unknown-argument wording outside the plans tree.
    let out = execute_root(&["version", "--frobnicate"]);
    assert!(
        out.err_string().contains("--frobnicate"),
        "{}",
        out.err_string()
    );
    assert!(!out.stderr.contains("schema_version"));
}

// --- Telemetry sanitization ---

#[test]
fn plans_telemetry_error_reduces_to_stable_code() {
    assert_eq!(
        plans_telemetry_error(None),
        None,
        "a success must stay untracked"
    );
    let storage_err = CoreError::Io(std::io::Error::other(
        "open /home/user/.cagent/plans: denied",
    ));
    let cases: [(&str, Failure, &str); 6] = [
        (
            "conflict",
            Failure::Service(PlansError::Conflict {
                name: "secret-plan".into(),
                expected: 1,
                current: 2,
            }),
            "conflict",
        ),
        (
            "not found",
            Failure::Service(PlansError::NotFound {
                scope: plans::Scope::shared(),
                name: "secret-plan".into(),
            }),
            "not_found",
        ),
        (
            "validation",
            Failure::Service(PlansError::Validation(
                r#"invalid name "secret-plan""#.into(),
            )),
            "invalid_argument",
        ),
        (
            "usage with path",
            Failure::Usage(r#"reading plan content from "/home/user/secret.md": boom"#.into()),
            "invalid_argument",
        ),
        (
            "storage with path",
            Failure::Service(PlansError::Storage {
                scope: plans::Scope::shared(),
                op: "list".into(),
                err: storage_err,
            }),
            "storage",
        ),
        (
            "unknown",
            Failure::Other("read /home/user/notes.md: i/o error".into()),
            "error",
        ),
    ];
    for (name, err, want) in cases {
        assert_eq!(plans_telemetry_error(Some(&err)), Some(want), "{name}");
    }
}

// --- Storage failures ---

/// Go `failingPlanStorage`.
struct FailingStorage;

fn boom() -> CoreError {
    CoreError::Io(std::io::Error::other("backend boom"))
}

#[async_trait]
impl Storage for FailingStorage {
    async fn get(&self, _: &Context, _: &str) -> ruagent_core::Result<Option<plan::Plan>> {
        Err(boom())
    }
    async fn upsert(&self, _: &Context, _: UpsertRequest) -> ruagent_core::Result<plan::Plan> {
        Err(boom())
    }
    async fn list(&self, _: &Context) -> ruagent_core::Result<(Vec<Summary>, Vec<String>)> {
        Err(boom())
    }
    async fn delete(&self, _: &Context, _: &str, _: Option<i64>) -> ruagent_core::Result<bool> {
        Err(boom())
    }
}

#[test]
fn plans_list_storage_error_json() {
    let svc = plans::new_service(Arc::new(FailingStorage));
    let out = execute(svc.as_ref(), &["list", "--json"]);
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "storage");
    assert_eq!(body.scope, "shared");
    assert_eq!(body.op, "list");
    assert!(body.message.contains("backend boom"));
}

#[test]
fn plans_list_storage_error_human() {
    let svc = plans::new_service(Arc::new(FailingStorage));
    let out = execute(svc.as_ref(), &["list"]);
    out.status(1);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("Error:"));
    assert!(out.stderr.contains("backend boom"));
}

// --- plans_unix_test.go ---

#[cfg(unix)]
fn mkfifo(path: &Path) -> bool {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: c is a valid NUL-terminated path.
    unsafe { libc::mkfifo(c.as_ptr(), 0o600) == 0 }
}

/// Runs `f` on a thread and fails if it does not finish within 5s (the Go
/// tests' regression guard against a blocking open).
#[cfg(unix)]
fn within_5s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("command blocked; the open must not block and the descriptor must be rejected before any read")
}

#[cfg(unix)]
#[test]
fn plans_create_rejects_named_pipe() {
    let (svc, _d) = new_service();
    let dir = TempDir::new().unwrap();
    let fifo = dir.path().join("content.pipe");
    if !mkfifo(&fifo) {
        eprintln!("cannot create a FIFO on this system");
        return;
    }
    let fifo_s = fifo.to_string_lossy().into_owned();
    let out =
        within_5s(move || execute(svc.as_ref(), &["create", "p", "--file", &fifo_s, "--json"]));
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(
        body.message.contains("not a regular file"),
        "{}",
        body.message
    );
}

#[cfg(unix)]
#[test]
fn plans_create_rejects_device() {
    if !Path::new("/dev/zero").exists() {
        return;
    }
    let (svc, _d) = new_service();
    let out = execute(
        svc.as_ref(),
        &["create", "p", "--file", "/dev/zero", "--json"],
    );
    out.status(1);
    assert!(out.stdout.is_empty());
    let body = decode_error(&out.stderr);
    assert_eq!(body.code, "invalid_argument");
    assert!(body.message.contains("not a regular file"));
}

// --- Rust-only edge cases ---

#[test]
fn plans_help_is_not_an_error() {
    let out = execute_root(&["plans", "list", "--help"]);
    out.ok();
    assert!(
        out.stdout.contains("List every shared plan"),
        "{}",
        out.stdout
    );
}

#[test]
fn plans_list_human_empty() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["list"]);
    out.ok();
    assert_eq!(out.stdout, "No plans found.\n");
}

#[test]
fn plans_get_appends_missing_newline() {
    let (svc, _d) = new_service();
    must_create(svc.as_ref(), create_req("p", "no newline"));
    let out = execute(svc.as_ref(), &["ls"]);
    out.ok();
    let out = execute(svc.as_ref(), &["get", "p"]);
    assert_eq!(out.stdout, "no newline\n");
}

#[test]
fn plans_create_status_requires_exact_args() {
    let (svc, _d) = new_service();
    let out = execute(svc.as_ref(), &["create", "--file", "-", "--json"]);
    assert!(decode_error(&out.stderr)
        .message
        .contains("accepts 1 arg(s), received 0"));
    let out = execute(
        svc.as_ref(),
        &["status", "a", "b", "c", "--force", "--json"],
    );
    assert!(decode_error(&out.stderr)
        .message
        .contains("accepts between 1 and 2 arg(s), received 3"));
}

#[test]
fn is_plans_invocation_skips_root_flags() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(is_plans_invocation(&s(&["plans", "list"])));
    assert!(is_plans_invocation(&s(&[
        "--data-dir",
        "/x",
        "-d",
        "plans"
    ])));
    assert!(!is_plans_invocation(&s(&["--data-dir", "plans", "run"])));
    assert!(!is_plans_invocation(&s(&["run", "plans"])));
    assert!(!is_plans_invocation(&[]));
}
