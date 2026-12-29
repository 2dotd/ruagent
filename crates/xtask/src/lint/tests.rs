//! Ports of docker-agent `lint/*_test.go` for the cops that carry over.
//! Go fixtures are Go snippets run through `coptest.Run[Named]`; here they
//! are the equivalent Rust snippets run through [`run_named`].

use std::path::Path;

use pretty_assertions::assert_eq;

use super::atomic_state_write::AtomicStateWrite;
use super::config_versions_registered::{ConfigVersionsRegistered, LEGACY, VERSIONS};
use super::environment_variable_prefix::EnvironmentVariablePrefix;
use super::hook_builtins::{
    hook_builtins_in_reference, hook_builtins_in_schema, HookBuiltinsDocumented,
    HookBuiltinsRegistered, BUILTINS,
};
use super::http_client_transport::HttpClientTransport;
use super::state_path_via_paths_package::StatePathViaPathsPackage;
use super::tool_arguments_via_aijson::ToolArgumentsViaAijson;
use super::toolset_schema_registry_sync::{registry_keys, ToolsetSchemaRegistrySync, REGISTRY};
use super::*;

fn run(cop: &dyn Cop, path: &str, src: &str) -> Vec<Offense> {
    run_named(cop, Path::new("/nonexistent"), path, src)
}

/// Go `coptest.Run` (default file name).
fn run_default(cop: &dyn Cop, src: &str) -> Vec<Offense> {
    run(cop, "crates/foo/src/lib.rs", src)
}

// ---- state_path_via_paths_package_test.go ----

#[test]
fn state_path_flags_hardcoded_cagent() {
    let src = r#"fn state_dir(home: &Path) -> PathBuf { home.join(".cagent").join("history") }"#;
    let o = run(
        &StatePathViaPathsPackage,
        "crates/history/src/history.rs",
        src,
    );
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].cop, "Lint/StatePathViaPathsPackage");
}

#[test]
fn state_path_flags_direct_dot_cagent() {
    assert_eq!(
        run(
            &StatePathViaPathsPackage,
            "crates/content/src/store.rs",
            r#"const DIR: &str = ".cagent";"#
        )
        .len(),
        1
    );
}

#[test]
fn state_path_allows_paths_package() {
    let src = r#"const DOT_CAGENT: &str = ".cagent";"#;
    assert!(run(
        &StatePathViaPathsPackage,
        "crates/support/src/paths.rs",
        src
    )
    .is_empty());
    assert!(run(
        &StatePathViaPathsPackage,
        "crates/support/src/paths/mod.rs",
        src
    )
    .is_empty());
}

#[test]
fn state_path_allows_tests() {
    let src = r#"const EXPECTED: &str = ".cagent";"#;
    assert!(run(
        &StatePathViaPathsPackage,
        "crates/history/src/history_tests.rs",
        src
    )
    .is_empty());
    // Rust-specific: inline #[cfg(test)] modules are test code too.
    let inline = r#"#[cfg(test)] mod tests { const EXPECTED: &str = ".cagent"; }"#;
    assert!(run(
        &StatePathViaPathsPackage,
        "crates/history/src/lib.rs",
        inline
    )
    .is_empty());
}

#[test]
fn state_path_ignores_unrelated_strings() {
    assert!(run(
        &StatePathViaPathsPackage,
        "crates/foo/src/foo.rs",
        r#"const DIR: &str = "something-else";"#
    )
    .is_empty());
}

// ---- environment_variable_prefix_test.go ----

#[test]
fn env_prefix_flags_unpaired_legacy_name() {
    let o = run_default(
        &EnvironmentVariablePrefix,
        r#"fn f() -> Option<String> { std::env::var("CAGENT_PPROF_ADDR").ok() }"#,
    );
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].cop, "Lint/EnvironmentVariablePrefix");
    assert!(o[0].message.contains("DOCKER_AGENT_PPROF_ADDR"));
}

#[test]
fn env_prefix_allows_legacy_alias() {
    let src = r#"const CURRENT: &str = "DOCKER_AGENT_CONFIG_DIR"; const LEGACY: &str = "CAGENT_CONFIG_DIR";"#;
    assert!(run_default(&EnvironmentVariablePrefix, src).is_empty());
}

#[test]
fn env_prefix_requires_matching_alias() {
    let src =
        r#"const CURRENT: &str = "DOCKER_AGENT_OTHER"; const LEGACY: &str = "CAGENT_CONFIG_DIR";"#;
    assert_eq!(run_default(&EnvironmentVariablePrefix, src).len(), 1);
}

#[test]
fn env_prefix_allows_internal_askpass_variables() {
    let src = r#"const SOCKET: &str = "CAGENT_ASKPASS_SOCKET"; const TOKEN: &str = "CAGENT_ASKPASS_TOKEN";"#;
    assert!(run_default(&EnvironmentVariablePrefix, src).is_empty());
}

#[test]
fn env_prefix_ignores_non_environment_strings() {
    let src = r#"const A: &str = "CAGENT_"; const B: &str = "CAGENT_mixed_case"; const C: &str = "prefix CAGENT_FOO";"#;
    assert!(run_default(&EnvironmentVariablePrefix, src).is_empty());
}

// ---- atomic_state_write_test.go ----

#[test]
fn atomic_write_flags_marshalled_data() {
    let src = r#"
fn save(path: &Path, v: &Value) -> Result<()> {
    let data = serde_json::to_vec_pretty(v)?;
    std::fs::write(path, data)?;
    Ok(())
}"#;
    let o = run_default(&AtomicStateWrite, src);
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].cop, "Lint/AtomicStateWrite");
    assert_eq!(o[0].line, 4);
}

#[test]
fn atomic_write_flags_marshal_directly() {
    let src = r#"fn save(path: &Path, v: &Value) { let _ = fs::write(path, serde_json::to_string(v).unwrap()); }"#;
    assert_eq!(run_default(&AtomicStateWrite, src).len(), 1);
    // Rust-specific: async writes and yaml are covered too.
    let tokio = r#"async fn save(p: &Path, v: &Cfg) { let s = serde_yaml::to_string(v).unwrap(); tokio::fs::write(p, s.as_bytes()).await.unwrap(); }"#;
    assert_eq!(run_default(&AtomicStateWrite, tokio).len(), 1);
}

#[test]
fn atomic_write_allows_non_marshalled_data() {
    assert!(run_default(
        &AtomicStateWrite,
        r#"fn save(p: &Path) { std::fs::write(p, b"hello\n").unwrap(); }"#
    )
    .is_empty());
}

#[test]
fn atomic_write_allows_tests() {
    let src = r#"#[test] fn save() { let data = serde_json::to_vec(&1).unwrap(); std::fs::write("/tmp/x", data).unwrap(); }"#;
    assert!(run_default(&AtomicStateWrite, src).is_empty());
    let fn_src = r#"fn save() { let data = serde_json::to_vec(&1).unwrap(); std::fs::write("/tmp/x", data).unwrap(); }"#;
    assert!(run(&AtomicStateWrite, "crates/foo/src/foo_tests.rs", fn_src).is_empty());
}

#[test]
fn atomic_write_allows_atomicfile_package() {
    let src = r#"fn internal_save(p: &Path, v: &Value) { let data = serde_json::to_vec(v).unwrap(); std::fs::write(p, data).unwrap(); }"#;
    assert!(run(&AtomicStateWrite, "crates/support/src/atomicfile.rs", src).is_empty());
    assert!(run(
        &AtomicStateWrite,
        "crates/support/src/atomicfile/impl.rs",
        src
    )
    .is_empty());
}

#[test]
fn atomic_write_binding_is_function_scoped() {
    // `data` is marshalled in another function: not this one's state.
    let src = r#"
fn a(v: &Value) { let data = serde_json::to_vec(v).unwrap(); drop(data); }
fn b(p: &Path, data: Vec<u8>) { std::fs::write(p, data).unwrap(); }"#;
    assert!(run_default(&AtomicStateWrite, src).is_empty());
}

// ---- tool_arguments_via_aijson_test.go ----

#[test]
fn tool_args_flags_json_unmarshal() {
    let src = r#"fn f(tool_call: &ToolCall) -> Result<Args> { Ok(serde_json::from_str(&tool_call.function.arguments)?) }"#;
    let o = run_default(&ToolArgumentsViaAijson, src);
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].cop, "Lint/ToolArgumentsViaAIJSON");
    assert!(o[0].message.contains("tools.UnmarshalToolArguments"));
}

#[test]
fn tool_args_flags_aliased_imports() {
    let src = r#"use serde_json as json; fn f(tc: &agenttools::ToolCall) { let _: Value = json::from_slice(tc.function.arguments.as_bytes()).unwrap(); }"#;
    assert_eq!(run_default(&ToolArgumentsViaAijson, src).len(), 1);
}

#[test]
fn tool_args_allows_shared_decoder() {
    let src = r#"fn f(tool_call: &ToolCall, schema: &Value) -> Args { unmarshal_tool_arguments(tool_call, schema).unwrap() }"#;
    assert!(run_default(&ToolArgumentsViaAijson, src).is_empty());
}

#[test]
fn tool_args_flags_function_arguments_shape() {
    let src = r#"
struct FunctionCall { arguments: String }
struct Call { function: FunctionCall }
fn f(call: Call) { let _: Value = serde_json::from_str(&call.function.arguments).unwrap(); }"#;
    assert_eq!(run_default(&ToolArgumentsViaAijson, src).len(), 1);
}

#[test]
fn tool_args_ignores_ordinary_json() {
    assert!(run_default(
        &ToolArgumentsViaAijson,
        r#"fn f(raw: &str) { let _: Value = serde_json::from_str(raw).unwrap(); }"#
    )
    .is_empty());
}

// ---- http_client_transport_test.go ----

#[test]
fn http_flags_bare_client() {
    let o = run(
        &HttpClientTransport,
        "crates/foo/src/foo.rs",
        "fn c() -> reqwest::Client { reqwest::Client::new() }",
    );
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].cop, "Lint/HTTPClientTransport");
    assert_eq!(o[0].severity, Severity::Warning);
}

#[test]
fn http_flags_default_client_and_shortcut() {
    // Go: a client with only a Timeout still uses the default transport;
    // the Rust analogues are `Client::default()` and `reqwest::get`.
    let src = "use reqwest::Client; fn c() -> Client { Client::default() } async fn g() { let _ = reqwest::get(\"u\").await; }";
    assert_eq!(
        run(&HttpClientTransport, "crates/foo/src/foo.rs", src).len(),
        2
    );
}

#[test]
fn http_allows_explicit_builder() {
    let src = "fn c() -> reqwest::Client { reqwest::Client::builder().user_agent(\"x\").build().unwrap() }";
    assert!(run(&HttpClientTransport, "crates/foo/src/foo.rs", src).is_empty());
}

#[test]
fn http_allows_httpclient_package() {
    let src = "pub fn new_http_client() -> reqwest::Client { reqwest::Client::new() }";
    assert!(run(
        &HttpClientTransport,
        "crates/platform/src/httpclient/client.rs",
        src
    )
    .is_empty());
}

#[test]
fn http_allows_tests() {
    let src = "#[tokio::test] async fn foo() { let _ = reqwest::Client::new(); }";
    assert!(run(&HttpClientTransport, "crates/foo/src/foo.rs", src).is_empty());
    let fn_src = "fn foo() { let _ = reqwest::Client::new(); }";
    assert!(run(&HttpClientTransport, "crates/foo/tests/it.rs", fn_src).is_empty());
}

#[test]
fn http_allows_fake_package() {
    assert!(run(
        &HttpClientTransport,
        "crates/fake/src/proxy.rs",
        "fn c() { let _ = reqwest::Client::new(); }"
    )
    .is_empty());
}

#[test]
fn http_ignores_unrelated_client_types() {
    // `Client::new()` from another crate in a file that also names reqwest.
    let src =
        "use rmcp::Client; fn c() { let _ = Client::new(); let _: Option<reqwest::Url> = None; }";
    assert!(run(&HttpClientTransport, "crates/foo/src/foo.rs", src).is_empty());
}

// ---- config_versions_registered_test.go ----

const LEGACY_OK: &str = r#"
const LAST: u32 = 2;
parsers!(0 => parse_v0, 1 => parse_v1, 2 => parse_v2);
upgraders!(0 => upgrade_v0, 1 => upgrade_v1, 2 => upgrade_v2);
"#;

#[test]
fn config_versions_registered() {
    assert!(run(&ConfigVersionsRegistered, LEGACY, LEGACY_OK).is_empty());
    let missing = LEGACY_OK.replace(", 2 => parse_v2", "");
    let o = run(&ConfigVersionsRegistered, LEGACY, &missing);
    assert_eq!(o.len(), 1);
    assert!(o[0].message.contains("v2"));
    assert!(!o[0].message.contains("latest"));

    let ok = "pub fn versions() { let _ = latest::register(&mut p, &mut u); }";
    assert!(run(&ConfigVersionsRegistered, VERSIONS, ok).is_empty());
    let o = run(&ConfigVersionsRegistered, VERSIONS, "pub fn versions() {}");
    assert_eq!(o.len(), 1);
    assert!(o[0].message.contains("latest"));
}

#[test]
fn config_version_tables_must_agree() {
    // Go TestConfigVersionBridge: the migration chain must reach the newest
    // frozen version and each entry must use its own version's function.
    let wrong_fn = LEGACY_OK.replace("2 => upgrade_v2", "2 => upgrade_v1");
    let o = run(&ConfigVersionsRegistered, LEGACY, &wrong_fn);
    assert_eq!(o.len(), 1);
    assert!(o[0].message.contains("upgraders") && o[0].message.contains("v2"));
    let bumped = LEGACY_OK.replace("LAST: u32 = 2", "LAST: u32 = 3");
    assert_eq!(run(&ConfigVersionsRegistered, LEGACY, &bumped).len(), 2);
}

#[test]
fn config_versions_ignores_other_files() {
    assert!(run(
        &ConfigVersionsRegistered,
        "crates/config/src/lib.rs",
        "pub fn versions() {}"
    )
    .is_empty());
}

// ---- hook_builtins_registered_test.go / hook_builtins_documented_test.go ----

fn hooks_tree(names: &str, schema: Option<&str>) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("crates/hooks/src/builtins");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("names.rs"), names).unwrap();
    if let Some(s) = schema {
        std::fs::write(root.path().join("agent-schema.json"), s).unwrap();
    }
    root
}

#[test]
fn hook_builtins_registered() {
    let root = hooks_tree(
        r#"pub const ADD_DATE: &str = "add_date"; pub const ADD_CONTEXT: &str = "add_context";"#,
        None,
    );
    let ok = "fn register_portable(r: &Registry) { r.register_builtin(ADD_DATE, f); } pub fn register(r: &Registry) { r.register_builtin(ADD_CONTEXT, g); }";
    assert!(run_named(&HookBuiltinsRegistered, root.path(), BUILTINS, ok).is_empty());
    let missing = "pub fn register(r: &Registry) { r.register_builtin(ADD_CONTEXT, g); }";
    let o = run_named(&HookBuiltinsRegistered, root.path(), BUILTINS, missing);
    assert_eq!(o.len(), 1);
    assert!(o[0].message.contains("ADD_DATE"));
}

const SCHEMA: &str = r#"{"definitions": {"HookDefinition": {"properties": {"type": {"description": "Types: 'command', 'builtin'. Builtins: 'add_date' (date), 'http_post' (POST). Args include 'full'."}}}}}"#;

#[test]
fn hook_builtins_in_schema_names() {
    let root = hooks_tree("", Some(SCHEMA));
    let names = hook_builtins_in_schema(&root.path().join("agent-schema.json")).unwrap();
    assert!(names.contains("add_date"));
    assert!(names.contains("http_post"));
    assert!(!names.contains("snapshot"));
}

#[test]
fn hook_builtins_in_reference_names() {
    let text = "| Builtin | Event |\n| --- | --- |\n| `add_date` | `turn_start` |\n\n| Event | Description |\n| --- | --- |\n| `snapshot` | Other table |\n";
    let names = hook_builtins_in_reference(text);
    assert!(names.contains("add_date"));
    assert!(!names.contains("snapshot"));
}

#[test]
fn hook_builtins_documented_reports_schema_gaps() {
    let root = hooks_tree(
        r#"pub const ADD_DATE: &str = "add_date"; pub const UNLOAD: &str = "unload";"#,
        Some(SCHEMA),
    );
    let o = run_named(
        &HookBuiltinsDocumented,
        root.path(),
        BUILTINS,
        "pub fn register() {}",
    );
    assert_eq!(o.len(), 1);
    assert_eq!(
        o[0].message,
        "agent-schema.json is missing hook builtin(s): unload"
    );
}

// ---- toolset_schema_registry_sync_test.go ----

#[test]
fn toolset_sync_ignores_other_files() {
    let src = r#"pub fn default_toolset_creators() -> HashMap<String, C> { HashMap::from([("shell".to_string(), c())]) }"#;
    assert!(run_default(&ToolsetSchemaRegistrySync, src).is_empty());
}

#[test]
fn toolset_registry_keys_extraction() {
    let src = r#"pub fn default_toolset_creators() -> HashMap<String, C> {
        HashMap::from([("shell".to_string(), a()), ("fetch".into(), b()), (String::from("api"), c())])
    }"#;
    let (keys, _) = registry_keys(&parse(src).unwrap()).unwrap();
    assert_eq!(
        keys.into_iter().collect::<Vec<_>>(),
        ["api", "fetch", "shell"]
    );
}

#[test]
fn toolset_sync_flags_both_directions() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("agent-schema.json"),
        r#"{"definitions": {"Toolset": {"anyOf": [{"properties": {"type": {"enum": ["shell", "dead"]}}}]}}}"#,
    )
    .unwrap();
    let src = r#"pub fn default_toolset_creators() -> M { M::from([("shell".to_string(), a()), ("fresh".to_string(), b())]) }"#;
    let o = run_named(&ToolsetSchemaRegistrySync, root.path(), REGISTRY, src);
    let msgs: Vec<&str> = o.iter().map(|o| o.message.as_str()).collect();
    assert_eq!(
        msgs,
        [
            "toolset type(s) registered but missing from agent-schema.json: fresh",
            "agent-schema.json toolset type(s) not in default_toolset_creators(): dead",
        ]
    );
}

// ---- configpath_test.go / shared_cops_test.go / registrations_test.go ----

#[test]
fn test_path_detection() {
    for p in [
        "crates/a/tests/x.rs",
        "crates/a/src/x_test.rs",
        "crates/a/src/x_tests.rs",
        "crates/a/src/tests.rs",
        "crates/a/benches/b.rs",
    ] {
        assert!(is_test_path(p), "{p}");
    }
    for p in [
        "crates/a/src/lib.rs",
        "crates/a/src/contest.rs",
        "crates/a/src/testing.rs",
    ] {
        assert!(!is_test_path(p), "{p}");
    }
    assert!(under_dir("crates/fake/src/a.rs", "crates/fake"));
    assert!(!under_dir("crates/faker/src/a.rs", "crates/fake"));
}

#[test]
fn allow_marker_suppresses_offense() {
    let src = "fn f() {\n    // lint:allow(Lint/StatePathViaPathsPackage)\n    let _ = \".cagent\";\n    let _ = \".cagent\"; // lint:allow(Lint/StatePathViaPathsPackage)\n}";
    assert!(run_default(&StatePathViaPathsPackage, src).is_empty());
    // The marker is per cop.
    assert_eq!(
        run_default(
            &StatePathViaPathsPackage,
            &src.replace("StatePath", "Other")
        )
        .len(),
        2
    );
}

#[test]
fn registrations_are_unique() {
    let names: Vec<&str> = cops().iter().map(|c| c.name()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), names.len());
    assert!(names.iter().all(|n| n.starts_with("Lint/")));
}

#[test]
fn baseline_filters_known_offenses() {
    let o = Offense {
        cop: "Lint/X",
        severity: Severity::Error,
        path: "crates/a/src/b.rs".into(),
        line: 1,
        message: String::new(),
    };
    assert_eq!(
        new_offenses(std::slice::from_ref(&o), "# c\nLint/X crates/a/src/b.rs\n").len(),
        0
    );
    assert_eq!(
        new_offenses(std::slice::from_ref(&o), "Lint/X crates/a/src/c.rs").len(),
        1
    );
}

/// The integration run (Go: `task lint`): no offenses beyond the baseline.
#[test]
fn repo_is_lint_clean() {
    let root = repo_root();
    let offenses = super::run(&root, &[std::path::PathBuf::from("crates")], &cops()).unwrap();
    let fresh: Vec<String> = new_offenses(&offenses, BASELINE)
        .iter()
        .map(|o| o.to_string())
        .collect();
    assert!(fresh.is_empty(), "new lint offenses:\n{}", fresh.join("\n"));
}

// ---- hook_config_sync / otel_tracer_name / tui_view_purity / tui_key_bindings ----

#[test]
fn hook_config_sync_reports_both_directions() {
    use super::hook_config_sync::{HookConfigSync, CONFIG, HOOK_TYPES};
    let root = tempfile::tempdir().unwrap();
    let types = root.path().join(HOOK_TYPES);
    std::fs::create_dir_all(types.parent().unwrap()).unwrap();
    std::fs::write(&types, "string_type!(\n    EventType {\n        PRE_TOOL_USE = \"pre_tool_use\",\n        STOP = \"stop\",\n        PRE_TOOL_USE_PRE_YOLO = \"pre_tool_use_pre_yolo\",\n    }\n);\n").unwrap();
    let ok = "pub struct HooksConfig { pub pre_tool_use: M, #[serde(rename = \"stop\")] pub on_stop: D }";
    assert!(run_named(&HookConfigSync, root.path(), CONFIG, ok).is_empty());
    let bad = "pub struct HooksConfig { pub pre_tool_use: M, pub extra: D }";
    let msgs: Vec<String> = run_named(&HookConfigSync, root.path(), CONFIG, bad)
        .into_iter()
        .map(|o| o.message)
        .collect();
    assert_eq!(msgs.len(), 2);
    assert!(msgs[0].contains("STOP=\"stop\""));
    assert!(msgs[1].contains("extra json:\"extra\""));
}

// Go TestOTelTracerName{FlagsCagent, FlagsWrongName, AllowsVersionAppName}.
#[test]
fn otel_tracer_names() {
    use super::otel_tracer_name::OtelTracerName;
    let cagent = run_default(
        &OtelTracerName,
        r#"fn t() { let _ = global::tracer("cagent"); }"#,
    );
    assert!(cagent[0].message.contains("APP_NAME"));
    assert_eq!(
        run_default(
            &OtelTracerName,
            r#"fn t() { let _ = global::tracer("other"); }"#
        )
        .len(),
        1
    );
    assert!(run_default(
        &OtelTracerName,
        "fn t() { let _ = global::tracer(APP_NAME); }"
    )
    .is_empty());
    let scoped = r#"const NAME: &str = "github.com/docker/docker-agent/pkg/telemetry/genai"; fn t() { let _ = global::tracer(NAME); }"#;
    assert!(run_default(&OtelTracerName, scoped).is_empty());
    let local_bad = r#"const NAME: &str = "mine"; fn t() { let _ = global::tracer(NAME); }"#;
    assert_eq!(run_default(&OtelTracerName, local_bad).len(), 1);
}

#[test]
fn tui_view_purity_flags_receiver_writes() {
    use super::tui::TuiViewPurity;
    let path = "crates/tui/src/c.rs";
    let bad = "impl M { fn view(&mut self) -> String { self.n = 1; String::new() } }";
    assert_eq!(run(&TuiViewPurity, path, bad).len(), 1);
    let cache = "impl M { fn view(&mut self) -> String { self.zones = Vec::new(); self.zones.push(1); String::new() } }";
    assert!(run(&TuiViewPurity, path, cache).is_empty());
    assert!(run(
        &TuiViewPurity,
        path,
        "impl M { fn update(&mut self) -> String { self.n = 1; String::new() } }"
    )
    .is_empty());
    assert!(run(&TuiViewPurity, "crates/core/src/c.rs", bad).is_empty());
}

// Go TestTUIKeyBindings{FlagsNamedKeyStringCases, FlagsModifiedNamedKeyStringCases,
// AllowsRuneKeyStringCases, FlagsNamedKeyComparisons, AllowsRuneKeyComparisons,
// AllowsNonStringSwitches, IgnoresFilesOutsideTUI}.
#[test]
fn tui_key_bindings() {
    use super::tui::TuiKeyBindings;
    let path = "crates/tui/src/d.rs";
    let named = r#"fn u(msg: K) { match msg.to_string().as_str() { "enter" | "ctrl+c" => {}, "x" => {}, _ => {} } }"#;
    assert_eq!(run(&TuiKeyBindings, path, named).len(), 2);
    assert_eq!(
        run(
            &TuiKeyBindings,
            path,
            r#"fn u(msg: K) { if msg.to_string() == "esc" {} }"#
        )
        .len(),
        1
    );
    assert!(run(
        &TuiKeyBindings,
        path,
        r#"fn u(msg: K) { if msg.to_string() == "r" {} }"#
    )
    .is_empty());
    assert!(run(
        &TuiKeyBindings,
        path,
        r#"fn u(s: &str) { match s { "enter" => {}, _ => {} } }"#
    )
    .is_empty());
    assert!(run(
        &TuiKeyBindings,
        "crates/core/src/d.rs",
        r#"fn u(m: K) { if m.to_string() == "esc" {} }"#
    )
    .is_empty());
}

// Go TestSilentLimitedRead (key rows).
#[test]
fn silent_limited_read() {
    use super::silent_limited_read::SilentLimitedRead;
    let bad = "fn f(r: R, p: &Path) { let mut b = Vec::new(); r.take(10).read_to_end(&mut b).unwrap(); fs::write(p, &b).unwrap(); }";
    assert_eq!(run_default(&SilentLimitedRead, bad).len(), 1);
    let probe = "fn f(r: R, p: &Path) { let mut b = Vec::new(); r.take(LIMIT + 1).read_to_end(&mut b).unwrap(); fs::write(p, &b).unwrap(); }";
    assert!(run_default(&SilentLimitedRead, probe).is_empty());
    let checked = "fn f(r: R, p: &Path) { let mut b = Vec::new(); r.take(10).read_to_end(&mut b).unwrap(); if b.len() >= 10 { return; } fs::write(p, &b).unwrap(); }";
    assert!(run_default(&SilentLimitedRead, checked).is_empty());
    let no_sink = "fn f(r: R) -> Vec<u8> { let mut b = Vec::new(); r.take(10).read_to_end(&mut b).unwrap(); b }";
    assert!(run_default(&SilentLimitedRead, no_sink).is_empty());
}

// Go TestSessionStateAccessors.
#[test]
fn session_state_accessors() {
    use super::session_state_accessors::SessionStateAccessors;
    let src = "fn f(s: &mut Session) { s.agent_model_overrides.clear(); let _ = s.title.clone(); }";
    let o = run_default(&SessionStateAccessors, src);
    assert_eq!(o.len(), 1);
    assert!(o[0].message.contains("set_agent_model_override"));
    assert!(run(
        &SessionStateAccessors,
        "crates/runtime/src/session/mod.rs",
        src
    )
    .is_empty());
}
