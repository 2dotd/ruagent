//! Ported from `pkg/userconfig/userconfig_test.go`.

#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use super::lock::acquire_file_lock_timeout;
use super::test_lock::lock as global_lock;
use super::*;

/// Points the config/data dirs at a temp root for the guard's lifetime.
struct DirsGuard {
    _root: tempfile::TempDir,
}

impl DirsGuard {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        paths::set_config_dir(root.path().join("config"));
        paths::set_data_dir(root.path().join("data"));
        Self { _root: root }
    }
}

impl Drop for DirsGuard {
    fn drop(&mut self) {
        paths::set_config_dir("");
        paths::set_data_dir("");
    }
}

fn tmp_config() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.yaml");
    (d, p)
}

fn alias(p: &str) -> Alias {
    Alias {
        path: p.into(),
        ..Default::default()
    }
}

#[test]
fn config_empty() {
    let (_d, p) = tmp_config();
    assert!(load_from(&p, None).unwrap().aliases.is_empty());
}

#[test]
fn config_load_with_nil_aliases() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "# empty config\n").unwrap();
    assert!(load_from(&p, None).unwrap().aliases.is_empty());
    std::fs::write(&p, "aliases:\n").unwrap();
    assert!(load_from(&p, None).unwrap().aliases.is_empty());
}

#[test]
fn config_set_get_alias() {
    let mut c = Config::default();
    c.set_alias("test", alias("myorg/test-agent")).unwrap();
    assert_eq!(c.get_alias("test").unwrap().path, "myorg/test-agent");
    assert!(c.get_alias("nonexistent").is_none());
}

#[test]
fn config_set_alias_validation() {
    let rows = [
        ("empty name", "", "some/path", "alias name cannot be empty"),
        ("empty path", "valid", "", "agent path cannot be empty"),
        (
            "starts with hyphen",
            "-invalid",
            "some/path",
            "invalid alias name",
        ),
        (
            "starts with underscore",
            "_invalid",
            "some/path",
            "invalid alias name",
        ),
        (
            "contains slash",
            "in/valid",
            "some/path",
            "invalid alias name",
        ),
        (
            "contains space",
            "in valid",
            "some/path",
            "invalid alias name",
        ),
        (
            "contains dot",
            "in.valid",
            "some/path",
            "invalid alias name",
        ),
        (
            "path traversal attempt",
            "../etc/passwd",
            "some/path",
            "invalid alias name",
        ),
        ("unicode", "café", "some/path", "invalid alias name"),
        ("valid simple", "myalias", "some/path", ""),
        ("valid with hyphen", "my-alias", "some/path", ""),
        ("valid with underscore", "my_alias", "some/path", ""),
        ("valid with numbers", "alias123", "some/path", ""),
        ("valid starts with number", "123alias", "some/path", ""),
        ("valid default", "default", "some/path", ""),
    ];
    let mut c = Config::default();
    for (label, name, path, want) in rows {
        let r = c.set_alias(name, alias(path));
        if want.is_empty() {
            assert!(r.is_ok(), "{label}: {r:?}");
        } else {
            assert!(r.unwrap_err().contains(want), "{label}");
        }
    }
}

#[test]
fn config_set_get_providers() {
    let mut c = Config::default();
    assert!(c.set_provider("", Value::Null).is_err());
    assert!(c.set_provider("   ", Value::Null).is_err());
    assert!(c.get_providers().is_none());
    let pv: Value =
        serde_yaml::from_str("base_url: https://llm.corp.example.com/v1\ntoken_key: K").unwrap();
    c.set_provider("myprovider", pv.clone()).unwrap();
    let mut got = c.get_providers().unwrap();
    assert_eq!(got["myprovider"], pv);
    got.remove("myprovider");
    assert_eq!(
        c.get_providers().unwrap().len(),
        1,
        "returned map is a copy"
    );
}

#[test]
fn config_providers_round_trip() {
    let (_d, p) = tmp_config();
    let mut c = Config::default();
    let pv: Value =
        serde_yaml::from_str("base_url: https://x/v1\napi_type: openai_responses\ntoken_key: K")
            .unwrap();
    c.set_provider("myprovider", pv.clone()).unwrap();
    c.save_to(&p).unwrap();
    assert_eq!(load_from(&p, None).unwrap().providers["myprovider"], pv);
}

#[test]
fn config_delete_alias() {
    let mut c = Config::default();
    c.set_alias("a", alias("x")).unwrap();
    assert!(c.delete_alias("a"));
    assert!(!c.delete_alias("a"));
}

#[test]
fn config_save_and_load() {
    let (_d, p) = tmp_config();
    let mut c = Config::default();
    c.set_alias("code", alias("myorg/coder")).unwrap();
    c.set_alias("local", alias("/abs/agent.yaml")).unwrap();
    c.save_to(&p).unwrap();
    let l = load_from(&p, None).unwrap();
    assert_eq!(l.aliases.len(), 2);
    assert_eq!(l.version, CURRENT_VERSION);
    assert_eq!(l.get_alias("code").unwrap().path, "myorg/coder");
}

#[test]
fn settings_layout_round_trip_and_defaults() {
    let (_d, p) = tmp_config();
    let mut c = Config {
        settings: Some(Settings {
            layout: Some(LayoutSettings {
                sidebar_position: "left".into(),
                show_plans: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    c.save_to(&p).unwrap();
    let l = load_from(&p, None).unwrap().get_settings().get_layout();
    assert_eq!(l.sidebar_position, "left");
    assert!(l.show_plans);
    assert_eq!(Settings::default().get_layout(), LayoutSettings::default());
}

#[test]
fn config_migrate_from_legacy() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("config.yaml");
    let legacy = d.path().join("aliases.yaml");
    std::fs::write(&legacy, "code: myorg/coder\nlocal: ./agent.yaml\n").unwrap();
    let c = load_from(&cfg, Some(&legacy)).unwrap();
    assert_eq!(c.aliases.len(), 2);
    assert_eq!(c.get_alias("code").unwrap().path, "myorg/coder");
    assert!(!legacy.exists(), "legacy file removed after migration");
    assert!(cfg.exists(), "migrated config saved");
}

#[test]
fn config_migrate_from_legacy_malformed_file() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("config.yaml");
    let legacy = d.path().join("aliases.yaml");
    std::fs::write(&legacy, "not: [valid: yaml").unwrap();
    let c = load_from(&cfg, Some(&legacy)).unwrap();
    assert!(c.aliases.is_empty());
    assert!(legacy.exists());
}

#[test]
fn config_no_migration_when_aliases_exist() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("config.yaml");
    let legacy = d.path().join("aliases.yaml");
    std::fs::write(&cfg, "aliases:\n  existing:\n    path: ./e.yaml\n").unwrap();
    std::fs::write(&legacy, "old: ./old.yaml\n").unwrap();
    let c = load_from(&cfg, Some(&legacy)).unwrap();
    assert_eq!(c.aliases.len(), 1);
    assert!(c.get_alias("old").is_none());
    assert!(legacy.exists());
}

#[test]
fn config_migrate_when_config_empty() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("config.yaml");
    let legacy = d.path().join("aliases.yaml");
    std::fs::write(&cfg, "models_gateway: https://gw\n").unwrap();
    std::fs::write(&legacy, "old: ./old.yaml\n").unwrap();
    let c = load_from(&cfg, Some(&legacy)).unwrap();
    assert_eq!(c.get_alias("old").unwrap().path, "./old.yaml");
    assert_eq!(c.models_gateway, "https://gw");
}

#[test]
fn config_no_legacy_file() {
    let d = tempfile::tempdir().unwrap();
    let c = load_from(
        &d.path().join("config.yaml"),
        Some(&d.path().join("aliases.yaml")),
    )
    .unwrap();
    assert!(c.aliases.is_empty());
    assert!(!d.path().join("config.yaml").exists());
}

#[test]
fn config_atomic_write_leaves_no_temp_files() {
    let (d, p) = tmp_config();
    let mut c = Config::default();
    c.set_alias("a", alias("x")).unwrap();
    c.save_to(&p).unwrap();
    c.set_alias("b", alias("y")).unwrap();
    c.save_to(&p).unwrap();
    let names: Vec<_> = std::fs::read_dir(d.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("config.yaml")]);
    assert_eq!(load_from(&p, None).unwrap().aliases.len(), 2);
}

#[cfg(unix)]
#[test]
fn config_atomic_write_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, p) = tmp_config();
    Config::default().save_to(&p).unwrap();
    assert_eq!(
        std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn config_alias_with_options_round_trip() {
    let (_d, p) = tmp_config();
    let mut c = Config::default();
    let a = Alias {
        path: "myorg/coder".into(),
        yolo: true,
        model: "openai/gpt-4o".into(),
        hide_tool_results: true,
        sandbox: true,
        ..Default::default()
    };
    c.set_alias("full", a.clone()).unwrap();
    c.set_alias("plain", alias("myorg/plain")).unwrap();
    c.save_to(&p).unwrap();
    let text = std::fs::read_to_string(&p).unwrap();
    assert!(text.contains("hide_tool_results: true"));
    let l = load_from(&p, None).unwrap();
    assert_eq!(l.get_alias("full").unwrap(), &a);
    assert!(!l.get_alias("plain").unwrap().has_options());
}

#[test]
fn alias_has_options() {
    assert!(!alias("x").has_options());
    for a in [
        Alias {
            yolo: true,
            ..alias("x")
        },
        Alias {
            safety: SafetyMode::new("balanced"),
            ..alias("x")
        },
        Alias {
            model: "m".into(),
            ..alias("x")
        },
        Alias {
            hide_tool_results: true,
            ..alias("x")
        },
        Alias {
            sandbox: true,
            ..alias("x")
        },
    ] {
        assert!(a.has_options(), "{a:?}");
    }
}

#[test]
fn alias_get_safety() {
    assert_eq!(alias("x").get_safety(), SafetyMode::default());
    assert_eq!(
        Alias {
            yolo: true,
            ..alias("x")
        }
        .get_safety()
        .as_str(),
        "autonomous"
    );
    let both = Alias {
        yolo: true,
        safety: SafetyMode::new("strict"),
        ..alias("x")
    };
    assert_eq!(
        both.get_safety().as_str(),
        "strict",
        "safety wins over yolo"
    );
}

#[test]
fn config_alias_safety_round_trip_and_invalid_fails_load() {
    let (_d, p) = tmp_config();
    let mut c = Config::default();
    c.set_alias(
        "careful",
        Alias {
            safety: SafetyMode::new("restricted"),
            ..alias("x")
        },
    )
    .unwrap();
    c.save_to(&p).unwrap();
    assert_eq!(
        load_from(&p, None)
            .unwrap()
            .get_alias("careful")
            .unwrap()
            .safety
            .as_str(),
        "restricted"
    );
    assert!(c
        .set_alias(
            "bad",
            Alias {
                safety: SafetyMode::new("yolo"),
                ..alias("x")
            }
        )
        .is_err());

    std::fs::write(&p, "aliases:\n  bad:\n    path: x\n    safety: yolo\n").unwrap();
    let err = load_from(&p, None).unwrap_err();
    assert!(err.contains("aliases.bad.safety"), "{err}");
}

#[test]
fn config_settings_invalid_safety_fails_load() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "settings:\n  safety: unsafe\n").unwrap();
    assert!(load_from(&p, None).unwrap_err().contains("settings.safety"));
    std::fs::write(&p, "settings:\n  safety: restricted\n").unwrap();
    assert_eq!(
        load_from(&p, None)
            .unwrap()
            .get_settings()
            .get_safety()
            .as_str(),
        "restricted"
    );
}

#[test]
fn settings_get_safety() {
    assert_eq!(Settings::default().get_safety(), SafetyMode::default());
    assert_eq!(
        Settings {
            yolo: true,
            ..Default::default()
        }
        .get_safety()
        .as_str(),
        "autonomous"
    );
    let s = Settings {
        yolo: true,
        safety: SafetyMode::new("balanced"),
        ..Default::default()
    };
    assert_eq!(s.get_safety().as_str(), "balanced");
}

#[test]
fn settings_yolo_uses_uppercase_key() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "settings:\n  YOLO: true\n").unwrap();
    assert!(load_from(&p, None).unwrap().get_settings().yolo);
}

#[test]
fn config_models_gateway() {
    let (_d, p) = tmp_config();
    let mut c = Config {
        models_gateway: "https://gw.example.com".into(),
        ..Default::default()
    };
    c.set_alias("a", alias("x")).unwrap();
    c.save_to(&p).unwrap();
    let l = load_from(&p, None).unwrap();
    assert_eq!(l.models_gateway, "https://gw.example.com");
    assert_eq!(l.aliases.len(), 1);

    Config::default().save_to(&p).unwrap();
    assert_eq!(load_from(&p, None).unwrap().models_gateway, "");
    assert!(!std::fs::read_to_string(&p)
        .unwrap()
        .contains("models_gateway"));
}

#[test]
fn config_version() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "aliases:\n  a:\n    path: x\n").unwrap();
    let mut c = load_from(&p, None).unwrap();
    assert_eq!(c.version, "", "legacy file without version loads");
    c.save_to(&p).unwrap();
    assert!(std::fs::read_to_string(&p)
        .unwrap()
        .starts_with("version: v1"));
}

#[test]
fn load_unknown_version_still_loads() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "version: v99\nmodels_gateway: https://gw.example.com\n").unwrap();
    assert_eq!(
        load_from(&p, None).unwrap().models_gateway,
        "https://gw.example.com"
    );
}

#[test]
fn malformed_yaml_fails_load() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "aliases: [unterminated").unwrap();
    assert!(load_from(&p, None)
        .unwrap_err()
        .starts_with("failed to parse config file"));
}

#[test]
fn settings_getters_defaults() {
    let s = Config::default().get_settings();
    assert_eq!(s.restore_tabs, Some(false));
    assert!(!s.get_restore_tabs());
    assert!(!s.get_keep_awake());
    assert!(!s.get_sound());
    assert_eq!(s.get_sound_threshold(), DEFAULT_SOUND_THRESHOLD);
    assert_eq!(s.get_tab_title_max_length(), DEFAULT_TAB_TITLE_MAX_LENGTH);
    assert!(!s.get_expand_thinking());
    assert!(s.get_render_images());
    assert!(s.get_show_banner());
    assert!(s.get_split_diff_view());
    assert!(s.get_sticky_user_message());
    assert!(s.get_fade_scroll_edges());
    assert!(!s.snapshots_enabled());
    assert!(!s.cache_stable_prompts_enabled());
    assert_eq!(s.get_interrupt_confirmation(), "always");
    assert_eq!(
        s.get_background_compaction_threshold(),
        DEFAULT_BACKGROUND_COMPACTION_THRESHOLD
    );
    assert!(!s.mcp_events_enabled() && !s.mcp_skills_enabled() && !s.mcp_tasks_enabled());
}

#[test]
fn settings_value_getters() {
    let s = Settings {
        render_images: Some(false),
        show_banner: Some(false),
        expand_thinking: Some(true),
        sound_threshold: 3,
        tab_title_max_length: -1,
        background_compaction_threshold: 100,
        snapshot: Some(true),
        experimental: Some(ExperimentalSettings {
            mcp_events: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(!s.get_render_images());
    assert!(!s.get_show_banner());
    assert!(s.get_expand_thinking());
    assert_eq!(s.get_sound_threshold(), 3);
    assert_eq!(s.get_tab_title_max_length(), DEFAULT_TAB_TITLE_MAX_LENGTH);
    assert_eq!(
        s.get_background_compaction_threshold(),
        DEFAULT_BACKGROUND_COMPACTION_THRESHOLD
    );
    assert!(s.snapshots_enabled());
    assert!(s.mcp_events_enabled());
}

#[test]
fn compact_work_log_and_visible_replies() {
    assert!(!Settings::default().get_compact_work_log());
    assert!(Settings {
        compact_work_log: Some(true),
        ..Default::default()
    }
    .get_compact_work_log());
    for (v, want) in [
        ("", "3"),
        ("latest", "latest"),
        ("5", "5"),
        ("all", "all"),
        ("7", "3"),
        ("LATEST", "3"),
    ] {
        assert_eq!(
            Settings {
                visible_replies: v.into(),
                ..Default::default()
            }
            .get_visible_replies(),
            want,
            "{v}"
        );
    }
}

#[test]
fn config_credential_helper() {
    let (_d, p) = tmp_config();
    let mut c = Config {
        credential_helper: Some(CredentialHelper {
            command: "helper".into(),
            args: vec!["--get".into()],
        }),
        ..Default::default()
    };
    c.save_to(&p).unwrap();
    assert_eq!(
        load_from(&p, None).unwrap().credential_helper,
        c.credential_helper
    );
    Config::default().save_to(&p).unwrap();
    assert!(load_from(&p, None).unwrap().credential_helper.is_none());
}

#[test]
fn default_model_shorthand_and_full() {
    let (_d, p) = tmp_config();
    std::fs::write(&p, "default_model: openai/gpt-4o\n").unwrap();
    assert_eq!(
        load_from(&p, None).unwrap().default_model(),
        Some(("openai".into(), "gpt-4o".into()))
    );
    std::fs::write(
        &p,
        "default_model:\n  provider: google\n  model: gemini-2.5-flash\n  max_tokens: 10\n",
    )
    .unwrap();
    let mut c = load_from(&p, None).unwrap();
    assert_eq!(
        c.default_model(),
        Some(("google".into(), "gemini-2.5-flash".into()))
    );
    c.save_to(&p).unwrap();
    assert!(std::fs::read_to_string(&p)
        .unwrap()
        .contains("max_tokens: 10"));
    std::fs::write(&p, "default_model: invalid\n").unwrap();
    assert_eq!(load_from(&p, None).unwrap().default_model(), None);
}

#[test]
fn parse_model_shorthand_rows() {
    assert_eq!(parse_model_shorthand("a/b"), Some(("a".into(), "b".into())));
    assert_eq!(
        parse_model_shorthand("dmr/ai/qwen"),
        Some(("dmr".into(), "ai/qwen".into()))
    );
    for bad in ["", "a", "/b", "a/", "/"] {
        assert_eq!(parse_model_shorthand(bad), None, "{bad}");
    }
}

#[test]
fn config_add_sandbox_hosts() {
    let mut c = Config::default();
    let added = c
        .add_sandbox_hosts(&["api.example.com", "registry.npmjs.org:443"])
        .unwrap();
    assert_eq!(added, vec!["api.example.com", "registry.npmjs.org:443"]);
    let added = c
        .add_sandbox_hosts(&["api.example.com", "new.example.com"])
        .unwrap();
    assert_eq!(added, vec!["new.example.com"]);
    assert_eq!(
        c.sandbox_allowlist,
        vec![
            "api.example.com",
            "registry.npmjs.org:443",
            "new.example.com"
        ]
    );
    assert_eq!(
        c.add_sandbox_hosts(&["  trimmed.example.com  "]).unwrap(),
        vec!["trimmed.example.com"]
    );
    assert!(c
        .add_sandbox_hosts(&["a.example.com,b.example.com"])
        .is_err());
    assert!(c.add_sandbox_hosts(&["has space.example.com"]).is_err());
}

#[test]
fn config_add_sandbox_hosts_all_or_nothing() {
    let mut c = Config {
        sandbox_allowlist: vec!["existing.example.com".into()],
        ..Default::default()
    };
    assert!(c
        .add_sandbox_hosts(&["valid.example.com", "bad,host.example.com"])
        .is_err());
    assert_eq!(c.sandbox_allowlist, vec!["existing.example.com"]);
}

#[test]
fn config_remove_sandbox_host() {
    let mut c = Config {
        sandbox_allowlist: vec!["a.example.com".into(), "b.example.com".into()],
        ..Default::default()
    };
    assert!(c.remove_sandbox_host("a.example.com"));
    assert_eq!(c.sandbox_allowlist, vec!["b.example.com"]);
    assert!(!c.remove_sandbox_host("missing.example.com"));
    assert!(!c.remove_sandbox_host(""));
}

#[test]
fn config_sandbox_allowlist_round_trip() {
    let (_d, p) = tmp_config();
    let mut c = Config {
        sandbox_allowlist: vec!["api.example.com".into(), "x:443".into()],
        ..Default::default()
    };
    c.save_to(&p).unwrap();
    assert_eq!(
        load_from(&p, None).unwrap().sandbox_allowlist,
        c.sandbox_allowlist
    );
}

#[test]
fn hooks_and_permissions_round_trip_as_raw_yaml() {
    let (_d, p) = tmp_config();
    let body = "settings:\n  permissions:\n    allow:\n    - shell:cmd=ls*\n  hooks:\n    session_start:\n    - type: command\n      command: echo hi\n  markdown_transformers:\n  - type: x\n";
    std::fs::write(&p, body).unwrap();
    let mut c = load_from(&p, None).unwrap();
    let before = c.settings.clone();
    c.save_to(&p).unwrap();
    assert_eq!(load_from(&p, None).unwrap().settings, before);
}

#[test]
fn load_save_preserves_unknown_keys() {
    // Comments are not preserved (serde_yaml); see docs/port/cli.md Deviations.
    let (_d, p) = tmp_config();
    std::fs::write(
        &p,
        "version: v1\naliases:\n  dev:\n    path: ./dev.yaml\nsettings:\n  theme: dark\n  future_flag: true\ntop_secret_future: keep-me\n",
    )
    .unwrap();
    let mut c = load_from(&p, None).unwrap();
    c.set_alias("extra", alias("./extra.yaml")).unwrap();
    c.save_to(&p).unwrap();
    let out = std::fs::read_to_string(&p).unwrap();
    assert!(out.contains("future_flag: true"), "{out}");
    assert!(out.contains("top_secret_future: keep-me"), "{out}");
    assert!(out.contains("extra"));
    let r = load_from(&p, None).unwrap();
    assert_eq!(r.get_settings().theme, "dark");
    assert_eq!(r.aliases.len(), 2);
}

#[test]
fn get_malformed_config_returns_safe_defaults() {
    let _g = global_lock();
    let _dirs = DirsGuard::new();
    std::fs::create_dir_all(paths::get_config_dir()).unwrap();
    std::fs::write(path(), "settings: [broken").unwrap();
    assert_eq!(get(), Config::default().get_settings());
}

#[test]
fn update_concurrent_writers_do_not_lose_changes() {
    let _g = global_lock();
    let _dirs = DirsGuard::new();
    let handles: Vec<_> = (0..8)
        .map(|i| {
            std::thread::spawn(move || {
                update(|c| c.set_alias(&format!("alias-{i}"), alias(&format!("./agent-{i}.yaml"))))
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap().unwrap();
    }
    assert_eq!(load().unwrap().aliases.len(), 8);
}

#[test]
fn update_acquires_mutex_before_file_lock() {
    let _g = global_lock();
    let _dirs = DirsGuard::new();
    let mut acquired = false;
    update_with(
        |c| c.set_alias("saved", alias("./agent.yaml")),
        |p| {
            assert!(
                UPDATE_MU.try_lock().is_err(),
                "file lock attempted before acquiring the update mutex"
            );
            acquired = true;
            acquire_file_lock(p)
        },
    )
    .unwrap();
    assert!(acquired);
    assert_eq!(
        load().unwrap().get_alias("saved").unwrap().path,
        "./agent.yaml"
    );
}

#[test]
fn update_lock_error_leaves_file_untouched() {
    let _g = global_lock();
    let _dirs = DirsGuard::new();
    std::fs::create_dir_all(paths::get_config_dir()).unwrap();
    let original = "version: v1\nmodels_gateway: https://gw.example.com\n";
    std::fs::write(path(), original).unwrap();
    std::fs::create_dir(format!("{}.lock", path().display())).unwrap();
    let mut called = false;
    let err = update(|c| {
        called = true;
        c.models_gateway = "https://changed".into();
        Ok(())
    })
    .unwrap_err();
    assert!(err.contains("open config lock"), "{err}");
    assert!(!called);
    assert_eq!(std::fs::read_to_string(path()).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn update_lock_timeout_leaves_file_untouched() {
    let _g = global_lock();
    let _dirs = DirsGuard::new();
    std::fs::create_dir_all(paths::get_config_dir()).unwrap();
    let original = "version: v1\nmodels_gateway: https://gw.example.com\n";
    std::fs::write(path(), original).unwrap();
    let lock_path = PathBuf::from(format!("{}.lock", path().display()));
    let _held = acquire_file_lock(&lock_path).unwrap();
    let mut called = false;
    let err = update_with(
        |c| {
            called = true;
            c.models_gateway = "https://changed".into();
            Ok(())
        },
        |p| acquire_file_lock_timeout(p, Duration::from_millis(80)),
    )
    .unwrap_err();
    assert!(err.contains("timed out waiting for config lock"), "{err}");
    assert!(!called);
    assert_eq!(std::fs::read_to_string(path()).unwrap(), original);
}

#[test]
fn update_mutate_error_leaves_file_untouched() {
    let _g = global_lock();
    let _dirs = DirsGuard::new();
    std::fs::create_dir_all(paths::get_config_dir()).unwrap();
    let original = "version: v1\nmodels_gateway: https://gw.example.com\n";
    std::fs::write(path(), original).unwrap();
    assert_eq!(update(|_| Err("boom".into())).unwrap_err(), "boom");
    assert_eq!(std::fs::read_to_string(path()).unwrap(), original);
}
