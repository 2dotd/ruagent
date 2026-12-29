//! Ports of `filesystem_test.go`, `filesystem_paths_test.go`,
//! `agentsignore_test.go` and `editfile_meta_test.go` (behavioural subset).

use std::path::Path;

use ruagent_core::tools::NoopRuntime;

use super::*;

fn ctx() -> Context {
    Context::background()
}

fn fs_at(dir: &Path) -> Arc<FilesystemToolSet> {
    FilesystemToolSet::new(dir, Opts::default())
}

async fn call(ts: &Arc<FilesystemToolSet>, name: &str, args: Value) -> ToolCallResult {
    let tools = ts.tools(&ctx()).await.unwrap();
    let t = tools.into_iter().find(|t| t.name == name).unwrap();
    t.handler.unwrap().call(&ctx(), &ToolCall::function("1", name, args.to_string()), &NoopRuntime).await.unwrap()
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[tokio::test]
async fn tools_have_display_names_and_object_schemas() {
    let d = tempfile::tempdir().unwrap();
    let tools = fs_at(d.path()).tools(&ctx()).await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, [TOOL_NAME_DIRECTORY_TREE, TOOL_NAME_EDIT_FILE, TOOL_NAME_LIST_DIRECTORY, TOOL_NAME_READ_FILE, TOOL_NAME_READ_MULTIPLE_FILES, TOOL_NAME_SEARCH_FILES_CONTENT, TOOL_NAME_WRITE_FILE, TOOL_NAME_MKDIR, TOOL_NAME_RMDIR]);
    for t in &tools {
        assert!(!t.annotations.title.is_empty());
        assert_eq!(t.parameters["type"], "object");
        assert_eq!(t.category, "filesystem");
    }
    let read = tools.iter().find(|t| t.name == TOOL_NAME_READ_FILE).unwrap();
    assert!(read.parameters["properties"]["line"].is_object() && read.parameters["properties"]["limit"].is_object());
}

#[test]
fn resolve_path_rows() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs_at(d.path());
    let base = crate::support::ignore::lexical_abs(d.path());
    assert_eq!(ts.resolve_path("a.txt"), base.join("a.txt"));
    assert_eq!(ts.resolve_path("."), base);
    assert_eq!(ts.resolve_path("sub/../b"), base.join("b"));
    let home = dirs::home_dir().unwrap();
    assert_eq!(ts.resolve_path("~/x"), crate::support::ignore::lexical_abs(&home.join("x")));
}

#[tokio::test]
async fn write_then_read_and_nested() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs_at(d.path());
    let r = call(&ts, TOOL_NAME_WRITE_FILE, json!({"path": "a/b/c.txt", "content": "hello\nworld"})).await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(r.output, "File written successfully: a/b/c.txt (11 bytes)");
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "a/b/c.txt"})).await;
    assert_eq!(r.output, "hello\nworld");
    assert_eq!(r.meta.unwrap()["lineCount"], 2);
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "missing.txt"})).await;
    assert!(r.is_error && r.output == "not found");
}

#[tokio::test]
async fn read_file_line_range() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("f.txt"), "l1\nl2\nl3\nl4\n").unwrap();
    let ts = fs_at(d.path());
    let rows = [
        (json!({"path": "f.txt", "line": 2, "limit": 2}), "l2\nl3\n"),
        (json!({"path": "f.txt", "line": 3}), "l3\nl4\n"),
        (json!({"path": "f.txt", "limit": 1}), "l1\n"),
        (json!({"path": "f.txt", "line": 99}), ""),
    ];
    for (args, want) in rows {
        let r = call(&ts, TOOL_NAME_READ_FILE, args.clone()).await;
        assert!(!r.is_error, "{args}: {}", r.output);
        assert_eq!(r.output, want, "{args}");
        assert_eq!(r.meta.unwrap()["lineCount"], 5, "{args}");
    }
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "f.txt", "line": 0})).await;
    assert!(r.is_error && r.output.contains("invalid line 0"));
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "f.txt", "limit": 0})).await;
    assert!(r.is_error && r.output.contains("invalid limit 0"));
}

#[tokio::test]
async fn read_file_line_range_long_line() {
    let d = tempfile::tempdir().unwrap();
    let long = "x".repeat(200_000);
    std::fs::write(d.path().join("f.txt"), format!("a\n{long}\nb")).unwrap();
    let r = call(&fs_at(d.path()), TOOL_NAME_READ_FILE, json!({"path": "f.txt", "line": 2, "limit": 1})).await;
    assert_eq!(r.output.len(), long.len() + 1);
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

#[tokio::test]
async fn read_image_file_and_line_range_rejected() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("i.png"), PNG).unwrap();
    let ts = fs_at(d.path());
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "i.png"})).await;
    assert!(!r.is_error);
    assert_eq!(r.images.len(), 1);
    assert_eq!(r.images[0].mime_type, "image/png");
    assert!(r.output.starts_with("Read image file i.png [image/png]"));
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "i.png", "line": 1})).await;
    assert!(r.is_error && r.output.contains("only supported for text files"));
}

#[tokio::test]
async fn read_multiple_files_text_and_json() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a"), "A").unwrap();
    let ts = fs_at(d.path());
    let r = call(&ts, TOOL_NAME_READ_MULTIPLE_FILES, json!({"paths": ["a", "nope"]})).await;
    assert_eq!(r.output, "=== a ===\nA\n\n=== nope ===\nnot found\n\n");
    let m = r.meta.unwrap();
    assert_eq!(m["files"][1]["error"], "not found");
    let r = call(&ts, TOOL_NAME_READ_MULTIPLE_FILES, json!({"paths": ["a"], "json": true})).await;
    assert_eq!(r.output, r#"[{"path":"a","content":"A"}]"#);
}

#[tokio::test]
async fn list_directory_rows() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs_at(d.path());
    let r = call(&ts, TOOL_NAME_LIST_DIRECTORY, json!({"path": "."})).await;
    assert!(r.output.starts_with("Directory is empty: "), "{}", r.output);
    std::fs::create_dir(d.path().join("sub")).unwrap();
    std::fs::write(d.path().join("f.txt"), "").unwrap();
    let r = call(&ts, TOOL_NAME_LIST_DIRECTORY, json!({"path": "."})).await;
    assert_eq!(r.output, "FILE f.txt\nDIR  sub\n");
    let m = r.meta.unwrap();
    assert_eq!(m, json!({"files": ["f.txt"], "dirs": ["sub"], "truncated": false}));
}

#[tokio::test]
async fn edit_file_success_crlf_and_errors() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs_at(d.path());
    std::fs::write(d.path().join("f.txt"), "one\ntwo\nthree\n").unwrap();
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "f.txt", "edits": [{"oldText": "two", "newText": "2"}]})).await;
    assert_eq!(r.output, "File edited successfully. Replaced 3 characters");
    assert_eq!(std::fs::read_to_string(d.path().join("f.txt")).unwrap(), "one\n2\nthree\n");
    let m = r.meta.unwrap();
    assert_eq!((m["added"].as_u64(), m["removed"].as_u64()), (Some(1), Some(1)));
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "f.txt", "edits": [{"oldText": "one", "newText": "1"}, {"oldText": "three", "newText": "3"}]})).await;
    assert_eq!(r.output, "File edited successfully. Changes:\nEdit 1: Replaced 3 characters\nEdit 2: Replaced 5 characters");
    std::fs::write(d.path().join("c.txt"), "a\r\nb\r\n").unwrap();
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "c.txt", "edits": [{"oldText": "a\nb\n", "newText": "x\ny\n"}]})).await;
    assert!(!r.is_error);
    assert_eq!(std::fs::read_to_string(d.path().join("c.txt")).unwrap(), "x\r\ny\r\n");
    std::fs::write(d.path().join("dup.txt"), "x\nx\n").unwrap();
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "dup.txt", "edits": [{"oldText": "x", "newText": "y"}]})).await;
    assert!(r.is_error && r.output.contains("more than once"));
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "dup.txt", "edits": [{"oldText": "", "newText": "y"}]})).await;
    assert!(r.is_error && r.output.contains("oldText must not be empty"));
    assert_eq!(std::fs::read_to_string(d.path().join("dup.txt")).unwrap(), "x\nx\n");
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "missing.txt", "edits": [{"oldText": "a", "newText": "b"}]})).await;
    assert!(r.is_error && r.output.starts_with("Error reading file:"));
}

#[tokio::test]
async fn search_files_content_rows() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.txt"), "hello world\nnothing\nhello again").unwrap();
    std::fs::write(d.path().join("b.log"), "hello log").unwrap();
    std::fs::write(d.path().join("bin.dat"), b"hello\0binary").unwrap();
    let ts = fs_at(d.path());
    let r = call(&ts, TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "hello"})).await;
    let lines: Vec<_> = r.output.lines().collect();
    assert_eq!(lines.len(), 3, "{}", r.output);
    assert!(lines[0].ends_with("a.txt:1:1: hello world"), "{}", lines[0]);
    assert!(lines[1].ends_with("a.txt:3:1: hello again"));
    assert_eq!(r.meta.unwrap(), json!({"matchCount": 3, "fileCount": 2}));
    let r = call(&ts, TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "hel+o (w|a)", "is_regex": true, "excludePatterns": ["*.log"]})).await;
    assert_eq!(r.output.lines().count(), 2);
    let r = call(&ts, TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "zzz"})).await;
    assert_eq!(r.output, "No results found");
    let r = call(&ts, TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "(", "is_regex": true})).await;
    assert!(r.is_error && r.output.starts_with("Invalid regex pattern:"));
    let r = call(&ts, TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "^$", "is_regex": true})).await;
    assert_eq!(r.output, "No results found", "no empty lines in the fixtures");
}

#[tokio::test]
async fn search_output_is_capped_and_previews_are_char_safe() {
    let d = tempfile::tempdir().unwrap();
    let line = format!("{}needle{}\n", "é".repeat(60), "ü".repeat(60));
    std::fs::write(d.path().join("big.txt"), line.repeat(20_000)).unwrap();
    let r = call(&fs_at(d.path()), TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "needle"})).await;
    assert!(r.output.ends_with("exclude patterns.]"));
    assert!(r.output.len() < MAX_SEARCH_OUTPUT_BYTES + 4096);
}

#[test]
fn is_binary_content_rows() {
    assert!(!is_binary(b""));
    assert!(!is_binary(b"plain text\n"));
    assert!(is_binary(b"a\0b"));
    // Go `TestIsBinaryContent` rows.
    assert!(!is_binary("Résumé\n".as_bytes()));
    assert!(is_binary(&[0x7f, b'E', b'L', b'F', 0, 1, 1, 0]));
    assert!(is_binary(b"\x89PNG\r\n\x1a\n"));
    assert!(is_binary(b"%PDF-1.7\nfindme\n"));
    // A UTF-16 BOM sniffs as text/plain in Go's DetectContentType.
    assert!(!is_binary(&[0xFF, 0xFE, 0x41, 0x42]));
    assert!(!is_binary("éé".as_bytes().split_last().unwrap().1), "truncated multibyte is text");
}

#[test]
fn match_exclude_pattern_rows() {
    let rows = [
        (".git/*", ".git/config", true),
        (".git/*", ".git", true),
        ("*.log", "a/b/c.log", true),
        ("node_modules", "node_modules/x/y.js", true),
        ("src/*.go", "src/main.go", true),
        ("src/*.go", "lib/main.go", false),
        ("*.txt", "a.md", false),
    ];
    for (p, rel, want) in rows {
        assert_eq!(match_exclude_pattern(p, rel), want, "{p} {rel}");
    }
}

fn git_repo(dir: &Path) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
}

#[tokio::test]
async fn vcs_ignore_default_on_and_disabled() {
    let d = tempfile::tempdir().unwrap();
    git_repo(d.path());
    std::fs::write(d.path().join(".gitignore"), "*.log\nignored/\n").unwrap();
    std::fs::write(d.path().join("keep.txt"), "find me").unwrap();
    std::fs::write(d.path().join("x.log"), "find me").unwrap();
    std::fs::create_dir(d.path().join("ignored")).unwrap();
    std::fs::write(d.path().join("ignored").join("y.txt"), "find me").unwrap();
    let on = FilesystemToolSet::new(d.path(), Opts::default().with_ignore_vcs(true));
    let r = call(&on, TOOL_NAME_LIST_DIRECTORY, json!({"path": "."})).await;
    assert!(!r.output.contains(".git\n") && !r.output.contains("x.log") && !r.output.contains("ignored"), "{}", r.output);
    let r = call(&on, TOOL_NAME_SEARCH_FILES_CONTENT, json!({"path": ".", "query": "find me"})).await;
    assert_eq!(r.output.lines().count(), 1, "{}", r.output);
    let r = call(&on, TOOL_NAME_DIRECTORY_TREE, json!({"path": "."})).await;
    assert!(!r.output.contains("x.log") && !r.output.contains("\".git\""), "{}", r.output);
    let off = FilesystemToolSet::new(d.path(), Opts::default().with_ignore_vcs(false));
    let r = call(&off, TOOL_NAME_LIST_DIRECTORY, json!({"path": "."})).await;
    assert!(r.output.contains("x.log") && r.output.contains(".git"));
}

#[tokio::test]
async fn directory_tree_meta() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("s")).unwrap();
    std::fs::write(d.path().join("s").join("f"), "").unwrap();
    let r = call(&fs_at(d.path()), TOOL_NAME_DIRECTORY_TREE, json!({"path": "."})).await;
    let tree: Value = serde_json::from_str(&r.output).unwrap();
    assert_eq!(tree["type"], "directory");
    assert_eq!(tree["children"][0]["children"][0], json!({"name": "f", "type": "file"}));
    assert_eq!(r.meta.unwrap(), json!({"fileCount": 1, "dirCount": 2, "truncated": false}));
}

#[tokio::test]
async fn create_and_remove_directories() {
    let d = tempfile::tempdir().unwrap();
    let ts = fs_at(d.path());
    let r = call(&ts, TOOL_NAME_MKDIR, json!({"paths": ["a", "b/c/d"]})).await;
    assert_eq!(r.output, "Directory created successfully: a\nDirectory created successfully: b/c/d");
    assert!(d.path().join("b").join("c").join("d").is_dir());
    let r = call(&ts, TOOL_NAME_MKDIR, json!({"paths": ["a"]})).await;
    assert!(!r.is_error, "already exists is fine");
    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["a"]})).await;
    assert_eq!(r.output, "Directory removed successfully: a");
    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["b"]})).await;
    assert!(r.is_error && r.output.starts_with("Error removing directory b:"), "not empty");
    std::fs::write(d.path().join("file"), "").unwrap();
    let r = call(&ts, TOOL_NAME_RMDIR, json!({"paths": ["file"]})).await;
    assert!(r.is_error);
}

#[tokio::test]
async fn directory_batch_partial_failure_reports_completed_work() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("x")).unwrap();
    std::fs::create_dir(d.path().join("full")).unwrap();
    std::fs::write(d.path().join("full").join("f"), "").unwrap();
    let r = call(&fs_at(d.path()), TOOL_NAME_RMDIR, json!({"paths": ["x", "full", "later"]})).await;
    assert!(r.is_error);
    let lines: Vec<_> = r.output.lines().collect();
    assert_eq!(lines[0], "Directory removed successfully: x");
    assert!(lines[1].starts_with("Error removing directory full:"));
    assert_eq!(lines[2], "Stopped before: later");
}

#[tokio::test]
async fn edit_handler_refuses_well_formed_empty_old_text() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("t.txt"), "keep").unwrap();
    let r = call(&fs_at(d.path()), TOOL_NAME_EDIT_FILE, json!({"path": "t.txt", "edits": [{"oldText": "", "newText": "INJECTED"}]})).await;
    assert!(r.is_error);
    assert_eq!(std::fs::read_to_string(d.path().join("t.txt")).unwrap(), "keep");
}

#[tokio::test]
async fn edit_records_aggregate_diff_after_post_edit() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("f.txt"), "a\n").unwrap();
    let cmd = if cfg!(windows) { "Add-Content -Path $env:file -Value formatted" } else { "echo formatted >> \"$file\"" };
    let ts = FilesystemToolSet::new(d.path(), Opts::default().with_post_edit_commands(vec![PostEditConfig { path: "*.txt".into(), cmd: cmd.into() }]));
    assert!(ts.has_post_edit_commands());
    let r = call(&ts, TOOL_NAME_EDIT_FILE, json!({"path": "f.txt", "edits": [{"oldText": "a", "newText": "b"}]})).await;
    assert!(!r.is_error, "{}", r.output);
    let m = r.meta.unwrap();
    assert_eq!(m["added"], 2, "edit + formatter line: {m}");
}

// ---- allow/deny lists ----

#[tokio::test]
async fn default_is_unrestricted_and_allow_list_dot_is_working_dir() {
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("o.txt"), "o").unwrap();
    let free = fs_at(d.path());
    assert!(free.resolve_and_check_path(&s(&outside.path().join("o.txt"))).is_ok());
    let ts = FilesystemToolSet::new(d.path(), Opts::default().with_allow_list(vec![".".into()]));
    assert!(ts.resolve_and_check_path("inside.txt").is_ok());
    assert!(ts.resolve_and_check_path("new/dir/file.txt").is_ok(), "creatable paths are checked via ancestors");
    let e = ts.resolve_and_check_path(&s(&outside.path().join("o.txt"))).unwrap_err();
    assert!(e.contains("is outside the allowed directories (.)"), "{e}");
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": s(&outside.path().join("o.txt"))})).await;
    assert!(r.is_error && r.output.contains("outside the allowed directories"));
    let r = call(&ts, TOOL_NAME_WRITE_FILE, json!({"path": s(&outside.path().join("w.txt")), "content": "x"})).await;
    assert!(r.is_error);
    assert!(!outside.path().join("w.txt").exists());
}

#[tokio::test]
async fn deny_list_rejects_and_wins_over_allow_list() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("secret")).unwrap();
    let ts = FilesystemToolSet::new(d.path(), Opts::default().with_allow_list(vec![".".into()]).with_deny_list(vec!["secret".into()]));
    let e = ts.resolve_and_check_path("secret/key").unwrap_err();
    assert!(e.contains("is inside a denied directory (secret)"), "{e}");
    assert!(ts.resolve_and_check_path("public.txt").is_ok());
    let r = call(&ts, TOOL_NAME_LIST_DIRECTORY, json!({"path": "secret"})).await;
    assert!(r.is_error);
    let instructions = ts.instructions();
    assert!(instructions.contains("restricted to paths under: ."));
    assert!(instructions.contains("must not access paths under: secret"));
}

#[tokio::test]
async fn invalid_list_entry_disables_toolset() {
    let d = tempfile::tempdir().unwrap();
    let ts = FilesystemToolSet::new(d.path(), Opts::default().with_allow_list(vec!["$RUAGENT_SURELY_UNSET_VAR_X".into()]));
    let e = ts.resolve_and_check_path("a").unwrap_err();
    assert!(e.contains("disabled due to invalid allow/deny list"), "{e}");
}

#[cfg(unix)]
#[tokio::test]
async fn allow_list_symlink_escape_rejected() {
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("s.txt"), "s").unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
    let ts = FilesystemToolSet::new(d.path(), Opts::default().with_allow_list(vec![".".into()]));
    assert!(ts.resolve_and_check_path("link/s.txt").is_err());
    std::os::unix::fs::symlink(d.path().join("nowhere"), d.path().join("dangling")).unwrap();
    assert!(ts.resolve_and_check_path("dangling").unwrap_err().contains("cannot resolve symlink"));
}

// ---- .agentsignore ----

#[tokio::test]
async fn agents_ignore_blocks_access_and_hides_entries() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(".agentsignore"), "secret.txt\nprivate/\n!private/ok.txt\n").unwrap();
    std::fs::write(d.path().join("secret.txt"), "s").unwrap();
    std::fs::write(d.path().join("public.txt"), "p").unwrap();
    let wd = d.path().to_string_lossy().into_owned();
    let ts = FilesystemToolSet::new_from_config(&latest::Toolset { ignore_vcs: Some(false), ..Default::default() }, &wd).unwrap();
    assert_eq!(ts.agents_ignore_patterns(), ["secret.txt", "private/", "!private/ok.txt"]);
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "secret.txt"})).await;
    assert!(r.is_error && r.output.contains("is excluded by .agentsignore"), "{}", r.output);
    let r = call(&ts, TOOL_NAME_WRITE_FILE, json!({"path": "private/new.txt", "content": "x"})).await;
    assert!(r.is_error, "creation of a missing ignored path is blocked");
    let r = call(&ts, TOOL_NAME_LIST_DIRECTORY, json!({"path": "."})).await;
    assert_eq!(r.output, "FILE public.txt\n", "ignored entries and the file itself are hidden");
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "public.txt"})).await;
    assert_eq!(r.output, "p");
}

#[tokio::test]
async fn no_agents_ignore_leaves_behaviour_unchanged() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("secret.txt"), "s").unwrap();
    let wd = d.path().to_string_lossy().into_owned();
    let ts = FilesystemToolSet::new_from_config(&latest::Toolset::default(), &wd).unwrap();
    assert!(ts.agents_ignore_patterns().is_empty() || !ts.agents_ignore_patterns().contains(&"secret.txt".to_string()));
    let r = call(&ts, TOOL_NAME_READ_FILE, json!({"path": "secret.txt"})).await;
    assert_eq!(r.output, "s");
}

#[test]
fn meta_aliases_round_trip() {
    let m = ReadFileMeta { path: "p".into(), line_count: 3, error: String::new() };
    assert_eq!(serde_json::to_value(&m).unwrap(), json!({"path": "p", "lineCount": 3}));
    let a: ReadFileArgs = serde_json::from_value(json!({"path": "p", "line": 2})).unwrap();
    assert_eq!((a.line, a.limit), (Some(2), None));
}
