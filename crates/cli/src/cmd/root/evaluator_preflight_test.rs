//! Port of `cmd/root/evaluator_preflight_test.go`
//! (`TestRunInSandboxForwardsInheritedEvaluatorCredentials`). Its sibling
//! `TestDoctorDiscoversDropInEvaluatorRequirements` lives in `doctor.rs`.

use pretty_assertions::assert_eq;
use ruagent_configload::config::{RunConfig, RuntimeConfig as LoaderRuntimeConfig};
use ruagent_core::Context;
use ruagent_sandbox::Options;

use super::sandbox::tests::{run_matches, write_mock_cli};
use super::sandbox::{run_in_sandbox, RunFlagSet};
use crate::test_support::{DirsGuard, EnvGuard};

const EVALUATOR_PREFLIGHT_AGENT: &str = "
evaluators:
  risk:
    provider: typesafe
    model: jev-latest
    token_key: EVALUATOR_PREFLIGHT_KEY
    type: boolean
    instructions: Assess risk.
agents:
  root:
    model: openai/gpt-5-mini
";

const EVALUATOR_PREFLIGHT_HOOK: &str = r#"tool_guard:
  - hooks:
      - type: evaluator
        evaluator: risk
        evaluator_policy:
          decisions: {"true": ask}
          min_probability: 0.9
          fallback: ask
"#;

/// Go `writeEvaluatorPreflightFixture`: the evaluator hook is inherited from
/// either user settings or a `hooks.d` drop-in. Returns (workspace, agent
/// path); the guards keep the temp dirs alive.
fn write_evaluator_preflight_fixture(
    hooks_in_settings: bool,
) -> (tempfile::TempDir, std::path::PathBuf) {
    let config_dir = ruagent_support::paths::get_config_dir();
    std::fs::create_dir_all(&config_dir).unwrap();

    let user_config = if hooks_in_settings {
        format!(
            "settings:\n  hooks:\n    {}\n",
            EVALUATOR_PREFLIGHT_HOOK.trim().replace('\n', "\n    ")
        )
    } else {
        let drop_in_dir = config_dir.join("hooks.d");
        std::fs::create_dir_all(&drop_in_dir).unwrap();
        std::fs::write(drop_in_dir.join("risk.yaml"), EVALUATOR_PREFLIGHT_HOOK).unwrap();
        "{}\n".to_string()
    };
    std::fs::write(crate::userconfig::path(), user_config).unwrap();

    let workspace = tempfile::tempdir().unwrap();
    let agent_path = workspace.path().join("agent with spaces.yaml");
    std::fs::write(&agent_path, EVALUATOR_PREFLIGHT_AGENT).unwrap();
    (workspace, agent_path)
}

#[cfg(unix)]
#[tokio::test]
async fn run_in_sandbox_forwards_inherited_evaluator_credentials() {
    const KEY: &str = "EVALUATOR_PREFLIGHT_KEY";
    const SECRET: &str = "test-evaluator-secret";

    let _lock = crate::test_lock::lock().await;
    for (name, hooks_in_settings) in [("settings only", true), ("hooks.d only", false)] {
        let _dirs = DirsGuard::new();
        let (workspace, agent_path) = write_evaluator_preflight_fixture(hooks_in_settings);
        let _vm = EnvGuard::set("SANDBOX_VM_ID", "");

        // Use the config env file so process inheritance cannot mask
        // missing forwarding.
        let _key = EnvGuard::set(KEY, "");
        let config_dir = ruagent_support::paths::get_config_dir();
        std::fs::write(config_dir.join(".env"), format!("{KEY}={SECRET}\n")).unwrap();

        let fake_dir = tempfile::tempdir().unwrap();
        let args_file = fake_dir.path().join("exec.args");
        let env_file = fake_dir.path().join("exec.env");
        let listing = serde_json::json!({
            "sandboxes": [{
                "name": "evaluator-test",
                "workspaces": [
                    workspace.path().to_string_lossy(),
                    format!("{}:ro", config_dir.display()),
                ],
            }],
        });
        let _list = EnvGuard::set("EVALUATOR_TEST_SANDBOX_LIST", &listing.to_string());
        let _args = EnvGuard::set("EVALUATOR_TEST_EXEC_ARGS", &args_file.to_string_lossy());
        let _env = EnvGuard::set("EVALUATOR_TEST_EXEC_ENV", &env_file.to_string_lossy());
        let _path = EnvGuard::set("PATH", &fake_dir.path().to_string_lossy());
        write_mock_cli(
            &fake_dir.path().join("sbx"),
            r#"set -eu
case "$1" in
  "version"|"policy"|"create") ;;
  "ls") printf '%s\n' "$EVALUATOR_TEST_SANDBOX_LIST" ;;
  "exec")
    printf '%s\000' "$@" > "$EVALUATOR_TEST_EXEC_ARGS"
    printf '%s' "${EVALUATOR_PREFLIGHT_KEY-}" > "$EVALUATOR_TEST_EXEC_ENV"
    ;;
  *) printf 'unexpected sbx invocation: %s\n' "$*" >&2; exit 99 ;;
esac
"#,
        );

        let rc = LoaderRuntimeConfig::from(RunConfig {
            working_dir: workspace.path().to_string_lossy().into_owned(),
            ..Default::default()
        });
        assert!(
            rc.global_hooks.is_none(),
            "sandbox dispatch happens before runOrExec loads hooks"
        );
        let m = run_matches(&[]).unwrap();
        run_in_sandbox(
            &Context::background(),
            &RunFlagSet::new(Some(&m)),
            &mut std::io::sink(),
            &mut std::io::sink(),
            &[agent_path.to_string_lossy().into_owned()],
            &rc,
            true,
            &Options::default(),
        )
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            rc.global_hooks.is_none(),
            "preflight must not mutate the caller's runtime config"
        );

        let args_data = std::fs::read_to_string(&args_file).unwrap();
        let argv: Vec<&str> = args_data.trim_end_matches('\0').split('\0').collect();
        let key_index = argv.iter().position(|a| *a == KEY).unwrap_or_else(|| {
            panic!("{name}: evaluator credential must be forwarded by name: {argv:?}")
        });
        assert!(key_index > 0, "{name}");
        assert_eq!(argv[key_index - 1], "-e", "{name}");
        assert_eq!(args_data.matches(KEY).count(), 1, "{name}");
        assert!(!args_data.contains(SECRET), "{name}");
        let canonical_agent = ruagent_sandbox::canonical_path(&agent_path).unwrap();
        assert!(
            argv.contains(&&*canonical_agent.to_string_lossy()),
            "{name}: agent paths must remain a single argument: {argv:?}"
        );
        let env_data = std::fs::read_to_string(&env_file).unwrap();
        assert_eq!(env_data, SECRET, "{name}");
    }
}
