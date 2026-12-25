//! Shared helpers for the builtins tests (Go `lookup` in builtins_test.go,
//! testhelpers_test.go and capture_stdin_*_test.go).

use std::path::Path;
use std::sync::Arc;

use ruagent_core::context::Context;
use serde_json::{Map, Value};

use crate::builtins::http_post::ReqwestDoer;
use crate::builtins::{register, Options};
use crate::handler::{BuiltinFunc, Registry};
use crate::types::{Input, Output};

pub fn ctx() -> Context {
    Context::background()
}

/// Go `lookup`'s options: an http_post client that may reach loopback
/// (wiremock binds 127.0.0.1).
pub fn options() -> Options {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    Options::default()
        .with_http_post_client(Arc::new(ReqwestDoer(client)))
}

pub fn registry() -> Registry {
    let r = Registry::new();
    register(&r, options()).unwrap();
    r
}

/// Go `lookup`.
pub fn lookup(name: &str) -> BuiltinFunc {
    registry()
        .lookup_builtin(name)
        .unwrap_or_else(|| panic!("builtin {name:?} must be registered"))
}

pub async fn call(f: &BuiltinFunc, input: Input, args: &[&str]) -> anyhow::Result<Option<Output>> {
    f(ctx(), input, args.iter().map(|s| s.to_string()).collect()).await
}

pub fn session(cwd: &str) -> Input {
    Input {
        session_id: "s".into(),
        cwd: cwd.into(),
        ..Default::default()
    }
}

pub fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        other => panic!("not an object: {other}"),
    }
}

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Go `writeFile`.
pub fn write_file(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).unwrap();
}

pub fn git_available() -> bool {
    ruagent_support::shellpath::look_path("git").is_some()
}

/// Go `initGitRepo`: `None` (test skipped) when git is missing.
pub fn init_git_repo() -> Option<tempfile::TempDir> {
    if !git_available() {
        eprintln!("git not installed; skipping git-backed builtin test");
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init", "--quiet", "-b", "main"]);
    run_git(dir.path(), &["config", "user.email", "tester@example.com"]);
    run_git(dir.path(), &["config", "user.name", "Tester"]);
    run_git(dir.path(), &["config", "commit.gpgsign", "false"]);
    Some(dir)
}

/// Go `runGit`.
pub fn run_git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Go `captureStdinCommand`: writes the hook's stdin verbatim to `path`.
pub fn capture_stdin_cmd(path: &Path) -> String {
    let p = path.display();
    if cfg!(windows) {
        return format!("[Console]::In.ReadToEnd() | Set-Content -NoNewline -LiteralPath '{p}'");
    }
    format!("cat > '{p}'")
}
