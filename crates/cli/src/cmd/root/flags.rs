//! Port of `cmd/root/flags.go`: runtime-config flags shared by run/serve/debug/
//! eval/new, the gateway pre-run (precedence: flag > env > user config) and
//! small parsing helpers for pflag semantics clap lacks.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use serde_yaml::Value;

use crate::compat::environment::{self, MultiProvider, OsEnvProvider, Provider};
use crate::compat::paths;
use crate::error::{CliError, Result};
use crate::userconfig;

pub const FLAG_MODELS_GATEWAY: &str = "models-gateway";
pub const ENV_MODELS_GATEWAY: &str = "DOCKER_AGENT_MODELS_GATEWAY";
pub const CAGENT_ENV_MODELS_GATEWAY: &str = "CAGENT_MODELS_GATEWAY";
pub const ENV_DEFAULT_MODEL: &str = "DOCKER_AGENT_DEFAULT_MODEL";
pub const CAGENT_ENV_DEFAULT_MODEL: &str = "CAGENT_DEFAULT_MODEL";

/// Go `addGatewayFlags` flag set.
#[derive(Args, Debug, Clone, Default)]
pub struct GatewayFlags {
    /// Set the models gateway address
    #[arg(long = "models-gateway", value_name = "string", default_value = "")]
    pub models_gateway: String,
}

/// Go `addRuntimeConfigFlags`.
#[derive(Args, Debug, Clone, Default)]
pub struct RuntimeConfigFlags {
    #[command(flatten)]
    pub gateway: GatewayFlags,
    /// Set environment variables from file
    #[arg(long = "env-from-file", value_name = "strings", value_delimiter = ',', action = clap::ArgAction::Append)]
    pub env_from_file: Vec<String>,
    /// Enable a config flavor, a YAML patch defined under the config's 'flavors' section (repeatable, applied in order)
    #[arg(long = "flavor", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub flavor: Vec<String>,
    /// Provide a single tool to call other tools via Javascript
    #[arg(long = "code-mode-tools")]
    pub code_mode_tools: bool,
    /// Set the working directory for the session (applies to tools and relative paths)
    #[arg(long = "working-dir", value_name = "string", default_value = "")]
    pub working_dir: String,
    /// Add a pre-tool-use hook command that runs before every tool call (repeatable)
    #[arg(long = "hook-pre-tool-use", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub hook_pre_tool_use: Vec<String>,
    /// Add a post-tool-use hook command that runs after every tool call (repeatable)
    #[arg(long = "hook-post-tool-use", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub hook_post_tool_use: Vec<String>,
    /// Add a session-start hook command (repeatable)
    #[arg(long = "hook-session-start", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub hook_session_start: Vec<String>,
    /// Add a session-end hook command (repeatable)
    #[arg(long = "hook-session-end", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub hook_session_end: Vec<String>,
    /// Add an on-user-input hook command (repeatable)
    #[arg(long = "hook-on-user-input", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub hook_on_user_input: Vec<String>,
    /// Add a stop hook command, fired when the model finishes responding (repeatable)
    #[arg(long = "hook-stop", value_name = "stringArray", action = clap::ArgAction::Append)]
    pub hook_stop: Vec<String>,
    /// Public HTTPS URL to advertise as the OAuth `redirect_uri` for MCP servers running in unmanaged OAuth mode. When set, docker-agent drives the OAuth flow itself (PKCE + DCR + token exchange) and expects clients to return `{code, state}` via ResumeElicitation. When empty, the client is expected to perform the OAuth flow and return an access token (legacy behavior).
    #[arg(
        long = "mcp-oauth-redirect-uri",
        value_name = "string",
        default_value = ""
    )]
    pub mcp_oauth_redirect_uri: String,
}

/// The slice of Go `config.RuntimeConfig` the CLI resolves before handing
/// off to a backend. Replaced by `ruagent_config::RuntimeConfig` when it lands.
#[derive(Clone, Default)]
pub struct RuntimeConfig {
    pub models_gateway: String,
    pub default_model: Option<(String, String)>,
    pub providers: Option<BTreeMap<String, Value>>,
    pub env_files: Vec<String>,
    pub flavors: Vec<String>,
    pub global_code_mode: bool,
    pub working_dir: String,
    pub hooks: RuntimeHooks,
    pub mcp_oauth_redirect_uri: String,
    /// Tests inject a fixed provider instead of the OS env chain.
    pub env_provider_for_tests: Option<Arc<dyn Provider>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeHooks {
    pub pre_tool_use: Vec<String>,
    pub post_tool_use: Vec<String>,
    pub session_start: Vec<String>,
    pub session_end: Vec<String>,
    pub on_user_input: Vec<String>,
    pub stop: Vec<String>,
}

impl From<&RuntimeConfigFlags> for RuntimeConfig {
    fn from(f: &RuntimeConfigFlags) -> Self {
        Self {
            models_gateway: f.gateway.models_gateway.clone(),
            env_files: f.env_from_file.clone(),
            flavors: f.flavor.clone(),
            global_code_mode: f.code_mode_tools,
            working_dir: f.working_dir.clone(),
            hooks: RuntimeHooks {
                pre_tool_use: f.hook_pre_tool_use.clone(),
                post_tool_use: f.hook_post_tool_use.clone(),
                session_start: f.hook_session_start.clone(),
                session_end: f.hook_session_end.clone(),
                on_user_input: f.hook_on_user_input.clone(),
                stop: f.hook_stop.clone(),
            },
            mcp_oauth_redirect_uri: f.mcp_oauth_redirect_uri.clone(),
            ..Default::default()
        }
    }
}

impl From<&GatewayFlags> for RuntimeConfig {
    fn from(f: &GatewayFlags) -> Self {
        Self {
            models_gateway: f.models_gateway.clone(),
            ..Default::default()
        }
    }
}

impl RuntimeConfig {
    /// Go `RuntimeConfig.EnvProvider` + `EnvFilesError`: env files (resolved
    /// against the working dir) come first in the chain, then the OS env.
    pub fn env_provider(&self) -> std::result::Result<Arc<dyn Provider>, String> {
        if let Some(p) = &self.env_provider_for_tests {
            if self.env_files.is_empty() {
                return Ok(p.clone());
            }
        }
        let base: Arc<dyn Provider> = self
            .env_provider_for_tests
            .clone()
            .unwrap_or_else(|| Arc::new(OsEnvProvider));
        if self.env_files.is_empty() {
            return Ok(base);
        }
        let abs = environment::absolute_paths(&self.working_dir, &self.env_files)?;
        let files = environment::env_files_provider(&abs)?;
        Ok(Arc::new(MultiProvider(vec![Arc::new(files), base])))
    }
}

/// Go `userConfigLoader`: production passes [`userconfig::load`], tests a stub.
pub type UserConfigLoader<'a> = &'a dyn Fn() -> std::result::Result<userconfig::Config, String>;

/// Go `addGatewayFlags`' PersistentPreRunE body. Callers run the root pre-run
/// first so directory overrides land before the env chain is built.
pub fn gateway_pre_run(
    rc: &mut RuntimeConfig,
    load_user_config: UserConfigLoader<'_>,
) -> Result<()> {
    let user_cfg = load_user_config().unwrap_or_default();

    // A missing or malformed --env-from-file must abort: it is the documented
    // way to supply credentials.
    let env = rc
        .env_provider()
        .map_err(|e| CliError::usage(format!("--env-from-file: {e}")))?;
    let non_empty = |name: &str| env.get(name).filter(|v| !v.is_empty());

    if rc.models_gateway.is_empty() {
        if let Some(g) =
            non_empty(ENV_MODELS_GATEWAY).or_else(|| non_empty(CAGENT_ENV_MODELS_GATEWAY))
        {
            rc.models_gateway = g;
        } else if !user_cfg.models_gateway.is_empty() {
            rc.models_gateway = user_cfg.models_gateway.clone();
        }
    }
    rc.models_gateway = canonize(&rc.models_gateway);

    if let Some(m) = non_empty(ENV_DEFAULT_MODEL).or_else(|| non_empty(CAGENT_ENV_DEFAULT_MODEL)) {
        rc.default_model = userconfig::parse_model_shorthand(&m);
    } else if let Some(dm) = user_cfg.default_model() {
        rc.default_model = Some(dm);
    }

    if rc.providers.is_none() {
        rc.providers = user_cfg.get_providers();
    }

    setup_working_directory(rc)
}

pub fn canonize(endpoint: &str) -> String {
    let t = endpoint.trim();
    t.strip_suffix('/').unwrap_or(t).to_string()
}

/// Go `setupWorkingDirectory`: chdir into `--working-dir` and store the
/// absolute path back so downstream consumers see an absolute root.
pub fn setup_working_directory(rc: &mut RuntimeConfig) -> Result<()> {
    if rc.working_dir.is_empty() {
        return Ok(());
    }
    let abs = std::path::absolute(&rc.working_dir)
        .map_err(|e| CliError::usage(format!("invalid working directory: {e}")))?;
    let abs = paths::clean(&abs);
    if !abs.is_dir() {
        return Err(CliError::usage(format!(
            "working directory does not exist or is not a directory: {}",
            abs.display()
        )));
    }
    std::env::set_current_dir(&abs)
        .map_err(|e| CliError::usage(format!("failed to change working directory: {e}")))?;
    std::env::set_var("PWD", &abs);
    rc.working_dir = abs.display().to_string();
    Ok(())
}

/// A value that trims to empty (e.g. an unresolved shell variable) must fail
/// loudly instead of silently disabling containment.
pub fn validate_session_working_dir_root(root: &str) -> Result<()> {
    if !root.is_empty() && root.trim().is_empty() {
        return Err(CliError::usage(
            "--session-workingdir-root: value is empty after trimming whitespace",
        ));
    }
    Ok(())
}

/// Default resolved lazily so a `--data-dir` override applied by the root
/// pre-run is honoured.
pub fn session_db_path(flag_value: &str) -> PathBuf {
    if flag_value.is_empty() {
        paths::data_dir().join("session.db")
    } else {
        PathBuf::from(flag_value)
    }
}

pub fn first_arg(args: &[String]) -> &str {
    args.first().map(String::as_str).unwrap_or("")
}

/// pflag `strconv.ParseBool` semantics for `--flag=<bool>`.
pub fn parse_go_bool(s: &str) -> std::result::Result<bool, String> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
        _ => Err(format!("strconv.ParseBool: parsing {s:?}: invalid syntax")),
    }
}

/// Go `time.ParseDuration` (units ns, us/µs, ms, s, m, h; signless).
pub fn parse_go_duration(s: &str) -> std::result::Result<Duration, String> {
    let err = || format!("time: invalid duration {s:?}");
    let mut rest = s.strip_prefix('+').unwrap_or(s);
    if rest == "0" {
        return Ok(Duration::ZERO);
    }
    if rest.is_empty() || rest.starts_with('-') {
        return Err(err());
    }
    let mut total = 0f64;
    while !rest.is_empty() {
        let num_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .ok_or_else(err)?;
        if num_end == 0 {
            return Err(err());
        }
        let n: f64 = rest[..num_end].parse().map_err(|_| err())?;
        rest = &rest[num_end..];
        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let mult = match &rest[..unit_end] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            "" => return Err(format!("time: missing unit in duration {s:?}")),
            u => return Err(format!("time: unknown unit {u:?} in duration {s:?}")),
        };
        total += n * mult;
        rest = &rest[unit_end..];
    }
    Ok(Duration::from_secs_f64(total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compat::environment::MapEnvProvider;
    use crate::test_support::{lock, CwdGuard, DirsGuard};

    fn run_gateway(env: &[(&str, &str)], cli: &str, user: userconfig::Config) -> RuntimeConfig {
        let mut rc = RuntimeConfig {
            models_gateway: cli.into(),
            env_provider_for_tests: Some(Arc::new(MapEnvProvider::from_pairs(env.iter().copied()))),
            ..Default::default()
        };
        gateway_pre_run(&mut rc, &|| Ok(user.clone())).unwrap();
        rc
    }

    fn ucfg(gw: &str) -> userconfig::Config {
        userconfig::Config {
            models_gateway: gw.into(),
            ..Default::default()
        }
    }

    #[test]
    fn gateway_logic() {
        type Row<'a> = (
            &'a str,
            &'a [(&'a str, &'a str)],
            &'a str,
            userconfig::Config,
            &'a str,
        );
        let env_gw = [(ENV_MODELS_GATEWAY, "https://env-models.example.com")];
        let rows: Vec<Row<'_>> = vec![
            (
                "env",
                &[(ENV_MODELS_GATEWAY, "https://models.example.com")],
                "",
                ucfg(""),
                "https://models.example.com",
            ),
            (
                "cli",
                &[],
                "https://cli-models.example.com",
                ucfg(""),
                "https://cli-models.example.com",
            ),
            (
                "cli_overrides_env",
                &env_gw,
                "https://cli-models.example.com",
                ucfg(""),
                "https://cli-models.example.com",
            ),
            (
                "user_config",
                &[],
                "",
                ucfg("https://userconfig-models.example.com"),
                "https://userconfig-models.example.com",
            ),
            (
                "env_overrides_user_config",
                &env_gw,
                "",
                ucfg("https://u.example.com"),
                "https://env-models.example.com",
            ),
            (
                "cli_overrides_user_config",
                &[],
                "https://cli.example.com",
                ucfg("https://u.example.com"),
                "https://cli.example.com",
            ),
            (
                "cli_overrides_env_and_user_config",
                &env_gw,
                "https://cli.example.com",
                ucfg("https://u"),
                "https://cli.example.com",
            ),
            (
                "user_config_with_trailing_slash",
                &[],
                "",
                ucfg("https://userconfig-models.example.com/"),
                "https://userconfig-models.example.com",
            ),
            (
                "legacy_cagent_env",
                &[(CAGENT_ENV_MODELS_GATEWAY, "https://cagent.example.com")],
                "",
                ucfg(""),
                "https://cagent.example.com",
            ),
            (
                "empty_env_falls_through",
                &[(ENV_MODELS_GATEWAY, "")],
                "",
                ucfg("https://u.example.com"),
                "https://u.example.com",
            ),
        ];
        for (name, env, cli, user, want) in rows {
            assert_eq!(run_gateway(env, cli, user).models_gateway, want, "{name}");
        }
    }

    #[test]
    fn canonize_rows() {
        for (name, input, want) in [
            (
                "trailing_slash",
                "https://example.com/",
                "https://example.com",
            ),
            (
                "leading_and_trailing_whitespace",
                " https://example.com ",
                "https://example.com",
            ),
            (
                "trailing_slash_and_whitespace",
                " https://example.com/ ",
                "https://example.com",
            ),
            (
                "no_trailing_slash",
                "https://example.com",
                "https://example.com",
            ),
            (
                "path_with_trailing_slash",
                "https://example.com/path/",
                "https://example.com/path",
            ),
            ("empty_string", "", ""),
            ("only_whitespace", "   ", ""),
        ] {
            assert_eq!(canonize(input), want, "{name}");
        }
    }

    #[test]
    fn default_model_logic() {
        let user = userconfig::Config {
            default_model: Some(
                serde_yaml::from_str("provider: google\nmodel: gemini-2.5-flash").unwrap(),
            ),
            ..Default::default()
        };
        let env = [(ENV_DEFAULT_MODEL, "openai/gpt-4o")];
        let pair = |p: &str, m: &str| Some((p.to_string(), m.to_string()));
        assert_eq!(
            run_gateway(&env, "", ucfg("")).default_model,
            pair("openai", "gpt-4o"),
            "env"
        );
        assert_eq!(
            run_gateway(&[], "", user.clone()).default_model,
            pair("google", "gemini-2.5-flash"),
            "user_config"
        );
        assert_eq!(
            run_gateway(&env, "", user).default_model,
            pair("openai", "gpt-4o"),
            "env_overrides_user_config"
        );
        assert_eq!(
            run_gateway(&[], "", ucfg("")).default_model,
            None,
            "empty_when_not_set"
        );
        let legacy = [(CAGENT_ENV_DEFAULT_MODEL, "anthropic/claude")];
        assert_eq!(
            run_gateway(&legacy, "", ucfg("")).default_model,
            pair("anthropic", "claude")
        );
    }

    #[test]
    fn seeds_user_config_providers() {
        let mut user = userconfig::Config::default();
        user.set_provider(
            "myprovider",
            serde_yaml::from_str("base_url: https://llm.corp.example.com/v1").unwrap(),
        )
        .unwrap();
        let rc = run_gateway(&[], "", user);
        let providers = rc.providers.unwrap();
        assert_eq!(
            providers["myprovider"]["base_url"].as_str(),
            Some("https://llm.corp.example.com/v1")
        );
    }

    #[test]
    fn user_config_load_error_is_not_fatal() {
        let mut rc = RuntimeConfig {
            env_provider_for_tests: Some(Arc::new(MapEnvProvider::default())),
            ..Default::default()
        };
        gateway_pre_run(&mut rc, &|| Err("broken".into())).unwrap();
        assert_eq!(rc.models_gateway, "");
    }

    #[test]
    fn env_from_file_missing_aborts() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("missing.env").display().to_string();
        let mut rc = RuntimeConfig {
            env_files: vec![missing],
            ..Default::default()
        };
        let err = gateway_pre_run(&mut rc, &|| Ok(Default::default()))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("--env-from-file") && err.contains("missing.env"),
            "{err}"
        );
    }

    #[test]
    fn env_from_file_malformed_aborts() {
        let d = tempfile::tempdir().unwrap();
        let bad = d.path().join("bad.env");
        std::fs::write(&bad, "NOT_A_PAIR\n").unwrap();
        let mut rc = RuntimeConfig {
            env_files: vec![bad.display().to_string()],
            ..Default::default()
        };
        let err = gateway_pre_run(&mut rc, &|| Ok(Default::default()))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("--env-from-file") && err.contains("bad.env"),
            "{err}"
        );
    }

    #[test]
    fn env_from_file_supplies_gateway_over_os_env() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(".env");
        std::fs::write(&f, format!("{ENV_MODELS_GATEWAY}=https://from-file/\n")).unwrap();
        let mut rc = RuntimeConfig {
            env_files: vec![f.display().to_string()],
            env_provider_for_tests: Some(Arc::new(MapEnvProvider::from_pairs([(
                ENV_MODELS_GATEWAY,
                "https://os",
            )]))),
            ..Default::default()
        };
        gateway_pre_run(&mut rc, &|| Ok(Default::default())).unwrap();
        assert_eq!(rc.models_gateway, "https://from-file");
    }

    #[test]
    fn setup_working_directory_stores_absolute_path() {
        let _g = lock();
        let _cwd = CwdGuard::new();
        let base = tempfile::tempdir().unwrap();
        let base_path = base.path().canonicalize().unwrap();
        std::fs::create_dir(base_path.join("sub")).unwrap();
        std::env::set_current_dir(&base_path).unwrap();
        let mut rc = RuntimeConfig {
            working_dir: "sub".into(),
            ..Default::default()
        };
        setup_working_directory(&mut rc).unwrap();
        assert_eq!(PathBuf::from(&rc.working_dir), base_path.join("sub"));
        assert_eq!(
            std::env::current_dir().unwrap().canonicalize().unwrap(),
            base_path.join("sub")
        );
    }

    #[test]
    fn setup_working_directory_empty_is_noop() {
        let mut rc = RuntimeConfig::default();
        setup_working_directory(&mut rc).unwrap();
        assert!(rc.working_dir.is_empty());
    }

    #[test]
    fn setup_working_directory_missing_dir_errors() {
        let mut rc = RuntimeConfig {
            working_dir: "/definitely/not/here".into(),
            ..Default::default()
        };
        let err = setup_working_directory(&mut rc).unwrap_err().to_string();
        assert!(
            err.contains("working directory does not exist or is not a directory"),
            "{err}"
        );
    }

    #[test]
    fn validate_session_working_dir_root_rows() {
        assert!(validate_session_working_dir_root("").is_ok());
        assert!(validate_session_working_dir_root("/srv/workspaces").is_ok());
        assert!(validate_session_working_dir_root("   ")
            .unwrap_err()
            .to_string()
            .contains("--session-workingdir-root"));
        assert!(validate_session_working_dir_root("\t\n").is_err());
    }

    #[test]
    fn session_db_path_follows_data_dir() {
        let _g = lock();
        let dirs = DirsGuard::new();
        assert_eq!(
            session_db_path(""),
            dirs.root.path().join("data").join("session.db")
        );
    }

    #[test]
    fn session_db_path_explicit_flag_wins() {
        let _g = lock();
        let _dirs = DirsGuard::new();
        assert_eq!(
            session_db_path("/explicit/db.sqlite"),
            PathBuf::from("/explicit/db.sqlite")
        );
    }

    #[test]
    fn go_duration() {
        let d = |s| parse_go_duration(s).unwrap();
        assert_eq!(d("0"), Duration::ZERO);
        assert_eq!(d("1h"), Duration::from_secs(3600));
        assert_eq!(d("1h30m"), Duration::from_secs(5400));
        assert_eq!(d("30s"), Duration::from_secs(30));
        assert_eq!(d("500ms"), Duration::from_millis(500));
        assert_eq!(d("1.5s"), Duration::from_millis(1500));
        for bad in ["", "5", "-1s", "1x", "s", "1h-1m"] {
            assert!(parse_go_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn go_bool() {
        for t in ["1", "t", "T", "TRUE", "true", "True"] {
            assert!(parse_go_bool(t).unwrap());
        }
        for f in ["0", "f", "F", "FALSE", "false", "False"] {
            assert!(!parse_go_bool(f).unwrap());
        }
        assert!(parse_go_bool("yes").is_err());
    }
}
