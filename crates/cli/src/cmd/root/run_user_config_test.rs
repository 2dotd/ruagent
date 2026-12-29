//! Port of `cmd/root/run_user_config_test.go`: `ruagent run` must fail with
//! a clear validation error on an invalid user config instead of silently
//! discarding it, and `aliasOptions` mirrors sources.ResolveAlias.

use clap::FromArgMatches;

use super::flags::RuntimeConfig;
use super::run::RunCmd;
use super::run_state::alias_options;
use super::{build_command, Changed, Ctx, Io, RootFlags};
use crate::test_support::{lock, DirsGuard};
use crate::userconfig::{Alias, Config};
use ruagent_config::latest::SafetyMode;

fn parse(args: &[&str]) -> RunCmd {
    let m = build_command()
        .try_get_matches_from(["ruagent", "run"].iter().chain(args))
        .unwrap();
    let sub = m.subcommand_matches("run").unwrap().clone();
    RunCmd::from_arg_matches(&sub).unwrap()
}

/// Go `f.runOrExec(ctx, printer, nil, false)` for a zero-valued flags struct:
/// the user config load fails before any agent file is resolved.
fn exec_no_args() -> crate::error::Result<()> {
    let (mut i, mut o, mut e) = (std::io::empty(), Vec::new(), Vec::new());
    let mut io = Io {
        stdin: &mut i,
        stdout: &mut o,
        stderr: &mut e,
    };
    let mut ctx = Ctx {
        io: &mut io,
        root: RootFlags::default(),
        changed: Changed(None),
        context: ruagent_core::Context::background(),
    };
    parse(&[]).exec_local(&mut ctx, &RuntimeConfig::default())
}

/// Go writes config.yaml into the (existing) temp dir it pointed
/// SetConfigDir at; DirsGuard only sets the override, so create the dir.
fn write_user_config(yaml: &str) {
    let dir = crate::compat::paths::config_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.yaml"), yaml).unwrap();
}

// `ruagent run` must fail with a clear validation error when the user
// config carries an invalid safety value, instead of silently discarding
// the whole config and running with defaults.
#[test]
fn invalid_user_config_fails_clearly() {
    // Not parallel: the paths overrides are process-global.
    let _lock = lock();
    let _dirs = DirsGuard::new();
    write_user_config("settings:\n  safety: yolo\n");

    let err = exec_no_args().unwrap_err().to_string();
    assert!(err.contains("loading user config"), "{err}");
    assert!(err.contains("settings.safety"), "{err}");
    assert!(
        err.contains("strict, balanced, restricted, autonomous"),
        "{err}"
    );
}

// Same for an invalid alias safety value: the error names the alias.
#[test]
fn invalid_alias_safety_fails_clearly() {
    // Not parallel: the paths overrides are process-global.
    let _lock = lock();
    let _dirs = DirsGuard::new();
    write_user_config("aliases:\n  turbo:\n    path: ./turbo.yaml\n    safety: full-speed\n");

    let err = exec_no_args().unwrap_err().to_string();
    assert!(err.contains("loading user config"), "{err}");
    assert!(err.contains("aliases.turbo.safety"), "{err}");
}

// aliasOptions mirrors sources.ResolveAlias against an already-loaded
// config: the empty reference maps to the "default" alias, and aliases
// without options are skipped.
#[test]
fn alias_options_rows() {
    let cfg = Config {
        aliases: std::collections::BTreeMap::from([
            (
                "default".to_string(),
                Alias {
                    path: "./default.yaml".into(),
                    safety: SafetyMode::new(SafetyMode::BALANCED),
                    ..Default::default()
                },
            ),
            (
                "plain".to_string(),
                Alias {
                    path: "./plain.yaml".into(),
                    ..Default::default()
                },
            ),
            (
                "turbo".to_string(),
                Alias {
                    path: "./turbo.yaml".into(),
                    yolo: true,
                    ..Default::default()
                },
            ),
        ]),
        ..Default::default()
    };

    let def = alias_options(&cfg, "").expect("the empty reference resolves to the default alias");
    assert_eq!(def.safety, SafetyMode::new(SafetyMode::BALANCED));

    assert!(
        alias_options(&cfg, "plain").is_none(),
        "an alias without options is not applied"
    );
    assert!(alias_options(&cfg, "turbo").is_some());
    assert!(
        alias_options(&cfg, "./file.yaml").is_none(),
        "a non-alias reference has no alias options"
    );
}
