//! Port of `pkg/tools/builtin/git/git_test.go` (19 tests).
//!
//! Go builds fixture repositories with go-git; the port builds them with the
//! `git` CLI (fixed author/committer and dates, so output is stable). Every
//! test is skipped when `git` is not installed, as Go's linked-worktree test
//! already is.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use super::*;

const FIXED_DATE: &str = "2026-01-02T03:04:05Z";

fn have_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

macro_rules! require_git {
    () => {
        if !have_git() {
            eprintln!("skipping: git is not installed");
            return;
        }
    };
}

fn ctx() -> Context {
    Context::background()
}

/// Runs git in `dir` as Alice at `date`; returns trimmed stdout.
fn run_at(dir: &Path, date: &str, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_AUTHOR_NAME", "Alice")
        .env("GIT_AUTHOR_EMAIL", "alice@example.com")
        .env("GIT_COMMITTER_NAME", "Alice")
        .env("GIT_COMMITTER_EMAIL", "alice@example.com")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn run(dir: &Path, args: &[&str]) -> String {
    run_at(dir, FIXED_DATE, args)
}

/// Go `newRepo`.
fn new_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    run(
        dir.path(),
        &["-c", "init.defaultBranch=master", "init", "-q"],
    );
    dir
}

/// Go `addCommit`: writes, stages and commits the files; returns the hash.
fn add_commit(dir: &Path, files: &[(&str, &str)], msg: &str) -> String {
    for (name, content) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        run(dir, &["add", "--", name]);
    }
    run(dir, &["commit", "-q", "-m", msg]);
    run(dir, &["rev-parse", "HEAD"])
}

fn tool(dir: &Path) -> Arc<GitToolSet> {
    GitToolSet::new(dir)
}

// Go TestGitUnbornHead.
#[tokio::test]
async fn unborn_head() {
    require_git!();
    let dir = new_repo();
    let r = tool(dir.path()).status(&ctx()).await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("no commits yet"), "{}", r.output);
    let r = tool(dir.path()).log(&ctx(), LogArgs::default()).await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("No commits yet"));
}

// Go TestGitLogLimitIsCapped.
#[tokio::test]
async fn log_limit_is_capped() {
    require_git!();
    let dir = new_repo();
    for i in 0..=MAX_LOG_LIMIT {
        run(
            dir.path(),
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("commit {i}"),
            ],
        );
    }
    let r = tool(dir.path())
        .log(
            &ctx(),
            LogArgs {
                limit: 1_000_000,
                ..Default::default()
            },
        )
        .await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(
        r.output.trim_end_matches('\n').split('\n').count(),
        MAX_LOG_LIMIT
    );
}

// Go TestGitLogPathFilter.
#[tokio::test]
async fn log_path_filter() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "1\n")], "touch a");
    add_commit(dir.path(), &[("b.txt", "1\n")], "touch b");
    let r = tool(dir.path())
        .log(
            &ctx(),
            LogArgs {
                path: "b.txt".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("touch b"));
    assert!(!r.output.contains("touch a"));
}

fn check_log(output: &str, want: &[&str], not_want: &[&str], case: &str) {
    for m in want {
        assert!(output.contains(m), "{case}: missing {m:?} in {output}");
    }
    for m in not_want {
        assert!(!output.contains(m), "{case}: unexpected {m:?} in {output}");
    }
}

// Go TestGitLogPathFilterDirectory (5 subcases).
#[tokio::test]
async fn log_path_filter_directory() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("README.md", "1\n")], "touch readme");
    add_commit(dir.path(), &[("src/a.txt", "1\n")], "touch src a");
    add_commit(dir.path(), &[("src/sub/b.txt", "1\n")], "touch src sub b");
    add_commit(dir.path(), &[("srcs.txt", "1\n")], "touch srcs");

    let all = [
        "touch readme",
        "touch src a",
        "touch src sub b",
        "touch srcs",
    ];
    for (name, path, want, not_want) in [
        (
            "directory",
            "src",
            vec!["touch src a", "touch src sub b"],
            vec!["touch readme", "touch srcs"],
        ),
        (
            "directory with trailing slash",
            "src/",
            vec!["touch src a", "touch src sub b"],
            vec!["touch readme", "touch srcs"],
        ),
        (
            "nested directory",
            "src/sub",
            vec!["touch src sub b"],
            vec!["touch readme", "touch src a", "touch srcs"],
        ),
        (
            "file with leading dot slash",
            "./src/a.txt",
            vec!["touch src a"],
            vec!["touch readme", "touch src sub b", "touch srcs"],
        ),
        ("repository root", ".", all.to_vec(), vec![]),
    ] {
        let r = tool(dir.path())
            .log(
                &ctx(),
                LogArgs {
                    path: path.into(),
                    ..Default::default()
                },
            )
            .await;
        assert!(!r.is_error, "{name}: {}", r.output);
        check_log(&r.output, &want, &not_want, name);
    }
}

// Go TestGitLogPathFilterMergeHistory (3 subcases): by commit time the
// README-only commit sits between the merge and the src commit; a merge
// equal to one parent at the path is not a change to it.
#[tokio::test]
async fn log_path_filter_merge_history() {
    require_git!();
    let dir = new_repo();
    let d = dir.path();
    let at = |minutes: u32| format!("2026-01-02T03:{:02}:05Z", 4 + minutes);
    let write = |name: &str, content: &str| {
        let p = d.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
        run(d, &["add", "--", name]);
    };

    write("README.md", "1\n");
    run_at(d, &at(0), &["commit", "-q", "-m", "add readme"]);
    let base = run(d, &["rev-parse", "HEAD"]);
    write("src/a.txt", "1\n");
    run_at(d, &at(1), &["commit", "-q", "-m", "add src a"]);
    let older = run(d, &["rev-parse", "HEAD"]);
    run(d, &["checkout", "-q", "-f", &base]);
    write("README.md", "2\n");
    run_at(d, &at(2), &["commit", "-q", "-m", "edit readme"]);
    let newer = run(d, &["rev-parse", "HEAD"]);
    write("src/a.txt", "1\n");
    let tree = run(d, &["write-tree"]);
    let merge = run_at(
        d,
        &at(3),
        &[
            "commit-tree",
            &tree,
            "-p",
            &newer,
            "-p",
            &older,
            "-m",
            "merge src branch",
        ],
    );
    run(d, &["update-ref", "HEAD", &merge]);

    for (path, want, not_want) in [
        (
            "src",
            vec!["add src a"],
            vec!["add readme", "edit readme", "merge src branch"],
        ),
        (
            "src/a.txt",
            vec!["add src a"],
            vec!["add readme", "edit readme", "merge src branch"],
        ),
        (
            "README.md",
            vec!["add readme", "edit readme"],
            vec!["add src a", "merge src branch"],
        ),
    ] {
        let r = tool(d)
            .log(
                &ctx(),
                LogArgs {
                    path: path.into(),
                    ..Default::default()
                },
            )
            .await;
        assert!(!r.is_error, "{path}: {}", r.output);
        check_log(&r.output, &want, &not_want, path);
    }
}

// Go TestGitShowExplicitAndInvalidRef.
#[tokio::test]
async fn show_explicit_and_invalid_ref() {
    require_git!();
    let dir = new_repo();
    let first = add_commit(dir.path(), &[("a.txt", "1\n")], "first commit");
    add_commit(dir.path(), &[("a.txt", "2\n")], "second commit");
    let r = tool(dir.path())
        .show(&ctx(), ShowArgs { reference: first })
        .await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("first commit"));
    assert!(!r.output.contains("second commit"));
    let bad = tool(dir.path())
        .show(
            &ctx(),
            ShowArgs {
                reference: "no-such-ref".into(),
            },
        )
        .await;
    assert!(bad.is_error);
}

// Go TestGitBlameAtRev.
#[tokio::test]
async fn blame_at_rev() {
    require_git!();
    let dir = new_repo();
    let first = add_commit(dir.path(), &[("a.txt", "original\n")], "first");
    add_commit(dir.path(), &[("a.txt", "rewritten\n")], "second");
    let r = tool(dir.path())
        .blame(
            &ctx(),
            BlameArgs {
                path: "a.txt".into(),
                rev: first,
            },
        )
        .await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("original"));
    assert!(!r.output.contains("rewritten"));
}

// Go TestGitBlameTruncates.
#[tokio::test]
async fn blame_truncates() {
    require_git!();
    let dir = new_repo();
    let big: String = (0..MAX_BLAME_LINES + 50)
        .map(|i| format!("line {i}\n"))
        .collect();
    add_commit(dir.path(), &[("big.txt", &big)], "add big");
    let r = tool(dir.path())
        .blame(
            &ctx(),
            BlameArgs {
                path: "big.txt".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!r.is_error, "{}", r.output);
    assert!(
        r.output.contains("... (50 more lines truncated)"),
        "{}",
        r.output
    );
}

// Go TestCreateToolSetUsesWorkingDir.
#[tokio::test]
async fn create_uses_working_dir() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "x\n")], "initial");
    let ts = GitToolSet::create(&dir.path().to_string_lossy()).unwrap();
    assert_eq!(ts.tools(&ctx()).await.unwrap().len(), 5);
    assert!(!ts.status(&ctx()).await.is_error);
}

// Go TestGitStatus.
#[tokio::test]
async fn status_lists_changes() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "hello\nworld\n")], "initial");
    std::fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "new\n").unwrap();
    let r = tool(dir.path()).status(&ctx()).await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains(" M a.txt"), "{}", r.output);
    assert!(r.output.contains("?? b.txt"), "{}", r.output);
    assert!(r.output.contains("2 changed file(s)"), "{}", r.output);
}

// Go TestGitStatusClean.
#[tokio::test]
async fn status_clean() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "x\n")], "initial");
    let r = tool(dir.path()).status(&ctx()).await;
    assert!(!r.is_error);
    assert!(r.output.contains("clean"));
    assert!(r.output.starts_with("On branch master\n"), "{}", r.output);
}

// Go TestGitLog.
#[tokio::test]
async fn log_lists_commits_and_limits() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "1\n")], "first commit");
    add_commit(dir.path(), &[("a.txt", "2\n")], "second commit");
    let r = tool(dir.path()).log(&ctx(), LogArgs::default()).await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("first commit"));
    assert!(r.output.contains("second commit"));
    assert!(r.output.contains("  2026-01-02  Alice  "), "{}", r.output);
    let r = tool(dir.path())
        .log(
            &ctx(),
            LogArgs {
                limit: 1,
                ..Default::default()
            },
        )
        .await;
    assert!(r.output.contains("second commit"));
    assert!(!r.output.contains("first commit"));
}

// Go TestGitBranches.
#[tokio::test]
async fn branches_mark_current() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "x\n")], "initial");
    run(dir.path(), &["branch", "feature"]);
    let r = tool(dir.path()).branches(&ctx()).await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(r.output, "  feature\n* master\n");
}

// Go TestGitShow.
#[tokio::test]
async fn show_head() {
    require_git!();
    let dir = new_repo();
    let head = add_commit(dir.path(), &[("a.txt", "one\ntwo\n")], "add a.txt");
    let r = tool(dir.path()).show(&ctx(), ShowArgs::default()).await;
    assert!(!r.is_error, "{}", r.output);
    let want = format!(
        "commit {head}\nAuthor: Alice <alice@example.com>\nDate:   2026-01-02 03:04:05 +0000\n\nadd a.txt\n\nChanged files:\n  a.txt (+2, -0)\n"
    );
    assert_eq!(r.output, want);
}

// Go TestGitBlame.
#[tokio::test]
async fn blame_lines() {
    require_git!();
    let dir = new_repo();
    let head = add_commit(dir.path(), &[("a.txt", "line one\nline two\n")], "initial");
    let r = tool(dir.path())
        .blame(
            &ctx(),
            BlameArgs {
                path: "a.txt".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!r.is_error, "{}", r.output);
    let want = format!(
        "{short} alice@example.com       1| line one\n{short} alice@example.com       2| line two\n",
        short = &head[..8]
    );
    assert_eq!(r.output, want);
}

// Go TestGitBlameRequiresPath.
#[tokio::test]
async fn blame_requires_path() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "x\n")], "initial");
    let r = tool(dir.path()).blame(&ctx(), BlameArgs::default()).await;
    assert!(r.is_error);
    assert_eq!(r.output, "Error: path is required.");
}

// Go TestGitLinkedWorktree (2 × 2 subcases): a linked worktree (and a
// subdirectory of it) sees its own HEAD, changes and history, attached or
// detached.
#[tokio::test]
async fn linked_worktree() {
    require_git!();
    let dir = new_repo();
    add_commit(
        dir.path(),
        &[("a.txt", "parent content\n")],
        "parent commit",
    );
    let parent_branch = run(dir.path(), &["symbolic-ref", "--short", "HEAD"]);

    let holder = tempfile::tempdir().unwrap();
    let linked = holder.path().join("linked");
    run(
        dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            &linked.to_string_lossy(),
        ],
    );
    let linked_head = add_commit(&linked, &[("a.txt", "linked content\n")], "linked commit");

    std::fs::write(dir.path().join("parent-only.txt"), "parent\n").unwrap();
    std::fs::write(linked.join("linked-only.txt"), "linked\n").unwrap();
    std::fs::write(linked.join("a.txt"), "uncommitted\n").unwrap();
    let subdir = linked.join("nested");
    std::fs::create_dir(&subdir).unwrap();

    for detached in [false, true] {
        let branch = if detached {
            run(&linked, &["checkout", "-q", "--detach"]);
            "(detached HEAD)"
        } else {
            "linked"
        };
        for wd in [&linked, &subdir] {
            let case = format!("{branch}/{}", wd.file_name().unwrap().to_string_lossy());
            let t = GitToolSet::create(&wd.to_string_lossy()).unwrap();

            let status = t.status(&ctx()).await;
            assert!(!status.is_error, "{case}: {}", status.output);
            assert!(
                status.output.contains(&format!("On branch {branch}")),
                "{case}: {}",
                status.output
            );
            assert!(
                status.output.contains(" M a.txt"),
                "{case}: {}",
                status.output
            );
            assert!(status.output.contains("linked-only.txt"), "{case}");
            assert!(!status.output.contains("parent-only.txt"), "{case}");

            let log = t.log(&ctx(), LogArgs::default()).await;
            assert!(!log.is_error, "{case}: {}", log.output);
            assert!(log.output.contains("linked commit"), "{case}");
            assert!(log.output.contains("parent commit"), "{case}");

            let branches = t.branches(&ctx()).await;
            assert!(!branches.is_error, "{case}: {}", branches.output);
            assert!(branches.output.contains(&parent_branch), "{case}");
            assert!(branches.output.contains("linked"), "{case}");
            if detached {
                assert!(
                    !branches.output.contains('*'),
                    "{case}: {}",
                    branches.output
                );
            } else {
                assert!(
                    branches.output.contains("* linked"),
                    "{case}: {}",
                    branches.output
                );
            }

            let show = t.show(&ctx(), ShowArgs::default()).await;
            assert!(!show.is_error, "{case}: {}", show.output);
            assert!(show.output.contains(&linked_head), "{case}");
            assert!(show.output.contains("linked commit"), "{case}");
            assert!(show.output.contains("a.txt"), "{case}");

            let blame = t
                .blame(
                    &ctx(),
                    BlameArgs {
                        path: "a.txt".into(),
                        ..Default::default()
                    },
                )
                .await;
            assert!(!blame.is_error, "{case}: {}", blame.output);
            assert!(blame.output.contains("linked content"), "{case}");
            assert!(!blame.output.contains("parent content"), "{case}");
            assert!(!blame.output.contains("uncommitted"), "{case}");
        }
    }
}

// Go TestGitNotARepo.
#[tokio::test]
async fn not_a_repo() {
    require_git!();
    let dir = tempfile::tempdir().unwrap();
    let r = tool(dir.path()).status(&ctx()).await;
    assert!(r.is_error);
    assert!(
        r.output.starts_with("Error: opening git repository at"),
        "{}",
        r.output
    );
}

// Go TestGitToolSetInterfaces.
#[tokio::test]
async fn toolset_interfaces() {
    let ts = GitToolSet::new(std::env::temp_dir());
    let tools = ts.tools(&ctx()).await.unwrap();
    assert_eq!(tools.len(), 5);
    assert!(!ts.instructions().is_empty());
    let names: BTreeMap<&str, &Tool> = tools.iter().map(|t| (t.name.as_str(), t)).collect();
    for name in [
        TOOL_NAME_GIT_STATUS,
        TOOL_NAME_GIT_LOG,
        TOOL_NAME_GIT_BRANCHES,
        TOOL_NAME_GIT_SHOW,
        TOOL_NAME_GIT_BLAME,
    ] {
        let t = names[name];
        assert_eq!(t.category, "git");
        assert_eq!(t.annotations.read_only_hint, Some(true));
        assert!(t.add_description_parameter);
    }
}

// Port-side: repository paths and revisions are passed literally, never as
// options or pathspec magic.
#[tokio::test]
async fn option_like_inputs_are_literal() {
    require_git!();
    let dir = new_repo();
    add_commit(dir.path(), &[("a.txt", "x\n")], "initial");
    let r = tool(dir.path())
        .show(
            &ctx(),
            ShowArgs {
                reference: "--output=/tmp/pwned".into(),
            },
        )
        .await;
    assert!(r.is_error, "{}", r.output);
    let r = tool(dir.path())
        .log(
            &ctx(),
            LogArgs {
                path: ":(glob)**".into(),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(r.output, "No commits found.");
}

#[test]
fn clean_path_matches_go() {
    for (input, want) in [
        ("src/", "src"),
        ("./src/a.txt", "src/a.txt"),
        (".", "."),
        ("a/../b", "b"),
        ("../x", "../x"),
        ("/a//b/", "/a/b"),
    ] {
        assert_eq!(clean_path(input), want, "{input}");
    }
}
