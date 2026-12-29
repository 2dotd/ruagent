//! Port of `filesystem_paths_test.go`, 1:1.
//!
//! Deviations: Go's `resetHomeDir` swaps `$HOME`, which is process-wide in
//! Rust's parallel test runner, so tilde cases resolve against the real home
//! without writing to it; `TestDenyList_NonExistentPath` denies a
//! not-yet-existing directory reached through a test-unique env var instead
//! of `~/.ssh`. `*os.Root` handles do not exist (see the module docs), so the
//! root-handle assertions reduce to the entry checks.

use std::path::{Path, PathBuf};

use ruagent_core::tools::NoopRuntime;

use super::*;

fn tool(wd: &Path, opts: Opts) -> Arc<FilesystemToolSet> {
    FilesystemToolSet::new(wd, opts)
}

fn allow(roots: &[&str]) -> Opts {
    Opts::default().with_allow_list(roots.iter().map(|s| s.to_string()).collect())
}

fn deny(roots: &[&str]) -> Opts {
    Opts::default().with_deny_list(roots.iter().map(|s| s.to_string()).collect())
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn home() -> PathBuf {
    PathBuf::from(crate::support::path::expand_home_dir("~").unwrap())
}

async fn call(ts: &Arc<FilesystemToolSet>, name: &str, args: Value) -> ToolCallResult {
    let tools = ts.tools(&Context::background()).await.unwrap();
    let t = tools.into_iter().find(|t| t.name == name).unwrap();
    let call = ToolCall::function("1", name, args.to_string());
    t.handler
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap()
}

fn rejects(ts: &FilesystemToolSet, p: &str, want: &str) {
    let err = ts.resolve_and_check_path(p).expect_err(p);
    assert!(err.contains(want), "{p}: {err}");
}

/// Go `TestFilesystemTool_DefaultIsUnrestricted`.
#[test]
fn default_is_unrestricted() {
    let wd = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let outside = other.path().join("outside.txt");
    let ts = tool(wd.path(), Opts::default());
    assert_eq!(ts.resolve_and_check_path(&s(&outside)).unwrap(), outside);
    let want = crate::support::ignore::lexical_abs(&wd.path().join("../../some/escape"));
    assert_eq!(
        ts.resolve_and_check_path("../../some/escape").unwrap(),
        want
    );
}

/// Go `TestFilesystemTool_AllowList_DotMeansWorkingDir`.
#[test]
fn allow_list_dot_means_working_dir() {
    let wd = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&["."]));
    ts.resolve_and_check_path("file.txt").unwrap();
    ts.resolve_and_check_path("subdir/nested/file.txt").unwrap();
    let other = tempfile::tempdir().unwrap();
    rejects(
        &ts,
        &s(&other.path().join("outside.txt")),
        "outside the allowed directories",
    );
    assert!(ts.resolve_and_check_path("../escape.txt").is_err());
}

/// Go `TestFilesystemTool_AllowList_TildeMeansHome`.
#[test]
fn allow_list_tilde_means_home() {
    let wd = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&["~"]));
    let doc = home().join("doc.md");
    assert_eq!(ts.resolve_and_check_path(&s(&doc)).unwrap(), doc);
    // The temp working dir is not under the real home on CI hosts that put
    // TMPDIR elsewhere; only assert the rejection when that holds.
    let real_home = crate::support::ignore::eval_symlinks(&home()).unwrap();
    let real_wd = crate::support::ignore::eval_symlinks(wd.path()).unwrap();
    if !real_wd.starts_with(&real_home) {
        rejects(&ts, "file.txt", "outside the allowed directories");
    }
}

/// Go `TestFilesystemTool_AllowList_TildeSubdirectory`.
#[test]
fn allow_list_tilde_subdirectory() {
    let sub = "ruagent-fs-paths-test-projects";
    let wd = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&[&format!("~/{sub}")]));
    ts.resolve_and_check_path(&s(&home().join(sub).join("app/main.go")))
        .unwrap();
    assert!(ts
        .resolve_and_check_path(&s(&home().join("doc.md")))
        .is_err());
    assert!(ts
        .resolve_and_check_path(&s(&home().join("documents/doc.md")))
        .is_err());
}

/// Go `TestFilesystemTool_AllowList_MultipleRoots`.
#[test]
fn allow_list_multiple_roots() {
    let wd = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&[".", &s(other.path())]));
    ts.resolve_and_check_path("file.txt").unwrap();
    ts.resolve_and_check_path(&s(&other.path().join("file.txt")))
        .unwrap();
    let third = tempfile::tempdir().unwrap();
    assert!(ts
        .resolve_and_check_path(&s(&third.path().join("outside.txt")))
        .is_err());
}

/// Go `TestFilesystemTool_AllowList_AbsolutePath`.
#[test]
fn allow_list_absolute_path() {
    let wd = tempfile::tempdir().unwrap();
    let allowed = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&[&s(allowed.path())]));
    ts.resolve_and_check_path(&s(&allowed.path().join("x/y.txt")))
        .unwrap();
    let other = tempfile::tempdir().unwrap();
    rejects(
        &ts,
        &s(&other.path().join("outside.txt")),
        "outside the allowed directories",
    );
}

/// Go `TestFilesystemTool_DenyList_RejectsMatchingPaths`.
#[test]
fn deny_list_rejects_matching_paths() {
    let wd = tempfile::tempdir().unwrap();
    std::fs::create_dir(wd.path().join("secret")).unwrap();
    let ts = tool(wd.path(), deny(&["secret"]));
    rejects(&ts, "secret/key.pem", "denied directory");
    ts.resolve_and_check_path("public.md").unwrap();
    let other = tempfile::tempdir().unwrap();
    ts.resolve_and_check_path(&s(&other.path().join("outside.txt")))
        .unwrap();
}

/// Go `TestFilesystemTool_DenyList_TakesPrecedenceOverAllowList`.
#[test]
fn deny_list_takes_precedence_over_allow_list() {
    let wd = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(wd.path().join("src/vendor")).unwrap();
    let ts = tool(
        wd.path(),
        allow(&["."]).with_deny_list(vec!["src/vendor".into()]),
    );
    ts.resolve_and_check_path("src/main.go").unwrap();
    rejects(&ts, "src/vendor/lib.go", "denied directory");
}

/// Go `TestFilesystemTool_AllowList_SymlinkEscapeRejected`.
#[cfg(unix)]
#[test]
fn allow_list_symlink_escape_rejected() {
    let wd = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    std::fs::write(target.path().join("secret.txt"), "nope").unwrap();
    std::os::unix::fs::symlink(target.path(), wd.path().join("escape")).unwrap();
    let ts = tool(wd.path(), allow(&["."]));
    rejects(&ts, "escape/secret.txt", "outside the allowed directories");
}

/// Go `TestFilesystemTool_DenyList_SymlinkIntoDeniedAreaRejected`.
#[cfg(unix)]
#[test]
fn deny_list_symlink_into_denied_area_rejected() {
    let wd = tempfile::tempdir().unwrap();
    let denied = wd.path().join("secret");
    std::fs::create_dir(&denied).unwrap();
    std::fs::write(denied.join("key.pem"), "nope").unwrap();
    std::os::unix::fs::symlink(&denied, wd.path().join("shortcut")).unwrap();
    let ts = tool(wd.path(), deny(&["secret"]));
    rejects(&ts, "shortcut/key.pem", "denied directory");
}

/// Go `TestFilesystemTool_AllowList_NewFilePath`.
#[test]
fn allow_list_new_file_path() {
    let wd = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&["."]));
    ts.resolve_and_check_path("new/dir/output.txt").unwrap();
    assert!(ts.resolve_and_check_path("../new.txt").is_err());
}

/// Go `TestFilesystemTool_AllowList_EmptyDisablesCheck`.
#[test]
fn allow_list_empty_disables_check() {
    let wd = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&[]));
    ts.resolve_and_check_path(&s(&other.path().join("outside.txt")))
        .unwrap();
}

/// Go `TestFilesystemTool_HandlersUseAllowList`.
#[tokio::test]
async fn handlers_use_allow_list() {
    let wd = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let o = |rel: &str| s(&other.path().join(rel));
    std::fs::write(other.path().join("outside.txt"), "nope").unwrap();
    let ts = tool(wd.path(), allow(&["."]));

    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": o("outside.txt")})).await;
    assert!(
        r.is_error && r.output.contains("outside the allowed directories"),
        "{}",
        r.output
    );

    let r = call(
        &ts,
        TOOL_NAME_WRITE_FILE,
        json!({"path": o("should-not-exist.txt"), "content": "x"}),
    )
    .await;
    assert!(r.is_error);
    assert!(!other.path().join("should-not-exist.txt").exists());

    let r = call(
        &ts,
        TOOL_NAME_LIST_DIRECTORY,
        json!({"path": s(other.path())}),
    )
    .await;
    assert!(r.is_error);
    let r = call(
        &ts,
        TOOL_NAME_SEARCH_FILES_CONTENT,
        json!({"path": s(other.path()), "query": "nope"}),
    )
    .await;
    assert!(r.is_error);
    let r = call(
        &ts,
        TOOL_NAME_DIRECTORY_TREE,
        json!({"path": s(other.path())}),
    )
    .await;
    assert!(r.is_error);

    let r = call(&ts, TOOL_NAME_MKDIR, json!({"paths": [o("newdir")]})).await;
    assert!(r.is_error);
    assert!(!other.path().join("newdir").exists());

    std::fs::create_dir(other.path().join("keep")).unwrap();
    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": [o("keep")]})).await;
    assert!(r.is_error);
    assert!(other.path().join("keep").is_dir());

    std::fs::write(wd.path().join("ok.txt"), "ok").unwrap();
    let r = call(
        &ts,
        TOOL_NAME_READ_MULTIPLE_FILES,
        json!({"paths": ["ok.txt", o("outside.txt")]}),
    )
    .await;
    assert!(r.output.contains("ok"));
    assert!(
        r.output.contains("outside the allowed directories"),
        "{}",
        r.output
    );
}

/// Go `TestFilesystemTool_HandlersUseDenyList`.
#[tokio::test]
async fn handlers_use_deny_list() {
    let wd = tempfile::tempdir().unwrap();
    std::fs::create_dir(wd.path().join("secrets")).unwrap();
    std::fs::write(wd.path().join("secrets/key.pem"), "k").unwrap();
    let ts = tool(wd.path(), deny(&["secrets"]));
    let r = call(
        &ts,
        TOOL_NAME_EDIT_FILE,
        json!({"path": "secrets/key.pem", "edits": [{"oldText": "k", "newText": "tampered"}]}),
    )
    .await;
    assert!(
        r.is_error && r.output.contains("denied directory"),
        "{}",
        r.output
    );
    assert_eq!(
        std::fs::read_to_string(wd.path().join("secrets/key.pem")).unwrap(),
        "k"
    );
}

/// Go `TestFilesystemTool_Instructions_MentionsRestrictions`.
#[test]
fn instructions_mention_restrictions() {
    let wd = tempfile::tempdir().unwrap();
    let plain = tool(wd.path(), Opts::default()).instructions();
    assert!(!plain.contains("restricted"));
    assert!(!plain.contains("must not access"));
    let allowed = tool(wd.path(), allow(&[".", "~"])).instructions();
    assert!(allowed.contains("restricted") && allowed.contains('.') && allowed.contains('~'));
    let denied = tool(wd.path(), deny(&["~/.ssh"])).instructions();
    assert!(denied.contains("must not access") && denied.contains("~/.ssh"));
}

/// Go `TestExpandPathToken`.
#[test]
fn expand_path_token_rows() {
    let wd = tempfile::tempdir().unwrap();
    let wdp = wd.path();
    let abs_dir = tempfile::tempdir().unwrap();
    let absolute = abs_dir.path().join("srv/data");
    let env_dir = abs_dir.path().join("var/data");
    // SAFETY: names unique to this test; nothing else reads them.
    unsafe {
        std::env::set_var("RUAGENT_FSP_MY_VAR", &env_dir);
        std::env::set_var("RUAGENT_FSP_MY_SUBDIR", "var/data");
        std::env::set_var("RUAGENT_FSP_EMPTY_VAR", "");
        std::env::remove_var("RUAGENT_FSP_DEFINITELY_NOT_SET");
    }
    let ok: &[(&str, String, PathBuf)] = &[
        ("dot", ".".into(), wdp.to_path_buf()),
        ("tilde", "~".into(), home()),
        ("tilde-subdir", "~/projects".into(), home().join("projects")),
        ("absolute", s(&absolute), absolute.clone()),
        ("relative", "src".into(), wdp.join("src")),
        ("env-var", "$RUAGENT_FSP_MY_VAR".into(), env_dir.clone()),
        (
            "env-var-braces",
            "${RUAGENT_FSP_MY_VAR}".into(),
            env_dir.clone(),
        ),
        (
            "env-var-js-alias",
            "${env.RUAGENT_FSP_MY_VAR}".into(),
            env_dir.clone(),
        ),
        (
            "js-alias-inside-tilde",
            "~/${env.RUAGENT_FSP_MY_SUBDIR}".into(),
            home().join("var/data"),
        ),
        (
            "env-var-inside-tilde",
            "~/${RUAGENT_FSP_MY_SUBDIR}".into(),
            home().join("var/data"),
        ),
    ];
    for (name, token, want) in ok {
        assert_eq!(
            &paths::expand_path_token(wdp, token).unwrap(),
            want,
            "{name}"
        );
    }
    for (name, token, want) in [
        ("empty", "", "empty"),
        ("whitespace", "   ", "empty"),
        (
            "undefined-env-var",
            "$RUAGENT_FSP_DEFINITELY_NOT_SET",
            "empty string",
        ),
        (
            "defined-but-empty-env-var",
            "$RUAGENT_FSP_EMPTY_VAR",
            "empty string",
        ),
    ] {
        let err = paths::expand_path_token(wdp, token).unwrap_err();
        assert!(err.contains(want), "{name}: {err}");
    }
}

/// Go `TestWithAllowList_RejectsUndefinedEnvVar`: fail closed.
#[test]
fn with_allow_list_rejects_undefined_env_var() {
    let wd = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), allow(&["$RUAGENT_FSP_UNSET_ALLOW_VAR"]));
    let other = tempfile::tempdir().unwrap();
    rejects(
        &ts,
        &s(&other.path().join("outside.txt")),
        "disabled due to invalid",
    );
    rejects(&ts, "file.txt", "disabled due to invalid");
}

/// Go `TestWithAllowList_AcceptsDefinedEnvVar`.
#[test]
fn with_allow_list_accepts_defined_env_var() {
    let wd = tempfile::tempdir().unwrap();
    let allowed = tempfile::tempdir().unwrap();
    // SAFETY: name unique to this test.
    unsafe { std::env::set_var("RUAGENT_FSP_ALLOWED_DIR", allowed.path()) };
    let ts = tool(wd.path(), allow(&["$RUAGENT_FSP_ALLOWED_DIR"]));
    ts.resolve_and_check_path(&s(&allowed.path().join("file.txt")))
        .unwrap();
    let other = tempfile::tempdir().unwrap();
    rejects(
        &ts,
        &s(&other.path().join("outside.txt")),
        "outside the allowed directories",
    );
}

/// Go `TestDenyList_NonExistentPath`.
#[test]
fn deny_list_non_existent_path() {
    let base = tempfile::tempdir().unwrap();
    // SAFETY: name unique to this test.
    unsafe { std::env::set_var("RUAGENT_FSP_FAKE_HOME", base.path()) };
    let wd = tempfile::tempdir().unwrap();
    let ts = tool(wd.path(), deny(&["${env.RUAGENT_FSP_FAKE_HOME}/.ssh"]));
    let key = s(&base.path().join(".ssh/id_rsa"));
    rejects(&ts, &key, "denied directory");
    ts.resolve_and_check_path(&s(&base.path().join("doc.md")))
        .unwrap();
    std::fs::create_dir(base.path().join(".ssh")).unwrap();
    assert!(ts.resolve_and_check_path(&key).is_err());
}

/// Go `TestPathRootSet_DeduplicatesEntries`.
#[test]
fn path_root_set_deduplicates_entries() {
    let wd = tempfile::tempdir().unwrap();
    let set = PathRootSet::new(
        wd.path(),
        &[".".into(), ".".into(), s(wd.path()), "subdir/..".into()],
    )
    .unwrap()
    .unwrap();
    assert_eq!(set.describe(), ".");
}

/// Go `TestPathRootSet_InvalidEntryClosesEarlierRoots`.
#[test]
fn path_root_set_invalid_entry_fails() {
    let wd = tempfile::tempdir().unwrap();
    assert!(PathRootSet::new(wd.path(), &[".".into(), s(wd.path()), String::new()]).is_err());
}

/// Go `TestPathRootSet_NilForEmptyInput`.
#[test]
fn path_root_set_none_for_empty_input() {
    let wd = tempfile::tempdir().unwrap();
    assert!(PathRootSet::new(wd.path(), &[]).unwrap().is_none());
}

/// Go `TestPathRootSet_RejectsEmptyEntry`.
#[test]
fn path_root_set_rejects_empty_entry() {
    let wd = tempfile::tempdir().unwrap();
    let err = PathRootSet::new(wd.path(), &[".".into(), String::new()])
        .err()
        .unwrap();
    assert!(err.contains("empty"), "{err}");
}

/// Go `TestPathRootSet_OpensOSRootForSandboxing`: without `*os.Root`, the
/// single entry must contain paths under the existing directory.
#[test]
fn path_root_set_single_existing_entry() {
    let wd = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(wd.path().join("ok")).unwrap();
    let set = PathRootSet::new(wd.path(), &[".".into()]).unwrap().unwrap();
    let real = crate::support::ignore::eval_symlinks(wd.path()).unwrap();
    assert!(set.contains(&real.join("ok")));
}

/// Go `TestFilesystemTool_RejectsDanglingSymlinks`.
#[cfg(unix)]
#[tokio::test]
async fn rejects_dangling_symlinks() {
    for policy in ["deny-only", "allow-and-deny", "missing-allow-root"] {
        for ancestor in [false, true] {
            let case = format!("{policy}/{}", if ancestor { "ancestor" } else { "file" });
            let wd = tempfile::tempdir().unwrap();
            let allowed = wd.path().join("public");
            let denied = wd.path().join("private");
            std::fs::create_dir(&denied).unwrap();
            let opts = match policy {
                "deny-only" => deny(&["private"]),
                "allow-and-deny" => deny(&["private"]).with_allow_list(vec![".".into()]),
                _ => allow(&["public"]),
            };
            let ts = tool(wd.path(), opts);
            std::fs::create_dir(&allowed).unwrap();
            let link = allowed.join("alias");
            let target = denied.join("new");
            std::os::unix::fs::symlink("../private/new", &link).unwrap();
            let write_path = if ancestor {
                link.join("file.txt")
            } else {
                link.clone()
            };

            let r = call(
                &ts,
                TOOL_NAME_WRITE_FILE,
                json!({"path": s(&write_path), "content": "blocked"}),
            )
            .await;
            assert!(r.is_error, "{case}: {}", r.output);
            assert!(
                r.output.contains("cannot resolve symlink"),
                "{case}: {}",
                r.output
            );
            assert!(std::fs::symlink_metadata(&target).is_err(), "{case}");

            let r = call(
                &ts,
                TOOL_NAME_MKDIR,
                json!({"paths": [s(&link.join("dir"))]}),
            )
            .await;
            assert!(r.is_error, "{case}: {}", r.output);
            assert!(!target.exists(), "{case}");

            let r = call(
                &ts,
                TOOL_NAME_WRITE_FILE,
                json!({"path": s(&allowed.join("nested/new.txt")), "content": "allowed"}),
            )
            .await;
            assert!(!r.is_error, "{case}: {}", r.output);
        }
    }
}
