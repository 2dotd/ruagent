//! Shared e2e helpers: port of `e2e/helpers_test.go` (`runCLI`),
//! `e2e/proxy_test.go` (`startRecordingAIProxy`) and `e2e/binary/shellout.go`.

pub mod cassette;
pub mod http;
pub mod matcher;
pub mod proxy;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

pub use proxy::ReplayProxy;

/// Hard cap per CLI invocation so a hung backend fails the test instead of the run.
pub const CLI_TIMEOUT: Duration = Duration::from_secs(120);

/// `crates/cli/tests`: cwd for every CLI run (Go runs from `e2e/`).
pub fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// `RUAGENT_BIN` (docker `e2e` service) or the cargo-built binary.
pub fn ruagent_bin() -> PathBuf {
    match std::env::var_os("RUAGENT_BIN") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => assert_cmd::cargo::cargo_bin("ruagent"),
    }
}

/// A hermetic `ruagent` command: cwd = tests dir, isolated HOME/config/data
/// dirs, no inherited provider keys or gateways, telemetry banner off.
pub fn ruagent(home: &Path) -> Command {
    let mut cmd = Command::new(ruagent_bin());
    cmd.current_dir(tests_dir())
        .env("HOME", home)
        .env("DOCKER_AGENT_CONFIG_DIR", home.join("config"))
        .env("DOCKER_AGENT_DATA_DIR", home.join("data"))
        .env("DOCKER_AGENT_HIDE_TELEMETRY_BANNER", "1")
        .stdin(Stdio::null());
    // Go: os.Unsetenv("DOCKER_CLI_PLUGIN_ORIGINAL_CLI_COMMAND") so Execute takes the standalone path.
    for var in [
        "DOCKER_CLI_PLUGIN_ORIGINAL_CLI_COMMAND",
        "DOCKER_AGENT_MODELS_GATEWAY",
        "CAGENT_MODELS_GATEWAY",
        "CAGENT_CONFIG_DIR",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GOOGLE_API_KEY",
        "MISTRAL_API_KEY",
        "XAI_API_KEY",
        "OPENROUTER_API_KEY",
        "DOCKER_TOKEN",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

/// Runs `cmd` with [`CLI_TIMEOUT`], killing it on expiry.
pub fn output_with_timeout(mut cmd: Command) -> Output {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {:?}: {e}", ruagent_bin()));
    let (out, err) = (drain(&mut child, true), drain(&mut child, false));
    let deadline = Instant::now() + CLI_TIMEOUT;
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "ruagent timed out after {CLI_TIMEOUT:?}\nstderr: {}",
                String::from_utf8_lossy(&err.join().unwrap())
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn drain(child: &mut Child, stdout: bool) -> std::thread::JoinHandle<Vec<u8>> {
    let mut pipe: Box<dyn Read + Send> = if stdout {
        Box::new(child.stdout.take().unwrap())
    } else {
        Box::new(child.stderr.take().unwrap())
    };
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

/// Result of [`run_cli_output`]; keeps the proxy alive until checked.
pub struct CliRun {
    pub output: Output,
    pub proxy: Option<ReplayProxy>,
    _home: tempfile::TempDir,
}

impl CliRun {
    pub fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.output.stdout).into_owned()
    }
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }
}

/// `runCLI` without the success assertion.
///
/// `go_test_name` is Go's `t.Name()`; it selects the cassette. Like Go, `run
/// --exec` and `debug title` get the replay proxy via `--models-gateway`, and
/// `run --exec` gets a fresh `--session-db`.
pub fn run_cli_output(go_test_name: &str, command: &str, more_args: &[&str]) -> CliRun {
    run_cli_output_env(go_test_name, command, more_args, &[])
}

pub fn run_cli_output_env(
    go_test_name: &str,
    command: &str,
    more_args: &[&str],
    env: &[(&str, &Path)],
) -> CliRun {
    let home = tempfile::tempdir().unwrap();
    let mut args: Vec<String> = vec![command.into()];

    // Dummy keys so config loading doesn't fail.
    let dot_env = home.path().join(".env");
    std::fs::write(&dot_env, "OPENAI_API_KEY=DUMMY\nDOCKER_TOKEN=DUMMY").unwrap();
    args.extend(["--env-from-file".into(), dot_env.display().to_string()]);

    let exec = command == "run" && more_args.first() == Some(&"--exec");
    let needs_proxy = exec || (command == "debug" && more_args.first() == Some(&"title"));
    let proxy = needs_proxy.then(|| ReplayProxy::start(go_test_name));
    if let Some(p) = &proxy {
        args.extend(["--models-gateway".into(), p.url().to_owned()]);
    }
    if exec {
        args.extend([
            "--session-db".into(),
            home.path().join("session.db").display().to_string(),
        ]);
    }
    args.extend(more_args.iter().map(|s| s.to_string()));

    let mut cmd = ruagent(home.path());
    cmd.args(&args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = output_with_timeout(cmd);
    CliRun {
        output,
        proxy,
        _home: home,
    }
}

/// `runCLI`: asserts success (Go `require.NoError`) and returns stdout.
pub fn run_cli(go_test_name: &str, command: &str, more_args: &[&str]) -> String {
    finish(run_cli_output(go_test_name, command, more_args))
}

pub fn run_cli_env(
    go_test_name: &str,
    command: &str,
    more_args: &[&str],
    env: &[(&str, &Path)],
) -> String {
    finish(run_cli_output_env(go_test_name, command, more_args, env))
}

fn finish(run: CliRun) -> String {
    if !run.output.status.success() {
        let proxy = run
            .proxy
            .as_ref()
            .map(ReplayProxy::report)
            .unwrap_or_default();
        if let Some(p) = &run.proxy {
            // Report once here rather than again from Drop.
            std::mem::forget(p.unmatched());
        }
        let msg = format!(
            "ruagent exited with {}\nstdout: {}\nstderr: {}\n{proxy}",
            run.output.status,
            run.stdout(),
            run.stderr()
        );
        drop(run);
        panic!("{msg}");
    }
    let out = run.stdout();
    drop(run); // unmatched requests panic here even when the CLI "succeeded"
    out
}

/// `shellout.go` `CmdResult`.
pub struct CmdResult {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

/// `ExecWithContextAndEnv` against the ruagent binary.
pub fn exec_binary(env: &[(&str, &str)], args: &[&str]) -> CmdResult {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = ruagent(home.path());
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = output_with_timeout(cmd);
    CmdResult {
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        success: out.status.success(),
    }
}
