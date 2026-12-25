//! Port of `git_test.go`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::support::*;
use crate::builtins::add_environment_info::is_git_repo;
use crate::builtins::add_git::git_output;
use crate::config::{Config, Hook, HOOK_TYPE_BUILTIN};
use crate::executor::Executor;
use crate::handler::{builtin_fn, Registry};
use crate::types::{EventType, Input};

#[test]
fn is_git_repo_cases() {
    let with_git = tempfile::tempdir().unwrap();
    std::fs::create_dir(with_git.path().join(".git")).unwrap();

    let parent = tempfile::tempdir().unwrap();
    std::fs::create_dir(parent.path().join(".git")).unwrap();
    let child = parent.path().join("child");
    std::fs::create_dir(&child).unwrap();

    let git_file = tempfile::tempdir().unwrap();
    std::fs::write(git_file.path().join(".git"), "").unwrap();

    let plain = tempfile::tempdir().unwrap();

    let cases = [
        ("directory containing .git/", path_str(with_git.path()), true),
        ("subdirectory of a git repo", path_str(&child), true),
        (".git is a regular file, not a directory", path_str(git_file.path()), false),
        ("directory with no .git anywhere up the tree", path_str(plain.path()), false),
        ("nonexistent directory", "/path/that/does/not/exist".to_string(), false),
        ("empty path", String::new(), false),
    ];
    for (name, dir, want) in cases {
        assert_eq!(is_git_repo(&dir), want, "{name}");
    }
}

#[tokio::test]
async fn git_output_uses_hook_env() {
    if !git_available() {
        eprintln!("git not installed; skipping git-backed builtin test");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init", "--quiet", "-b", "main"]);

    let registry = Registry::new();
    let got = Arc::new(Mutex::new(String::new()));
    let sink = got.clone();
    registry
        .register_builtin(
            "git-config-probe",
            builtin_fn(move |ctx, input: Input, _| {
                let sink = sink.clone();
                async move {
                    let v = git_output(&ctx, &input.cwd, &["config", "--get", "hook.value"]).await?;
                    *sink.lock().unwrap() = v;
                    Ok(None)
                }
            }),
        )
        .unwrap();

    // Injects `hook.value=from-env` purely through the environment, so a
    // non-empty read proves the hook env reached git.
    let env: BTreeMap<String, String> = [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "hook.value"),
        ("GIT_CONFIG_VALUE_0", "from-env"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let cfg = Config {
        session_start: vec![Hook {
            r#type: HOOK_TYPE_BUILTIN.into(),
            command: "git-config-probe".into(),
            env,
            ..Default::default()
        }]
        .into(),
        ..Default::default()
    };
    let wd = path_str(dir.path());
    let process_env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    let exec = Executor::with_registry(Some(&cfg), &wd, Some(process_env), Some(Arc::new(registry)));
    let mut input = session(&wd);
    exec.dispatch(&ctx(), &EventType::SESSION_START, &mut input).await.unwrap();
    assert_eq!(*got.lock().unwrap(), "from-env");
}
