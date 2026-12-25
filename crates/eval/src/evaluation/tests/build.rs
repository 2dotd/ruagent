//! Port of `build_test.go` plus the build cases of `eval_test.go`
//! (`TestBuildEvalImageUsesConfiguredRuntime`). The Go POSIX fake CLI is
//! replaced by a recording [`FakeRunner`], so these also run on Windows.

use std::sync::{Arc, Mutex};

use ruagent_core::Context;

use super::support::*;
use crate::evaluation::agent_image::default_agent_image;
use crate::evaluation::*;

fn runner_for(dir: &std::path::Path, fake: &FakeRunner, cfg: Config) -> Runner {
    Runner::new(
        Some(FileSource::new(path_str(&dir.join("agent.yaml")))),
        Some(&run_config(fake)),
        cfg,
    )
}

#[tokio::test]
async fn test_build_eval_image_pins_local_agent_digest() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let default_repo = default_agent_image().split(':').next().unwrap().to_string();
    let cases: Vec<(&str, String, String, String, bool)> = vec![
        ("local manifest", "docker/docker-agent:edge".into(), format!(r#"["docker/docker-agent@{digest}"]"#), format!("docker/docker-agent@{digest}"), false),
        ("normalized repository", "docker/docker-agent:edge".into(), format!(r#"["docker.io/docker/docker-agent@{digest}"]"#), format!("docker.io/docker/docker-agent@{digest}"), false),
        ("unrelated first digest", "docker/docker-agent:edge".into(), format!(r#"["other/agent@{digest}","docker/docker-agent@{digest}"]"#), format!("docker/docker-agent@{digest}"), false),
        ("explicit digest", format!("docker/docker-agent@{digest}"), String::new(), format!("docker/docker-agent@{digest}"), false),
        ("skip injection", NO_AGENT_IMAGE.into(), String::new(), String::new(), false),
        ("missing local image", "docker/docker-agent:edge".into(), String::new(), "docker/docker-agent:edge".into(), true),
        ("null inspect", "docker/docker-agent:edge".into(), "null".into(), "docker/docker-agent:edge".into(), false),
        ("invalid then valid digest", "docker/docker-agent:edge".into(), format!(r#"["docker/docker-agent@bad","docker/docker-agent@{digest}"]"#), format!("docker/docker-agent@{digest}"), false),
        ("default image", String::new(), format!(r#"["{default_repo}@{digest}"]"#), format!("{default_repo}@{digest}"), false),
        ("no manifest digest", "docker/docker-agent:edge".into(), "[]".into(), "docker/docker-agent:edge".into(), false),
        ("invalid inspect output", "docker/docker-agent:edge".into(), "invalid".into(), "docker/docker-agent:edge".into(), false),
        ("different repository", "docker/docker-agent:edge".into(), format!(r#"["other/agent@{digest}"]"#), "docker/docker-agent:edge".into(), false),
    ];
    for (name, image, inspect, want, failed_inspect) in cases {
        let dir = tempfile::tempdir().unwrap();
        let inspect_out = format!("{inspect}\n");
        let fake = FakeRunner::new(move |cmd| {
            if cmd.args.first().map(String::as_str) == Some("image") {
                if failed_inspect {
                    return Ok(exit(1, ""));
                }
                return Ok(ok(&inspect_out));
            }
            Ok(ok("sha256:eval-image\n"))
        });
        let runner = runner_for(
            dir.path(),
            &fake,
            Config {
                evals_dir: path_str(dir.path()),
                container_runtime: "fake-runtime".into(),
                agent_image: image.clone(),
                ..Default::default()
            },
        );
        let id = runner
            .build_eval_image(&Context::background(), &EvalCriteria::default())
            .await
            .unwrap();
        assert_eq!(id, "sha256:eval-image", "{name}");

        let calls = fake.calls();
        let build = calls.last().unwrap();
        assert_eq!(build.program, "fake-runtime", "{name}");
        assert_eq!(build.args, ["build", "-q", "-f-", "."], "{name}");
        assert_eq!(build.dir.as_deref(), Some(dir.path()), "{name}");
        let dockerfile = String::from_utf8(build.stdin.clone().unwrap()).unwrap();
        if want.is_empty() {
            assert!(!dockerfile.contains("COPY --from="), "{name}");
        } else {
            assert!(
                dockerfile.contains(&format!("COPY --from={want} /docker-agent /")),
                "{name}: {dockerfile}"
            );
        }
        if image == NO_AGENT_IMAGE || image.contains('@') {
            assert_eq!(calls.len(), 1, "{name}: skip inspect for pinned or disabled injection");
        } else {
            let expected = if image.is_empty() { default_agent_image() } else { image };
            assert_eq!(calls.len(), 2, "{name}");
            assert_eq!(calls[0].program, "fake-runtime");
            assert_eq!(
                calls[0].args,
                ["image", "inspect", "--format", "{{json .RepoDigests}}", expected.as_str()],
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn test_build_eval_image_uses_configured_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let evals_dir = tmp.path().join("evals");
    std::fs::create_dir(&evals_dir).unwrap();
    let fake = FakeRunner::new(|cmd| {
        Ok(if cmd.args[0] == "build" {
            ok("sha256:fake-image-id\n")
        } else {
            exit(1, "")
        })
    });
    let runner = runner_for(
        tmp.path(),
        &fake,
        Config {
            evals_dir: path_str(&evals_dir),
            container_runtime: "fake-podman".into(),
            ..Default::default()
        },
    );
    let id = runner
        .build_eval_image(&Context::background(), &EvalCriteria::default())
        .await
        .unwrap();
    assert_eq!(id, "sha256:fake-image-id");
    let build = fake.calls().pop().unwrap();
    assert_eq!(build.program, "fake-podman");
    assert_eq!(build.args.join(" "), "build -q -f- .");
}

#[tokio::test]
async fn build_failure_reports_runtime_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = FakeRunner::new(|cmd| {
        Ok(if cmd.args[0] == "build" {
            exit(1, "no space left")
        } else {
            exit(1, "")
        })
    });
    let runner = runner_for(
        tmp.path(),
        &fake,
        Config {
            evals_dir: path_str(tmp.path()),
            ..Default::default()
        },
    );
    let err = runner
        .build_eval_image(&Context::background(), &EvalCriteria::default())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "docker build failed: no space left");

    let err = runner
        .build_eval_image(
            &Context::background(),
            &EvalCriteria {
                working_dir: "missing".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().starts_with("working directory not found: "), "{err}");
}

#[tokio::test]
async fn build_uses_working_dir_and_custom_base_image() {
    let tmp = temp_dir_with(&[("working_dirs/proj/file.txt", "x")]);
    let fake = FakeRunner::new(|_| Ok(ok("img\n")));
    let runner = runner_for(
        tmp.path(),
        &fake,
        Config {
            evals_dir: path_str(tmp.path()),
            base_image: "python:3.12".into(),
            agent_image: NO_AGENT_IMAGE.into(),
            ..Default::default()
        },
    );
    let ctx = Context::background();
    let criteria = EvalCriteria {
        working_dir: "proj".into(),
        ..Default::default()
    };
    runner.build_eval_image(&ctx, &criteria).await.unwrap();
    let build = fake.calls().pop().unwrap();
    assert_eq!(build.dir, Some(tmp.path().join("working_dirs").join("proj")));
    let dockerfile = String::from_utf8(build.stdin.unwrap()).unwrap();
    assert!(dockerfile.contains("FROM python:3.12"));
    assert!(dockerfile.contains("COPY . ./"));

    // The per-eval image wins over --base-image.
    let criteria = EvalCriteria {
        image: "node:22".into(),
        ..Default::default()
    };
    runner.build_eval_image(&ctx, &criteria).await.unwrap();
    let dockerfile = String::from_utf8(fake.calls().pop().unwrap().stdin.unwrap()).unwrap();
    assert!(dockerfile.contains("FROM node:22"));
    assert!(!dockerfile.contains("COPY . ./"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_builds_of_one_key_are_deduplicated() {
    let tmp = tempfile::tempdir().unwrap();
    let builds = Arc::new(Mutex::new(0));
    let counter = builds.clone();
    let fake = FakeRunner::new(move |cmd| {
        if cmd.args[0] == "build" {
            *counter.lock().unwrap() += 1;
        }
        Ok(ok("img\n"))
    })
    .with_hook(|_, _| tokio::time::sleep(std::time::Duration::from_millis(50)));
    let runner = Arc::new(runner_for(
        tmp.path(),
        &fake,
        Config {
            evals_dir: path_str(tmp.path()),
            agent_image: NO_AGENT_IMAGE.into(),
            ..Default::default()
        },
    ));
    let ctx = Context::background();
    let criteria = EvalCriteria::default();
    let results = futures::future::join_all((0..8).map(|_| runner.get_or_build_image(&ctx, &criteria))).await;
    assert!(results.iter().all(|r| r.as_deref().ok() == Some("img")));
    assert_eq!(*builds.lock().unwrap(), 1);
    // Cached afterwards.
    runner.get_or_build_image(&ctx, &criteria).await.unwrap();
    assert_eq!(*builds.lock().unwrap(), 1);
}
