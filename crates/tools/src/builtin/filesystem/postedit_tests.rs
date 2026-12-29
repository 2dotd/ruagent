//! Port of `postedit_test.go`, 1:1 (plus the earlier port-side cases).

use std::path::PathBuf;

use super::*;

/// Go `filepath.Rel` + `ToSlash` as the Go test computes `relPath`.
fn rel_path(working_dir: &str, file: &Path) -> String {
    let rel = if working_dir.is_empty() {
        file.to_path_buf()
    } else {
        file.strip_prefix(working_dir)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| file.to_path_buf())
    };
    rel.to_string_lossy().replace('\\', "/")
}

/// Go `TestMatchPostEdit`.
#[test]
fn match_post_edit_rows() {
    let work = PathBuf::from(std::path::MAIN_SEPARATOR_STR)
        .join("workspace")
        .join("app");
    let w = work.to_str().unwrap().to_string();
    let rows: &[(&str, &str, &str, PathBuf, bool)] = &[
        (
            "basename pattern matches simple file",
            "*.go",
            &w,
            work.join("main.go"),
            true,
        ),
        (
            "basename pattern matches nested file",
            "*.go",
            &w,
            work.join("pkg/sub/foo.go"),
            true,
        ),
        (
            "path-scoped pattern matches relative subpath",
            "pkg/*.go",
            &w,
            work.join("pkg/foo.go"),
            true,
        ),
        (
            "pkg/*.go does not match pkg/sub/file.go",
            "pkg/*.go",
            &w,
            work.join("pkg/sub/file.go"),
            false,
        ),
        (
            "path-scoped pattern does not match different subpath",
            "cmd/*.go",
            &w,
            work.join("pkg/foo.go"),
            false,
        ),
        (
            "nested slash pattern matches multi-level path",
            "pkg/sub/*.go",
            &w,
            work.join("pkg/sub/bar.go"),
            true,
        ),
        (
            "empty working dir falls back to file path",
            "*.go",
            "",
            PathBuf::from("pkg/foo.go"),
            true,
        ),
        (
            "invalid pattern returns false",
            "[invalid",
            &w,
            work.join("foo.go"),
            false,
        ),
        (
            "file outside workingDir",
            "pkg/*.go",
            &w,
            work.join("../outside/foo.go"),
            false,
        ),
        (
            "relative workingDir vs absolute filePath",
            "pkg/*.go",
            "relative/dir",
            work.join("pkg/foo.go"),
            false,
        ),
    ];
    for (name, pattern, wd, file, want) in rows {
        let rel = rel_path(wd, file);
        assert_eq!(match_post_edit(pattern, &rel, file), *want, "{name}");
    }
}

/// Go `TestPostEditCommandsUseWorkingDirectory`.
#[cfg(unix)]
#[tokio::test]
async fn post_edit_commands_use_working_directory() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("edited file.txt");
    std::fs::write(&file, "updated").unwrap();
    let cmds = [PostEditConfig {
        path: "*.txt".into(),
        cmd: r#"cat "${file}" > hook-output.txt"#.into(),
    }];
    run(&Context::background(), d.path(), &cmds, &file)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path().join("hook-output.txt")).unwrap(),
        "updated"
    );
}

/// Go `TestPostEditCommandsHonorCancellation`.
#[cfg(unix)]
#[tokio::test]
async fn post_edit_commands_honor_cancellation() {
    let d = tempfile::tempdir().unwrap();
    let ctx = Context::background().child();
    ctx.cancel.cancel();
    let cmds = [PostEditConfig {
        path: "*.txt".into(),
        cmd: "printf unexpected > hook-output".into(),
    }];
    let err = run(&ctx, d.path(), &cmds, &d.path().join("file.txt"))
        .await
        .unwrap_err();
    assert!(err.contains("canceled"), "{err}");
    assert!(!d.path().join("hook-output").exists());
}

/// Go `TestPostEditCommandsWithRelativeWorkingDirectory`. Go `t.Chdir`s into
/// a temp dir; chdir is process-wide, so the port reaches the temp dir with
/// a path relative to the current directory instead.
#[cfg(unix)]
#[tokio::test]
async fn post_edit_commands_with_relative_working_directory() {
    let d = tempfile::tempdir().unwrap();
    let cwd = std::env::current_dir().unwrap();
    let up = "../".repeat(cwd.components().count() - 1);
    let abs = std::fs::canonicalize(d.path()).unwrap();
    let rel_dir = PathBuf::from(format!(
        "{up}{}",
        abs.to_str().unwrap().trim_start_matches('/')
    ))
    .join("workspace");
    std::fs::create_dir(&rel_dir).unwrap();
    let file = rel_dir.join("file.txt");
    std::fs::write(&file, "updated").unwrap();
    let cmds = [PostEditConfig {
        path: "*.txt".into(),
        cmd: r#"cat "${file}" > hook-output.txt"#.into(),
    }];
    run(&Context::background(), &rel_dir, &cmds, &file)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(rel_dir.join("hook-output.txt")).unwrap(),
        "updated"
    );
}

/// Port-side: a failing command is reported.
#[tokio::test]
async fn runs_matching_command_with_file_env() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("a.txt");
    std::fs::write(&file, "x").unwrap();
    let cmd = if cfg!(windows) {
        "Set-Content -Path ($env:file + '.done') -Value ok"
    } else {
        "echo ok > \"$file.done\""
    };
    let cmds = [PostEditConfig {
        path: "*.txt".into(),
        cmd: cmd.into(),
    }];
    run(&Context::background(), d.path(), &cmds, &file)
        .await
        .unwrap();
    assert!(d.path().join("a.txt.done").exists());
    let failing = [PostEditConfig {
        path: "*.txt".into(),
        cmd: "exit 3".into(),
    }];
    let err = run(&Context::background(), d.path(), &failing, &file)
        .await
        .unwrap_err();
    assert!(err.contains("post-edit command failed"));
}
