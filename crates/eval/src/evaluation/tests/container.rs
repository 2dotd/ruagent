//! Ports of `container_env_test.go`, `flavors_test.go`,
//! `judge_container_test.go` and the container cases of `eval_test.go`.
//! The Go fake CLI scripts become a recording [`FakeRunner`]; argv and the
//! forwarded environment are asserted directly.

use std::sync::Arc;
use std::time::Duration;

use ruagent_config::latest::{self, EvaluatorConfig, ProviderConfig};
use ruagent_core::Context;
use ruagent_platform::environment::DOCKER_DESKTOP_TOKEN_ENV;

use super::support::*;
use crate::evaluation::judge_evaluator::RELEVANCE_EVALUATOR_INSTRUCTIONS;
use crate::evaluation::*;

fn runner_with(dir: &std::path::Path, rc: RuntimeConfig, cfg: Config) -> Runner {
    Runner::new(
        Some(FileSource::new(path_str(&dir.join("agent.yaml")))),
        Some(&rc),
        cfg,
    )
}

#[tokio::test]
async fn test_container_environment_is_explicit() {
    for gateway in ["", "https://gateway.example"] {
        for explicit in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let fake = agent_choice_runner("hello");
            let rc = RuntimeConfig {
                models_gateway: gateway.into(),
                env_provider: Some(map_env(&[
                    ("OPENAI_API_KEY", "model-secret"),
                    ("DOCKER_AGENT_MODELS_GATEWAY", "https://gateway.example"),
                    (DOCKER_DESKTOP_TOKEN_ENV, "docker-secret"),
                    ("JUDGE_KEY", "judge-secret"),
                ])),
                command_runner: Some(fake.arc()),
                ..Default::default()
            };
            let mut cfg = Config {
                container_runtime: "runtime".into(),
                ..Default::default()
            };
            if explicit {
                cfg.env_vars = strings(&[
                    "OPENAI_API_KEY",
                    "LITERAL=explicit-value",
                    "DOCKER_AGENT_MODELS_GATEWAY",
                    DOCKER_DESKTOP_TOKEN_ENV,
                    "JUDGE_KEY",
                ]);
            }
            let mut runner = runner_with(dir.path(), rc, cfg);
            runner.agent_config = Some(agent_config(
                &[(
                    "check",
                    EvaluatorConfig {
                        provider: "openai".into(),
                        model: "gpt-4o".into(),
                        token_key: "JUDGE_KEY".into(),
                        ..Default::default()
                    },
                )],
                &[],
            ));
            runner
                .run_docker_agent_in_container(&Context::background(), "image", &strings(&["hello"]), "")
                .await
                .unwrap();
            let cmd = fake.calls().pop().unwrap();
            let env = |k: &str| cmd.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            if explicit {
                for name in ["OPENAI_API_KEY", "LITERAL", "DOCKER_AGENT_MODELS_GATEWAY", DOCKER_DESKTOP_TOKEN_ENV, "JUDGE_KEY"] {
                    assert!(cmd.args.iter().any(|a| a == name), "gateway={gateway} {name}");
                }
                assert_eq!(env("OPENAI_API_KEY").as_deref(), Some("model-secret"));
                assert_eq!(env("LITERAL").as_deref(), Some("explicit-value"));
                assert!(!cmd.args.iter().any(|a| a.contains("secret")), "values never go on argv");
            } else {
                assert!(!cmd.args.iter().any(|a| a == "-e"), "gateway={gateway}");
                assert!(cmd.env.is_empty());
            }
        }
    }
}

#[tokio::test]
async fn env_vars_skip_empty_and_unknown_names() {
    let dir = tempfile::tempdir().unwrap();
    let fake = agent_choice_runner("ok");
    let mut rc = run_config(&fake);
    rc.env_provider = Some(map_env(&[("KNOWN", "v")]));
    let runner = runner_with(
        dir.path(),
        rc,
        Config {
            env_vars: strings(&["", "UNKNOWN", "KNOWN", "=x", "EMPTY="]),
            ..Default::default()
        },
    );
    runner
        .run_docker_agent_in_container(&Context::background(), "img", &[], "")
        .await
        .unwrap();
    let cmd = fake.calls().pop().unwrap();
    assert_eq!(
        cmd.env,
        vec![("KNOWN".to_string(), "v".to_string()), ("EMPTY".to_string(), String::new())]
    );
}

#[tokio::test]
async fn test_eval_container_forwards_ordered_flavors() {
    for setup in ["", "echo setup"] {
        let dir = tempfile::tempdir().unwrap();
        let fake = agent_choice_runner("ok");
        let mut rc = run_config(&fake);
        rc.flavors = strings(&["baseline", "fixtures,with spaces"]);
        let runner = runner_with(
            dir.path(),
            rc,
            Config {
                container_runtime: "runtime".into(),
                ..Default::default()
            },
        );
        runner
            .run_docker_agent_in_container(
                &Context::background(),
                "image",
                &strings(&["question with $(shell) text", "--flavor"]),
                setup,
            )
            .await
            .unwrap();
        let args = fake.calls().pop().unwrap().args.join("\n") + "\n";
        assert!(
            args.contains("--flavor\nbaseline\n--flavor\nfixtures,with spaces\n--\n/configs/agent.yaml\nquestion with $(shell) text\n--flavor\n"),
            "setup={setup:?}: {args}"
        );
    }
}

#[tokio::test]
async fn container_argv_matches_go_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let fake = agent_choice_runner("ok");
    let runner = runner_with(dir.path(), run_config(&fake), Config::default());
    runner
        .run_docker_agent_in_container(&Context::background(), "image-id", &strings(&["q1", "q2"]), "")
        .await
        .unwrap();
    let cmd = fake.calls().pop().unwrap();
    assert_eq!(cmd.program, "docker");
    let mut args = cmd.args.clone();
    assert!(args[2].starts_with("docker-agent-eval-"));
    assert!(args[2]["docker-agent-eval-".len()..].parse::<u32>().is_ok());
    args[2] = "NAME".into();
    let agent_dir = path_str(dir.path());
    assert_eq!(
        args,
        [
            "run", "--name", "NAME", "--privileged", "--init", "--rm", "-i", "-v",
            &format!("{agent_dir}:/configs:ro"), "image-id", "--", "/configs/agent.yaml", "q1", "q2",
        ]
    );

    // --keep-containers drops --rm.
    let runner = runner_with(
        dir.path(),
        run_config(&fake),
        Config {
            keep_containers: true,
            ..Default::default()
        },
    );
    runner
        .run_docker_agent_in_container(&Context::background(), "image-id", &[], "")
        .await
        .unwrap();
    assert!(!fake.calls().pop().unwrap().args.contains(&"--rm".to_string()));
}

#[tokio::test]
async fn test_run_docker_agent_in_container_uses_configured_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let setup_seen = Arc::new(std::sync::Mutex::new(None));
    let seen = setup_seen.clone();
    let fake = FakeRunner::new(move |cmd: &Command| {
        let mount = cmd
            .args
            .iter()
            .find(|a| a.ends_with(":/setup.sh:ro"))
            .cloned()
            .unwrap();
        let host = mount.trim_end_matches(":/setup.sh:ro").to_string();
        *seen.lock().unwrap() = Some((host.clone(), std::fs::read_to_string(&host).unwrap()));
        Ok(ok(r#"{"type":"agent_choice","content":"ok"}"#))
    });
    let runner = runner_with(
        dir.path(),
        run_config(&fake),
        Config {
            container_runtime: "fake-podman".into(),
            ..Default::default()
        },
    );
    let events = runner
        .run_docker_agent_in_container(&Context::background(), "image-id", &strings(&["question"]), "echo setup")
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["type"], "agent_choice");

    let cmd = fake.calls().pop().unwrap();
    assert_eq!(cmd.program, "fake-podman");
    let got = cmd.args.join(" ");
    assert!(got.starts_with("run "), "{got}");
    assert!(regex::Regex::new(r"--name docker-agent-eval-[0-9]+ ").unwrap().is_match(&got));
    assert!(regex::Regex::new(r"docker-agent-eval-setup-[0-9]+\.sh:/setup.sh:ro").unwrap().is_match(&got));
    assert!(got.contains("image-id"));
    let tail: Vec<&str> = cmd.args.iter().map(String::as_str).skip_while(|a| *a != "--entrypoint").collect();
    assert_eq!(
        tail,
        [
            "--entrypoint", "/run.sh", "image-id", "sh", "-c",
            "sh /setup.sh && exec /docker-agent run --exec --yolo --json \"$@\"", "--", "--",
            "/configs/agent.yaml", "question",
        ]
    );
    let (host, content) = setup_seen.lock().unwrap().clone().unwrap();
    assert_eq!(content, "echo setup");
    assert!(!std::path::Path::new(&host).exists(), "setup script removed after the run");
}

#[tokio::test]
async fn container_failures_report_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (exit(2, " boom \n"), "container failed: exit status 2 (stderr: boom)"),
        (exit(0, "warn"), "no events received from container (stderr: warn)"),
        (ok("not json\n\n"), "no events received from container"),
    ];
    for (out, want) in cases {
        let fake = FakeRunner::new(move |_| Ok(out.clone()));
        let runner = runner_with(dir.path(), run_config(&fake), Config::default());
        let err = runner
            .run_docker_agent_in_container(&Context::background(), "img", &[], "")
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), want);
    }

    let fake = FakeRunner::new(|_| {
        Err(CommandError::Start(std::io::Error::new(std::io::ErrorKind::NotFound, "not found")))
    });
    let runner = runner_with(dir.path(), run_config(&fake), Config::default());
    let err = runner
        .run_docker_agent_in_container(&Context::background(), "img", &[], "")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "starting docker run: not found");
}

/// Go `TestRunDockerAgentInContainerCancelInterruptsDocker`, adapted: the
/// fake runner observes the cancellation instead of a SIGINT-ed helper
/// process; the real SIGINT path is covered by `tokio_runner_*` tests.
#[tokio::test]
async fn test_run_docker_agent_in_container_cancel_interrupts_docker() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRunner::new(|_| {
        Ok(CommandOutput {
            canceled: true,
            ..Default::default()
        })
    })
    .with_hook(|ctx, _| async move { ctx.cancel.cancelled().await });
    let runner = runner_with(dir.path(), run_config(&fake), Config::default());
    let ctx = Context::background();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    });
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        runner.run_docker_agent_in_container(&ctx, "image-id", &strings(&["question"]), ""),
    )
    .await
    .expect("returns promptly after cancellation")
    .unwrap_err();
    assert!(err.is_canceled(), "{err}");
    assert_eq!(err.to_string(), "container failed: context canceled (stderr: )");

    // Cancelled before start: Go `Start` returns ctx.Err().
    let fake = FakeRunner::new(|_| Err(CommandError::Canceled));
    let runner = runner_with(dir.path(), run_config(&fake), Config::default());
    let err = runner
        .run_docker_agent_in_container(&ctx, "image-id", &[], "")
        .await
        .unwrap_err();
    assert!(err.is_canceled());
    assert_eq!(err.to_string(), "starting docker run: context canceled");
}

#[test]
fn test_container_runtime_or_default() {
    assert_eq!(Config::default().container_runtime_or_default(), "docker");
    let custom = Config {
        container_runtime: "podman".into(),
        ..Default::default()
    };
    assert_eq!(custom.container_runtime_or_default(), "podman");
}

fn judge_runner(dir: &std::path::Path, rc: RuntimeConfig, model: &str, agent: Option<latest::Config>) -> Runner {
    let mut r = runner_with(
        dir,
        rc,
        Config {
            judge_type: JUDGE_TYPE_EVALUATOR.into(),
            judge_model: model.into(),
            ..Default::default()
        },
    );
    r.agent_config = agent;
    r
}

fn providers(entries: &[(&str, ProviderConfig)]) -> std::collections::BTreeMap<String, ProviderConfig> {
    entries.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// Go `TestStageJudgeProviderLoadsInContainer`, adapted: the staged YAML is
/// decoded back and checked; loading it through `teamloader` is skipped
/// (eval may not depend on teamloader).
#[test]
fn test_stage_judge_provider_loads_in_container() {
    let agent_yaml = "agents:\n  root:\n    model: openai/gpt-4o\nevaluators:\n  relevance:\n    provider: corporate\n    model: jev-latest\n    type: boolean\n    instructions: Does transcript satisfy criterion?\n";
    let agent_config = latest::parse(agent_yaml.as_bytes()).unwrap();
    let global = ProviderConfig {
        provider: "typesafe".into(),
        base_url: "https://judge.example.com".into(),
        token_key: "HOST_JUDGE_KEY".into(),
        provider_opts: [("secret".to_string(), serde_json::json!("must-not-forward"))].into(),
        ..Default::default()
    };
    let rc = RuntimeConfig {
        providers: providers(&[
            ("corporate", global.clone()),
            ("unrelated", ProviderConfig { provider: "openai".into(), base_url: "https://unrelated.example.com".into(), ..Default::default() }),
        ]),
        ..Default::default()
    };
    let tmp = tempfile::tempdir().unwrap();
    let runner = judge_runner(tmp.path(), rc, "relevance", Some(agent_config.clone()));
    let dir = runner.stage_judge_provider().unwrap().unwrap();
    let data = std::fs::read_to_string(dir.join("config.yaml")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!data.contains("must-not-forward"));
    assert!(!data.contains("unrelated"));

    #[derive(serde::Deserialize)]
    struct UserConfig {
        providers: std::collections::BTreeMap<String, ProviderConfig>,
        settings: Option<serde_yaml::Value>,
        aliases: Option<serde_yaml::Value>,
    }
    let staged: UserConfig = serde_yaml::from_str(&data).unwrap();
    assert_eq!(staged.providers.len(), 1);
    assert_eq!(
        staged.providers["corporate"],
        ProviderConfig { provider: global.provider, base_url: global.base_url, token_key: global.token_key, ..Default::default() }
    );
    assert!(staged.settings.is_none() && staged.aliases.is_none());
    assert!(runner.agent_config.as_ref().unwrap().providers.is_empty(), "staging must not change the source configuration");
}

#[test]
fn test_stage_judge_provider_skips_unneeded_config() {
    let named = |provider: &str| ("relevance", EvaluatorConfig { provider: provider.into(), ..Default::default() });
    let cases: Vec<(&str, &str, &str, Option<latest::Config>)> = vec![
        ("LLM", JUDGE_TYPE_LLM, "relevance", Some(latest::Config::default())),
        ("no agent", JUDGE_TYPE_EVALUATOR, "relevance", None),
        ("inline model", JUDGE_TYPE_EVALUATOR, "typesafe/jev-latest", Some(latest::Config::default())),
        (
            "agent provider",
            JUDGE_TYPE_EVALUATOR,
            "relevance",
            Some(agent_config(&[named("corporate")], &[("corporate", ProviderConfig { provider: "typesafe".into(), ..Default::default() })])),
        ),
        (
            "no global provider",
            JUDGE_TYPE_EVALUATOR,
            "relevance",
            Some(agent_config(&[named("typesafe")], &[])),
        ),
    ];
    let tmp = tempfile::tempdir().unwrap();
    for (name, kind, model, agent) in cases {
        let mut r = runner_with(
            tmp.path(),
            RuntimeConfig::default(),
            Config { judge_type: kind.into(), judge_model: model.into(), ..Default::default() },
        );
        r.agent_config = agent;
        assert_eq!(r.stage_judge_provider().unwrap(), None, "{name}");
    }
}

#[tokio::test]
async fn test_container_mounts_judge_provider_without_credentials() {
    for setup in ["", "echo setup"] {
        let dir = tempfile::tempdir().unwrap();
        let staged = Arc::new(std::sync::Mutex::new(None));
        let seen = staged.clone();
        let fake = FakeRunner::new(move |cmd: &Command| {
            for arg in &cmd.args {
                if let Some(config_dir) = arg.strip_suffix(":/judge-config:ro") {
                    let yaml = std::fs::read_to_string(std::path::Path::new(config_dir).join("config.yaml")).unwrap();
                    *seen.lock().unwrap() = Some((config_dir.to_string(), yaml));
                }
            }
            Ok(ok(r#"{"type":"agent_choice","content":"hello"}"#))
        });
        let rc = RuntimeConfig {
            providers: providers(&[("corporate", ProviderConfig { provider: "typesafe".into(), token_key: "HOST_JUDGE_KEY".into(), ..Default::default() })]),
            env_provider: Some(map_env(&[("HOST_JUDGE_KEY", "secret-value")])),
            command_runner: Some(fake.arc()),
            ..Default::default()
        };
        let agent = agent_config(
            &[(
                "relevance",
                EvaluatorConfig {
                    provider: "corporate".into(),
                    model: "jev-latest".into(),
                    r#type: "boolean".into(),
                    instructions: RELEVANCE_EVALUATOR_INSTRUCTIONS.into(),
                    ..Default::default()
                },
            )],
            &[],
        );
        let runner = judge_runner(dir.path(), rc, "relevance", Some(agent));
        runner
            .run_docker_agent_in_container(&Context::background(), "image", &strings(&["hello"]), setup)
            .await
            .unwrap();
        let cmd = fake.calls().pop().unwrap();
        let args = cmd.args.join("\n");
        assert!(args.contains("--config-dir\n/judge-config\n--\n/configs/agent.yaml"), "{args}");
        assert!(!args.contains("secret-value"));
        assert!(!args.contains("-e\nHOST_JUDGE_KEY"));
        assert!(cmd.env.is_empty(), "the judge key is not forwarded");
        let (config_dir, yaml) = staged.lock().unwrap().clone().unwrap();
        assert!(yaml.contains("HOST_JUDGE_KEY"));
        assert!(!yaml.contains("secret-value"));
        assert!(!std::path::Path::new(&config_dir).exists(), "staged config removed after the container exits");
        assert!(cmd.args.contains(&format!("{config_dir}:/judge-config:ro")));
    }
}

#[test]
fn test_stage_judge_provider_omits_overridden_credentials() {
    for base_url in [
        "https://user:secret@judge.example.com",
        "https://judge.example.com?api_key=secret",
        "https://judge.example.com#secret",
    ] {
        let rc = RuntimeConfig {
            providers: providers(&[("corporate", ProviderConfig { provider: "typesafe".into(), base_url: base_url.into(), token_key: "UNUSED_GLOBAL_KEY".into(), ..Default::default() })]),
            ..Default::default()
        };
        let def = EvaluatorConfig {
            provider: "corporate".into(),
            model: "jev-latest".into(),
            r#type: "boolean".into(),
            instructions: RELEVANCE_EVALUATOR_INSTRUCTIONS.into(),
            base_url: "https://safe.example.com".into(),
            token_key: "HOST_JUDGE_KEY".into(),
            ..Default::default()
        };
        let tmp = tempfile::tempdir().unwrap();
        let mut runner = judge_runner(
            tmp.path(),
            rc,
            "relevance",
            Some(agent_config(&[("relevance", def)], &[])),
        );
        let dir = runner.stage_judge_provider().unwrap().unwrap();
        let data = std::fs::read_to_string(dir.join("config.yaml")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!data.contains("secret"), "{base_url}");
        assert!(!data.contains("UNUSED_GLOBAL_KEY"));
        #[derive(serde::Deserialize)]
        struct Staged {
            providers: std::collections::BTreeMap<String, ProviderConfig>,
        }
        let staged: Staged = serde_yaml::from_str(&data).unwrap();
        assert_eq!(
            staged.providers["corporate"],
            ProviderConfig { provider: "typesafe".into(), base_url: "https://safe.example.com".into(), token_key: "HOST_JUDGE_KEY".into(), ..Default::default() }
        );

        let agent = runner.agent_config.as_mut().unwrap();
        agent.evaluators.get_mut("relevance").unwrap().base_url.clear();
        let err = runner.stage_judge_provider().unwrap_err();
        assert!(err.to_string().contains("resolving container judge provider"), "{err}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn tokio_runner_interrupts_on_cancel() {
    let runner = TokioCommandRunner::default();
    let ctx = Context::background();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
    });
    // The background sleep must not inherit the output pipes: it would hold
    // the write end open after the trap exits sh, stalling wait_with_output
    // for its full 30s — past wait_delay (10s) and this test's budget.
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        runner.run(&ctx, Command::new("sh", ["-c", "trap 'echo interrupted; exit 0' INT; sleep 30 >/dev/null 2>&1 & wait"])),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(out.canceled);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "interrupted");
}

#[tokio::test]
async fn tokio_runner_passes_stdin_env_and_dir() {
    let dir = tempfile::tempdir().unwrap();
    let runner = TokioCommandRunner::default();
    let (program, args): (&str, Vec<&str>) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo %EVAL_TEST_VAR%& cd"])
    } else {
        ("sh", vec!["-c", "cat; echo \"$EVAL_TEST_VAR\"; pwd"])
    };
    let mut cmd = Command::new(program, args);
    cmd.env = vec![("EVAL_TEST_VAR".into(), "value".into())];
    cmd.dir = Some(dir.path().to_path_buf());
    if !cfg!(windows) {
        cmd.stdin = Some(b"from-stdin\n".to_vec());
    }
    let out = runner.run(&Context::background(), cmd).await.unwrap();
    assert!(out.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("value"), "{text}");
    if !cfg!(windows) {
        assert!(text.contains("from-stdin"));
    }

    let ctx = Context::background();
    ctx.cancel.cancel();
    assert!(matches!(
        runner.run(&ctx, Command::new(program, ["x"])).await,
        Err(CommandError::Canceled)
    ));
    assert!(matches!(
        runner.run(&Context::background(), Command::new("definitely-not-a-real-binary-xyz", Vec::<String>::new())).await,
        Err(CommandError::Start(_))
    ));
}

/// Port of Go `TestMockCLI` (mock_script_test.go): the POSIX fake-CLI fixture
/// the Go container tests build `docker`/`sbx` from — a `testdata/cli`
/// launcher that sources a sidecar `.script`, symlinked under both names.
/// Go skips it on Windows ("POSIX shell fixture"); the port drives the same
/// fixture through the production [`TokioCommandRunner`] — the path that
/// actually spawns docker/sbx — pinning literal argv passthrough, the
/// stdout/stderr split, exit-code propagation and the `exec` switch.
#[cfg(unix)]
#[tokio::test]
async fn test_mock_cli() {
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    // Go: filepath.Join(t.TempDir(), "space ' $dir") — hostile path components.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("space ' $dir");
    std::fs::create_dir(&dir).unwrap();
    // Go `testdata/cli`: `#!/bin/sh` + `. "$0.script"`.
    let launcher = dir.join("cli");
    std::fs::write(&launcher, "#!/bin/sh\n. \"$0.script\"\n").unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Go `writeMockCLI`: sidecar script + symlink; `docker` and `sbx` share one launcher.
    std::fs::write(dir.join("docker.script"), r#"printf '<%s>\n' "$@"; printf diagnostic >&2; exit 7"#).unwrap();
    std::fs::write(dir.join("sbx.script"), "exec /bin/sh -c 'printf alternate; exit 9'").unwrap();
    let (first, second) = (dir.join("docker"), dir.join("sbx"));
    symlink(&launcher, &first).unwrap();
    symlink(&launcher, &second).unwrap();
    // Go: assert.True(t, os.SameFile(a, b)) — both names are the same file.
    let a = std::fs::metadata(&first).unwrap();
    let b = std::fs::metadata(&second).unwrap();
    assert_eq!((a.ino(), a.dev()), (b.ino(), b.dev()));

    let runner = TokioCommandRunner::default();
    // Go sets cmd.Env = ["PATH=" + dir]; the runner merges env (no env_clear),
    // and both scripts use shell builtins / absolute paths, so this only
    // mirrors Go's intent.
    let env = vec![("PATH".to_string(), dir.to_string_lossy().into_owned())];
    // Go: exec.CommandContext(ctx, first, "", "two words", "$(echo literal)") + CombinedOutput.
    let mut cmd = Command::new(first.to_string_lossy().as_ref(), ["", "two words", "$(echo literal)"]);
    cmd.env = env.clone();
    let out = runner.run(&Context::background(), cmd).await.unwrap();
    // Go: ExitError.ExitCode() == 7; combined output "<>\n<two words>\n<$(echo literal)>\ndiagnostic".
    assert_eq!(out.code, Some(7));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "<>\n<two words>\n<$(echo literal)>\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "diagnostic");
    // Go: sbx via cmd.Output(); the sidecar `exec`s a different script.
    let mut cmd = Command::new(second.to_string_lossy().as_ref(), Vec::<String>::new());
    cmd.env = env;
    let out = runner.run(&Context::background(), cmd).await.unwrap();
    assert_eq!(out.code, Some(9));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "alternate");
}
