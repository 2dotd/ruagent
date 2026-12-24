//! Shared helpers for the builtins tests (Go `lookup` in builtins_test.go,
//! testhelpers_test.go and capture_stdin_*_test.go).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ruagent_core::context::Context;
use serde_json::{Map, Value};

use crate::builtins::http_post::ReqwestDoer;
use crate::builtins::{register, Options, PromptFiles};
use crate::handler::{BuiltinFunc, Registry};
use crate::types::{Input, Output};

pub fn ctx() -> Context {
    Context::background()
}

/// Go `lookup`'s options: an http_post client that may reach loopback
/// (wiremock binds 127.0.0.1) and a filesystem-backed prompt-file finder
/// standing in for the unported `pkg/promptfiles`.
pub fn options() -> Options {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    Options::default()
        .with_http_post_client(Arc::new(ReqwestDoer(client)))
        .with_prompt_files(Arc::new(FsPromptFiles))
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
    crate::interim::look_path("git").is_some()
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

/// Minimal filesystem implementation of `promptfiles.PathsWithError` /
/// `promptfiles.Index`. Home and kit lookups are skipped to stay hermetic.
pub struct FsPromptFiles;

impl PromptFiles for FsPromptFiles {
    fn paths_with_error(&self, work_dir: &str, _: &str, _: &str, filename: &str) -> Result<Vec<String>, String> {
        let mut dir = std::path::absolute(work_dir).map_err(|e| e.to_string())?;
        loop {
            let p = dir.join(filename);
            if p.is_file() {
                return Ok(vec![path_str(&p)]);
            }
            if !dir.pop() {
                return Ok(Vec::new());
            }
        }
    }

    fn index(&self, work_dir: &str, filenames: &[String], max_depth: i64, loaded: &[String]) -> String {
        if max_depth <= 0 || filenames.is_empty() {
            return String::new();
        }
        let Ok(root) = std::path::absolute(work_dir) else {
            return String::new();
        };
        let mut found = Vec::new();
        walk(&root, &root, 0, max_depth, filenames, loaded, &mut found);
        if found.is_empty() {
            return String::new();
        }
        let mut b = format!(
            "Prompt files found in subdirectories of {}. Their contents are NOT loaded:\n\n",
            root.display()
        );
        for f in found {
            b.push_str(&format!("- {f}\n"));
        }
        b.push_str("\nRead the ones covering the files you are about to work on. For anything under its own directory, a nested file's instructions take precedence over the instructions loaded above.");
        b
    }
}

fn walk(root: &Path, dir: &Path, depth: i64, max: i64, names: &[String], loaded: &[String], out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let path: PathBuf = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if !name.starts_with('.') && depth < max {
                walk(root, &path, depth + 1, max, names, loaded, out);
            }
        } else if depth > 0 && names.contains(&name) && !loaded.iter().any(|l| Path::new(l) == path) {
            out.push(path_str(path.strip_prefix(root).unwrap()).replace('\\', "/"));
        }
    }
}
