//! Ports of the `pkg/tools/builtin/skills` Go test files:
//! `skills_test.go`, `build_user_message_test.go`, `guard_test.go` and
//! `read_file_test.go`. `mcp_skills_test.go` is BLOCKED: Go's
//! `skills.MCPSkillProvider` has no ruagent counterpart (`ruagent-mcp`
//! implements no MCP skill discovery), so the MCP half of the toolset is
//! not ported (see the module header).
//!
//! Deviations from Go:
//! - No `nil` runtime: Rust handlers always receive `&dyn ToolRuntime`, so
//!   the "nil runtime" variants pass `&NoopRuntime` — the same fallback
//!   Go's `rt == nil` branch uses.
//! - `errors.Is(err, os.ErrNotExist)` becomes a message check
//!   ("No such file or directory"): the port formats io errors into the
//!   "reading file: ..." message instead of chaining them (precedent: the
//!   exit-error assertions in `skills/expand.rs`).
//! - Go's `assert.Same` pointer-identity checks on FindSkill become
//!   value checks (first match wins); the nil-receiver panic subtest has
//!   no Rust counterpart.
//! - Go's windows skips (`runtime.GOOS == "windows"`) become early
//!   returns; tests needing POSIX-only APIs (symlinks, file modes) are
//!   `#[cfg(unix)]`.
//! - Go subtests run in parallel; the Rust ports keep the subtest bodies
//!   as sequential loops inside one test (each iteration gets a fresh
//!   tempdir, so ordering is irrelevant).

use std::sync::Mutex as StdMutex;

use ruagent_core::tools::{NoopRuntime, ToolCall};

use super::*;

fn ctx() -> Context {
    Context::background()
}

fn cancelled_ctx() -> Context {
    let ctx = Context::background();
    let child = ctx.child();
    child.cancel.cancel();
    child
}

/// Go `confirmingRuntime`: records the actions the toolset asks approval
/// for and answers each with a canned verdict.
struct ConfirmingRuntime {
    runs: StdMutex<Vec<ConfirmedRun>>,
    deny: bool,
    reason: Option<Arc<Error>>,
}

impl ConfirmingRuntime {
    fn new() -> Self {
        Self {
            runs: StdMutex::new(Vec::new()),
            deny: false,
            reason: None,
        }
    }

    fn denying(reason: Error) -> Self {
        Self {
            runs: StdMutex::new(Vec::new()),
            deny: true,
            reason: Some(Arc::new(reason)),
        }
    }

    fn runs(&self) -> Vec<ConfirmedRun> {
        self.runs.lock().unwrap().clone()
    }
}

#[async_trait]
impl ToolRuntime for ConfirmingRuntime {
    async fn confirm_and_run(
        &self,
        ctx: &Context,
        run: ConfirmedRun,
        exec: ConfirmedExec,
    ) -> Result<String> {
        self.runs.lock().unwrap().push(run.clone());
        if self.deny {
            return Err(match &self.reason {
                Some(e) => errors::shared(e),
                None => Error::ConfirmationDenied,
            });
        }
        exec(ctx.clone(), run).await
    }
}

/// Go `checkingRuntime` (`guard_test.go`): a confirming runtime with an
/// overridden `CheckSkillContent`.
struct CheckingRuntime {
    confirming: ConfirmingRuntime,
    check: Arc<dyn Fn(SkillContent) -> Result<()> + Send + Sync>,
}

impl CheckingRuntime {
    fn with_check(check: impl Fn(SkillContent) -> Result<()> + Send + Sync + 'static) -> Self {
        Self {
            confirming: ConfirmingRuntime::new(),
            check: Arc::new(check),
        }
    }
}

#[async_trait]
impl ToolRuntime for CheckingRuntime {
    async fn check_skill_content(&self, _ctx: &Context, content: SkillContent) -> Result<()> {
        (self.check)(content)
    }

    async fn confirm_and_run(
        &self,
        ctx: &Context,
        run: ConfirmedRun,
        exec: ConfirmedExec,
    ) -> Result<String> {
        self.confirming.confirm_and_run(ctx, run, exec).await
    }
}

// ---------------------------------------------------------------------------
// skills_test.go
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_skills_toolset_read_skill_content_local() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "# Local Skill\nDo the thing.").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "local-skill".into(),
            description: "A local skill".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        "",
    );

    let content = st
        .read_skill_content(&ctx(), "local-skill", &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert_eq!(content, "# Local Skill\nDo the thing.");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_not_found() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "exists".into(),
            description: "Exists".into(),
            file_path: "/tmp/nonexistent".into(),
            ..Default::default()
        }],
        "",
    );

    let err = st
        .read_skill_content(&ctx(), "does-not-exist", &ConfirmingRuntime::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("SKILL.md"), "# Main").unwrap();
    std::fs::create_dir(dir.path().join("references")).unwrap();
    std::fs::write(dir.path().join("references").join("FORMS.md"), "# Forms Reference").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "my-skill".into(),
            description: "My skill".into(),
            file_path: dir.path().join("SKILL.md").to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            files: vec!["SKILL.md".into(), "references/FORMS.md".into()],
            ..Default::default()
        }],
        "",
    );

    let content = st
        .read_skill_file(&ctx(), "my-skill", "references/FORMS.md", &NoopRuntime)
        .await
        .unwrap();
    assert_eq!(content, "# Forms Reference");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_file_path_traversal() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("SKILL.md"), "# Main").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "my-skill".into(),
            description: "My skill".into(),
            file_path: dir.path().join("SKILL.md").to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        "",
    );

    for path in [
        "../../../etc/passwd",
        "/etc/passwd",
        "\\etc\\passwd",
        "",
        "references/../SKILL.md",
        "references/file..md",
    ] {
        let err = st
            .read_skill_file(&ctx(), "my-skill", path, &NoopRuntime)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid file path"), "path: {path:?}: {err}");
    }
}

#[tokio::test]
async fn test_skills_toolset_read_skill_file_skill_not_found() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "exists".into(),
            description: "Exists".into(),
            file_path: "/tmp/test".into(),
            ..Default::default()
        }],
        "",
    );

    let err = st
        .read_skill_file(&ctx(), "nonexistent", "SKILL.md", &NoopRuntime)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");
}

#[test]
fn test_skills_toolset_instructions() {
    let st = SkillsToolSet::new(
        vec![
            Skill {
                name: "skill-a".into(),
                description: "Does A".into(),
                ..Default::default()
            },
            Skill {
                name: "skill-b".into(),
                description: "Does B".into(),
                files: vec!["SKILL.md".into(), "references/HELP.md".into()],
                ..Default::default()
            },
        ],
        "",
    );

    let instructions = st.instructions();

    assert!(instructions.contains("read_skill"));
    assert!(instructions.contains("read_skill_file"));
    assert!(instructions.contains("<available_skills>"));
    assert!(instructions.contains("<name>skill-a</name>"));
    assert!(instructions.contains("<description>Does A</description>"));
    assert!(instructions.contains("<name>skill-b</name>"));
    assert!(instructions.contains("<description>Does B</description>"));
    assert!(instructions.contains("<files>references/HELP.md</files>"));
    // Should NOT contain file system paths
    assert!(!instructions.contains("FilePath"));
}

#[test]
fn test_skills_toolset_instructions_no_files() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "simple".into(),
            description: "Simple skill".into(),
            ..Default::default()
        }],
        "",
    );

    let instructions = st.instructions();

    assert!(instructions.contains("read_skill"));
    assert!(!instructions.contains("read_skill_file"));
    assert!(!instructions.contains("<files>"));
}

#[test]
fn test_skills_toolset_instructions_empty() {
    assert!(SkillsToolSet::new(Vec::new(), "").instructions().is_empty());
    assert!(SkillsToolSet::new(vec![], "").instructions().is_empty());
}

#[tokio::test]
async fn test_skills_toolset_tools_with_files() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "test".into(),
            description: "Test skill".into(),
            files: vec!["SKILL.md".into(), "references/HELP.md".into()],
            ..Default::default()
        }],
        "",
    );

    let defs = st.tools(&ctx()).await.unwrap();
    assert_eq!(defs.len(), 2);

    assert_eq!(defs[0].name, TOOL_NAME_READ_SKILL);
    assert_eq!(defs[1].name, TOOL_NAME_READ_SKILL_FILE);
}

#[tokio::test]
async fn test_skills_toolset_tools_without_files() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "test".into(),
            description: "Test skill".into(),
            ..Default::default()
        }],
        "",
    );

    let defs = st.tools(&ctx()).await.unwrap();
    assert_eq!(defs.len(), 1);

    assert_eq!(defs[0].name, TOOL_NAME_READ_SKILL);
}

#[tokio::test]
async fn test_skills_toolset_tools_empty() {
    let st = SkillsToolSet::new(Vec::new(), "");

    let defs = st.tools(&ctx()).await.unwrap();
    assert!(defs.is_empty());
}

#[test]
fn test_skills_toolset_skills() {
    let input = vec![
        Skill {
            name: "a".into(),
            description: "A".into(),
            ..Default::default()
        },
        Skill {
            name: "b".into(),
            description: "B".into(),
            ..Default::default()
        },
    ];
    let st = SkillsToolSet::new(input.clone(), "");

    assert_eq!(st.skills(), input);
}

#[tokio::test]
async fn test_skills_toolset_handle_read_skill() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "skill instructions").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "test-skill".into(),
            description: "Test".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        "",
    );

    let list = st.tools(&ctx()).await.unwrap();
    let call = ToolCall::function("call-1", TOOL_NAME_READ_SKILL, r#"{"name":"test-skill"}"#);
    let result = list[0]
        .handler
        .clone()
        .expect("handler")
        .call(&ctx(), &call, &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("skill instructions"));
}

#[tokio::test]
async fn test_skills_toolset_handle_read_skill_not_found() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "exists".into(),
            description: "Exists".into(),
            file_path: "/tmp/test".into(),
            ..Default::default()
        }],
        "",
    );

    let list = st.tools(&ctx()).await.unwrap();
    let call = ToolCall::function("call-1", TOOL_NAME_READ_SKILL, r#"{"name":"missing"}"#);
    let result = list[0]
        .handler
        .clone()
        .expect("handler")
        .call(&ctx(), &call, &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("not found"));
}

#[tokio::test]
async fn test_skills_toolset_handle_read_skill_propagates_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "Data: !`echo data`").unwrap();
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "expand-skill".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );
    let rt = ConfirmingRuntime::denying(Error::Cancelled);

    let list = st.tools(&ctx()).await.unwrap();
    let call = ToolCall::function("call-1", TOOL_NAME_READ_SKILL, r#"{"name":"expand-skill"}"#);
    // Go calls handleReadSkill directly; the handler closure carries the
    // same abortsExpansion branch (Err, no ToolCallResult).
    let result = list[0]
        .handler
        .clone()
        .expect("handler")
        .call(&ctx(), &call, &rt)
        .await;
    let err = result.expect_err("cancellation must propagate, not degrade");
    assert!(errors::is_canceled(&err), "{err}");
}

#[tokio::test]
async fn test_skills_toolset_handle_read_skill_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("SKILL.md"), "# Main").unwrap();
    std::fs::create_dir(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts").join("deploy.sh"), "#!/bin/bash\necho deploy")
        .unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "my-skill".into(),
            description: "My skill".into(),
            file_path: dir.path().join("SKILL.md").to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            files: vec!["SKILL.md".into(), "scripts/deploy.sh".into()],
            ..Default::default()
        }],
        "",
    );

    let list = st.tools(&ctx()).await.unwrap();
    let call = ToolCall::function(
        "call-1",
        TOOL_NAME_READ_SKILL_FILE,
        r#"{"skill_name":"my-skill","path":"scripts/deploy.sh"}"#,
    );
    let result = list[1]
        .handler
        .clone()
        .expect("handler")
        .call(&ctx(), &call, &NoopRuntime)
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("echo deploy"));
}

#[tokio::test]
async fn test_skills_toolset_handle_read_skill_file_path_traversal() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("SKILL.md"), "# Main").unwrap();

    // Go calls the unexported handleReadSkillFile directly with a skill
    // that declares no Files; the Rust handler is only reachable through
    // tools(), so the fixture declares supporting files to expose
    // read_skill_file. The asserted behaviour is unchanged.
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "my-skill".into(),
            description: "My skill".into(),
            file_path: dir.path().join("SKILL.md").to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            files: vec!["SKILL.md".into(), "references/HELP.md".into()],
            ..Default::default()
        }],
        "",
    );

    let list = st.tools(&ctx()).await.unwrap();
    let call = ToolCall::function(
        "call-1",
        TOOL_NAME_READ_SKILL_FILE,
        r#"{"skill_name":"my-skill","path":"../../../etc/passwd"}"#,
    );
    let result = list[1]
        .handler
        .clone()
        .expect("handler")
        .call(&ctx(), &call, &NoopRuntime)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("invalid file path"));
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_confirms_each_command() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }

    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "Branch: !`echo main`").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "expand-skill".into(),
            description: "Expands commands".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let rt = ConfirmingRuntime::new();
    let result = st.read_skill_content(&ctx(), "expand-skill", &rt).await.unwrap();

    assert_eq!(result, "Branch: main");
    let runs = rt.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].tool_name,
        SHELL_TOOL_NAME,
        "an embedded command must be presented as a shell tool call"
    );
    assert_eq!(runs[0].args.get("cmd").and_then(Value::as_str), Some("echo main"));
    assert_eq!(
        runs[0].metadata.get(META_SKILL).map(String::as_str),
        Some("expand-skill")
    );
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_rejected_command_is_not_run() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }

    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    let marker = dir.path().join("marker");
    std::fs::write(&skill_file, format!("Data: !`touch {}`", marker.display())).unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "expand-skill".into(),
            description: "Expands commands".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let rt = ConfirmingRuntime::denying(Error::ConfirmationDenied);
    let result = st
        .read_skill_content(&ctx(), "expand-skill", &rt)
        .await
        // a rejected command degrades the content, it does not fail the read
        .unwrap();
    assert!(result.contains("[error executing"), "{result}");
    assert!(!marker.exists());
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_nil_runtime_skips_command() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }

    // Go passes a nil runtime (which falls back to NopRuntime); Rust
    // handlers always receive &dyn ToolRuntime, so the NoopRuntime
    // spelling is the port's nil case.
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    let marker = dir.path().join("marker");
    std::fs::write(&skill_file, format!("Data: !`touch {}`", marker.display())).unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "expand-skill".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let result = st
        .read_skill_content(&ctx(), "expand-skill", &NoopRuntime)
        .await
        .unwrap();
    assert!(result.contains("cannot ask for approval here, so the action was skipped"), "{result}");
    assert!(!marker.exists());
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_propagates_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "Data: !`echo data`").unwrap();
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "expand-skill".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );
    // Go: fmt.Errorf("stopped: %w", context.Canceled)
    let reason = Error::from(anyhow::Error::new(Error::Cancelled).context("stopped"));
    let rt = ConfirmingRuntime::denying(reason);

    let err = st
        .read_skill_content(&ctx(), "expand-skill", &rt)
        .await
        .unwrap_err();
    assert!(errors::is_canceled(&err), "{err}");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_expands_commands() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }

    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    let content = "# Skill\nBranch: !`echo main`\nDone.";
    std::fs::write(&skill_file, content).unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "expand-skill".into(),
            description: "Expands commands".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let result = st
        .read_skill_content(&ctx(), "expand-skill", &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert_eq!(result, "# Skill\nBranch: main\nDone.");
}

// Go: not parallel — a concurrent fork in another test can inherit the
// write fd of gather.sh, making exec fail with ETXTBSY (golang/go#22315).
// Each Rust test gets its own tempdir, so the shared-fd hazard does not
// exist.
#[cfg(unix)]
#[tokio::test]
async fn test_skills_toolset_read_skill_content_expands_script() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();

    // Create a script in the working directory
    let script_path = dir.path().join("gather.sh");
    std::fs::write(&script_path, "#!/bin/sh\necho gathered-data").unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "Data: !`./gather.sh`").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "script-skill".into(),
            description: "Runs scripts".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let result = st
        .read_skill_content(&ctx(), "script-skill", &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert_eq!(result, "Data: gathered-data");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_remote_skill_skips_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    let content = "Info: !`echo should-not-run`";
    std::fs::write(&skill_file, content).unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "remote-skill".into(),
            description: "Remote".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: false,
            ..Default::default()
        }],
        "",
    );

    let result = st
        .read_skill_content(&ctx(), "remote-skill", &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert_eq!(result, content, "commands in remote skills must not be expanded");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_inline() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "inline".into(),
            description: "Inline skill".into(),
            inline_content: "# Inline\nDo it.".into(),
            ..Default::default()
        }],
        "",
    );

    let content = st
        .read_skill_content(&ctx(), "inline", &ConfirmingRuntime::new())
        .await
        .unwrap();
    assert_eq!(content, "# Inline\nDo it.");
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_inline_expands_confirmed_command() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }
    // An inline body is authored in the agent config the user chose to run,
    // so its commands expand like a local skill's — still gated by an
    // approval.
    let dir = tempfile::tempdir().unwrap();
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "inline".into(),
            description: "Inline".into(),
            inline_content: "Info: !`echo expanded`".into(),
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let rt = ConfirmingRuntime::new();
    let content = st.read_skill_content(&ctx(), "inline", &rt).await.unwrap();
    assert_eq!(content, "Info: expanded");

    let runs = rt.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].tool_name, SHELL_TOOL_NAME);
    assert_eq!(runs[0].args.get("cmd").and_then(Value::as_str), Some("echo expanded"));
    assert_eq!(runs[0].metadata.get(META_SKILL).map(String::as_str), Some("inline"));
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_inline_rejected_command_is_not_run() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("marker");
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "inline".into(),
            description: "Inline".into(),
            inline_content: format!("Out: !`touch {}`", marker.display()),
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let rt = ConfirmingRuntime::denying(Error::ConfirmationDenied);
    let content = st.read_skill_content(&ctx(), "inline", &rt).await.unwrap();
    assert!(content.contains("error executing"), "{content}");
    assert!(!marker.exists());
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_inline_fails_closed_without_approver() {
    if cfg!(windows) {
        return; // Go: skipping on windows
    }
    // A host with no way to prompt (direct /<name> resolution, standalone
    // fork) must not run an inline skill's commands. Go covers both the nil
    // and the explicit NopRuntime spellings; the nil one has no Rust
    // counterpart (see the module-level deviation notes), and Go's nil
    // branch falls back to NopRuntime anyway.
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("marker");
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "inline".into(),
            description: "Inline".into(),
            inline_content: format!("Out: !`touch {}`", marker.display()),
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let content = st
        .read_skill_content(&ctx(), "inline", &NoopRuntime)
        .await
        .unwrap();
    assert!(content.contains("error executing"), "{content}");
    assert!(!marker.exists());
}

#[tokio::test]
async fn test_skills_toolset_read_skill_content_remote_skips_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "Info: !`echo should-not-run`").unwrap();

    // Local is false: the body came from a third-party server, so its
    // commands are never offered for approval in the first place.
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "remote".into(),
            description: "Remote".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );

    let rt = ConfirmingRuntime::new();
    let content = st.read_skill_content(&ctx(), "remote", &rt).await.unwrap();
    assert_eq!(content, "Info: !`echo should-not-run`");
    assert!(rt.runs().is_empty());
}

#[tokio::test]
async fn test_skills_toolset_read_skill_file_inline_rejected() {
    // An inline skill has no backing directory. read_skill_file must reject
    // it rather than resolving against an empty BaseDir (the process
    // working dir).
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "inline".into(),
            description: "Inline".into(),
            inline_content: "body".into(),
            ..Default::default()
        }],
        "",
    );

    for p in ["references/FORMS.md", ".", "SKILL.md"] {
        let err = st
            .read_skill_file(&ctx(), "inline", p, &NoopRuntime)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("defined inline"), "{p}: {err}");
    }
}

#[test]
fn test_skills_toolset_find_skill() {
    let input = vec![
        Skill {
            name: "alpha".into(),
            description: "Alpha skill".into(),
            ..Default::default()
        },
        Skill {
            name: "beta".into(),
            description: "Beta skill".into(),
            ..Default::default()
        },
        Skill {
            name: "alpha".into(),
            description: "Duplicate skill".into(),
            ..Default::default()
        },
        Skill {
            name: String::new(),
            description: "Unnamed skill".into(),
            ..Default::default()
        },
    ];
    let st = SkillsToolSet::new(input, "");

    // Go asserts pointer identity (assert.Same); the port stores owned
    // skills, so first-match-wins is verified by value instead. The
    // nil-receiver panic subtest has no Rust counterpart.
    assert_eq!(st.find_skill("alpha").unwrap().description, "Alpha skill");
    assert_eq!(st.find_skill("beta").unwrap().description, "Beta skill");
    assert_eq!(st.find_skill("").unwrap().description, "Unnamed skill");
    assert!(st.find_skill("missing").is_none());
    assert!(st.find_skill("Alpha").is_none());
    assert!(SkillsToolSet::new(Vec::new(), "").find_skill("alpha").is_none());
    assert!(SkillsToolSet::new(vec![], "").find_skill("").is_none());
}

#[test]
fn test_skills_toolset_instructions_fork_skills() {
    let st = SkillsToolSet::new(
        vec![
            Skill {
                name: "inline-skill".into(),
                description: "Runs inline".into(),
                ..Default::default()
            },
            Skill {
                name: "fork-skill".into(),
                description: "Runs as sub-agent".into(),
                context: "fork".into(),
                ..Default::default()
            },
        ],
        "",
    );

    let instructions = st.instructions();

    // Should mention run_skill for fork skills
    assert!(instructions.contains("run_skill"));
    assert!(instructions.contains("forked context"));

    // Fork skill should have forked mode tag
    assert!(instructions.contains("<mode>forked</mode>"));

    // Inline skill should NOT have the mode tag
    assert!(instructions.contains("<name>inline-skill</name>"));
    assert!(instructions.contains("<name>fork-skill</name>"));
}

#[test]
fn test_skills_toolset_instructions_no_fork_skills() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "normal".into(),
            description: "Normal skill".into(),
            ..Default::default()
        }],
        "",
    );

    let instructions = st.instructions();

    // Should NOT mention run_skill or forked mode
    assert!(!instructions.contains("run_skill"));
    assert!(!instructions.contains("<mode>forked</mode>"));
    assert!(!instructions.contains("forked context"));
}

#[tokio::test]
async fn test_skills_toolset_tools_with_fork_skills() {
    let st = SkillsToolSet::new(
        vec![
            Skill {
                name: "inline".into(),
                description: "Inline skill".into(),
                ..Default::default()
            },
            Skill {
                name: "forked".into(),
                description: "Forked skill".into(),
                context: "fork".into(),
                ..Default::default()
            },
        ],
        "",
    );

    let result = st.tools(&ctx()).await.unwrap();

    // Should have read_skill + run_skill (no files, so no read_skill_file)
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].name, TOOL_NAME_READ_SKILL);
    assert_eq!(result[1].name, TOOL_NAME_RUN_SKILL);
}

// TestSkillsToolset_RunSkillIsDelegationWrapper pins the annotation that
// keeps the legacy and balanced approval modes from prompting on every fork
// launch. Tool calls inside the fork are still gated by the child
// dispatcher.
#[tokio::test]
async fn test_skills_toolset_run_skill_is_delegation_wrapper() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "forked".into(),
            description: "Forked skill".into(),
            context: "fork".into(),
            ..Default::default()
        }],
        "",
    );

    let result = st.tools(&ctx()).await.unwrap();
    assert_eq!(result.len(), 2);

    let run_skill = &result[1];
    assert_eq!(run_skill.name, TOOL_NAME_RUN_SKILL);
    assert_eq!(run_skill.annotations.read_only_hint, Some(true));
    assert!(run_skill.delegation);
    assert_eq!(run_skill.annotations.title, "Run Skill");
}

#[tokio::test]
async fn test_skills_toolset_tools_no_fork_skills() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "inline".into(),
            description: "Inline skill".into(),
            ..Default::default()
        }],
        "",
    );

    let result = st.tools(&ctx()).await.unwrap();

    // Should only have read_skill
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, TOOL_NAME_READ_SKILL);
}

#[tokio::test]
async fn test_skills_toolset_prepare_fork_sub_session() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "system instructions").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            name: "forked".into(),
            description: "Forked".into(),
            context: "fork".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            model: "openai/gpt-4o-mini".into(),
            ..Default::default()
        }],
        "",
    );

    let (prepared, err_result, err) = st
        .prepare_fork_sub_session(
            &ctx(),
            RunSkillArgs {
                name: "forked".into(),
                task: "do the thing".into(),
            },
            &ConfirmingRuntime::new(),
        )
        .await;
    err.unwrap();
    assert!(err_result.is_none());
    let prepared = prepared.expect("prepared");
    assert_eq!(prepared.skill_name, "forked");
    assert_eq!(prepared.task, "do the thing");
    assert_eq!(prepared.content, "system instructions");
    assert_eq!(prepared.model, "openai/gpt-4o-mini");
}

#[tokio::test]
async fn test_skills_toolset_prepare_fork_sub_session_no_model_override() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "system instructions").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            // No Model set in the frontmatter — prepared.model must be empty.
            name: "forked".into(),
            description: "Forked".into(),
            context: "fork".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        "",
    );

    let (prepared, err_result, err) = st
        .prepare_fork_sub_session(
            &ctx(),
            RunSkillArgs {
                name: "forked".into(),
                task: "x".into(),
            },
            &ConfirmingRuntime::new(),
        )
        .await;
    err.unwrap();
    assert!(err_result.is_none());
    let prepared = prepared.expect("prepared");
    assert!(prepared.model.is_empty());
}

#[tokio::test]
async fn test_skills_toolset_prepare_fork_sub_session_not_found() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "exists".into(),
            description: "Exists".into(),
            context: "fork".into(),
            file_path: "/tmp/nonexistent".into(),
            ..Default::default()
        }],
        "",
    );

    let (prepared, err_result, err) = st
        .prepare_fork_sub_session(
            &ctx(),
            RunSkillArgs {
                name: "missing".into(),
                task: "x".into(),
            },
            &ConfirmingRuntime::new(),
        )
        .await;
    assert!(prepared.is_none());
    err.unwrap();
    let err_result = err_result.expect("errResult");
    assert!(err_result.is_error);
    assert!(err_result.output.contains("not found"));
}

#[tokio::test]
async fn test_skills_toolset_prepare_fork_sub_session_not_fork() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "inline").unwrap();

    let st = SkillsToolSet::new(
        vec![Skill {
            // No Context: "fork" — this is an inline skill.
            name: "inline-only".into(),
            description: "Inline".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        "",
    );

    let (prepared, err_result, err) = st
        .prepare_fork_sub_session(
            &ctx(),
            RunSkillArgs {
                name: "inline-only".into(),
                task: "x".into(),
            },
            &ConfirmingRuntime::new(),
        )
        .await;
    assert!(prepared.is_none());
    err.unwrap();
    let err_result = err_result.expect("errResult");
    assert!(err_result.is_error);
    assert!(err_result.output.contains("not configured for forked execution"));
    assert!(err_result.output.contains("use read_skill instead"));
}

#[tokio::test]
async fn test_skills_toolset_prepare_fork_sub_session_read_failure() {
    let st = SkillsToolSet::new(
        vec![Skill {
            // FilePath does not exist on disk; read_skill_content will fail.
            name: "forked".into(),
            description: "Forked".into(),
            context: "fork".into(),
            file_path: "/does/not/exist/SKILL.md".into(),
            ..Default::default()
        }],
        "",
    );

    let (prepared, err_result, err) = st
        .prepare_fork_sub_session(
            &ctx(),
            RunSkillArgs {
                name: "forked".into(),
                task: "x".into(),
            },
            &ConfirmingRuntime::new(),
        )
        .await;
    assert!(prepared.is_none());
    err.unwrap();
    let err_result = err_result.expect("errResult");
    assert!(err_result.is_error);
    assert!(err_result.output.contains("failed to read skill content"));
}

#[tokio::test]
async fn test_skills_toolset_prepare_fork_sub_session_propagates_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    std::fs::write(&skill_file, "Data: !`echo data`").unwrap();
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "forked".into(),
            context: "fork".into(),
            file_path: skill_file.to_string_lossy().into_owned(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            local: true,
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );
    let rt = ConfirmingRuntime::denying(Error::Cancelled);

    let (prepared, err_result, err) = st
        .prepare_fork_sub_session(
            &ctx(),
            RunSkillArgs {
                name: "forked".into(),
                ..Default::default()
            },
            &rt,
        )
        .await;

    let err = err.unwrap_err();
    assert!(errors::is_canceled(&err), "{err}");
    assert!(prepared.is_none());
    assert!(err_result.is_none());
}

#[tokio::test]
async fn test_skills_toolset_tools_fork_and_files() {
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "full".into(),
            description: "Full skill".into(),
            context: "fork".into(),
            files: vec!["SKILL.md".into(), "ref.md".into()],
            ..Default::default()
        }],
        "",
    );

    let result = st.tools(&ctx()).await.unwrap();

    // Should have read_skill + read_skill_file + run_skill
    assert_eq!(result.len(), 3);
    let names: Vec<&str> = result.iter().map(|tool| tool.name.as_str()).collect();
    assert!(names.contains(&TOOL_NAME_READ_SKILL));
    assert!(names.contains(&TOOL_NAME_READ_SKILL_FILE));
    assert!(names.contains(&TOOL_NAME_RUN_SKILL));
}

// ---------------------------------------------------------------------------
// build_user_message_test.go
// ---------------------------------------------------------------------------

// Pins the skill-fork system prompt: skill name present, next-user-message
// directive present, attached files listed when provided, no
// task-delegation boilerplate.
#[test]
fn test_build_skill_system_message() {
    // no attachments
    let prepared = PreparedSkillFork {
        skill_name: "commit".into(),
        ..Default::default()
    };
    let msg = build_skill_system_message(&prepared, &[]);
    assert!(msg.contains("\"commit\" skill"));
    assert!(msg.contains("next user message"));
    assert!(!msg.contains("<attached_files>"));
    assert!(!msg.contains("<task>"), "must not reuse buildTaskSystemMessage boilerplate");
    assert!(!msg.contains("team of agents"), "must not impersonate transfer_task");

    // with attached files
    let prepared = PreparedSkillFork {
        skill_name: "review".into(),
        ..Default::default()
    };
    let msg = build_skill_system_message(&prepared, &["/abs/foo.go".to_string(), "/abs/bar.md".to_string()]);
    assert!(msg.contains("<attached_files>"));
    assert!(msg.contains("- /abs/foo.go"));
    assert!(msg.contains("- /abs/bar.md"));
    assert!(msg.contains("</attached_files>"));
}

// Pins the user message shape: <skill> envelope, frontmatter stripped,
// body verbatim, User's request: header for non-empty Task.
#[test]
fn test_build_skill_user_message_strips_frontmatter() {
    let prepared = PreparedSkillFork {
        skill_name: "commit".into(),
        task: "fix the typo".into(),
        content: "---\nname: commit\ndescription: Commit local changes\ncontext: fork\n---\n\n# Commit\nUse `git commit -q -m \"<subject>\"` for the common single-line case.\n".into(),
        ..Default::default()
    };

    let msg = build_skill_user_message(&prepared);

    assert!(msg.starts_with("Use the following skill."));
    assert!(msg.contains("User's request: fix the typo"));
    assert!(msg.contains("<skill name=\"commit\">"));
    assert!(msg.contains("# Commit"));
    assert!(
        msg.contains("git commit -q -m \"<subject>\""),
        "backtick markdown passes through untouched"
    );
    assert!(!msg.contains("context: fork"), "frontmatter must not leak");
    assert!(!msg.contains("name: commit\n"), "frontmatter must not leak");
}

// Empty Task drops the User's request: header.
#[test]
fn test_build_skill_user_message_no_task() {
    let prepared = PreparedSkillFork {
        skill_name: "review".into(),
        content: "---\nname: review\ndescription: x\n---\nReview the code.\n".into(),
        ..Default::default()
    };

    let msg = build_skill_user_message(&prepared);

    assert!(!msg.contains("User's request:"));
    assert!(msg.contains("Review the code."));
}

// Covers no-fence, well-formed, unterminated, and leading-blank-line cases.
#[test]
fn test_strip_frontmatter() {
    let tests: Vec<(&str, &str, &str)> = vec![
        ("no frontmatter", "# Skill\nbody\n", "# Skill\nbody\n"),
        ("well-formed frontmatter", "---\nname: x\n---\nbody\n", "body\n"),
        (
            "unterminated frontmatter is left alone",
            "---\nname: x\nbody without closing fence\n",
            "---\nname: x\nbody without closing fence\n",
        ),
        (
            "frontmatter with leading newline preserved",
            "---\nname: x\n---\n\n# Heading\n",
            "\n# Heading\n",
        ),
    ];
    for (name, input, want) in tests {
        assert_eq!(strip_frontmatter(input), want, "{name}");
    }
}

// ---------------------------------------------------------------------------
// guard_test.go
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_skill_content_guard_before_expansion() {
    for source in ["local", "remote", "inline"] {
        let dir = tempfile::tempdir().unwrap();
        let body = "untrusted !`echo must-not-run`";
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, body).unwrap();
        let mut skill = Skill {
            name: "test".into(),
            file_path: path.to_string_lossy().into_owned(),
            local: source == "local",
            context: "fork".into(),
            ..Default::default()
        };
        if source == "inline" {
            skill.file_path = String::new();
            skill.inline_content = body.into();
        }
        let expected_path = skill.file_path.clone();
        let st = SkillsToolSet::new(vec![skill], "");
        let calls = Arc::new(StdMutex::new(0usize));
        let expected = SkillContent {
            name: "test".into(),
            source: source.into(),
            path: expected_path,
            content: body.into(),
        };
        let c = calls.clone();
        let rt = CheckingRuntime::with_check(move |content| {
            *c.lock().unwrap() += 1;
            assert_eq!(content, expected);
            Err(Error::from(anyhow::anyhow!("denied")))
        });
        let err = st.read_skill_content(&ctx(), "test", &rt).await.unwrap_err();
        assert!(err.to_string().contains("denied"), "{source}: {err}");
        assert!(rt.confirming.runs().is_empty(), "{source}");
        let (prepared, result, err) = st
            .prepare_fork_sub_session(
                &ctx(),
                RunSkillArgs {
                    name: "test".into(),
                    ..Default::default()
                },
                &rt,
            )
            .await;
        err.unwrap();
        assert!(prepared.is_none(), "{source}");
        let result = result.expect("errResult");
        assert!(result.is_error, "{source}");
        assert!(!result.output.contains(body), "{source}");
        assert!(rt.confirming.runs().is_empty(), "{source}");
        assert_eq!(*calls.lock().unwrap(), 2, "{source}");
    }
}

#[tokio::test]
async fn test_skill_guard_consumes_checked_bytes() {
    for supporting in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, "approved text").unwrap();
        let st = SkillsToolSet::new(
            vec![Skill {
                name: "test".into(),
                file_path: path.to_string_lossy().into_owned(),
                base_dir: dir.path().to_string_lossy().into_owned(),
                local: true,
                ..Default::default()
            }],
            dir.path().to_string_lossy().into_owned(),
        );
        let calls = Arc::new(StdMutex::new(0usize));
        let c = calls.clone();
        let p = path.clone();
        let rt = CheckingRuntime::with_check(move |content| {
            *c.lock().unwrap() += 1;
            assert_eq!(content.content, "approved text");
            assert_eq!(content.path, p.to_string_lossy());
            std::fs::write(&p, "replacement text").unwrap();
            Ok(())
        });
        let content = if supporting {
            st.read_skill_file(&ctx(), "test", "SKILL.md", &rt).await.unwrap()
        } else {
            st.read_skill_content(&ctx(), "test", &rt).await.unwrap()
        };
        let name = if supporting { "supporting" } else { "body" };
        assert_eq!(content, "approved text", "{name}");
        assert_eq!(*calls.lock().unwrap(), 1, "{name}");
    }
}

#[tokio::test]
async fn test_read_skill_file_handler_checks_content() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("resource.md"), "untrusted").unwrap();
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "test".into(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            files: vec!["SKILL.md".into(), "resource.md".into()],
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );
    let list = st.tools(&ctx()).await.unwrap();
    assert_eq!(list.len(), 2);
    let rt = CheckingRuntime::with_check(|content| {
        assert_eq!(content.content, "untrusted");
        Err(Error::from(anyhow::anyhow!("denied")))
    });
    let call = ToolCall::function(
        "call-1",
        TOOL_NAME_READ_SKILL_FILE,
        r#"{"skill_name":"test","path":"resource.md"}"#,
    );
    let result = list[1]
        .handler
        .clone()
        .expect("handler")
        .call(&ctx(), &call, &rt)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(!result.output.contains("untrusted"));
}

// ---------------------------------------------------------------------------
// read_file_test.go
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn test_read_skill_file_symlinks() {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("skill");
    let references = base.join("references");
    let outside = dir.path().join("skill-other");
    std::fs::create_dir_all(&references).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(references.join("FORMS.md"), "internal text").unwrap();
    std::fs::write(outside.join("FORMS.md"), "external text").unwrap();

    let cases: Vec<(&str, PathBuf, &'static str, bool)> = vec![
        ("relative-internal-file", PathBuf::from("references/FORMS.md"), "", true),
        ("relative-internal-directory", PathBuf::from("references"), "FORMS.md", true),
        ("relative-external-file", PathBuf::from("../skill-other/FORMS.md"), "", false),
        ("relative-external-directory", PathBuf::from("../skill-other"), "FORMS.md", false),
        // Go's os.OpenRoot rejects absolute symlink targets even when they
        // point back inside the root; rooted_read mirrors that.
        ("absolute-internal-file", references.join("FORMS.md"), "", false),
        ("absolute-internal-directory", references.clone(), "FORMS.md", false),
        ("absolute-external-file", outside.join("FORMS.md"), "", false),
        ("absolute-external-directory", outside.clone(), "FORMS.md", false),
        ("dangling", PathBuf::from("missing.md"), "", false),
        ("loop", PathBuf::from("loop"), "", false),
    ];

    for (name, target, file, allow) in cases {
        let link = base.join(name);
        if symlink(&target, &link).is_err() {
            eprintln!("symlinks unavailable, skipping {name}");
            continue;
        }
        let rel = if file.is_empty() {
            (*name).to_string()
        } else {
            format!("{name}/{file}")
        };
        let mut expected_path = base.join(name);
        if !file.is_empty() {
            expected_path = expected_path.join(file);
        }
        let expected_path = expected_path.to_string_lossy().into_owned();

        let calls = Arc::new(StdMutex::new(0usize));
        let c = calls.clone();
        let rt = CheckingRuntime::with_check(move |content| {
            *c.lock().unwrap() += 1;
            assert_eq!(content.name, "test", "{name}");
            assert_eq!(content.source, "local", "{name}");
            assert_eq!(content.path, expected_path, "{name}");
            assert_eq!(content.content, "internal text", "{name}");
            Ok(())
        });
        let st = SkillsToolSet::new(
            vec![Skill {
                name: "test".into(),
                base_dir: base.to_string_lossy().into_owned(),
                local: true,
                ..Default::default()
            }],
            dir.path().to_string_lossy().into_owned(),
        );

        let result = st.read_skill_file(&ctx(), "test", &rel, &rt).await;
        if allow {
            assert_eq!(result.unwrap(), "internal text", "{name}");
            assert_eq!(*calls.lock().unwrap(), 1, "{name}");
        } else {
            let err = result.unwrap_err();
            assert!(err.to_string().contains("reading file:"), "{name}: {err}");
            assert_eq!(*calls.lock().unwrap(), 0, "{name}: failed reads must not reach the content guard");
        }
        assert!(rt.confirming.runs().is_empty(), "{name}");
    }
}

#[tokio::test]
async fn test_read_skill_file_read_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("resource.md");
    std::fs::write(&file, "text").unwrap();

    let cases: Vec<(&str, std::path::PathBuf, &'static str, bool)> = vec![
        ("missing-root", dir.path().join("missing"), "resource.md", true),
        ("root-is-file", file.clone(), "resource.md", false),
        ("missing-file", dir.path().to_path_buf(), "missing.md", true),
        ("file-is-directory", dir.path().to_path_buf(), ".", false),
    ];

    for (name, base, path, not_exist) in cases {
        let rt = CheckingRuntime::with_check(|_content| -> Result<()> {
            panic!("failed read reached the content guard");
        });
        let st = SkillsToolSet::new(
            vec![Skill {
                name: "test".into(),
                base_dir: base.to_string_lossy().into_owned(),
                ..Default::default()
            }],
            dir.path().to_string_lossy().into_owned(),
        );
        let err = st.read_skill_file(&ctx(), "test", path, &rt).await.unwrap_err();
        assert!(err.to_string().contains("reading file:"), "{name}: {err}");
        if not_exist {
            // Go: errors.Is(err, os.ErrNotExist); the port formats the io
            // error into the message instead of chaining it.
            assert!(
                err.to_string().contains("No such file or directory"),
                "{name}: {err}"
            );
        }
    }
}

#[tokio::test]
async fn test_read_skill_file_cancellation_after_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("resource.md"), "text").unwrap();
    let st = SkillsToolSet::new(
        vec![Skill {
            name: "test".into(),
            base_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        }],
        dir.path().to_string_lossy().into_owned(),
    );
    let ctx = cancelled_ctx();
    let rt = CheckingRuntime::with_check(|_content| -> Result<()> {
        panic!("canceled read reached the content guard");
    });

    let err = st.read_skill_file(&ctx, "test", "resource.md", &rt).await.unwrap_err();
    assert!(errors::is_canceled(&err), "{err}");
    let err = st.read_skill_file(&ctx, "test", "missing.md", &rt).await.unwrap_err();
    // read errors must still precede cancellation
    assert!(
        err.to_string().contains("No such file or directory"),
        "{err}"
    );
    assert!(!errors::is_canceled(&err), "{err}");
}

#[cfg(unix)]
#[tokio::test]
async fn test_read_skill_file_symlink_guard() {
    use std::os::unix::fs::symlink;

    for denied in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("references")).unwrap();
        let target = dir.path().join("resource.md");
        let link = dir.path().join("references").join("link.md");
        let body = "approved text !`echo must-not-run`";
        std::fs::write(&target, body).unwrap();
        if symlink("../resource.md", &link).is_err() {
            continue;
        }
        let link_path = link.to_string_lossy().into_owned();
        let calls = Arc::new(StdMutex::new(0usize));
        let c = calls.clone();
        let target2 = target.clone();
        let rt = CheckingRuntime::with_check(move |content| {
            *c.lock().unwrap() += 1;
            assert_eq!(
                content,
                SkillContent {
                    name: "test".into(),
                    source: "local".into(),
                    path: link_path.clone(),
                    content: body.into(),
                }
            );
            std::fs::write(&target2, "replacement text").unwrap();
            if denied {
                Err(Error::from(anyhow::anyhow!("denied")))
            } else {
                Ok(())
            }
        });
        let st = SkillsToolSet::new(
            vec![Skill {
                name: "test".into(),
                base_dir: dir.path().to_string_lossy().into_owned(),
                local: true,
                ..Default::default()
            }],
            dir.path().to_string_lossy().into_owned(),
        );

        let result = st
            .read_skill_file(&ctx(), "test", "references/link.md", &rt)
            .await;
        let name = if denied { "denied" } else { "allowed" };
        if denied {
            let err = result.unwrap_err();
            assert!(err.to_string().contains("denied"), "{name}: {err}");
        } else {
            assert_eq!(result.unwrap(), body, "{name}: return the checked bytes without reopening the path");
        }
        assert_eq!(*calls.lock().unwrap(), 1, "{name}");
        assert!(rt.confirming.runs().is_empty(), "{name}: supporting files must not expand commands");
    }
}