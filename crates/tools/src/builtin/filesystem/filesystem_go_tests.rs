//! Ports of the `filesystem_test.go` cases that `filesystem_tests.rs` does
//! not cover 1:1.
//!
//! Deviations: `TestFilesystemTool_ResolvePath_ExpandsTilde` resolves against
//! the real home (`$HOME` is process-wide under the parallel runner);
//! `TestFilesystemTool_ReadFile_TildePath` is not ported because it would
//! write into the real home (tilde resolution is covered by the former and
//! `resolve_path_rows`). The `Rooted*RefusesSymlinkSwap` tests exercise the
//! pre-I/O re-check that stands in for `*os.Root` (see the module docs);
//! the list-directory variant goes through the handler, which has no
//! pre-resolved `readDir` entry point.

use std::path::Path;

use ruagent_core::tools::NoopRuntime;

use super::*;

fn fs(dir: &Path) -> Arc<FilesystemToolSet> {
    FilesystemToolSet::new(dir, Opts::default())
}

fn fs_vcs(dir: &Path) -> Arc<FilesystemToolSet> {
    FilesystemToolSet::new(dir, Opts::default().with_ignore_vcs(true))
}

fn fs_allow_dot(dir: &Path) -> Arc<FilesystemToolSet> {
    FilesystemToolSet::new(dir, Opts::default().with_allow_list(vec![".".into()]))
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

fn write(dir: &Path, rel: &str, content: impl AsRef<[u8]>) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// Go `initGitRepo`.
fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
    std::fs::create_dir_all(dir.join(".git/objects")).unwrap();
    write(dir, ".git/HEAD", "ref: refs/heads/main\n");
    write(
        dir,
        ".git/config",
        "[core]\n\trepositoryformatversion = 0\n",
    );
}

async fn search(ts: &Arc<FilesystemToolSet>, query: &str) -> ToolCallResult {
    call(
        ts,
        TOOL_NAME_SEARCH_FILES_CONTENT,
        json!({"path": ".", "query": query}),
    )
    .await
}

/// Go `TestFilesystemTool_ResolvePath_ExpandsTilde`.
#[test]
fn resolve_path_expands_tilde() {
    let wd = tempfile::tempdir().unwrap();
    let ts = fs(wd.path());
    let home = std::path::PathBuf::from(crate::support::path::expand_home_dir("~").unwrap());
    assert_eq!(ts.resolve_path("~"), home);
    assert_eq!(ts.resolve_path("~/file.txt"), home.join("file.txt"));
    assert_eq!(ts.resolve_path("~/a/b/c.txt"), home.join("a/b/c.txt"));
    let base = crate::support::ignore::lexical_abs(wd.path());
    assert_eq!(
        ts.resolve_path("~name"),
        base.join("~name"),
        "bare ~name stays literal"
    );
}

/// Go `TestFilesystemTool_ReadFile_LineRangeInvalid`.
#[tokio::test]
async fn read_file_line_range_invalid() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "lines.txt", "one\ntwo\n");
    let ts = fs(d.path());
    for (args, want) in [
        (json!({"path": "lines.txt", "line": 0}), "invalid line 0"),
        (json!({"path": "lines.txt", "line": -3}), "invalid line -3"),
        (json!({"path": "lines.txt", "limit": 0}), "invalid limit 0"),
        (
            json!({"path": "lines.txt", "limit": -1}),
            "invalid limit -1",
        ),
    ] {
        let r = call(&ts, TOOL_NAME_READ_FILE, args).await;
        assert!(
            r.is_error && r.output.contains(want),
            "{want}: {}",
            r.output
        );
    }
}

/// Go `TestFilesystemTool_ReadFileSchemaExposesLineRange`.
#[tokio::test]
async fn read_file_schema_exposes_line_range() {
    let d = tempfile::tempdir().unwrap();
    let tools = fs(d.path()).tools(&Context::background()).await.unwrap();
    let read = tools
        .iter()
        .find(|t| t.name == TOOL_NAME_READ_FILE)
        .expect("read_file tool must exist");
    assert!(read.description.contains("line") && read.description.contains("limit"));
    let props = read.parameters["properties"].as_object().unwrap();
    for k in ["line", "limit", "path"] {
        assert!(props.contains_key(k), "{k}");
    }
    assert_eq!(read.parameters["required"], json!(["path"]));
}

/// Go `TestFilesystemTool_ReadImageFileResizeError`.
#[test]
fn read_image_file_resize_error() {
    use ruagent_core::chat::ResizeImageError;
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("chart.png");
    // The resize step is injected, so any PNG-named bytes do.
    let data = b"\x89PNG\r\n\x1a\n2x1".to_vec();
    std::fs::write(&path, &data).unwrap();
    let ts = fs(d.path());
    let policy = || ResizeImageError::Dimensions {
        width: 2,
        height: 1,
        max_dimension: 1,
        max_pixels: 1,
    };
    let policy_text = policy().to_string();

    // dimension policy
    let r = ts.read_image_with(&path, "chart.png", "image/png", |_, _| Err(policy()));
    assert!(r.is_error && r.output.contains(&policy_text));
    let m = r.meta.unwrap();
    assert_eq!(
        (m["path"].as_str(), m["error"].as_str()),
        (Some("chart.png"), Some(policy_text.as_str()))
    );
    assert!(r.images.is_empty());

    // ordinary error with the same text: falls back to the original
    let r = ts.read_image_with(&path, "chart.png", "image/png", |_, _| {
        Err(ResizeImageError::PickSmallestEncoding(policy_text.clone()))
    });
    assert!(!r.is_error, "{}", r.output);
    let m = r.meta.unwrap();
    assert_eq!(
        (m["path"].as_str(), m.get("error")),
        (Some("chart.png"), None)
    );
    assert_eq!(r.images.len(), 1);
    assert_eq!(
        r.images[0].data,
        base64::engine::general_purpose::STANDARD.encode(&data)
    );
    assert_eq!(r.images[0].mime_type, "image/png");
}

/// Go `TestFilesystemTool_ListDirectoryAllEntriesIgnored`.
#[tokio::test]
async fn list_directory_all_entries_ignored() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".git")).unwrap();
    let r = call(
        &fs_vcs(d.path()),
        TOOL_NAME_LIST_DIRECTORY,
        json!({"path": "."}),
    )
    .await;
    assert!(!r.is_error);
    assert!(
        r.output
            .contains("no visible entries (1 hidden by ignore patterns)"),
        "{}",
        r.output
    );
    assert!(
        r.output.contains(d.path().to_str().unwrap()),
        "{}",
        r.output
    );
}

/// Go `TestFilesystemTool_SearchFilesContent_SkipsLargeFiles`.
#[tokio::test]
async fn search_files_content_skips_large_files() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "small.txt", "findme\n");
    let mut big = vec![0u8; MAX_SEARCH_FILE_SIZE as usize + 1];
    big[..7].copy_from_slice(b"findme\n");
    write(d.path(), "big.bin", big);
    let r = search(&fs(d.path()), "findme").await;
    assert!(
        r.output.contains("small.txt") && !r.output.contains("big.bin"),
        "{}",
        r.output
    );
}

/// Go `TestFilesystemTool_SearchFilesContent_SkipsSymlinkToLargeFile`.
#[cfg(unix)]
#[tokio::test]
async fn search_files_content_skips_symlink_to_large_file() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "small.txt", "findme\n");
    let mut big = vec![b' '; MAX_SEARCH_FILE_SIZE as usize + 1];
    big[..7].copy_from_slice(b"findme\n");
    write(d.path(), "target.bin", big);
    std::os::unix::fs::symlink(d.path().join("target.bin"), d.path().join("link.txt")).unwrap();
    let r = search(&fs(d.path()), "findme").await;
    assert!(r.output.contains("small.txt"), "{}", r.output);
    assert!(
        !r.output.contains("link.txt") && !r.output.contains("target.bin"),
        "{}",
        r.output
    );
}

/// Go `TestFilesystemTool_SearchFilesContent_SkipsBinaryFiles`.
#[tokio::test]
async fn search_files_content_skips_binary_files() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "text.txt", "findme\n");
    write(d.path(), "program.bin", b"\x7fELF\0findme\n");
    write(d.path(), "doc.pdf", "%PDF-1.7\nfindme\n");
    let r = search(&fs(d.path()), "findme").await;
    assert!(r.output.contains("text.txt"));
    assert!(
        !r.output.contains("program.bin") && !r.output.contains("doc.pdf"),
        "{}",
        r.output
    );
    assert_eq!(r.meta.unwrap(), json!({"matchCount": 1, "fileCount": 1}));
}

/// Go `TestFilesystemTool_SearchFilesContent_LineNumbering`.
#[tokio::test]
async fn search_files_content_line_numbering() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trailing.txt", "alpha\nbeta\n");
    write(d.path(), "notrailing.txt", "gamma\ndelta");
    write(d.path(), "empty.txt", "");
    let ts = fs(d.path());
    let r = search(&ts, "beta").await;
    assert!(
        r.output.contains("trailing.txt:2:") && !r.output.contains("trailing.txt:3:"),
        "{}",
        r.output
    );
    assert!(!r.output.contains("empty.txt"));
    let r = search(&ts, "delta").await;
    assert!(r.output.contains("notrailing.txt:2:"), "{}", r.output);
}

/// Go `TestFilesystemTool_SearchFilesContent_RegexEmptyLine`: `^$` matches
/// the empty line and the trailing segment after the final newline.
#[tokio::test]
async fn search_files_content_regex_empty_line() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "gaps.txt", "line1\n\nline3\n");
    let r = call(
        &fs(d.path()),
        TOOL_NAME_SEARCH_FILES_CONTENT,
        json!({"path": ".", "query": "^$", "is_regex": true}),
    )
    .await;
    for (n, want) in [(1, false), (2, true), (3, false), (4, true)] {
        assert_eq!(
            r.output.contains(&format!("gaps.txt:{n}:")),
            want,
            "line {n}: {}",
            r.output
        );
    }
}

/// Go `TestFilesystemTool_PostEditCommands`.
#[cfg(unix)]
#[tokio::test]
async fn post_edit_commands() {
    let d = tempfile::tempdir().unwrap();
    let ts = FilesystemToolSet::new(
        d.path(),
        Opts::default().with_post_edit_commands(vec![PostEditConfig {
            path: "*.go".into(),
            cmd: r#"touch "$file.formatted""#.into(),
        }]),
    );
    let formatted = d.path().join("test.go.formatted");
    let content = "package main\n\nfunc main() {\n\tfmt.Println(\"hello\")\n}";
    let r = call(
        &ts,
        TOOL_NAME_WRITE_FILE,
        json!({"path": "test.go", "content": content}),
    )
    .await;
    assert!(
        r.output.contains("File written successfully"),
        "{}",
        r.output
    );
    assert!(
        formatted.exists(),
        "post-edit command should have run after write"
    );
    std::fs::remove_file(&formatted).unwrap();
    let r = call(
        &ts,
        TOOL_NAME_EDIT_FILE,
        json!({"path": "test.go", "edits": [{"oldText": "fmt.Println", "newText": "fmt.Printf"}]}),
    )
    .await;
    assert!(
        r.output.contains("File edited successfully"),
        "{}",
        r.output
    );
    assert!(
        formatted.exists(),
        "post-edit command should have run after edit"
    );
}

/// Go `TestFilesystemTool_GitignorePatterns`.
#[tokio::test]
async fn gitignore_patterns() {
    let d = tempfile::tempdir().unwrap();
    init_git_repo(d.path());
    write(
        d.path(),
        ".gitignore",
        "*.log\nnode_modules/\nbuild/\ntemp_*\n!important.log\n",
    );
    for f in [
        "test.txt",
        "debug.log",
        "important.log",
        "temp_file.txt",
        "node_modules/package.json",
        "build/output.js",
    ] {
        write(d.path(), f, "findme");
    }
    let r = search(&fs_vcs(d.path()), "findme").await;
    assert!(
        r.output.contains("test.txt") && r.output.contains("important.log"),
        "{}",
        r.output
    );
    for gone in ["debug.log", "temp_file", "node_modules", "build"] {
        assert!(!r.output.contains(gone), "{gone}: {}", r.output);
    }
}

/// Go `TestFilesystemTool_SearchContent_WithGitignore`.
#[tokio::test]
async fn search_content_with_gitignore() {
    let d = tempfile::tempdir().unwrap();
    init_git_repo(d.path());
    write(d.path(), ".gitignore", "*.log\n");
    write(d.path(), "source.txt", "findme");
    write(d.path(), "debug.log", "findme");
    let r = search(&fs_vcs(d.path()), "findme").await;
    assert!(
        r.output.contains("source.txt") && !r.output.contains("debug.log"),
        "{}",
        r.output
    );
}

/// Go `TestFilesystemTool_ListDirectory_IgnoresVCS`.
#[tokio::test]
async fn list_directory_ignores_vcs() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), ".git/config", "git config");
    write(d.path(), "file1.txt", "test");
    write(d.path(), "file2.txt", "test");
    let r = call(
        &fs_vcs(d.path()),
        TOOL_NAME_LIST_DIRECTORY,
        json!({"path": "."}),
    )
    .await;
    assert!(r.output.contains("file1.txt") && r.output.contains("file2.txt"));
    assert!(!r.output.contains(".git"), "{}", r.output);
}

/// Go `TestFilesystemTool_SubdirectoryGitignorePatterns`.
#[tokio::test]
async fn subdirectory_gitignore_patterns() {
    let d = tempfile::tempdir().unwrap();
    init_git_repo(d.path());
    write(d.path(), ".gitignore", "*.log\n");
    write(d.path(), "subdir/.gitignore", "*.tmp\n");
    for f in [
        "root.txt",
        "root.log",
        "root.tmp",
        "subdir/sub.txt",
        "subdir/sub.log",
        "subdir/sub.tmp",
    ] {
        write(d.path(), f, "findme");
    }
    let r = search(&fs_vcs(d.path()), "findme").await;
    for (f, want) in [
        ("root.txt", true),
        ("root.log", false),
        ("root.tmp", true),
        ("sub.txt", true),
        ("sub.log", false),
        ("sub.tmp", false),
    ] {
        assert_eq!(r.output.contains(f), want, "{f}: {}", r.output);
    }
}

/// Go `TestFilesystemTool_DirectoryTree_IgnoresVCS`.
#[tokio::test]
async fn directory_tree_ignores_vcs() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), ".git/HEAD", "ref: refs/heads/main");
    write(d.path(), "src/main.go", "package main");
    let r = call(
        &fs_vcs(d.path()),
        TOOL_NAME_DIRECTORY_TREE,
        json!({"path": "."}),
    )
    .await;
    let tree: Value = serde_json::from_str(&r.output).unwrap();
    let names: Vec<&str> = tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"src") && !names.contains(&".git"),
        "{names:?}"
    );
}

/// Go `TestFilesystemTool_EmptyWorkingDir`: relative paths resolve against
/// the process cwd (Rust makes them absolute; Go keeps `test.txt`).
#[test]
fn empty_working_dir() {
    let ts = FilesystemToolSet::new("", Opts::default());
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        ts.resolve_path("test.txt"),
        crate::support::ignore::lexical_abs(&cwd.join("test.txt"))
    );
    let d = tempfile::tempdir().unwrap();
    let absolute = d.path().join("hosts");
    assert_eq!(ts.resolve_path(absolute.to_str().unwrap()), absolute);
}

/// Go `TestFilesystemTool_CreateDirectory`, `_Multiple`, `_Nested`, `_AlreadyExists`.
#[tokio::test]
async fn create_directory_cases() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs(d.path());
    let r = call(&ts, TOOL_NAME_MKDIR, json!({"paths": ["newdir"]})).await;
    assert!(
        r.output.contains("Directory created successfully") && d.path().join("newdir").is_dir()
    );
    let r = call(
        &ts,
        TOOL_NAME_MKDIR,
        json!({"paths": ["dir1", "dir2", "dir3"]}),
    )
    .await;
    for n in ["dir1", "dir2", "dir3"] {
        assert!(r.output.contains(n) && d.path().join(n).is_dir(), "{n}");
    }
    let r = call(&ts, TOOL_NAME_MKDIR, json!({"paths": ["a/b/c"]})).await;
    assert!(r.output.contains("Directory created successfully") && d.path().join("a/b/c").is_dir());
    std::fs::create_dir(d.path().join("existing")).unwrap();
    let r = call(&ts, TOOL_NAME_MKDIR, json!({"paths": ["existing"]})).await;
    assert!(
        r.output.contains("Directory created successfully"),
        "{}",
        r.output
    );
}

/// Go `TestFilesystemTool_RemoveDirectory` and its variants.
#[tokio::test]
async fn remove_directory_cases() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs(d.path());
    for n in ["toremove", "dir1", "dir2", "notempty", "m1", "m3"] {
        std::fs::create_dir(d.path().join(n)).unwrap();
    }
    write(d.path(), "notempty/file.txt", "content");
    write(d.path(), "file.txt", "content");

    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["toremove"]})).await;
    assert!(
        r.output.contains("Directory removed successfully") && !d.path().join("toremove").exists()
    );

    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["dir1", "dir2"]})).await;
    assert!(r.output.contains("dir1") && r.output.contains("dir2"));
    assert!(!d.path().join("dir1").exists() && !d.path().join("dir2").exists());

    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["notempty"]})).await;
    assert!(
        r.is_error
            && r.output.contains("Error removing directory")
            && d.path().join("notempty").is_dir()
    );

    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["nonexistent"]})).await;
    assert!(r.is_error && r.output.contains("Error"));

    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["file.txt"]})).await;
    assert!(r.is_error && r.output.to_lowercase().contains("directory"));

    let r = call(
        &ts,
        TOOL_NAME_RMDIR,
        json!({"paths": ["m1", "nonexistent", "m3"]}),
    )
    .await;
    assert!(r.is_error);
    assert!(!d.path().join("m1").exists());
    assert!(
        d.path().join("m3").is_dir(),
        "processing stops at the first error"
    );
}

/// Go `TestFilesystemTool_RootedWriteRefusesSymlinkSwap`.
#[cfg(unix)]
#[test]
fn rooted_write_refuses_symlink_swap() {
    let wd = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = wd.path().join("report.txt");
    std::fs::write(&target, "legit").unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "untouched").unwrap();
    let ts = fs_allow_dot(wd.path());
    let resolved = ts.resolve_and_check_path("report.txt").unwrap();
    std::fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(&secret, &target).unwrap();
    assert!(ts.write(&resolved, b"PWNED").is_err());
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "untouched");
}

/// Go `TestFilesystemTool_RootedReadRefusesSymlinkSwap`.
#[cfg(unix)]
#[test]
fn rooted_read_refuses_symlink_swap() {
    let wd = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = wd.path().join("report.txt");
    std::fs::write(&target, "legit").unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "CONFIDENTIAL").unwrap();
    let ts = fs_allow_dot(wd.path());
    let resolved = ts.resolve_and_check_path("report.txt").unwrap();
    std::fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(&secret, &target).unwrap();
    assert!(ts.read(&resolved).is_err());
}

/// Go `TestFilesystemTool_StaticCheckRejectsExistingSymlink`.
#[cfg(unix)]
#[test]
fn static_check_rejects_existing_symlink() {
    let wd = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "CONFIDENTIAL").unwrap();
    std::os::unix::fs::symlink(&secret, wd.path().join("report.txt")).unwrap();
    assert!(fs_allow_dot(wd.path())
        .resolve_and_check_path("report.txt")
        .is_err());
}

/// Go `TestFilesystemTool_RootedListDirRefusesSymlinkSwap` (via the handler).
#[cfg(unix)]
#[tokio::test]
async fn rooted_list_dir_refuses_symlink_swap() {
    let wd = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("leaked-marker"), "").unwrap();
    let sub = wd.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let ts = fs_allow_dot(wd.path());
    let resolved = ts.resolve_and_check_path("sub").unwrap();
    std::fs::remove_dir(&sub).unwrap();
    std::os::unix::fs::symlink(outside.path(), &sub).unwrap();
    let r = call(
        &ts,
        TOOL_NAME_LIST_DIRECTORY,
        json!({"path": resolved.to_str().unwrap()}),
    )
    .await;
    assert!(r.is_error, "{}", r.output);
    assert!(!r.output.contains("leaked-marker"));
}
