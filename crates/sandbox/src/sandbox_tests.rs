use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_platform::environment::MapEnvProvider;

use super::*;
use crate::args::{extra_workspace, guest_agent_ref};
use crate::loginkit::login_kit;
use crate::runner::fake::{FakeRunner, Reply};
use crate::source::DefaultResolver;
use crate::testutil::{lock_paths, try_symlink, CacheDirGuard, ConfigDirGuard, YamlAliases};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn canon(p: &std::path::Path) -> String {
    canonical_path(p).unwrap().to_string_lossy().into_owned()
}

#[tokio::test]
async fn check_available() {
    let ctx = Context::background();
    let err = Backend::with_runner(false, Arc::new(FakeRunner::missing()))
        .check_available(&ctx)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("--sandbox requires Docker Sandboxes (sbx)"), "{err}");

    let err = Backend::with_runner(false, Arc::new(FakeRunner::new(|_| Reply::exit(1))))
        .check_available(&ctx)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("--sandbox requires a working sbx CLI"), "{err}");

    let err = Backend::with_runner(true, Arc::new(FakeRunner::new(|_| Reply::fail(1, "boom"))))
        .check_available(&ctx)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "--sandbox requires a working sbx CLI with cloud support: exit status 1\nboom"
    );

    Backend::with_runner(false, Arc::new(FakeRunner::new(|_| Reply::exit(0))))
        .check_available(&ctx)
        .await
        .unwrap();
}

#[tokio::test]
async fn for_workspace() {
    let cases: &[(&str, String, &str, &str)] = &[
        ("matching workspace", r#"{"sandboxes":[{"name":"my-sandbox","workspaces":["/my/project"]}]}"#.into(), "/my/project", "my-sandbox"),
        ("array with matching workspace", r#"[{"id":"sandbox-id","name":"my-sandbox","workspaces":["/my/project"]}]"#.into(), "/my/project", "my-sandbox"),
        ("array with leading whitespace", format!(" \n\t{}", r#"[{"name":"my-sandbox","workspaces":["/my/project"]}]"#), "/my/project", "my-sandbox"),
        ("empty array", "[]".into(), "/my/project", ""),
        ("array with no match", r#"[{"name":"other","workspaces":["/other/project"]}]"#.into(), "/my/project", ""),
        ("malformed array", "[{".into(), "/my/project", ""),
        ("no match", r#"{"sandboxes":[{"name":"other","workspaces":["/other/project"]}]}"#.into(), "/my/project", ""),
        ("empty list", r#"{"sandboxes":[]}"#.into(), "/my/project", ""),
        ("multiple sandboxes", r#"{"sandboxes":[{"name":"a","workspaces":["/a"]},{"name":"b","workspaces":["/b"]}]}"#.into(), "/b", "b"),
    ];
    for (name, json, wd, want) in cases {
        let json = json.clone();
        let runner = FakeRunner::new(move |_| Reply::ok(json.clone()));
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        let got = backend.for_workspace(&Context::background(), wd).await;
        match *want {
            "" => assert!(got.is_none(), "{name}"),
            w => assert_eq!(got.map(|g| g.name).as_deref(), Some(w), "{name}"),
        }
        assert_eq!(runner.call_lines(), ["ls --json"], "{name}");
    }
}

#[test]
fn existing_has_workspace() {
    let s = Existing {
        name: "test".into(),
        workspaces: vec!["/workspace".into(), "/extra:ro".into()],
        ..Default::default()
    };
    assert!(s.has_workspace("/workspace"));
    assert!(s.has_workspace("/extra"), "should match ignoring :ro suffix");
    assert!(!s.has_workspace("/other"));
}

fn resolver() -> DefaultResolver {
    DefaultResolver::new()
        .with_aliases(Arc::new(YamlAliases))
        .with_builtin("default", "agents:\n  root:\n    model: auto\n")
        .with_builtin("minimal", "agents:\n  root:\n    model: auto\n    instruction: minimal\n")
}

fn write_alias(dir: &std::path::Path, name: &str, path: &str) {
    let content = format!("aliases:\n  {name}:\n    path: {path}\n");
    std::fs::write(dir.join("config.yaml"), content).unwrap();
}

#[tokio::test]
async fn extra_workspace_cases() {
    let _lock = lock_paths().await;
    let _cfg = ConfigDirGuard::new();
    let r = resolver();
    let wd = if cfg!(windows) { r"C:\workspace" } else { "/workspace" };
    assert_eq!(extra_workspace(&r, wd, ""), "");
    assert_eq!(extra_workspace(&r, wd, "default"), "");
    assert_eq!(extra_workspace(&r, wd, "docker.io/myorg/agent:latest"), "");

    // yaml outside workspace
    let agent_dir = tempfile::tempdir().unwrap();
    let agent = agent_dir.path().join("agent.yaml");
    std::fs::write(&agent, "x").unwrap();
    let other = tempfile::tempdir().unwrap();
    assert_eq!(
        extra_workspace(&r, &other.path().to_string_lossy(), &agent.to_string_lossy()),
        canon(agent_dir.path())
    );

    // yaml inside workspace
    let wd = tempfile::tempdir().unwrap();
    std::fs::create_dir(wd.path().join("sub")).unwrap();
    let inner = wd.path().join("sub").join("agent.yaml");
    std::fs::write(&inner, "x").unwrap();
    assert_eq!(extra_workspace(&r, &wd.path().to_string_lossy(), &inner.to_string_lossy()), "");
}

#[tokio::test]
async fn extra_workspace_alias_points_to_file_outside_workspace() {
    let _lock = lock_paths().await;
    let cfg = ConfigDirGuard::new();
    let agent_dir = tempfile::tempdir().unwrap();
    let agent = agent_dir.path().join("gopher.yaml");
    std::fs::write(&agent, "x").unwrap();
    write_alias(cfg.path(), "gopher", &agent.to_string_lossy());
    let wd = tempfile::tempdir().unwrap();
    assert_eq!(
        extra_workspace(&resolver(), &wd.path().to_string_lossy(), "gopher"),
        canon(agent_dir.path())
    );
}

#[tokio::test]
async fn extra_workspace_alias_points_to_oci_reference() {
    let _lock = lock_paths().await;
    let cfg = ConfigDirGuard::new();
    write_alias(cfg.path(), "remote", "docker.io/myorg/agent:latest");
    let wd = tempfile::tempdir().unwrap();
    assert_eq!(extra_workspace(&resolver(), &wd.path().to_string_lossy(), "remote"), "");
}

#[tokio::test]
async fn extra_workspace_canonical_containment() {
    let _lock = lock_paths().await;
    let _cfg = ConfigDirGuard::new();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("real");
    std::fs::create_dir_all(workspace.join("agents")).unwrap();
    std::fs::write(workspace.join("agents").join("agent.yaml"), "agents: {}").unwrap();
    let linked = root.path().join("link");
    if !try_symlink(&workspace, &linked) {
        return;
    }
    let got = extra_workspace(
        &resolver(),
        &canon(&workspace),
        &linked.join("agents").join("agent.yaml").to_string_lossy(),
    );
    assert_eq!(got, "", "must not shadow the agent subtree with a read-only mount");
}

#[test]
fn build_exec_cmd() {
    let backend = Backend::with_runner(false, Arc::new(FakeRunner::missing()));
    let cmd = backend.build_exec_cmd(
        "my-sbx",
        "/my/project",
        false,
        &s(&["agent.yaml", "--yolo"]),
        &s(&["-e", "FOO"]),
        &s(&["FOO=bar"]),
    );
    assert_eq!(
        cmd.argv(),
        s(&[
            "sbx", "exec", "-i", "-w", "/my/project", "-e", "FOO", "-e", "TERM=xterm-256color",
            "-e", "COLORTERM=truecolor", "-e", "LANG=C.UTF-8", "my-sbx", "docker-agent", "run",
            "agent.yaml", "--yolo",
        ])
    );
    assert_eq!(cmd.stdin, Input::Inherit);
    assert_eq!(cmd.stdout, Output::Inherit);
    assert_eq!(cmd.stderr, Output::Inherit);
    let env = cmd.env_entries();
    assert!(env.contains(&"FOO=bar".to_string()));
    // The empty value overrides any inherited plugin marker.
    assert_eq!(env.last().unwrap(), "DOCKER_CLI_PLUGIN_ORIGINAL_CLI_COMMAND=");
    assert!(!cmd.graceful_cancel);
}

/// Answers `ls` with the current listing and records `create`.
fn listing_runner(listing: Arc<Mutex<String>>) -> FakeRunner {
    FakeRunner::new(move |c| match c.args[0].as_str() {
        "ls" => Reply::ok(listing.lock().unwrap().clone()),
        "create" => Reply::default().with_stderr("provisioning\n"),
        _ => Reply::exit(99),
    })
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

#[tokio::test]
async fn ensure_never_removes_other_sandboxes() {
    let workspace_dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let workspace = canon(workspace_dir.path());
    let config_dir = canon(config.path());
    let listing = Arc::new(Mutex::new(format!(
        r#"{{"sandboxes":[{{"name":"my-claude","workspaces":[{}]}}]}}"#,
        json_str(&workspace)
    )));
    let runner = listing_runner(listing.clone());
    let backend = Backend::with_runner(false, Arc::new(runner.clone()));
    let opts = Options {
        template: "image:v1".into(),
        ..Default::default()
    };
    let ctx = Context::background();
    let name = backend.ensure(&ctx, &workspace, &[], &config_dir, "", &opts).await.unwrap();
    assert_ne!(name, "my-claude");
    let calls = runner.log();
    assert!(
        calls.contains(&format!("create --name {name} -t image:v1 docker-agent {workspace} {config_dir}:ro")),
        "{calls}"
    );
    assert!(!calls.contains("rm"));
    let create = runner.calls().into_iter().find(|c| c.args[0] == "create").unwrap();
    assert_eq!(create.stdin, Input::Inherit);
    assert_eq!(create.stdout, Output::HostStderr);

    *listing.lock().unwrap() = format!(
        r#"{{"sandboxes":[{{"name":{},"workspaces":[{},{}]}}]}}"#,
        json_str(&name),
        json_str(&workspace),
        json_str(&format!("{config_dir}:ro"))
    );
    let reused = backend.ensure(&ctx, &workspace, &[], &config_dir, "", &opts).await.unwrap();
    assert_eq!(name, reused);
    assert_eq!(runner.log().matches("create").count(), 1);

    *listing.lock().unwrap() = "bad json".into();
    let err = backend.ensure(&ctx, &workspace, &[], &config_dir, "", &opts).await.unwrap_err();
    assert!(err.to_string().contains("decoding sandbox list"), "{err}");
}

#[tokio::test]
async fn ensure_array_listing() {
    let workspace_dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let workspace = canon(workspace_dir.path());
    let config_dir = canon(config.path());
    let listing = Arc::new(Mutex::new("[]\n".to_string()));
    let runner = listing_runner(listing.clone());
    let backend = Backend::with_runner(false, Arc::new(runner.clone()));
    let opts = Options {
        template: "image:v1".into(),
        ..Default::default()
    };
    let ctx = Context::background();
    let name = backend
        .ensure(&ctx, &workspace, &[], &config_dir, "", &opts)
        .await
        .expect("an empty array must allow sandbox creation");

    let cases = [
        (
            "reuse matching sandbox",
            format!(
                r#"[{{"name":"unrelated","workspaces":[{w}]}},{{"name":{n},"workspaces":[{w},{c}]}}]"#,
                w = json_str(&workspace),
                n = json_str(&name),
                c = json_str(&format!("{config_dir}:ro"))
            ),
            "",
        ),
        (
            "refuse conflicting mounts",
            format!(
                r#"[{{"name":{},"workspaces":[{},{}]}}]"#,
                json_str(&name),
                json_str(&workspace),
                json_str(&config_dir)
            ),
            "already exists with different mounts",
        ),
        ("refuse malformed array", "[{".into(), "decoding sandbox list"),
        ("refuse invalid entry", "[1]".into(), "decoding sandbox list"),
    ];
    for (case, l, want_err) in cases {
        *listing.lock().unwrap() = l;
        let got = backend.ensure(&ctx, &workspace, &[], &config_dir, "", &opts).await;
        if want_err.is_empty() {
            assert_eq!(got.unwrap(), name, "{case}");
        } else {
            let e = got.unwrap_err();
            assert!(e.to_string().contains(want_err), "{case}: {e}");
        }
    }
    let calls = runner.log();
    assert_eq!(
        calls.matches("create ").count(),
        1,
        "reuse and invalid listings must not create another sandbox"
    );
    assert!(!calls.contains("rm"));
}

#[tokio::test]
async fn ensure_with_v2_and_v3_login_kit_default_workload() {
    const GATEWAY: &str = "https://ai-backend-service-stage.docker.com/proxy";
    const TMPL: &str = "docker/docker-agent-sbx-templates:latest";
    let _lock = lock_paths().await;
    for v3 in [true, false] {
        let _cache = CacheDirGuard::new();
        let kit = login_kit(GATEWAY, v3).unwrap();
        let canonical_kit = canon(std::path::Path::new(&kit));
        let ws = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let workspace = canon(ws.path());
        let config_dir = canon(cfg.path());

        let listing = Arc::new(Mutex::new("[]\n".to_string()));
        let runner = listing_runner(listing.clone());
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        let opts = Options {
            template: TMPL.into(),
            ..Default::default()
        };
        let ctx = Context::background();
        let name = backend.ensure(&ctx, &workspace, &[], &config_dir, &kit, &opts).await.unwrap();
        let want = format!(
            "create --name {name} -t {TMPL} --kit={} docker-agent {workspace} {canonical_kit}:ro {config_dir}:ro",
            csv_value(&kit)
        );
        assert!(runner.log().contains(&want), "v3={v3}: {}", runner.log());

        *listing.lock().unwrap() = format!(
            r#"[{{"name":{},"workspaces":[{},{},{}]}}]"#,
            json_str(&name),
            json_str(&workspace),
            json_str(&format!("{canonical_kit}:ro")),
            json_str(&format!("{config_dir}:ro"))
        );
        let reused = backend.ensure(&ctx, &workspace, &[], &config_dir, &kit, &opts).await.unwrap();
        assert_eq!(name, reused);
        assert_eq!(runner.log().matches("create ").count(), 1);
    }
}

#[tokio::test]
async fn ensure_create_failure() {
    let ws = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    let runner = FakeRunner::new(|c| match c.args[0].as_str() {
        "ls" => Reply::ok("[]"),
        _ => Reply::exit(4),
    });
    let backend = Backend::with_runner(false, Arc::new(runner));
    let err = backend
        .ensure(
            &Context::background(),
            &ws.path().to_string_lossy(),
            &[],
            &cfg.path().to_string_lossy(),
            "",
            &Options::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "sandbox create failed: exit status 4");
}

#[test]
fn clean_extras_dedupes_equivalent_paths() {
    let wd_dir = tempfile::tempdir().unwrap();
    let extra_dir = tempfile::tempdir().unwrap();
    let wd = canon(wd_dir.path());
    let extra = canon(extra_dir.path());
    let sep = std::path::MAIN_SEPARATOR;
    let got = clean_extras(
        &[
            extra.clone(),
            format!("{extra}{sep}."),
            format!("{extra}{sep}.{sep}"),
            std::path::Path::new(&extra).join("sub").join("..").to_string_lossy().into_owned(),
        ],
        &wd,
    )
    .unwrap();
    assert_eq!(got, vec![extra]);
}

#[test]
fn clean_extras_filters_empty_and_workspace_matches() {
    let wd_dir = tempfile::tempdir().unwrap();
    let extra_dir = tempfile::tempdir().unwrap();
    let wd = canon(wd_dir.path());
    let extra = canon(extra_dir.path());
    let sep = std::path::MAIN_SEPARATOR;
    let got = clean_extras(&[String::new(), wd.clone(), format!("{wd}{sep}."), extra.clone()], &wd).unwrap();
    assert_eq!(got, vec![extra]);
}

#[test]
fn clean_extras_preserves_order() {
    let dirs: Vec<_> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let [wd, a, b, c] = [0, 1, 2, 3].map(|i| canon(dirs[i].path()));
    let got = clean_extras(&[a.clone(), b.clone(), b.clone(), c.clone(), a.clone()], &wd).unwrap();
    assert_eq!(got, vec![a, b, c], "first occurrence wins, later duplicates drop");
}

#[test]
fn parse_listing_null_and_missing() {
    assert!(parse_listing(b"null").unwrap().is_empty());
    assert!(parse_listing(b"{}").unwrap().is_empty());
    assert!(parse_listing(b"").is_err());
}

#[tokio::test]
async fn guest_builtin_does_not_resolve_another_alias() {
    let _lock = lock_paths().await;
    let _cache = CacheDirGuard::new();
    let cfg_dir = ConfigDirGuard::new();
    let other_dir = tempfile::tempdir().unwrap();
    let other = other_dir.path().join("other.yaml");
    std::fs::write(&other, "agents: {}").unwrap();
    let r = resolver();
    let ctx = Context::background();
    for name in ["default", "minimal"] {
        let text = format!(
            "aliases:\n  selected:\n    path: {name}\n    safety: strict\n  {name}:\n    path: {}\n",
            other.display()
        );
        std::fs::write(cfg_dir.path().join("config.yaml"), text).unwrap();
        let (host, alias) = r.resolve_with_config("selected", &YamlAliases, None).unwrap();
        assert_eq!(alias.as_deref(), Some(name));
        assert_eq!(host.name(), name);
        let (guest_ref, extra) = guest_agent_ref(&ctx, &r, host.as_ref()).await.unwrap();
        assert_eq!(
            std::path::Path::new(&guest_ref).parent().unwrap().to_string_lossy(),
            extra
        );
        let guest = r.resolve(&guest_ref, None).unwrap();
        assert_eq!(host.read(&ctx).await.unwrap(), guest.read(&ctx).await.unwrap());
        assert_ne!(guest.name(), other.to_string_lossy());
    }
}

#[tokio::test]
async fn guest_agent_ref_file_and_oci() {
    let _lock = lock_paths().await;
    let _cfg = ConfigDirGuard::new();
    let r = resolver();
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent.yaml");
    std::fs::write(&agent, "agents: {}").unwrap();
    let src = r.resolve(&agent.to_string_lossy(), None).unwrap();
    let (got, extra) = guest_agent_ref(&Context::background(), &r, src.as_ref()).await.unwrap();
    assert_eq!(got, canon(dir.path()) + std::path::MAIN_SEPARATOR_STR + "agent.yaml");
    assert_eq!(extra, "");

    let src = r.resolve("docker.io/myorg/agent:latest", None).unwrap();
    let (got, extra) = guest_agent_ref(&Context::background(), &r, src.as_ref()).await.unwrap();
    assert_eq!((got.as_str(), extra.as_str()), ("docker.io/myorg/agent:latest", ""));
}

struct FixedGatherer(Vec<&'static str>);

#[async_trait]
impl EnvVarGatherer for FixedGatherer {
    async fn gather(&self, _: &Context, _: &dyn Source, _: &dyn Provider, _: &[String]) -> Result<Vec<String>> {
        Ok(self.0.iter().map(|s| s.to_string()).collect())
    }
}

struct FailingGatherer;

#[async_trait]
impl EnvVarGatherer for FailingGatherer {
    async fn gather(&self, _: &Context, _: &dyn Source, _: &dyn Provider, _: &[String]) -> Result<Vec<String>> {
        Err(Error::msg("loading agent config: boom"))
    }
}

#[tokio::test]
async fn env_for_agent_skips_proxy_managed_and_empty() {
    let _lock = lock_paths().await;
    let _cfg = ConfigDirGuard::new();
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent.yaml");
    std::fs::write(&agent, "agents: {}").unwrap();
    let env: DynProvider = Arc::new(MapEnvProvider::new([
        ("OPENAI_API_KEY", "chat-key"),
        ("CORPORATE_KEY", "evaluator-key"),
        ("EMPTY", ""),
    ]));
    let ctx = Context::background();
    let r = resolver();
    let g = FixedGatherer(vec!["OPENAI_API_KEY", "CORPORATE_KEY", "EMPTY", "UNSET"]);
    let (flags, vars) = env_for_agent(&ctx, &r, &agent.to_string_lossy(), env.clone(), &[], &g).await;
    assert_eq!(flags, s(&["-e", "CORPORATE_KEY"]));
    assert_eq!(vars, s(&["CORPORATE_KEY=evaluator-key"]));

    let (flags, vars) = env_for_agent(&ctx, &r, "", env.clone(), &[], &g).await;
    assert!(flags.is_empty() && vars.is_empty());
    let (flags, vars) =
        env_for_agent(&ctx, &r, &agent.to_string_lossy(), env, &[], &FailingGatherer).await;
    assert!(flags.is_empty() && vars.is_empty());
}

/// Port of Go `TestMockScriptsShareExecutable`
/// (`docker-agent/pkg/sandbox/mock_script_test.go`): the POSIX mock-script
/// fixture makes every mock name in a directory a symlink to one launcher
/// executable carrying its own `.script` body, so all mocks share a single
/// inode while behaving independently. Go skips this on Windows
/// ("POSIX shell fixture"); `#[cfg(unix)]` mirrors the skip.
#[cfg(unix)]
#[test]
fn mock_scripts_share_executable() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("space ' $dir");
    std::fs::create_dir(&dir).unwrap();

    // Launcher: byte-identical to pkg/sandbox/testdata/cli.
    let launcher = dir.join("cli");
    std::fs::write(&launcher, "#!/bin/sh\n. \"$0.script\"\n").unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Go writeMockScript: body goes to `<name>.script`, the name itself is a
    // symlink to the shared launcher.
    let write_mock = |name: &str, body: &str| {
        std::fs::write(dir.join(format!("{name}.script")), body).unwrap();
        try_symlink(&launcher, &dir.join(name));
    };
    write_mock("docker", "printf '<%s>\n' \"$@\"\nprintf 'diagnostic' >&2\n(exit 7)\n");
    write_mock("sbx", "exec /bin/sh -c 'printf alternate; exit 9'\n");

    let docker = dir.join("docker");
    let sbx = dir.join("sbx");
    // os.SameFile: both names stat to the same device/inode.
    let first = std::fs::metadata(&docker).unwrap();
    let second = std::fs::metadata(&sbx).unwrap();
    assert_eq!((first.dev(), first.ino()), (second.dev(), second.ino()));

    // cmd.CombinedOutput with only PATH set, args passed through literally.
    let out = base.path().join("combined.log");
    let log = std::fs::File::create(&out).unwrap();
    let status = std::process::Command::new(&docker)
        .args(["", "two words", "$(echo literal)"])
        .env_clear()
        .env("PATH", &dir)
        .stdout(std::process::Stdio::from(log.try_clone().unwrap()))
        .stderr(std::process::Stdio::from(log))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(7));
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "<>\n<two words>\n<$(echo literal)>\ndiagnostic"
    );

    // cmd.Output: stdout captured separately, exit code from the exec'd shell.
    let out = std::process::Command::new(&sbx)
        .env_clear()
        .env("PATH", &dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(9));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "alternate");
}
