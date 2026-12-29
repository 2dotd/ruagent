//! Port of the local-sandbox tests in `cmd/root/sandbox_cloud_test.go`. The
//! `--cloud` tests (`TestCloudAgentArgs`, `TestCloudAliasSafety`,
//! `TestCloudLifecycle`, `TestCloudAliasSafetyAndFlagValues`,
//! `TestCloudRejectsInvalidUserConfigBeforeProvisioning`,
//! `TestCloudBuiltinsRequireExplicitModel`) wait for `runInCloudSandbox`.

use std::path::Path;
use std::time::Duration;

use pretty_assertions::assert_eq;
use ruagent_configload::config::{RunConfig, RuntimeConfig as LoaderRuntimeConfig};
use ruagent_core::Context;
use ruagent_sandbox::Options;

use super::super::sandbox::tests::{canonical_tempdir, run_matches, strings};
use super::super::sandbox::{
    docker_agent_args, run_in_sandbox, sandbox_command_error, sandbox_state_dirs, ExecFailure,
    RunFlagSet,
};
use super::*;
use crate::error::CliError;
use crate::test_support::{DirsGuard, EnvGuard};
use crate::userconfig::Alias;

#[test]
fn sandbox_option_validation() {
    // Go TTL: -1; a Rust Duration cannot be negative, zero takes the branch.
    for (flags, enabled, opts, want) in [
        (
            vec!["--kit", "docker/kit"],
            false,
            Options::default(),
            "requires --sandbox",
        ),
        (
            vec!["--sandbox-ttl", "1h"],
            true,
            Options::default(),
            "requires --cloud",
        ),
        (
            vec![],
            true,
            Options {
                cloud: true,
                ttl: Duration::ZERO,
                ..Default::default()
            },
            "must be greater",
        ),
        (
            vec![],
            true,
            Options {
                cloud: true,
                ttl: Duration::from_secs(25 * 3600),
                ..Default::default()
            },
            "at most 24h",
        ),
        (
            vec![],
            true,
            Options {
                kit_args: strings(&["foo=bar"]),
                ..Default::default()
            },
            "requires --sandbox-kit or --kit",
        ),
    ] {
        let m = run_matches(&flags).unwrap();
        let err = validate_sandbox_options(&RunFlagSet::new(Some(&m)), enabled, &opts)
            .unwrap_err()
            .to_string();
        assert!(err.contains(want), "{flags:?}: {err}");
    }
}

#[test]
fn sandbox_outer_flags_are_not_forwarded() {
    let m = run_matches(&[
        "--sandbox",
        "--cloud",
        "--sandbox-kit",
        "./workload",
        "--kit",
        "./mixin",
        "--kit-arg",
        "list=a,b",
        "--sandbox-ttl",
        "2h",
    ])
    .unwrap();
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["default"]),
        "",
        None,
        &[],
    );
    assert_eq!(
        got,
        strings(&["--yolo", "--sandbox=false", "--", "default"])
    );
}

/// Adapted: Go parses `stringSlice` flags as CSV, so a quoted item keeps its
/// comma; clap's `value_delimiter` splits naively. The guest is docker-agent
/// itself, so items are still CSV-encoded for it; the `stringArray` half
/// round-trips through the Rust parser unchanged.
#[test]
fn sandbox_slice_flag_round_trip() {
    assert_eq!(
        super::super::sandbox::csv_field("/tmp/a,b.env"),
        "\"/tmp/a,b.env\""
    );
    let m = run_matches(&[
        "--env-from-file",
        "/tmp/a.env",
        "--flavor",
        "a,b",
        "--flavor",
        "c",
    ])
    .unwrap();
    let argv = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["default"]),
        "",
        None,
        &[],
    );
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let inner = run_matches(&argv).unwrap();
    let flags = RunFlagSet::new(Some(&inner));
    assert_eq!(flags.get_strings("env-from-file"), strings(&["/tmp/a.env"]));
    assert_eq!(flags.get_strings("flavor"), strings(&["a,b", "c"]));
}

#[test]
fn sandbox_alias_safety_does_not_override_resumed_session() {
    let m = run_matches(&["--session", "existing", "--yolo=false"]).unwrap();
    let alias = Alias {
        safety: ruagent_config::latest::SafetyMode::new("autonomous"),
        ..Default::default()
    };
    let got = docker_agent_args(
        &RunFlagSet::new(Some(&m)),
        &strings(&["default"]),
        "",
        Some(&alias),
        &[],
    );
    assert!(!got.contains(&"--safety".to_string()), "{got:?}");
    assert!(!got.contains(&"--yolo".to_string()), "{got:?}");
    assert!(got.contains(&"--yolo=false".to_string()), "{got:?}");
}

#[test]
fn sandbox_rejects_empty_launch_sources() {
    for flag in ["sandbox-kit", "template", "kit"] {
        let arg = format!("--{flag}=");
        let m = run_matches(&[&arg]).unwrap();
        let mut opts = Options::default();
        if flag == "kit" {
            opts.kits = vec![String::new()];
        }
        let err = validate_sandbox_options(&RunFlagSet::new(Some(&m)), true, &opts)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&format!("--{flag} must not be empty")),
            "{flag}: {err}"
        );
    }
}

#[test]
fn sandbox_state_dir_overrides() {
    let _lock = crate::test_support::lock();
    let (_wd_guard, wd) = canonical_tempdir();
    let state = Path::new(&wd).join("state").to_string_lossy().into_owned();
    let cache = Path::new(&wd).join("cache").to_string_lossy().into_owned();
    let m = run_matches(&[
        "--data-dir",
        &state,
        "--cache-dir",
        &cache,
        "--session",
        "-1",
    ])
    .unwrap();
    let flags = RunFlagSet::new(Some(&m));
    let extra = sandbox_state_dirs(&flags, &wd).unwrap();
    let got = docker_agent_args(&flags, &strings(&["default"]), "", None, &extra);
    assert!(got.contains(&state), "{got:?}");
    assert!(got.contains(&cache), "{got:?}");
    assert!(got.contains(&"--session".to_string()), "{got:?}");

    // Go re-sets --data-dir on the same flag set; re-parse instead.
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().to_string_lossy().into_owned();
    let m = run_matches(&[
        "--data-dir",
        &outside,
        "--cache-dir",
        &cache,
        "--session",
        "-1",
    ])
    .unwrap();
    let err = sandbox_state_dirs(&RunFlagSet::new(Some(&m)), &wd)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("inside the sandbox's writable workspace"),
        "{err}"
    );
}

#[test]
fn sandbox_command_cancellation_status() {
    let ctx = Context::background();
    ctx.cancel.cancel();
    match sandbox_command_error(&ctx, ExecFailure::Failed("killed".into())) {
        CliError::Status(s) => assert_eq!(s.code, 130),
        other => panic!("want StatusError, got {other:?}"),
    }
}

fn loader_config(working_dir: &str, gateway: &str) -> LoaderRuntimeConfig {
    LoaderRuntimeConfig::from(RunConfig {
        working_dir: working_dir.into(),
        models_gateway: gateway.into(),
        ..Default::default()
    })
}

/// Single-quotes `s` for the POSIX shell stubs.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(unix)]
#[tokio::test]
async fn sandbox_resolved_selection_survives_alias_change() {
    use super::super::sandbox::tests::write_mock_cli;

    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    let config_dir = ruagent_support::paths::get_config_dir();
    std::fs::create_dir_all(&config_dir).unwrap();
    let _vm = EnvGuard::set("SANDBOX_VM_ID", "");
    let (workspace, first, second) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let first_path = first.path().join("agent.yaml");
    let second_path = second.path().join("agent.yaml");
    let body = |key: &str, host: &str| {
        format!(
            "providers:\n  custom:\n    provider: typesafe\n    token_key: {key}\nmodels:\n  root:\n    provider: custom\n    model: test\nruntime:\n  network_allowlist: [{host}]\nagents:\n  root:\n    model: root\n"
        )
    };
    std::fs::write(&first_path, body("SNAPSHOT_FIRST_KEY", "first.example.com")).unwrap();
    std::fs::write(
        &second_path,
        body("SNAPSHOT_SECOND_KEY", "second.example.com"),
    )
    .unwrap();
    let _k1 = EnvGuard::set("SNAPSHOT_FIRST_KEY", "first-value");
    let _k2 = EnvGuard::set("SNAPSHOT_SECOND_KEY", "second-value");
    let config_path = config_dir.join("config.yaml");
    std::fs::write(
        &config_path,
        format!(
            "aliases:\n  selected:\n    path: {}\n    safety: strict\n",
            first_path.display()
        ),
    )
    .unwrap();

    let fake_dir = tempfile::tempdir().unwrap();
    let calls = fake_dir.path().join("calls");
    let new_config = format!(
        "aliases:\n  selected:\n    path: {}\n    safety: autonomous\n",
        second_path.display()
    );
    // `ls` rewrites the alias mid-run: the frozen selection must win.
    let script = format!(
        r#"printf '%s\n' "$*" >> {calls}
case "$1" in
  "version") ;;
  "ls")
    printf '%s' {new_config} > {config_path}
    printf '{{"sandboxes":[]}}\n' ;;
  "create"|"policy"|"exec") ;;
  *) exit 99 ;;
esac
"#,
        calls = sh_quote(&calls.to_string_lossy()),
        new_config = sh_quote(&new_config),
        config_path = sh_quote(&config_path.to_string_lossy()),
    );
    write_mock_cli(&fake_dir.path().join("sbx"), &script);
    let _path = EnvGuard::set("PATH", &fake_dir.path().to_string_lossy());

    let m = run_matches(&[]).unwrap();
    let rc = loader_config(&workspace.path().to_string_lossy(), "");
    run_in_sandbox(
        &Context::background(),
        &RunFlagSet::new(Some(&m)),
        &mut std::io::sink(),
        &strings(&["selected"]),
        &rc,
        true,
        &Options::default(),
    )
    .await
    .unwrap();

    let data = std::fs::read_to_string(&calls).unwrap();
    let canonical = ruagent_sandbox::canonical_file_path(&first_path).unwrap();
    assert!(data.contains(&*canonical.to_string_lossy()), "{data}");
    assert!(data.contains("--safety strict"), "{data}");
    assert!(data.contains("SNAPSHOT_FIRST_KEY"), "{data}");
    assert!(!data.contains("SNAPSHOT_SECOND_KEY"), "{data}");
    assert!(data.contains("first.example.com"), "{data}");
    assert!(!data.contains("second.example.com"), "{data}");
    assert!(!data.contains(&*second_path.to_string_lossy()), "{data}");
}

const GATEWAY: &str = "https://ai-backend-service-stage.docker.com/proxy";
const GATEWAY_HOST: &str = "ai-backend-service-stage.docker.com";
const TMPL: &str = "docker/docker-agent-sbx-templates:latest";

fn path_with(dir: &Path) -> String {
    format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

async fn run_once(
    flags: &RunFlagSet<'_>,
    args: &[String],
    rc: &LoaderRuntimeConfig,
    opts: &Options,
) -> crate::error::Result<()> {
    run_in_sandbox(
        &Context::background(),
        flags,
        &mut std::io::sink(),
        args,
        rc,
        false,
        opts,
    )
    .await
}

fn count_create(calls: &str) -> usize {
    calls.lines().filter(|l| l.starts_with("create ")).count()
}

#[cfg(unix)]
#[tokio::test]
async fn run_in_sandbox_gateway_login_kit_format_and_defaults() {
    use super::super::sandbox::tests::write_mock_cli;
    use super::super::sandbox::KIT_DIR_ENV;

    struct Row {
        name: &'static str,
        sbx_version: &'static str,
        help_body: &'static str,
        opts: Options,
        want_v3: bool,
        want_auto_kit: bool,
        want_policy_allow: bool,
        want_template_in_cmd: bool,
    }
    let tmpl = || Options {
        template: TMPL.into(),
        ..Default::default()
    };
    let unknown_help =
        "printf 'error: sbx: unknown help topic: create docker-agent\\n' >&2; exit 1";
    let rows = [
        Row {
            name: "sbx v0.56 dev build default workload uses v3 login kit and preserves auto-kit, template, and network policy",
            sbx_version: "sbx version v0.56.0-3201-g1dc0d70747 1dc0d70747 (build 49453180645.1)",
            help_body: unknown_help,
            opts: tmpl(),
            want_v3: true,
            want_auto_kit: true,
            want_policy_allow: true,
            want_template_in_cmd: true,
        },
        Row {
            name: "sbx v0.56.0 tagged release uses v3 login kit without calling help",
            sbx_version: "sbx version v0.56.0 abcdef",
            help_body: "exit 99",
            opts: tmpl(),
            want_v3: true,
            want_auto_kit: true,
            want_policy_allow: true,
            want_template_in_cmd: true,
        },
        Row {
            name: "sbx nightly v0.50.0-1408-g86a77a6efc with extracted v3 default uses v3 login kit",
            sbx_version: "sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc",
            help_body: unknown_help,
            opts: tmpl(),
            want_v3: true,
            want_auto_kit: true,
            want_policy_allow: true,
            want_template_in_cmd: true,
        },
        Row {
            name: "sbx unstamped dev build with embedded v2 help uses v2 login kit",
            sbx_version: "sbx version v0.0.0+unknown",
            help_body: "printf 'Usage:\\n  sbx create docker-agent [PATH...] [flags]\\n'",
            opts: tmpl(),
            want_v3: false,
            want_auto_kit: true,
            want_policy_allow: true,
            want_template_in_cmd: true,
        },
        Row {
            name: "sbx v0.50.1 default workload uses v2 login kit and preserves auto-kit, template, and network policy",
            sbx_version: "sbx version v0.50.1 abcdef",
            help_body: "exit 99",
            opts: tmpl(),
            want_v3: false,
            want_auto_kit: true,
            want_policy_allow: true,
            want_template_in_cmd: true,
        },
        Row {
            name: "explicit --sandbox-kit uses v3 login kit and skips host auto-kit and policy allow",
            sbx_version: "sbx version v0.56.0-3201-g1dc0d70747",
            help_body: "exit 99",
            opts: Options {
                workload: "docker/custom-workload:v3".into(),
                ..Default::default()
            },
            want_v3: true,
            want_auto_kit: false,
            want_policy_allow: false,
            want_template_in_cmd: false,
        },
    ];

    let _lock = crate::test_lock::lock().await;
    for tc in rows {
        let _dirs = DirsGuard::new();
        let cache_dir = ruagent_support::paths::get_cache_dir();
        let _vm = EnvGuard::set("SANDBOX_VM_ID", "");
        let _tok = EnvGuard::set("DOCKER_TOKEN", "host-jwt-must-not-be-forwarded");

        let workspace = tempfile::tempdir().unwrap();
        let agent_path = workspace.path().join("agent.yaml");
        std::fs::write(
            &agent_path,
            "runtime:\n  network_allowlist:\n    - custom.example.com\nagents:\n  root:\n    model: openai/gpt-4o\n",
        )
        .unwrap();

        let fake_dir = tempfile::tempdir().unwrap();
        let calls_file = fake_dir.path().join("calls");
        let listing_file = fake_dir.path().join("listing.json");
        std::fs::write(&listing_file, "[]\n").unwrap();
        // Unexpected subcommands (including settings and kit inspect) fail loudly.
        let script = format!(
            r#"printf '%s\n' "$*" >> {calls}
case "$1" in
  "version") printf '%s\n' {version} ;;
  "help") {help} ;;
  "ls") cat {listing} ;;
  "create"|"policy"|"exec") ;;
  *) exit 99 ;;
esac
"#,
            calls = sh_quote(&calls_file.to_string_lossy()),
            version = sh_quote(tc.sbx_version),
            help = tc.help_body,
            listing = sh_quote(&listing_file.to_string_lossy()),
        );
        write_mock_cli(&fake_dir.path().join("sbx"), &script);
        let _path = EnvGuard::set("PATH", &path_with(fake_dir.path()));

        let m = run_matches(&[]).unwrap();
        let flags = RunFlagSet::new(Some(&m));
        let rc = loader_config(&workspace.path().to_string_lossy(), GATEWAY);
        let agent_args = vec![agent_path.to_string_lossy().into_owned()];
        run_once(&flags, &agent_args, &rc, &tc.opts)
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", tc.name));

        let calls = std::fs::read_to_string(&calls_file).unwrap();
        let mut want_kit_dir = cache_dir
            .join("sandbox-login-kit")
            .join(GATEWAY_HOST)
            .to_string_lossy()
            .into_owned();
        let mut want_descriptor = "spec.yaml";
        if tc.want_v3 {
            want_kit_dir.push_str("-v3");
            want_descriptor = "gateway.yaml";
        }
        assert!(
            Path::new(&want_kit_dir).join(want_descriptor).exists(),
            "{}: missing {want_kit_dir}/{want_descriptor}",
            tc.name
        );

        assert!(
            calls.contains(&format!("--kit={want_kit_dir}")),
            "{}: {calls}",
            tc.name
        );
        if tc.want_template_in_cmd {
            assert!(
                calls.contains(&format!("-t {TMPL}")),
                "{}: {calls}",
                tc.name
            );
            assert!(calls.contains(" docker-agent "), "{}: {calls}", tc.name);
        } else {
            assert!(!calls.contains("-t "), "{}: {calls}", tc.name);
            assert!(
                calls.contains(&format!(" {} ", tc.opts.workload)),
                "{}: {calls}",
                tc.name
            );
        }
        assert_eq!(
            calls.contains(&format!("{KIT_DIR_ENV}=")),
            tc.want_auto_kit,
            "{}: {calls}",
            tc.name
        );
        if tc.want_policy_allow {
            for want in [
                "policy allow network --sandbox ",
                "models.dev",
                "custom.example.com",
                GATEWAY_HOST,
            ] {
                assert!(calls.contains(want), "{}: {want} in {calls}", tc.name);
            }
        } else {
            assert!(
                !calls.contains("policy allow network"),
                "{}: {calls}",
                tc.name
            );
        }
        // DOCKER_TOKEN must never be forwarded when the login kit is active.
        assert!(!calls.contains("-e DOCKER_TOKEN"), "{}: {calls}", tc.name);
        assert!(
            !calls.contains("host-jwt-must-not-be-forwarded"),
            "{}: {calls}",
            tc.name
        );

        // Feed the created sandbox back through `ls`; a second run must
        // reuse it without recreating it.
        let create_line = calls
            .lines()
            .find(|l| l.starts_with("create "))
            .unwrap_or_else(|| panic!("{}: no create in {calls}", tc.name));
        let fields: Vec<&str> = create_line.split_whitespace().collect();
        assert!(fields.len() > 4, "{}", tc.name);
        let sandbox_name = fields[2];
        let agent_token = if tc.opts.workload.is_empty() {
            "docker-agent"
        } else {
            tc.opts.workload.as_str()
        };
        let i = fields
            .iter()
            .position(|f| *f == agent_token)
            .unwrap_or_else(|| panic!("{}: no {agent_token} in {create_line}", tc.name));
        let workspaces = &fields[i + 1..];
        assert!(!workspaces.is_empty(), "{}", tc.name);
        let listing = serde_json::json!([{ "name": sandbox_name, "workspaces": workspaces }]);
        std::fs::write(&listing_file, listing.to_string()).unwrap();

        run_once(&flags, &agent_args, &rc, &tc.opts)
            .await
            .unwrap_or_else(|e| panic!("{} (second run): {e}", tc.name));
        let calls = std::fs::read_to_string(&calls_file).unwrap();
        assert_eq!(
            count_create(&calls),
            1,
            "{}: second run must reuse the created sandbox",
            tc.name
        );
    }
}

/// Adapted: Go additionally swaps `os.Stdout`/`os.Stderr` for pipes to
/// assert the sbx create diagnostics reach the real stderr without the
/// token; redirecting the test process's fds is not safe under the Rust
/// harness, so the cobra-writer, argv, kit file and error checks remain.
#[cfg(unix)]
#[tokio::test]
async fn run_in_sandbox_failed_composition_never_runs_exec_or_leaks_token() {
    use super::super::sandbox::tests::write_mock_cli;

    const SECRET: &str = "host-jwt-must-not-be-forwarded-or-leaked";
    let _lock = crate::test_lock::lock().await;
    for (name, sbx_version, kit_subdir, descriptor, create_err) in [
        (
            "sbx v0.56.0 mixed-format create failure fails closed without exec",
            "sbx version v0.56.0 abcdef",
            format!("{GATEWAY_HOST}-v3"),
            "gateway.yaml",
            "error: cannot compose v2 workload with v3 mixin",
        ),
        (
            // sbx v0.50.1 has no general single-format guard (added in
            // v0.51); any create failure must still abort before policy/exec.
            "sbx v0.50.1 create failure fails closed without exec",
            "sbx version v0.50.1 abcdef",
            GATEWAY_HOST.to_string(),
            "spec.yaml",
            "error: sandbox create rejected by backend",
        ),
    ] {
        let _dirs = DirsGuard::new();
        let cache_dir = ruagent_support::paths::get_cache_dir();
        let _vm = EnvGuard::set("SANDBOX_VM_ID", "");
        let _tok = EnvGuard::set("DOCKER_TOKEN", SECRET);

        let workspace = tempfile::tempdir().unwrap();
        let agent_path = workspace.path().join("agent.yaml");
        std::fs::write(&agent_path, "agents:\n  root:\n    model: openai/gpt-4o\n").unwrap();

        let fake_dir = tempfile::tempdir().unwrap();
        let calls_file = fake_dir.path().join("calls");
        let env_token_file = fake_dir.path().join("host-sbx-saw-token");
        let script = format!(
            r#"printf '%s\n' "$*" >> {calls}
if [ -n "${{DOCKER_TOKEN:-}}" ]; then
  printf '%s\n' "$1" >> {token}
fi
case "$1" in
  "version") printf '%s\n' {version} ;;
  "ls") printf '%s\n' '[]' ;;
  "create")
    printf '%s\n' {create_err} >&2
    exit 1
    ;;
  *) exit 99 ;;
esac
"#,
            calls = sh_quote(&calls_file.to_string_lossy()),
            token = sh_quote(&env_token_file.to_string_lossy()),
            version = sh_quote(sbx_version),
            create_err = sh_quote(create_err),
        );
        write_mock_cli(&fake_dir.path().join("sbx"), &script);
        let _path = EnvGuard::set("PATH", &path_with(fake_dir.path()));

        let m = run_matches(&[]).unwrap();
        let rc = loader_config(&workspace.path().to_string_lossy(), GATEWAY);
        let mut cmd_stderr = Vec::new();
        let opts = Options {
            template: TMPL.into(),
            ..Default::default()
        };
        let err = run_in_sandbox(
            &Context::background(),
            &RunFlagSet::new(Some(&m)),
            &mut cmd_stderr,
            &[agent_path.to_string_lossy().into_owned()],
            &rc,
            false,
            &opts,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("sandbox create failed"), "{name}: {err}");

        let calls = std::fs::read_to_string(&calls_file).unwrap();
        let want_kit_dir = cache_dir.join("sandbox-login-kit").join(&kit_subdir);
        assert!(
            calls.contains(&format!("--kit={}", want_kit_dir.display())),
            "{name}: {calls}"
        );
        assert!(calls.contains(" docker-agent "), "{name}: {calls}");
        assert_eq!(count_create(&calls), 1, "{name}: {calls}");
        for not in ["exec ", "policy ", "settings ", "kit "] {
            assert!(!calls.contains(not), "{name}: {not} in {calls}");
        }

        // The trusted host sbx inherits the host env for version/ls/create
        // but never runs exec, so the guest never receives DOCKER_TOKEN.
        let seen_by_host = std::fs::read_to_string(&env_token_file).unwrap();
        assert!(!seen_by_host.contains("exec"), "{name}: {seen_by_host}");

        let kit_spec = std::fs::read_to_string(want_kit_dir.join(descriptor)).unwrap();
        assert!(
            kit_spec.contains("proxyManaged: true"),
            "{name}: {kit_spec}"
        );
        assert!(!kit_spec.contains(SECRET), "{name}");
        assert!(!calls.contains(SECRET), "{name}");
        assert!(!calls.contains("-e DOCKER_TOKEN"), "{name}");
        assert!(
            !String::from_utf8_lossy(&cmd_stderr).contains(SECRET),
            "{name}"
        );
        assert!(!err.contains(SECRET), "{name}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn run_in_sandbox_inconclusive_dev_build_fails_before_create() {
    use super::super::sandbox::tests::write_mock_cli;

    const SECRET: &str = "host-jwt-must-not-be-forwarded-or-leaked";
    let _lock = crate::test_lock::lock().await;
    let _dirs = DirsGuard::new();
    let cache_dir = ruagent_support::paths::get_cache_dir();
    let _vm = EnvGuard::set("SANDBOX_VM_ID", "");
    let _tok = EnvGuard::set("DOCKER_TOKEN", SECRET);

    let workspace = tempfile::tempdir().unwrap();
    let agent_path = workspace.path().join("agent.yaml");
    std::fs::write(&agent_path, "agents:\n  root:\n    model: openai/gpt-4o\n").unwrap();

    let fake_dir = tempfile::tempdir().unwrap();
    let calls_file = fake_dir.path().join("calls");
    let script = format!(
        r#"printf '%s\n' "$*" >> {calls}
case "$1" in
  "version") printf 'sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc\n' ;;
  "help") printf 'Usage:\n  sbx create AGENT [PATH...] [flags]\n\nExamples:\n  sbx create docker-agent .\n' ;;
  *) exit 99 ;;
esac
"#,
        calls = sh_quote(&calls_file.to_string_lossy()),
    );
    write_mock_cli(&fake_dir.path().join("sbx"), &script);
    let _path = EnvGuard::set("PATH", &path_with(fake_dir.path()));

    let m = run_matches(&[]).unwrap();
    let rc = loader_config(&workspace.path().to_string_lossy(), GATEWAY);
    let opts = Options {
        template: TMPL.into(),
        ..Default::default()
    };
    let err = run_in_sandbox(
        &Context::background(),
        &RunFlagSet::new(Some(&m)),
        &mut std::io::sink(),
        &[agent_path.to_string_lossy().into_owned()],
        &rc,
        false,
        &opts,
    )
    .await
    .unwrap_err()
    .to_string();
    for want in [
        "configuring gateway authentication for the sandbox",
        "cannot determine",
        "--sandbox-kit",
    ] {
        assert!(err.contains(want), "{want}: {err}");
    }
    assert!(!err.contains(SECRET));

    let calls = std::fs::read_to_string(&calls_file).unwrap();
    assert_eq!(calls, "version\nhelp create docker-agent\n");
    assert!(
        !cache_dir.join("sandbox-login-kit").exists(),
        "inconclusive detection must not materialize login kit"
    );
}
