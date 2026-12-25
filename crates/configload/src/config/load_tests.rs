//! Ports of `pkg/config/versions_test.go`, `removed_field_hint_test.go`,
//! `config_bom_test.go` and `instruction_file_test.go`.
//!
//! Tests needing `legacy.Register` are `#[ignore]`d until

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::config::removed_field_hint::{removed_field_hint, schema_field_names};
use crate::config::{new_bytes_source, new_file_source};

const VERSION_TEST_AGENT: &str =
    "agents:\n  root:\n    model: openai/gpt-4o\n    instruction: hello\n";

async fn load_bytes(data: &str, opts: LoadOptions) -> Result<latest::Config> {
    let ctx = Context::background();
    let src = new_bytes_source("test.yaml", data.as_bytes().to_vec());
    load(&ctx, &*src, opts).await
}

async fn load_path(path: &Path) -> Result<latest::Config> {
    let ctx = Context::background();
    let src = new_file_source(path.to_string_lossy().into_owned());
    load(&ctx, &*src, LoadOptions::new()).await
}

fn err_text<T: std::fmt::Debug>(r: Result<T>) -> String {
    r.expect_err("expected an error").to_string()
}

// ---------------------------------------------------------------------------
// versions_test.go

#[tokio::test]
async fn load_latest_only() {
    for version in ["", latest::VERSION, "0", "15", "99"] {
        let mut data = VERSION_TEST_AGENT.to_string();
        if !version.is_empty() {
            data = format!("version: {version:?}\n{data}");
        }
        let res = load_bytes(&data, LoadOptions::new()).await;
        if !version.is_empty() && version != latest::VERSION {
            assert_eq!(
                err_text(res),
                format!(
                    "parsing config file\nunsupported config version: {version} (valid versions: {})",
                    latest::VERSION
                ),
                "version={version}"
            );
            continue;
        }
        let cfg = res.unwrap_or_else(|e| panic!("version={version}: {e}"));
        assert_eq!(cfg.version, latest::VERSION, "version={version}");
        assert_eq!(cfg.agents.0.len(), 1, "version={version}");
        assert_eq!(cfg.agents.0[0].name, "root", "version={version}");
        assert_eq!(
            cfg.models["openai/gpt-4o"].provider, "openai",
            "version={version}"
        );
    }
}

fn dummy_parse(_: &[u8]) -> ruagent_config::Result<Parsed> {
    Ok(Parsed::Latest(Box::default()))
}

/// Registers a stub "0" parser: stands in for `legacy.Register` so the
/// last-option-wins rows that only need the registrar to be dropped run now.
fn register_stub_v0(parsers: &mut Parsers, _: &mut Upgraders) {
    parsers.insert("0".into(), dummy_parse);
}

#[tokio::test]
async fn load_versions_last_option_wins() {
    let rows: [(&str, LoadOptions); 2] = [
        ("nil", LoadOptions::new().with_versions(None)),
        (
            "reset",
            LoadOptions::new()
                .with_versions(Some(register_stub_v0))
                .with_versions(None),
        ),
    ];
    for (name, opts) in rows {
        let ctx = Context::background();
        let src = new_file_source("testdata/provider_v0.yaml");
        let err = err_text(load(&ctx, &*src, opts).await);
        assert!(err.contains("unsupported config version: 0"), "{name}: {err}");
    }
}

#[tokio::test]
async fn load_versions_last_option_wins_legacy() {
    let rows: [(&str, LoadOptions); 2] = [
        ("legacy", LoadOptions::new().with_versions(Some(ruagent_config::legacy::register))),
        (
            "enable",
            LoadOptions::new().with_versions(None).with_versions(Some(ruagent_config::legacy::register)),
        ),
    ];
    for (name, opts) in rows {
        let ctx = Context::background();
        let src = new_file_source("testdata/provider_v0.yaml");
        if let Err(e) = load(&ctx, &*src, opts).await {
            panic!("{name}: {e}");
        }
    }
}

fn isolation_doc(n: u32) -> String {
    let model_field = if n == 0 { "type" } else { "provider" };
    format!(
        "version: {:?}\nagents:\n  first:\n    model: main\n  second:\n    model: main\nmodels:\n  main:\n    {model_field}: openai\n    model: gpt-4o\n",
        n.to_string()
    )
}

#[tokio::test]
async fn load_versions_concurrent_isolation() {
    // legacy=false rows: no historical version loads without the registrar.
    let tasks: Vec<_> = (0..16u32)
        .map(|n| {
            tokio::spawn(async move {
                (n, load_bytes(&isolation_doc(n), LoadOptions::new()).await)
            })
        })
        .collect();
    for t in tasks {
        let (n, res) = t.await.unwrap();
        let err = err_text(res);
        assert!(
            err.contains("unsupported config version"),
            "v{n}/legacy=false: {err}"
        );
    }
}

#[tokio::test]
async fn load_versions_concurrent_isolation_legacy() {
    let tasks: Vec<_> = (0..16u32)
        .map(|n| {
            tokio::spawn(async move {
                let opts = LoadOptions::new().with_versions(Some(ruagent_config::legacy::register));
                (n, load_bytes(&isolation_doc(n), opts).await)
            })
        })
        .collect();
    for t in tasks {
        let (n, res) = t.await.unwrap();
        let cfg = res.unwrap_or_else(|e| panic!("v{n}/legacy=true: {e}"));
        assert_eq!(cfg.version, n.to_string(), "v{n}");
        assert_eq!(cfg.models["main"].provider, "openai", "v{n}");
        assert_eq!(cfg.agents.0.len(), 2, "v{n}");
        assert_eq!(cfg.agents.0[0].name, "first", "v{n}");
        assert_eq!(cfg.agents.0[1].name, "second", "v{n}");
    }
}

static LEGACY_REGISTER_CALLS: AtomicUsize = AtomicUsize::new(0);

fn counting_legacy_register(_parsers: &mut Parsers, _upgraders: &mut Upgraders) {
    LEGACY_REGISTER_CALLS.fetch_add(1, Ordering::SeqCst);
    ruagent_config::legacy::register(_parsers, _upgraders);
}

#[tokio::test]
async fn load_versions_register_once() {
    let rows = [
        (
            "success",
            format!("version: '10'\n{VERSION_TEST_AGENT}"),
            "",
        ),
        (
            "newer hint",
            "version: '10'\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction_file: prompt.md\n".to_string(),
            "supported by config version 11",
        ),
        (
            "removed hint",
            format!("{VERSION_TEST_AGENT}    toolsets:\n      - type: shell\n        safer: true\n"),
            "has since been removed",
        ),
    ];
    // The counter is shared, so rows run sequentially.
    for (name, data, want_err) in rows {
        LEGACY_REGISTER_CALLS.store(0, Ordering::SeqCst);
        let opts = LoadOptions::new().with_versions(Some(counting_legacy_register));
        let res = load_bytes(&data, opts).await;
        if want_err.is_empty() {
            res.unwrap_or_else(|e| panic!("{name}: {e}"));
        } else {
            let err = err_text(res);
            assert!(err.contains(want_err), "{name}: {err}");
        }
        assert_eq!(LEGACY_REGISTER_CALLS.load(Ordering::SeqCst), 1, "{name}");
    }
}

static STUB_REGISTER_CALLS: AtomicUsize = AtomicUsize::new(0);

fn counting_stub_register(parsers: &mut Parsers, _: &mut Upgraders) {
    STUB_REGISTER_CALLS.fetch_add(1, Ordering::SeqCst);
    parsers.insert("0".into(), dummy_parse);
}

/// Not in Go: the register-once contract on latest-only paths (success and
/// both hint lookups after a failed parse), runnable before `legacy` lands.
#[tokio::test]
async fn load_versions_register_once_latest() {
    let rows = [
        ("success", VERSION_TEST_AGENT.to_string(), ""),
        (
            "unknown field",
            format!("{VERSION_TEST_AGENT}    toolsets:\n      - type: shell\n        safer: true\n"),
            r#"unknown field "safer""#,
        ),
    ];
    for (name, data, want_err) in rows {
        STUB_REGISTER_CALLS.store(0, Ordering::SeqCst);
        let opts = LoadOptions::new().with_versions(Some(counting_stub_register));
        let res = load_bytes(&data, opts).await;
        if want_err.is_empty() {
            res.unwrap_or_else(|e| panic!("{name}: {e}"));
        } else {
            let err = err_text(res);
            assert!(err.contains(want_err), "{name}: {err}");
        }
        assert_eq!(STUB_REGISTER_CALLS.load(Ordering::SeqCst), 1, "{name}");
    }
}

fn register_lenient_latest(parsers: &mut Parsers, _: &mut Upgraders) {
    parsers.insert(latest::VERSION.into(), |_| {
        Ok(Parsed::Latest(Box::default()))
    });
}

#[tokio::test]
async fn load_versions_strict_latest_parser() {
    // latest::register runs after the registrar, so the strict parser wins.
    let data = format!("{VERSION_TEST_AGENT}typo: true\n");
    let opts = LoadOptions::new().with_versions(Some(register_lenient_latest));
    let err = err_text(load_bytes(&data, opts).await);
    assert!(err.contains(r#"unknown field "typo""#), "{err}");
}

fn register_custom_version(parsers: &mut Parsers, _: &mut Upgraders) {
    parsers.insert("custom".into(), |_| {
        Ok(Parsed::Legacy {
            version: 0,
            doc: serde_yaml::Value::Null,
        })
    });
}

#[tokio::test]
async fn load_versions_incomplete_migration() {
    let opts = LoadOptions::new().with_versions(Some(register_custom_version));
    let err = err_text(load_bytes("version: custom\n", opts).await);
    assert!(
        err.contains("migrating config: migration did not produce latest.Config"),
        "{err}"
    );
}

fn register_failing_upgrader(_: &mut Parsers, upgraders: &mut Upgraders) {
    upgraders.push(|_, _| Err(ruagent_config::Error::msg("migration failed")));
}

#[tokio::test]
async fn load_versions_migration_error() {
    // Go checks errors.Is(err, failure); the Rust error carries text only.
    let opts = LoadOptions::new().with_versions(Some(register_failing_upgrader));
    let err = err_text(load_bytes(VERSION_TEST_AGENT, opts).await);
    assert_eq!(err, "migrating config: migration failed");
}

fn flavor_version_doc(from: &str, to: &str) -> String {
    format!("version: {from:?}\n{VERSION_TEST_AGENT}flavors:\n  selected:\n    version: {to:?}\n")
}

#[tokio::test]
async fn load_versions_flavor_selects_version() {
    // legacy=false rows; the legacy=true row is in the ignored test below.
    for (from, to) in [(latest::VERSION, "15"), ("15", latest::VERSION)] {
        let opts = LoadOptions::new().with_flavors(["selected"]);
        let res = load_bytes(&flavor_version_doc(from, to), opts).await;
        let label = format!("{from}-to-{to}/legacy=false");
        if to != latest::VERSION {
            let err = err_text(res);
            assert!(err.contains("unsupported config version: 15"), "{label}: {err}");
            continue;
        }
        let cfg = res.unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!(cfg.version, to, "{label}");
    }
}

#[tokio::test]
async fn load_versions_flavor_selects_version_legacy() {
    let opts = LoadOptions::new()
        .with_flavors(["selected"])
        .with_versions(Some(ruagent_config::legacy::register));
    let cfg = load_bytes(&flavor_version_doc(latest::VERSION, "15"), opts)
        .await
        .unwrap();
    assert_eq!(cfg.version, "15");
}

// ---------------------------------------------------------------------------
// removed_field_hint_test.go
//
// Go builds parsers with `versions(legacy.Register)`; the hint only reads the
// registered keys (field sets come from `field_names`), so a map with stub
// parsers for "0".."15" plus latest is equivalent.

fn all_version_parsers() -> Parsers {
    let mut parsers: Parsers = BTreeMap::new();
    for v in 0..=15 {
        parsers.insert(v.to_string(), dummy_parse);
    }
    parsers.insert(latest::VERSION.to_string(), dummy_parse);
    parsers
}

#[test]
fn removed_field_hint_field_removed_in_older_version() {
    let parsers = all_version_parsers();
    let hint = removed_field_hint(latest::VERSION, r#"unknown field "safer""#, &parsers)
        .unwrap_or_default();
    assert!(hint.contains("'safer'"), "{hint}");
    assert!(hint.contains("config version 14"), "{hint}");
    assert!(hint.contains("delete it from your config"), "{hint}");
    assert!(
        !hint.contains("update the top-level 'version' field"),
        "should not read like newer_version_hint's bump-the-version advice: {hint}"
    );
}

#[test]
fn removed_field_hint_field_never_existed() {
    let parsers = all_version_parsers();
    let hint = removed_field_hint(
        latest::VERSION,
        r#"unknown field "not_a_real_key_ever""#,
        &parsers,
    );
    assert_eq!(hint, None);
}

#[test]
fn removed_field_hint_field_still_valid() {
    let parsers = all_version_parsers();
    let hint = removed_field_hint(latest::VERSION, r#"unknown field "model""#, &parsers);
    assert_eq!(hint, None);
}

#[test]
fn removed_field_hint_non_unknown_field_error() {
    let parsers = all_version_parsers();
    let hint = removed_field_hint(latest::VERSION, "some other parse error", &parsers);
    assert_eq!(hint, None);
}

#[test]
fn removed_field_hint_non_numeric_version() {
    let parsers = all_version_parsers();
    let hint = removed_field_hint("not-a-version", r#"unknown field "safer""#, &parsers);
    assert_eq!(hint, None);
}

#[test]
fn schema_field_names_safer_only_in_v14() {
    let parsers = all_version_parsers();
    assert!(
        schema_field_names(&parsers, "14").contains("safer"),
        "safer should still be reachable from v14's schema"
    );
    assert!(
        !schema_field_names(&parsers, "15").contains("safer"),
        "safer was removed as of v15"
    );
    assert!(
        !schema_field_names(&parsers, latest::VERSION).contains("safer"),
        "safer must not be reachable from latest"
    );
    assert!(schema_field_names(&parsers, "11").contains("instruction_file"));
    assert!(schema_field_names(&parsers, latest::VERSION).contains("instruction_file"));
}

#[test]
fn schema_field_names_untagged_field_falls_back_to_lowercase_name() {
    let parsers = all_version_parsers();
    assert!(
        schema_field_names(&parsers, latest::VERSION).contains("name"),
        "AgentConfig.Name has no json/yaml tag and must fall back to its lowercased Go name"
    );
}

/// Not in Go: unregistered versions have no field set, so no hint fires.
#[test]
fn removed_field_hint_ignores_unregistered_versions() {
    let (parsers, _) = ruagent_config::versions::versions(None);
    assert!(schema_field_names(&parsers, "14").is_empty());
    assert_eq!(
        removed_field_hint(latest::VERSION, r#"unknown field "safer""#, &parsers),
        None
    );
}

// ---------------------------------------------------------------------------
// config_bom_test.go

const UTF8_BOM: &str = "\u{feff}";

#[tokio::test]
async fn load_utf8_bom() {
    let rows = [
        (
            "LF",
            "agents:\n  root:\n    model: openai/gpt-4o\n    instruction: hi\n".to_string(),
        ),
        (
            "CRLF",
            "agents:\r\n  root:\r\n    model: openai/gpt-4o\r\n    instruction: hi\r\n".to_string(),
        ),
        (
            "version first",
            format!(
                "version: \"{}\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: hi\n",
                latest::VERSION
            ),
        ),
    ];
    for (name, yaml) in rows {
        let want = load_bytes(&yaml, LoadOptions::new())
            .await
            .unwrap_or_else(|e| panic!("{name} plain: {e}"));
        let got = load_bytes(&format!("{UTF8_BOM}{yaml}"), LoadOptions::new())
            .await
            .unwrap_or_else(|e| panic!("{name} bom: {e}"));
        assert_eq!(want, got, "{name}");
    }
}

#[tokio::test]
async fn load_bom_only_at_start_is_stripped() {
    // A BOM-like sequence inside a value is content and must survive.
    let data = format!(
        "{UTF8_BOM}agents:\n  root:\n    model: openai/gpt-4o\n    instruction: \"keep \u{feff} this\"\n"
    );
    let cfg = load_bytes(&data, LoadOptions::new()).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "keep \u{feff} this");
}

#[test]
fn trim_utf8_bom_edge_cases() {
    assert_eq!(trim_utf8_bom(b""), b"");
    assert_eq!(trim_utf8_bom(b"\xef\xbb\xbf"), b"");
    // Only one BOM is stripped; a truncated BOM is left alone.
    assert_eq!(trim_utf8_bom(b"\xef\xbb\xbf\xef\xbb\xbfa"), b"\xef\xbb\xbfa");
    assert_eq!(trim_utf8_bom(b"\xef\xbba"), b"\xef\xbba");
}

// ---------------------------------------------------------------------------
// instruction_file_test.go

/// Go `writeConfigDir`: a temp dir with `agent.yaml` plus `files`.
fn write_config_dir(config_yaml: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("agent.yaml"), config_yaml).unwrap();
    for (name, content) in files {
        let full = dir.path().join(name);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    dir
}

/// A sibling of the config dir (the tests' "outside the config directory"),
/// itself inside a temp dir so nothing leaks into the system temp root.
struct Nested {
    _outer: tempfile::TempDir,
    config_dir: std::path::PathBuf,
}

fn write_nested_config_dir(config_yaml: &str, files: &[(&str, &str)]) -> Nested {
    let outer = tempfile::TempDir::new().unwrap();
    let config_dir = outer.path().join("cfg");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("agent.yaml"), config_yaml).unwrap();
    for (name, content) in files {
        let full = config_dir.join(name);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    std::fs::write(outer.path().join("secret.md"), "secret").unwrap();
    Nested {
        _outer: outer,
        config_dir,
    }
}

#[tokio::test]
async fn instruction_file_resolved() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: instructions/root.md\n";
    let dir = write_config_dir(
        cfg_yaml,
        &[("instructions/root.md", "You are a helpful assistant.\n")],
    );
    let cfg = load_path(&dir.path().join("agent.yaml")).await.unwrap();
    let agent = cfg.agents.first();
    assert_eq!(agent.instruction, "You are a helpful assistant.\n");
    // Cleared after resolution so the config is self-contained.
    assert!(agent.instruction_file.is_empty());
}

#[tokio::test]
async fn instruction_file_missing() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: instructions/missing.md\n";
    let dir = write_config_dir(cfg_yaml, &[]);
    let err = err_text(load_path(&dir.path().join("agent.yaml")).await);
    assert!(err.contains("root"), "{err}");
    assert!(err.contains("instruction_file"), "{err}");
    assert!(err.contains("instructions/missing.md"), "{err}");
}

#[tokio::test]
async fn instruction_file_rejects_traversal() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: ../secret.md\n";
    let n = write_nested_config_dir(cfg_yaml, &[]);
    let err = err_text(load_path(&n.config_dir.join("agent.yaml")).await);
    assert!(err.contains("local relative path"), "{err}");
    assert!(err.contains("../secret.md"), "{err}");
}

#[tokio::test]
async fn instruction_file_rejects_absolute_path() {
    let outside = tempfile::TempDir::new().unwrap();
    let abs = outside.path().join("outside.md");
    std::fs::write(&abs, "secret").unwrap();

    // Quoted (Go embeds it plain) so Windows backslashes stay literal.
    let cfg_yaml = format!(
        "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: '{}'\n",
        abs.display()
    );
    let dir = write_config_dir(&cfg_yaml, &[]);
    let err = err_text(load_path(&dir.path().join("agent.yaml")).await);
    assert!(err.contains("local relative path"), "{err}");
}

#[tokio::test]
async fn instruction_file_mutually_exclusive() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction: inline prompt\n    instruction_file: instructions/root.md\n";
    let dir = write_config_dir(cfg_yaml, &[("instructions/root.md", "from file")]);
    let err = err_text(load_path(&dir.path().join("agent.yaml")).await);
    assert!(err.contains("mutually exclusive"), "{err}");
}

#[tokio::test]
async fn instruction_file_parentless_source() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: instructions/root.md\n";
    // A bytes source has no directory to resolve the reference against.
    let ctx = Context::background();
    let src = new_bytes_source("config.yaml", cfg_yaml.as_bytes().to_vec());
    let err = err_text(load(&ctx, &*src, LoadOptions::new()).await);
    assert!(err.contains("local file-based configs"), "{err}");
}

#[cfg(unix)]
fn symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[tokio::test]
async fn instruction_file_rejects_symlink_escape() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: instructions/root.md\n";
    let n = write_nested_config_dir(cfg_yaml, &[]);
    std::fs::create_dir_all(n.config_dir.join("instructions")).unwrap();
    let outside = n.config_dir.parent().unwrap().join("outside.md");
    std::fs::write(&outside, "secret").unwrap();

    let link = n.config_dir.join("instructions").join("root.md");
    if let Err(e) = symlink_file(&outside, &link) {
        // Go: t.Skipf (Windows needs Developer Mode or admin for symlinks).
        eprintln!("skipping: symlink not supported: {e}");
        return;
    }
    let err = err_text(load_path(&n.config_dir.join("agent.yaml")).await);
    assert!(err.contains("instruction_file"), "{err}");
}

#[tokio::test]
async fn instruction_file_empty_string_ignored() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction: inline prompt\n    instruction_file: \"\"\n";
    let dir = write_config_dir(cfg_yaml, &[]);
    let cfg = load_path(&dir.path().join("agent.yaml")).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "inline prompt");
}

#[tokio::test]
async fn instruction_file_list_concatenated() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file:\n      - instructions/intro.md\n      - instructions/rules.md\n";
    let dir = write_config_dir(
        cfg_yaml,
        &[
            ("instructions/intro.md", "You are a helpful assistant."),
            ("instructions/rules.md", "Always be concise."),
        ],
    );
    let cfg = load_path(&dir.path().join("agent.yaml")).await.unwrap();
    let agent = cfg.agents.first();
    assert_eq!(
        agent.instruction,
        "You are a helpful assistant.\n\nAlways be concise."
    );
    assert!(agent.instruction_file.is_empty());
}

#[tokio::test]
async fn instruction_file_list_missing_file() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file:\n      - instructions/intro.md\n      - instructions/missing.md\n";
    let dir = write_config_dir(cfg_yaml, &[("instructions/intro.md", "hello")]);
    let err = err_text(load_path(&dir.path().join("agent.yaml")).await);
    assert!(err.contains("instructions/missing.md"), "{err}");
}

#[tokio::test]
async fn instruction_file_list_rejects_traversal() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file:\n      - instructions/intro.md\n      - ../secret.md\n";
    let n = write_nested_config_dir(cfg_yaml, &[("instructions/intro.md", "hello")]);
    let err = err_text(load_path(&n.config_dir.join("agent.yaml")).await);
    assert!(err.contains("local relative path"), "{err}");
    assert!(err.contains("../secret.md"), "{err}");
}

#[test]
fn instruction_file_single_element_marshals_as_scalar() {
    let one = latest::InstructionFiles(vec!["prompt.md".into()]);
    assert_eq!(
        serde_yaml::to_value(&one).unwrap(),
        serde_yaml::Value::String("prompt.md".into())
    );
    assert_eq!(serde_json::to_value(&one).unwrap(), serde_json::json!("prompt.md"));
}

#[test]
fn instruction_file_empty_marshals_as_null() {
    let empty = latest::InstructionFiles::default();
    assert_eq!(serde_yaml::to_value(&empty).unwrap(), serde_yaml::Value::Null);
    assert_eq!(serde_json::to_value(&empty).unwrap(), serde_json::Value::Null);
}

#[tokio::test]
async fn instruction_file_list_drops_empty_entries() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file:\n      - \"\"\n      - instructions/intro.md\n";
    let dir = write_config_dir(cfg_yaml, &[("instructions/intro.md", "hello")]);
    let cfg = load_path(&dir.path().join("agent.yaml")).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "hello");
}

#[tokio::test]
async fn instruction_file_list_all_empty_ignored() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction: inline prompt\n    instruction_file:\n      - \"\"\n";
    let dir = write_config_dir(cfg_yaml, &[]);
    let cfg = load_path(&dir.path().join("agent.yaml")).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "inline prompt");
}

// --- Edge cases (not in Go) ------------------------------------------------

#[tokio::test]
async fn instruction_file_unicode_content_and_path() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: instructions/ünï.md\n";
    let dir = write_config_dir(cfg_yaml, &[("instructions/ünï.md", "héllo 世界 🚀")]);
    let cfg = load_path(&dir.path().join("agent.yaml")).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "héllo 世界 🚀");
}

#[tokio::test]
async fn instruction_file_backslash_subdir_resolves() {
    let cfg_yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    description: test agent\n    instruction_file: 'instructions\\root.md'\n";
    let dir = write_config_dir(cfg_yaml, &[("instructions/root.md", "from file")]);
    let res = load_path(&dir.path().join("agent.yaml")).await;
    if cfg!(windows) {
        assert_eq!(res.unwrap().agents.first().instruction, "from file");
    } else {
        // On Unix a backslash is a filename character, not a separator.
        let _ = res;
    }
}

#[tokio::test]
async fn load_malformed_yaml_errors() {
    let err = err_text(load_bytes("agents: [unclosed\n", LoadOptions::new()).await);
    assert!(
        err.starts_with("looking for version in config file"),
        "{err}"
    );
}

#[test]
fn sniff_version_forms() {
    assert_eq!(sniff_version(b"").unwrap(), "");
    assert_eq!(sniff_version(b"agents: {}\n").unwrap(), "");
    assert_eq!(sniff_version(b"version: null\n").unwrap(), "");
    assert_eq!(sniff_version(b"version: 16\n").unwrap(), "16");
    assert_eq!(sniff_version(b"version: '7'\n").unwrap(), "7");
    assert!(sniff_version(b"- a\n").is_err());
    assert!(sniff_version(b"version: [1]\n").is_err());
}

#[test]
fn is_local_cases() {
    for (path, want) in [
        ("", false),
        ("a.md", true),
        ("dir/a.md", true),
        ("./a.md", true),
        ("dir/../a.md", true),
        ("../a.md", false),
        ("dir/../../a.md", false),
        ("/etc/passwd", false),
        ("\\share\\a.md", false),
    ] {
        assert_eq!(is_local(path), want, "{path:?}");
    }
    if cfg!(windows) {
        assert!(!is_local("C:\\a.md"), "drive absolute");
        assert!(!is_local("C:a.md"), "drive relative");
    }
}
