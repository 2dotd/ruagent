//! Port of `shell_test.go`.

use std::sync::Mutex as StdMutex;

use ruagent_core::tools::{NoopRuntime, ToolCall};

use super::*;

fn ctx() -> Context {
    Context::background()
}

/// Windows PowerShell can take minutes to start on loaded CI hosts; behaviour
/// tests use cmd.exe there (the shell-specific paths are tested separately).
fn sh(dir: &Path) -> Arc<ShellToolSet> {
    sh_env(dir, vec![])
}

fn sh_env(dir: &Path, env: Vec<String>) -> Arc<ShellToolSet> {
    if cfg!(windows) {
        ShellToolSet::with_shell(crate::support::shellpath::windows_cmd_exe(), vec!["/C".into()], env, dir)
    } else {
        ShellToolSet::new(env, dir)
    }
}

fn args(cmd: &str) -> RunShellArgs {
    RunShellArgs { cmd: cmd.into(), ..Default::default() }
}

fn pwd_cmd() -> &'static str {
    if cfg!(windows) {
        "cd"
    } else {
        "pwd"
    }
}

fn same_path(a: &Path, b: &str) -> bool {
    let canon = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(Path::new(b.trim()))
}

#[test]
fn new_uses_default_timeout() {
    let d = tempfile::tempdir().unwrap();
    let t = sh(d.path());
    assert_eq!(t.timeout(), Duration::from_secs(600));
    assert!(!t.shell().is_empty());
}

#[tokio::test]
async fn handler_echo_and_cwd() {
    let d = tempfile::tempdir().unwrap();
    let t = sh(d.path());
    let r = t.run_shell(&ctx(), args("echo 'hello world'"), &NoopRuntime).await.unwrap();
    assert!(r.output.contains("hello world"), "{}", r.output);
    let other = tempfile::tempdir().unwrap();
    let r = t
        .run_shell(&ctx(), RunShellArgs { cmd: pwd_cmd().into(), cwd: other.path().to_string_lossy().into_owned(), ..Default::default() }, &NoopRuntime)
        .await
        .unwrap();
    assert!(same_path(other.path(), &r.output), "{}", r.output);
}

#[tokio::test]
async fn handler_accepts_command_alias_end_to_end() {
    let d = tempfile::tempdir().unwrap();
    let t = sh(d.path());
    let tools = t.tools(&ctx()).await.unwrap();
    let h = tools[0].handler.clone().unwrap();
    let r = h.call(&ctx(), &ToolCall::function("1", "shell", r#"{"command":"echo hello-from-alias"}"#), &NoopRuntime).await.unwrap();
    assert!(r.output.contains("hello-from-alias"), "{}", r.output);
}

#[tokio::test]
async fn missing_cmd_returns_actionable_error() {
    let d = tempfile::tempdir().unwrap();
    let r = sh(d.path()).run_shell(&ctx(), RunShellArgs::default(), &NoopRuntime).await.unwrap();
    assert!(r.is_error && r.output.contains(r#""cmd""#));
}

#[tokio::test]
async fn handler_error_reports_exit_status() {
    let d = tempfile::tempdir().unwrap();
    let r = sh(d.path()).run_shell(&ctx(), RunShellArgs { cmd: "exit 1".into(), timeout: 120, ..Default::default() }, &NoopRuntime).await.unwrap();
    assert!(r.output.contains("Error executing command: exit status 1"), "{}", r.output);
}

#[tokio::test]
async fn tools_expose_only_shell_with_object_params() {
    let d = tempfile::tempdir().unwrap();
    let t = sh(d.path());
    let tools = t.tools(&ctx()).await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, TOOL_NAME_SHELL);
    assert_eq!(tools[0].parameters["type"], "object");
    assert!(!tools[0].output_schema.is_null());
    assert!(tools[0].description.contains(&shell_base_name(t.shell())));
    assert!(tools[0].description.ends_with("call get_environment_info first."));
}

#[test]
fn instructions_name_the_shell() {
    let d = tempfile::tempdir().unwrap();
    let t = ShellToolSet::with_shell("/bin/bash".into(), vec!["-c".into()], vec![], d.path());
    let i = t.instructions();
    assert!(i.contains("Commands are executed by bash on"));
    assert!(i.contains("Default timeout: 10m0s"));
}

#[test]
fn description_names_interpreter_rows() {
    assert!(shell_tool_description("/bin/bash").starts_with("Executes the given shell command with bash on"));
    assert!(shell_tool_description(r"C:\x\powershell.exe").contains("Windows PowerShell dialect"));
    assert!(shell_tool_description("pwsh.exe").contains("PowerShell 7+ dialect"));
    assert!(!shell_syntax_hint("pwsh").contains("parse error"), "pwsh supports &&");
    assert!(shell_tool_description("cmd.exe").contains("cmd.exe syntax"));
}

#[test]
fn shell_dialect_hint_rows() {
    let rows = [
        ("powershell", "The token '&&' is not a valid statement separator in this version.", true),
        ("powershell", r"Could not find a part of the path 'C:\dev\null'.", true),
        ("powershell", "grep : The term 'grep' is not recognized as the name of a cmdlet", true),
        ("pwsh", "The term 'grep' is not recognized as a name of a cmdlet", true),
        ("pwsh", "'&&' is not a valid statement separator", false),
        ("cmd", "'grep' is not recognized as an internal or external command", true),
        ("bash", "'grep' is not recognized as an internal or external command", false),
        ("powershell", "all good", false),
    ];
    for (shell, out, want) in rows {
        assert_eq!(shell_dialect_hint(shell, out).is_some(), want, "{shell}: {out}");
    }
}

#[test]
fn format_command_output_rows() {
    let t = Duration::from_secs(5);
    assert_eq!(format_command_output(false, false, None, "  ", "/bin/bash", t), "<no output>");
    assert_eq!(format_command_output(true, true, None, "x", "/bin/bash", t), "Command cancelled");
    assert_eq!(format_command_output(true, false, None, "partial", "/bin/bash", t), "Command timed out after 5s\nOutput: partial");
    let hinted = format_command_output(false, false, None, "'grep' is not recognized as an internal or external command", "cmd.exe", t);
    assert!(hinted.starts_with("[shell-hint] You are on cmd.exe"));
    let posix = format_command_output(false, false, None, "'grep' is not recognized as an internal or external command", "/bin/sh", t);
    assert!(!posix.starts_with("[shell-hint]"));
}

#[test]
fn resolve_work_dir_rows() {
    let d = tempfile::tempdir().unwrap();
    let t = sh(d.path());
    assert_eq!(t.resolve_work_dir(""), d.path());
    assert_eq!(t.resolve_work_dir("."), d.path());
    assert_eq!(t.resolve_work_dir("sub"), crate::support::ignore::lexical_abs(&d.path().join("sub")));
    let abs = d.path().join("abs");
    assert_eq!(t.resolve_work_dir(&abs.to_string_lossy()), abs);
}

#[tokio::test]
async fn missing_working_dir_is_reported() {
    let d = tempfile::tempdir().unwrap();
    assert!(check_work_dir(Path::new("")).is_none());
    assert!(check_work_dir(d.path()).is_none());
    let missing = d.path().join("nope");
    assert_eq!(check_work_dir(&missing).unwrap(), format!("Error: working directory does not exist: {}", missing.display()));
    std::fs::write(d.path().join("f"), "").unwrap();
    assert!(check_work_dir(&d.path().join("f")).unwrap().contains("is not a directory"));
    let r = sh(&missing).run_shell(&ctx(), args("echo x"), &NoopRuntime).await.unwrap();
    assert!(r.is_error && r.output.contains("does not exist"));
}

#[tokio::test]
async fn relative_cwd_resolves_against_working_dir() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    let r = sh(d.path()).run_shell(&ctx(), RunShellArgs { cmd: pwd_cmd().into(), cwd: "sub".into(), ..Default::default() }, &NoopRuntime).await.unwrap();
    assert!(same_path(&d.path().join("sub"), &r.output), "{}", r.output);
}

#[tokio::test]
async fn timeout_terminates_and_reports() {
    let d = tempfile::tempdir().unwrap();
    let cmd = if cfg!(windows) { "ping -n 91 127.0.0.1 >nul" } else { "sleep 90" };
    let start = std::time::Instant::now();
    let r = sh(d.path()).run_shell(&ctx(), RunShellArgs { cmd: cmd.into(), timeout: 1, ..Default::default() }, &NoopRuntime).await.unwrap();
    assert!(r.output.starts_with("Command timed out after 1s"), "{}", r.output);
    // Well under the command duration; loaded hosts make tighter bounds flaky.
    assert!(start.elapsed() < Duration::from_secs(45), "took {:?}", start.elapsed());
}

#[tokio::test]
async fn cancellation_reports_cancelled() {
    let d = tempfile::tempdir().unwrap();
    let cmd = if cfg!(windows) { "ping -n 31 127.0.0.1 >nul" } else { "sleep 30" };
    let c = ctx().child();
    let c2 = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        c2.cancel.cancel();
    });
    let r = sh(d.path()).run_shell(&c, args(cmd), &NoopRuntime).await.unwrap();
    assert_eq!(r.output, "Command cancelled");
}

#[cfg(unix)]
#[tokio::test]
async fn backgrounded_child_does_not_block_return() {
    let d = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let r = sh(d.path()).run_shell(&ctx(), args("sleep 10 & echo started"), &NoopRuntime).await.unwrap();
    assert!(r.output.contains("started"));
    assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
}

struct Recorder(StdMutex<String>);

#[async_trait]
impl ToolRuntime for Recorder {
    async fn emit_output(&self, _: &Context, output: &str) {
        self.0.lock().unwrap().push_str(output);
    }
}

#[tokio::test]
async fn output_is_streamed_to_the_runtime() {
    let d = tempfile::tempdir().unwrap();
    let rec = Recorder(StdMutex::new(String::new()));
    let r = sh(d.path()).run_shell(&ctx(), args("echo streamed"), &rec).await.unwrap();
    assert!(r.output.contains("streamed"));
    assert!(rec.0.lock().unwrap().contains("streamed"));
}

#[tokio::test]
async fn configured_env_wins_over_host() {
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("RUAGENT_SHELL_PROBE", "host");
    let mut toolset = latest::Toolset::default();
    toolset.env.insert("RUAGENT_SHELL_PROBE".into(), "toolset".into());
    let env = ruagent_platform::environment::OsEnvProvider;
    let created = ShellToolSet::create(&ctx(), &toolset, &d.path().to_string_lossy(), &env).await.unwrap();
    let t = sh_env(d.path(), created.env.clone());
    let cmd = if cfg!(windows) { "echo %RUAGENT_SHELL_PROBE%" } else { "echo $RUAGENT_SHELL_PROBE" };
    let r = t.run_shell(&ctx(), args(cmd), &NoopRuntime).await.unwrap();
    assert_eq!(r.output, "toolset");
}
