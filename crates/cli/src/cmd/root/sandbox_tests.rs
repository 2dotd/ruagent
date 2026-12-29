//! Port of `cmd/root/sandbox_test.go` and `cmd/root/sandbox_data_dir_test.go`.
//!
//! Go builds ad-hoc cobra commands declaring only the flags under test; here
//! every case parses the real `run` command, which visits the same changed
//! flags. The shared `sbx` stub helpers (Go `mock_script_test.go`) live here
//! too.

use std::path::{Path, PathBuf};

use clap::ArgMatches;
use pretty_assertions::assert_eq;
use ruagent_core::Context;

use super::*;
use crate::cmd::root::build_command;
use crate::test_support::EnvGuard;

/// Parses `ruagent run <args>` and returns the `run` matches.
pub(in crate::cmd::root) fn run_matches(
    args: &[&str],
) -> std::result::Result<ArgMatches, clap::Error> {
    let m = build_command().try_get_matches_from(["ruagent", "run"].iter().chain(args))?;
    Ok(m.subcommand_matches("run").unwrap().clone())
}

pub(in crate::cmd::root) fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Go `writeMockCLI`: an executable POSIX launcher that sources
/// `<path>.script`, so stubs work with `PATH` pointing only at their dir.
#[cfg(unix)]
pub(in crate::cmd::root) fn write_mock_cli(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path.with_extension("script"), script).unwrap();
    std::fs::write(path, "#!/bin/sh\n. \"$0.script\"\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Canonical temp dir (macOS /var -> /private/var).
pub(in crate::cmd::root) fn canonical_tempdir() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let p = ruagent_sandbox::canonical_path(d.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    (d, p)
}

fn count(got: &[String], needle: &str) -> usize {
    got.iter().filter(|a| *a == needle).count()
}

fn index(got: &[String], needle: &str) -> usize {
    got.iter()
        .position(|a| a == needle)
        .unwrap_or_else(|| panic!("{needle} not in {got:?}"))
}

#[test]
fn run_rejects_removed_sbx_flag() {
    let err = run_matches(&["--sandbox", "--sbx=false"])
        .unwrap_err()
        .to_string();
    assert!(err.contains("--sbx"), "{err}");
}

#[test]
fn docker_agent_args_keep_log_file_on_host() {
    let dir = tempfile::tempdir().unwrap();
    let host_log = dir.path().join("host.log").to_string_lossy().into_owned();
    let m = run_matches(&["--sandbox", "--debug", "--log-file", &host_log]).unwrap();
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["default"]),
        "",
        None,
        &[],
    );
    assert!(got.contains(&"--debug=true".to_string()), "{got:?}");
    assert!(!got.contains(&"--log-file".to_string()), "{got:?}");
    assert!(!got.contains(&host_log), "{got:?}");
}

/// Regression: the agent file and --config-dir were appended twice, so the
/// agent file became the first message inside the sandbox.
#[test]
fn docker_agent_args_no_duplicate_args() {
    let m = run_matches(&["--sandbox"]).unwrap();
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["./pokemon.yaml"]),
        "/some/config/dir",
        None,
        &[],
    );

    assert_eq!(count(&got, "./pokemon.yaml"), 1, "{got:?}");
    assert_eq!(count(&got, "--config-dir"), 1, "{got:?}");

    // Host-only flags precede the separator; messages cannot become flags.
    let agent_idx = index(&got, "./pokemon.yaml");
    assert!(index(&got, "--config-dir") < agent_idx);
    assert!(index(&got, "--") < agent_idx);

    // The guest must not start another sandbox.
    assert!(!got.contains(&"--sandbox".to_string()));
    assert!(got.contains(&"--sandbox=false".to_string()));

    // --yolo by default so tool calls run unattended in the sandbox.
    assert!(got.contains(&"--yolo".to_string()));
}

#[test]
fn docker_agent_args_preserves_user_yolo() {
    let m = run_matches(&["--sandbox", "--yolo"]).unwrap();
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["./agent.yaml"]),
        "/cfg",
        None,
        &[],
    );
    let yolo = got.iter().filter(|a| a.starts_with("--yolo")).count();
    assert_eq!(yolo, 1, "--yolo should not be duplicated, got: {got:?}");
    assert!(got.contains(&"--yolo=true".to_string()));
}

#[test]
fn docker_agent_args_preserves_user_safety_without_injecting_yolo() {
    let m = run_matches(&["--sandbox", "--safety", "strict"]).unwrap();
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["./agent.yaml"]),
        "/cfg",
        None,
        &[],
    );
    assert!(got.contains(&"--safety".to_string()));
    assert!(got.contains(&"strict".to_string()));
    assert!(
        !got.contains(&"--yolo".to_string()),
        "the sandbox default must not add --yolo when the user explicitly selected a safety mode"
    );
}

#[test]
fn docker_agent_args_preserves_explicit_false_bool() {
    let m = run_matches(&["--sandbox", "--lean=false"]).unwrap();
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["./agent.yaml"]),
        "/cfg",
        None,
        &[],
    );
    assert!(got.contains(&"--lean=false".to_string()), "{got:?}");
    assert!(!got.contains(&"--lean".to_string()));
}

#[test]
fn gateway_host_port_cases() {
    for (name, raw, want) in [
        ("empty", "", ""),
        ("bare host", "example.com", "example.com"),
        ("bare authority", "example.com:443", "example.com:443"),
        ("https URL", "https://example.com/proxy", "example.com"),
        (
            "https URL with port",
            "https://example.com:8443/proxy",
            "example.com:8443",
        ),
        (
            "production gateway",
            "https://ai-backend-service.docker.com/proxy",
            "ai-backend-service.docker.com",
        ),
        (
            "staging gateway with path",
            "https://ai-backend-service-stage.docker.com/proxy",
            "ai-backend-service-stage.docker.com",
        ),
        (
            "bare authority with path",
            "example.com:443/proxy",
            "example.com:443",
        ),
        (
            "bare authority with query",
            "example.com:443?foo=bar",
            "example.com:443",
        ),
        (
            "protocol-relative authority",
            "//example.com/proxy",
            "example.com",
        ),
        (
            "https URL with userinfo",
            "https://user:pw@example.com/proxy",
            "example.com",
        ),
        (
            "https URL with fragment",
            "https://example.com/proxy#frag",
            "example.com",
        ),
        ("IPv6 host", "https://[::1]:8443/proxy", "[::1]:8443"),
        ("scheme without host", "https:///proxy", ""),
        ("only fragment", "#fragment", ""),
        ("only path", "/path", ""),
        ("opaque scheme", "mailto:foo@example.com", ""),
    ] {
        assert_eq!(gateway_host_port(raw), want, "{name}");
    }
}

#[test]
fn display_gateway_url_cases() {
    for (name, raw, want) in [
        ("empty", "", ""),
        (
            "no userinfo",
            "https://example.com/proxy",
            "https://example.com/proxy",
        ),
        (
            "bare authority unchanged",
            "example.com:443",
            "example.com:443",
        ),
        (
            "username only is masked",
            "https://user@example.com/proxy",
            "https://***@example.com/proxy",
        ),
        (
            "username and password are masked",
            "https://user:supersecret@example.com:443/proxy?token=abc",
            "https://***@example.com:443/proxy?token=abc",
        ),
    ] {
        let got = display_gateway_url(raw);
        assert_eq!(got, want, "{name}");
        assert!(
            !got.contains("supersecret"),
            "displayGatewayURL must not preserve a password"
        );
    }
}

fn printed(f: impl FnOnce(&mut dyn std::io::Write)) -> String {
    let mut buf = Vec::new();
    f(&mut buf);
    String::from_utf8(buf).unwrap()
}

#[test]
fn print_models_gateway_cases() {
    for (name, gateway, want) in [
        ("no gateway", "", "Models gateway: none configured\n"),
        (
            "URL gateway shows allow-listed host",
            "https://ai-backend-service-stage.docker.com/proxy",
            "Models gateway: https://ai-backend-service-stage.docker.com/proxy (allowlisting ai-backend-service-stage.docker.com in the sandbox proxy)\n",
        ),
        (
            "bare authority is its own host",
            "ai-backend-service.docker.com:443",
            "Models gateway: ai-backend-service.docker.com:443\n",
        ),
        (
            "URL with credentials is rendered without them",
            "https://user:supersecret@gw.example.com/proxy",
            "Models gateway: https://***@gw.example.com/proxy (allowlisting gw.example.com in the sandbox proxy)\n",
        ),
    ] {
        let got = printed(|w| print_models_gateway(w, gateway));
        assert_eq!(got, want, "{name}");
        assert!(!got.contains("supersecret"), "printed gateway must never include credentials");
    }
}

#[test]
fn print_models_dev_allowance_line() {
    assert_eq!(
        printed(print_models_dev_allowance),
        "Models catalog: allowlisting models.dev in the sandbox proxy\n"
    );
}

#[test]
fn print_tool_install_allowance_cases() {
    let none = printed(|w| print_tool_install_allowance(w, None));
    assert_eq!(none, "", "nil result is silent");

    let no_install = kit::BuildResult::default();
    assert_eq!(
        printed(|w| print_tool_install_allowance(w, Some(&no_install))),
        "",
        "no auto-install is silent"
    );

    let hosts = kit::BuildResult {
        needs_tool_install: true,
        tool_install_hosts: strings(&["api.github.com", "proxy.golang.org", "sum.golang.org"]),
        ..Default::default()
    };
    assert_eq!(
        printed(|w| print_tool_install_allowance(w, Some(&hosts))),
        "Tool install: agent has at least one MCP/LSP toolset, allowlisting 3 package host(s) in the sandbox proxy:\n  - api.github.com\n  - proxy.golang.org\n  - sum.golang.org\n",
        "lists every host on its own line"
    );

    let with_errs = kit::BuildResult {
        needs_tool_install: true,
        tool_install_hosts: strings(&["api.github.com"]),
        tool_install_hosts_resolution_err: vec![kit::ToolHostError {
            command: "gopls".into(),
            version: "golang/tools@v0.21.0".into(),
            err: "boom".into(),
        }],
        ..Default::default()
    };
    assert_eq!(
        printed(|w| print_tool_install_allowance(w, Some(&with_errs))),
        "Tool install: agent has at least one MCP/LSP toolset, allowlisting 1 package host(s) in the sandbox proxy:\n  - api.github.com\n  ! resolving install hosts for \"gopls\"@\"golang/tools@v0.21.0\": boom (using fallback host set)\n  hint: persist a missing host with `docker agent sandbox allow <host>`\n",
        "resolution errors are surfaced after the host list"
    );
}

const PLAIN_AGENT: &str =
    "agents:\n  root:\n    model: openai/gpt-4o\n    description: t\n    instruction: t\n";

#[tokio::test]
async fn resolve_sandbox_default_cases() {
    // The alias lookup reads the user config; point it at a temp root.
    let _lock = crate::test_lock::lock().await;
    let _dirs = crate::test_support::DirsGuard::new();
    let dir = tempfile::tempdir().unwrap();
    let sbx_path = dir.path().join("runtime-sandbox.yaml");
    std::fs::write(
        &sbx_path,
        format!("runtime:\n  sandbox: true\n{PLAIN_AGENT}"),
    )
    .unwrap();
    let plain_path = dir.path().join("plain.yaml");
    std::fs::write(&plain_path, PLAIN_AGENT).unwrap();
    let missing = dir.path().join("missing.yaml");
    let p = |p: &PathBuf| p.to_string_lossy().into_owned();

    let ctx = Context::background();
    for (name, agent_ref, current, want, want_cfg) in [
        ("empty ref, flag false", String::new(), false, false, false),
        (
            "empty ref, flag already true",
            String::new(),
            true,
            true,
            false,
        ),
        (
            "runtime.sandbox: true picked up",
            p(&sbx_path),
            false,
            true,
            true,
        ),
        (
            "plain agent stays false",
            p(&plain_path),
            false,
            false,
            true,
        ),
        (
            "current=true short-circuits the decision",
            p(&plain_path),
            true,
            true,
            true,
        ),
        (
            "unresolvable ref stays false",
            p(&missing),
            false,
            false,
            false,
        ),
    ] {
        let (got, cfg) = resolve_sandbox_default(&ctx, &agent_ref, current, &[]).await;
        assert_eq!(got, want, "{name}");
        assert_eq!(cfg.is_some(), want_cfg, "{name}");
    }
}

#[tokio::test]
async fn peek_agent_sandbox() {
    let ctx = Context::background();
    for (name, yaml, want) in [
        (
            "runtime sandbox true",
            format!("runtime:\n  sandbox: true\n{PLAIN_AGENT}"),
            true,
        ),
        (
            "runtime sandbox false",
            format!("runtime:\n  sandbox: false\n{PLAIN_AGENT}"),
            false,
        ),
        ("runtime block absent", PLAIN_AGENT.to_string(), false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.yaml");
        std::fs::write(&path, yaml).unwrap();
        let cfg = load_agent_config(&ctx, &path.to_string_lossy(), &[]).await;
        let got = cfg
            .as_ref()
            .and_then(|c| c.runtime.as_ref())
            .is_some_and(|r| r.sandbox);
        assert_eq!(got, want, "{name}");
    }

    // "empty ref"
    assert!(load_agent_config(&ctx, "", &[]).await.is_none());
    // "unresolvable ref"
    assert!(load_agent_config(&ctx, "/nonexistent/agent.yaml", &[])
        .await
        .is_none());
}

async fn load_yaml(body: &str) -> latest::Config {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(&path, body).unwrap();
    load_agent_config(&Context::background(), &path.to_string_lossy(), &[])
        .await
        .expect("config loads")
}

#[tokio::test]
async fn agent_network_allowlist_lists_hosts() {
    let cfg = load_yaml(&format!(
        "runtime:\n  network_allowlist:\n    - api.example.com\n    - registry.npmjs.org:443\n{PLAIN_AGENT}"
    ))
    .await;
    assert_eq!(
        agent_network_allowlist(Some(&cfg)),
        strings(&["api.example.com", "registry.npmjs.org:443"])
    );
}

/// Two hosts typed as one comma-separated string must not feed a single
/// bogus rule into the proxy policy.
#[tokio::test]
async fn agent_network_allowlist_filters_malformed() {
    let cfg = load_yaml(&format!(
        "runtime:\n  network_allowlist:\n    - api.example.com\n    - \"bad.example.com, also.bad.com\"\n    - \"has space.example.com\"\n    - registry.npmjs.org:443\n{PLAIN_AGENT}"
    ))
    .await;
    assert_eq!(
        agent_network_allowlist(Some(&cfg)),
        strings(&["api.example.com", "registry.npmjs.org:443"])
    );
}

#[test]
fn agent_network_allowlist_nil_cfg() {
    assert!(agent_network_allowlist(None).is_empty());
}

#[test]
fn print_agent_network_allowlist_cases() {
    for (name, hosts, want) in [
        ("empty", vec![], ""),
        (
            "single host",
            strings(&["api.example.com"]),
            "Agent network allowlist: allowlisting 1 host(s) declared in runtime.network_allowlist:\n  - api.example.com\n",
        ),
        (
            "multiple",
            strings(&["a.example.com", "b.example.com"]),
            "Agent network allowlist: allowlisting 2 host(s) declared in runtime.network_allowlist:\n  - a.example.com\n  - b.example.com\n",
        ),
    ] {
        assert_eq!(printed(|w| print_agent_network_allowlist(w, &hosts)), want, "{name}");
    }
}

// ---- sandbox_data_dir_test.go ----

#[test]
fn sandbox_state_dirs_data_dir_environment() {
    let _lock = crate::test_support::lock();
    let (_wd_guard, wd) = canonical_tempdir();
    let (_outside_guard, outside) = canonical_tempdir();
    let _home = EnvGuard::set("HOME", &wd);
    let _profile = EnvGuard::set("USERPROFILE", &wd);
    let join = |a: &str, b: &str| Path::new(a).join(b).to_string_lossy().into_owned();

    struct Row {
        name: &'static str,
        env: String,
        args: Vec<String>,
        want: Vec<String>,
        want_err: &'static str,
    }
    let row = |name, env: String, args: Vec<String>, want: Vec<String>, want_err| Row {
        name,
        env,
        args,
        want,
        want_err,
    };
    let rows = [
        row("unset", String::new(), vec![], vec![], ""),
        row(
            "inside workspace",
            join(&wd, "state"),
            vec![],
            vec!["--data-dir".into(), join(&wd, "state")],
            "",
        ),
        row(
            "workspace root",
            wd.clone(),
            vec![],
            vec!["--data-dir".into(), wd.clone()],
            "",
        ),
        row(
            "outside workspace",
            outside.clone(),
            vec![],
            vec![],
            "inside the sandbox's writable workspace",
        ),
        row(
            "flag overrides outside environment",
            outside.clone(),
            vec!["--data-dir".into(), join(&wd, "flag-state")],
            vec!["--data-dir".into(), join(&wd, "flag-state")],
            "",
        ),
        row(
            "outside flag overrides inside environment",
            wd.clone(),
            vec!["--data-dir".into(), outside.clone()],
            vec![],
            "inside the sandbox's writable workspace",
        ),
        row(
            "empty flag still rejected",
            wd.clone(),
            vec!["--data-dir=".into()],
            vec![],
            "must not be empty",
        ),
        row(
            "blank environment rejected",
            " ".into(),
            vec![],
            vec![],
            "must not be empty",
        ),
        row(
            "quoted tilde environment",
            "~/state$literal".into(),
            vec![],
            vec!["--data-dir".into(), join(&wd, "state$literal")],
            "",
        ),
    ];
    for tt in rows {
        // Go t.Setenv(envDataDir, "") sets it empty; unset is equivalent here.
        let _env = EnvGuard::set(super::super::ENV_DATA_DIR, &tt.env);
        let args: Vec<&str> = tt.args.iter().map(String::as_str).collect();
        let m = run_matches(&args).unwrap();
        let flags = RunFlagSet::new(Some(&m));
        let got = sandbox_state_dirs(&flags, &wd);
        if !tt.want_err.is_empty() {
            let err = got.unwrap_err().to_string();
            assert!(err.contains(tt.want_err), "{}: {err}", tt.name);
            continue;
        }
        let got = got.unwrap_or_else(|e| panic!("{}: {e}", tt.name));
        assert_eq!(got, tt.want, "{}", tt.name);
        let guest = docker_agent_args(&flags, &strings(&["default"]), "", None, &got);
        if tt.want.is_empty() {
            assert!(!guest.contains(&"--data-dir".to_string()), "{}", tt.name);
        } else {
            assert!(guest.contains(&tt.want[1]), "{}", tt.name);
        }
    }

    // "escaping symlink rejected"
    #[cfg(unix)]
    {
        let escape = join(&wd, "escape");
        std::os::unix::fs::symlink(&outside, &escape).unwrap();
        let _env = EnvGuard::set(super::super::ENV_DATA_DIR, &join(&escape, "state"));
        let m = run_matches(&[]).unwrap();
        let err = sandbox_state_dirs(&RunFlagSet::new(Some(&m)), &wd)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("inside the sandbox's writable workspace"),
            "{err}"
        );
    }
}

/// Go `TestSandboxStateDirs_ImplicitRun`: a bare `ruagent` in a directory
/// whose project config declares `runtime.sandbox` dispatches to the sandbox
/// and validates the data dir before `sbx exec`.
#[cfg(unix)]
#[test]
fn sandbox_state_dirs_implicit_run() {
    use super::super::flags::CAGENT_ENV_MODELS_GATEWAY;
    use super::super::{CAGENT_ENV_CONFIG_DIR, ENV_CONFIG_DIR, ENV_DATA_DIR};

    let _lock = crate::test_support::lock();
    let _cwd = crate::test_support::CwdGuard::new();
    let (_wd_guard, wd) = canonical_tempdir();
    std::env::set_current_dir(&wd).unwrap();
    let home = tempfile::tempdir().unwrap();
    let _home = EnvGuard::set("HOME", &home.path().to_string_lossy());
    let _profile = EnvGuard::set("USERPROFILE", &home.path().to_string_lossy());
    let _vm = EnvGuard::set("SANDBOX_VM_ID", "");
    let _gw = EnvGuard::set(ENV_MODELS_GATEWAY, "");
    let _cgw = EnvGuard::set(CAGENT_ENV_MODELS_GATEWAY, "");
    let _banner = EnvGuard::set("DOCKER_AGENT_HIDE_TELEMETRY_BANNER", "1");
    let config_dir = tempfile::tempdir().unwrap();
    let _cfg = EnvGuard::set(ENV_CONFIG_DIR, &config_dir.path().to_string_lossy());
    let _ccfg = EnvGuard::set(CAGENT_ENV_CONFIG_DIR, "");
    std::fs::write(config_dir.path().join("config.yaml"), "settings: {}\n").unwrap();
    std::fs::write(
        Path::new(&wd).join("docker-agent.yaml"),
        "runtime:\n  sandbox: true\nagents:\n  root:\n    model: openai/gpt-4o\n    description: test\n",
    )
    .unwrap();

    let fake_dir = tempfile::tempdir().unwrap();
    let calls = fake_dir.path().join("calls");
    write_mock_cli(
        &fake_dir.path().join("sbx"),
        &format!(
            r#"printf '%s\n' "$*" >> '{}'
case "$1" in
  "version") ;;
  "ls") printf '{{"sandboxes":[]}}\n' ;;
  "create"|"policy"|"exec") ;;
  *) exit 99 ;;
esac
"#,
            calls.display()
        ),
    );
    let _path = EnvGuard::set("PATH", &fake_dir.path().to_string_lossy());
    let other = tempfile::tempdir().unwrap();

    for (name, env, args, want_err) in [
        (
            "environment forwarded",
            Path::new(&wd).join("state"),
            vec![],
            "",
        ),
        (
            "outside environment rejected",
            other.path().to_path_buf(),
            vec![],
            "inside the sandbox's writable workspace",
        ),
        (
            "empty flag rejected",
            Path::new(&wd).join("state"),
            vec!["--data-dir="],
            "must not be empty",
        ),
    ] {
        let env = env.to_string_lossy().into_owned();
        let _env = EnvGuard::set(ENV_DATA_DIR, &env);
        std::fs::write(&calls, "").unwrap();
        let (mut i, mut o, mut e) = (std::io::empty(), Vec::new(), Vec::new());
        let mut io = super::super::Io {
            stdin: &mut i,
            stdout: &mut o,
            stderr: &mut e,
        };
        let res = super::super::execute(args, &mut io);
        ruagent_support::paths::set_data_dir("");
        ruagent_support::paths::set_config_dir("");
        let data = std::fs::read_to_string(&calls).unwrap();
        if !want_err.is_empty() {
            let err = res
                .map(|_| format!("ok; calls={data}; stdout={}", String::from_utf8_lossy(&o)))
                .unwrap_or_else(|e| e.to_string());
            assert!(err.contains(want_err), "{name}: {err}");
            assert!(!data.contains("\nexec "), "{name}: {data}");
            continue;
        }
        res.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(data.contains("\nexec "), "{name}: {data}");
        assert!(
            data.contains(&format!("--data-dir {env}")),
            "{name}: {data}"
        );
    }
}
