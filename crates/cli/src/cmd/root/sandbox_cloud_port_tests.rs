//! One-to-one ports of the `--cloud` cases in
//! `cmd/root/sandbox_cloud_test.go` and `sandbox_cancel_test.go`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pretty_assertions::assert_eq;
use regex::Regex;
use ruagent_core::Context;
use ruagent_sandbox::runner::fake::{FakeRunner, Reply};
use ruagent_sandbox::runner::{Cmd, CmdOutput, CommandRunner};
use ruagent_sandbox::{Backend, Options};
use tokio::sync::Notify;

use super::super::sandbox::tests::{run_matches, write_mock_cli};
use super::*;
use crate::cmd::root::{execute, Io};
use crate::error::CliError;
use crate::test_support::{DirsGuard, EnvGuard};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn write_user_config(body: &str) {
    let dir = ruagent_support::paths::get_config_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.yaml"), body).unwrap();
}

#[tokio::test]
async fn cloud_agent_args_cases() {
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    for agent_ref in [
        "default",
        "minimal",
        "docker/agent:latest",
        "https://example.com/agent.yaml",
    ] {
        let matches = run_matches(&[
            "--cloud",
            "--exec",
            "--flavor",
            "a",
            "--flavor",
            "b",
            "--model",
            "openai/gpt-5.6",
        ])
        .unwrap();
        let got = cloud_agent_args(
            &RunFlagSet::new(Some(&matches)),
            &strings(&[agent_ref, "--sandbox", "hello"]),
        )
        .unwrap();
        assert_eq!(
            got,
            strings(&[
                "--exec=true",
                "--flavor",
                "a",
                "--flavor",
                "b",
                "--model",
                "openai/gpt-5.6",
                "--yolo",
                "--sandbox=false",
                "--",
                agent_ref,
                "--sandbox",
                "hello",
            ])
        );
        assert!(!got.contains(&"--cloud".to_string()), "{got:?}");
        assert!(!got.contains(&"--config-dir".to_string()), "{got:?}");
    }

    let matches = run_matches(&[]).unwrap();
    let err = cloud_agent_args(
        &RunFlagSet::new(Some(&matches)),
        &strings(&["./agent.yaml"]),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("cannot read local agent"), "{err}");

    for flag in [
        "--attach",
        "--prompt-file",
        "--working-dir",
        "--env-from-file",
        "--models-gateway",
    ] {
        let matches = run_matches(&[flag, "host-path"]).unwrap();
        let err = cloud_agent_args(&RunFlagSet::new(Some(&matches)), &strings(&["default"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains(&format!("{flag} is not supported")), "{err}");
    }
}

#[tokio::test]
async fn cloud_alias_safety() {
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    write_user_config("aliases:\n  safe:\n    path: docker/agent:latest\n    safety: strict\n");
    let matches = run_matches(&[]).unwrap();
    let got = cloud_agent_args(
        &RunFlagSet::new(Some(&matches)),
        &strings(&["safe", "--yolo"]),
    )
    .unwrap();
    assert_eq!(
        got,
        strings(&[
            "--safety",
            "strict",
            "--sandbox=false",
            "--",
            "docker/agent:latest",
            "--yolo",
        ])
    );
}

#[tokio::test]
async fn cloud_lifecycle() {
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    let _secret = EnvGuard::set("OPENAI_API_KEY", "host-secret-must-not-be-forwarded");

    let create_pattern = Regex::new(
        r"^--cloud run --detach --new --name docker-agent-[a-f0-9]{32} --ttl 1h0m0s --on-timeout stop docker-agent$",
    )
    .unwrap();
    for (name, exec_exit, stop_exit, want_exit, want_error) in [
        ("success", 0, 0, 0, false),
        ("exec failure still stops", 7, 0, 7, true),
        ("stop failure", 0, 9, 0, true),
        ("preserve agent failure", 7, 9, 7, true),
    ] {
        let runner = FakeRunner::new(move |cmd| match cmd.args.get(1).map(String::as_str) {
            Some("run") => Reply::ok("sbx_test123\n"),
            Some("exec") => Reply {
                stdout: "agent-output\n".into(),
                code: exec_exit,
                ..Default::default()
            },
            Some("stop") => Reply::exit(stop_exit),
            _ => Reply::exit(99),
        });
        let backend = Backend::with_runner(true, Arc::new(runner.clone()));
        let matches = run_matches(&["--model", "openai/gpt-5.6"]).unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = run_in_cloud_sandbox_with_runner(
            &Context::background(),
            &RunFlagSet::new(Some(&matches)),
            &mut stdout,
            &mut stderr,
            &strings(&["default"]),
            &backend,
            &Options {
                cloud: true,
                ttl: Duration::from_secs(3600),
                ..Default::default()
            },
            &runner,
        )
        .await;
        assert_eq!(result.is_err(), want_error, "{name}: {result:?}");
        if want_exit != 0 {
            match result.unwrap_err() {
                CliError::Status(status) => assert_eq!(status.code, want_exit, "{name}"),
                other => panic!("{name}: expected status error, got {other:?}"),
            }
        }
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            "agent-output\n",
            "{name}"
        );
        let stderr = String::from_utf8(stderr).unwrap();
        assert!(stderr.contains("sbx_test123"), "{name}: {stderr}");

        let calls = runner.call_lines();
        assert_eq!(calls.len(), 3, "{name}: {calls:?}");
        assert!(create_pattern.is_match(&calls[0]), "{name}: {}", calls[0]);
        assert!(
            calls[1].contains("--cloud exec -i "),
            "{name}: {}",
            calls[1]
        );
        assert!(!calls[1].contains(" -t "), "{name}: {}", calls[1]);
        assert!(!calls[1].contains(" -w "), "{name}: {}", calls[1]);
        assert!(!calls[1].contains("OPENAI_API_KEY"), "{name}: {}", calls[1]);
        assert!(!calls[1].contains("config-dir"), "{name}: {}", calls[1]);
        assert_eq!(calls[2], "--cloud stop sbx_test123", "{name}");
    }
}

#[tokio::test]
async fn cloud_alias_safety_and_flag_values() {
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    write_user_config("aliases:\n  safe:\n    path: docker/agent:latest\n    safety: strict\n");
    for value in ["--", "--yolo"] {
        let app_name = format!("--app-name={value}");
        let matches = run_matches(&["--yolo=false", &app_name]).unwrap();
        let got = cloud_agent_args(&RunFlagSet::new(Some(&matches)), &strings(&["safe"])).unwrap();
        assert_eq!(
            got,
            strings(&[
                "--app-name",
                value,
                "--yolo=false",
                "--safety",
                "strict",
                "--sandbox=false",
                "--",
                "docker/agent:latest",
            ])
        );
    }
}

#[cfg(unix)]
#[test]
fn cloud_rejects_invalid_user_config_before_provisioning() {
    let _lock = crate::test_support::lock();
    let _dirs = DirsGuard::new();
    write_user_config(
        "aliases:\n  coder:\n    path: docker/reviewed-agent:latest\n    safety: strict\n  broken:\n    path: default\n    safety: typo\n",
    );
    let fake_dir = tempfile::tempdir().unwrap();
    let calls = fake_dir.path().join("calls");
    write_mock_cli(
        &fake_dir.path().join("sbx"),
        &format!("printf '%s\\n' \"$*\" >> '{}'\n", calls.display()),
    );
    let _path = EnvGuard::set("PATH", &fake_dir.path().to_string_lossy());
    let _vm = EnvGuard::set("SANDBOX_VM_ID", "");

    let mut stdin = std::io::empty();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut io = Io {
        stdin: &mut stdin,
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    let err = execute(["run", "--cloud", "--exec", "coder"], &mut io)
        .unwrap_err()
        .to_string();
    assert!(err.contains("loading user config"), "{err}");
    assert_eq!(std::fs::read_to_string(calls).unwrap(), "--cloud version\n");
}

#[tokio::test]
async fn cloud_builtins_require_explicit_model() {
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    let _openai = EnvGuard::set("OPENAI_API_KEY", "proxy-managed");
    let _anthropic = EnvGuard::set("ANTHROPIC_API_KEY", "proxy-managed");
    for agent_ref in ["default", "minimal"] {
        let matches = run_matches(&[]).unwrap();
        let err = cloud_agent_args(&RunFlagSet::new(Some(&matches)), &strings(&[agent_ref]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("require --model"), "{agent_ref}: {err}");

        let matches = run_matches(&["--model", "openai/gpt-5.6"]).unwrap();
        let args =
            cloud_agent_args(&RunFlagSet::new(Some(&matches)), &strings(&[agent_ref])).unwrap();
        assert!(args.contains(&"openai/gpt-5.6".to_string()), "{args:?}");
        assert!(
            !args.iter().any(|arg| arg.contains("anthropic")),
            "{args:?}"
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CancelPhase {
    CreateWithId,
    CreateWithoutId,
    Exec,
}

struct CancellationRunner {
    phase: CancelPhase,
    ready: Notify,
    name: Mutex<String>,
    stopped: Mutex<String>,
    exec_cleaned: Mutex<bool>,
}

impl CancellationRunner {
    fn new(phase: CancelPhase) -> Self {
        Self {
            phase,
            ready: Notify::new(),
            name: Mutex::new(String::new()),
            stopped: Mutex::new(String::new()),
            exec_cleaned: Mutex::new(false),
        }
    }

    fn output(stdout: impl Into<Vec<u8>>) -> CmdOutput {
        CmdOutput {
            stdout: stdout.into(),
            code: Some(0),
            ..Default::default()
        }
    }
}

#[async_trait]
impl CommandRunner for CancellationRunner {
    fn look_path(&self, program: &str) -> std::result::Result<PathBuf, String> {
        if program == "sbx" {
            Ok(PathBuf::from("/fake/sbx"))
        } else {
            Err(format!("missing {program}"))
        }
    }

    async fn run(&self, ctx: &Context, cmd: &Cmd) -> std::io::Result<CmdOutput> {
        match cmd.args.get(1).map(String::as_str) {
            Some("run") => {
                let name_index = cmd.args.iter().position(|arg| arg == "--name").unwrap() + 1;
                *self.name.lock().unwrap() = cmd.args[name_index].clone();
                if self.phase == CancelPhase::Exec {
                    return Ok(Self::output(b"sbx_owned123\n".to_vec()));
                }
                self.ready.notify_one();
                ctx.cancelled().await;
                Ok(CmdOutput {
                    stdout: if self.phase == CancelPhase::CreateWithId {
                        b"sbx_owned123\n".to_vec()
                    } else {
                        Vec::new()
                    },
                    code: Some(130),
                    canceled: true,
                    ..Default::default()
                })
            }
            Some("ls") => {
                let name = self.name.lock().unwrap().clone();
                Ok(Self::output(
                    serde_json::json!([
                        {"name": "someone-else", "id": "sbx_unrelated"},
                        {"name": name, "id": "sbx_owned123"}
                    ])
                    .to_string()
                    .into_bytes(),
                ))
            }
            Some("exec") => {
                self.ready.notify_one();
                ctx.cancelled().await;
                *self.exec_cleaned.lock().unwrap() = true;
                Ok(CmdOutput {
                    code: Some(130),
                    canceled: true,
                    ..Default::default()
                })
            }
            Some("stop") => {
                if self.phase == CancelPhase::Exec && !*self.exec_cleaned.lock().unwrap() {
                    return Err(std::io::Error::other("exec was not cleaned before stop"));
                }
                *self.stopped.lock().unwrap() = cmd.args[2].clone();
                Ok(Self::output(Vec::new()))
            }
            _ => Ok(CmdOutput {
                code: Some(99),
                ..Default::default()
            }),
        }
    }
}

#[tokio::test]
async fn cloud_cancellation_cleans_owned_sandbox() {
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    for phase in [
        CancelPhase::CreateWithId,
        CancelPhase::CreateWithoutId,
        CancelPhase::Exec,
    ] {
        let runner = Arc::new(CancellationRunner::new(phase));
        let backend = Backend::with_runner(true, runner.clone());
        let matches = run_matches(&["--model", "openai/gpt-5.6"]).unwrap();
        let ctx = Context::background();
        let cancel_ctx = ctx.clone();
        let cancel_runner = runner.clone();
        let cancel = tokio::spawn(async move {
            cancel_runner.ready.notified().await;
            cancel_ctx.cancel.cancel();
        });
        let result = run_in_cloud_sandbox_with_runner(
            &ctx,
            &RunFlagSet::new(Some(&matches)),
            &mut std::io::sink(),
            &mut std::io::sink(),
            &strings(&["default"]),
            &backend,
            &Options {
                cloud: true,
                ttl: Duration::from_secs(3600),
                ..Default::default()
            },
            runner.as_ref(),
        )
        .await;
        cancel.await.unwrap();
        match result.unwrap_err() {
            CliError::Status(status) => assert_eq!(status.code, 130, "{phase:?}"),
            other => panic!("{phase:?}: expected status error, got {other:?}"),
        }
        assert_eq!(
            &*runner.stopped.lock().unwrap(),
            "sbx_owned123",
            "{phase:?}"
        );
    }
}

/// Go's second cancellation test is a subprocess helper. The Rust port uses
/// the injected command runner instead; this pins the helper's executable
/// lookup contract independently of the lifecycle test.
#[test]
fn cloud_cancellation_helper() {
    let runner = CancellationRunner::new(CancelPhase::Exec);
    assert_eq!(
        runner.look_path("sbx").unwrap(),
        Path::new("/fake/sbx").to_path_buf()
    );
    assert!(runner.look_path("other").is_err());
}
