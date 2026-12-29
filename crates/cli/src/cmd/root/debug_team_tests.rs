//! Key paths of `cmd/root/debug_tool_test.go` and `debug_test.go`.

use std::collections::HashMap;

use super::*;
use crate::compat::environment::MapEnvProvider;

/// Go `debugToolConfig`.
const DEBUG_TOOL_CONFIG: &str = r#"
agents:
  root:
    model: test
    toolsets:
      - type: think
      - type: filesystem
        tools: [read_file]
  helper:
    model: test
    toolsets:
      - type: filesystem
        tools: [read_multiple_files]
        defer: true
models:
  test:
    provider: openai
    model: gpt-4o
    max_tokens: 100
"#;

struct Fixture {
    _dir: tempfile::TempDir,
    path: String,
    rc: RuntimeConfig,
}

fn fixture(cfg: &str) -> Fixture {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(&path, cfg).unwrap();
    std::fs::write(dir.path().join("hello.txt"), "hello from a tool").unwrap();
    let rc = RuntimeConfig {
        working_dir: dir.path().to_string_lossy().into_owned(),
        env_provider_for_tests: Some(Arc::new(MapEnvProvider::new(HashMap::from([(
            "OPENAI_API_KEY".to_string(),
            "test-key".to_string(),
        )])))),
        ..Default::default()
    };
    Fixture {
        path: path.to_string_lossy().into_owned(),
        _dir: dir,
        rc,
    }
}

fn run_tool_args(
    f: &Fixture,
    agent: &str,
    tool: &str,
    params: Option<&str>,
    json: bool,
    no_hook: bool,
) -> (String, String, Result<()>) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let res = run_tool(
        &Context::background(),
        &mut out,
        &mut err,
        &f.rc,
        ToolArgs {
            agent_file: &f.path,
            tool_name: tool,
            parameters: params,
            agent,
            json,
            no_hook,
        },
    );
    (
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
        res,
    )
}

/// Go `TestDebugToolCommand` (main rows).
#[test]
fn debug_tool_command_rows() {
    let f = fixture(DEBUG_TOOL_CONFIG);
    let ok_rows = [
        (
            "",
            "think",
            Some(r#"{"thought":"testing tools"}"#),
            "Thoughts:\ntesting tools\n",
        ),
        // Go row "default parameters" (`think` with `{}`) is skipped: the Rust
        // think tool requires `thought` (ruagent-tools serde deviation).
        (
            "",
            "read_file",
            Some(r#"{"path":"hello.txt"}"#),
            "hello from a tool",
        ),
        (
            "helper",
            "read_multiple_files",
            Some(r#"{"paths":["hello.txt"]}"#),
            "=== hello.txt ===\nhello from a tool\n",
        ),
    ];
    for (agent, tool, params, want) in ok_rows {
        let (out, _, res) = run_tool_args(&f, agent, tool, params, false, false);
        res.unwrap_or_else(|e| panic!("{tool}: {e}"));
        assert_eq!(out.trim_end(), want.trim_end(), "{tool}");
    }
    let err_rows = [
        ("missing", "think", None, "agent not found: missing"),
        (
            "",
            "read_multiple_files",
            None,
            r#"tool "read_multiple_files" not found for agent "root""#,
        ),
        (
            "",
            "write_file",
            Some(r#"{"path":"hello.txt","content":"overwrite"}"#),
            r#"tool "write_file" not found for agent "root""#,
        ),
        ("", "think", Some("{"), "parameters must be a JSON object"),
        (
            "",
            "think",
            Some("null"),
            "parameters must be a JSON object, not null",
        ),
    ];
    for (agent, tool, params, want) in err_rows {
        let (_, _, res) = run_tool_args(&f, agent, tool, params, false, false);
        let err = res.expect_err(tool).to_string();
        assert!(err.contains(want), "{tool}: {err}");
    }
    assert_eq!(
        std::fs::read_to_string(f._dir.path().join("hello.txt")).unwrap(),
        "hello from a tool",
        "a filtered tool must never run"
    );
}

/// Go `TestDebugToolCommand_JSON`: the full result is printed as JSON.
#[test]
fn debug_tool_command_json() {
    let f = fixture(DEBUG_TOOL_CONFIG);
    let (out, _, res) = run_tool_args(&f, "", "think", Some(r#"{"thought":"x"}"#), true, true);
    res.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["output"], "Thoughts:\nx");
    assert!(v.get("isError").is_none());
}

/// Go `TestDebugToolCommand_InputHookBlocksExecution`: a tool_input_transform
/// denial stops the call before the tool runs.
#[test]
fn debug_tool_input_hook_blocks_execution() {
    let cfg = r#"
agents:
  root:
    model: test
    toolsets:
      - type: filesystem
        tools: [write_file]
    hooks:
      tool_input_transform:
        - matcher: write_file
          hooks:
            - type: command
              command: "echo denied >&2; exit 2"
models:
  test:
    provider: openai
    model: gpt-4o
"#;
    let f = fixture(cfg);
    let (_, _, res) = run_tool_args(
        &f,
        "",
        "write_file",
        Some(r#"{"path":"hello.txt","content":"overwrite"}"#),
        false,
        false,
    );
    let err = res.expect_err("blocked").to_string();
    assert!(
        err.contains(r#"tool "write_file" blocked by a tool_input_transform hook"#),
        "{err}"
    );
    assert_eq!(
        std::fs::read_to_string(f._dir.path().join("hello.txt")).unwrap(),
        "hello from a tool"
    );
}

/// Go `TestDebugToolsetsCommand_IncludesDeferredTools` (JSON contract).
#[test]
fn debug_toolsets_json_includes_deferred_tools() {
    let f = fixture(DEBUG_TOOL_CONFIG);
    let mut out = Vec::new();
    run_toolsets(&Context::background(), &mut out, &f.rc, &f.path, true).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let agents: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["agent"].as_str().unwrap())
        .collect();
    assert_eq!(agents, ["root", "helper"]);
    let helper_tools: Vec<&str> = v[1]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        helper_tools.contains(&"read_multiple_files"),
        "{helper_tools:?}"
    );
    assert!(v[0]["tools"][0].get("outputSchema").is_some());

    let mut out = Vec::new();
    run_toolsets(&Context::background(), &mut out, &f.rc, &f.path, false).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("tool(s) for root:\n + think - "), "{text}");
}

/// Go `TestDebugConfig_*`: flavors are applied then dropped from the output.
#[test]
fn debug_config_applies_and_drops_flavors() {
    let cfg = r#"
agents:
  root:
    model: openai/gpt-4o
    instruction: base
flavors:
  terse:
    agents:
      root:
        instruction: terse
"#;
    let f = fixture(cfg);
    let mut out = Vec::new();
    run_config(&Context::background(), &mut out, &f.rc, &f.path, &[]).unwrap();
    let plain = String::from_utf8(out).unwrap();
    assert!(plain.contains("flavors:"), "{plain}");
    assert!(plain.contains("instruction: base"));

    let mut out = Vec::new();
    run_config(
        &Context::background(),
        &mut out,
        &f.rc,
        &f.path,
        &["terse".into()],
    )
    .unwrap();
    let flavored = String::from_utf8(out).unwrap();
    assert!(!flavored.contains("flavors:"), "{flavored}");
    assert!(flavored.contains("instruction: terse"), "{flavored}");
}
