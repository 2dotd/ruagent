//! Ports of docker-agent `pkg/config/hcl/{hcl_test,hcl_file_test}.go`.

use std::fs;
use std::path::Path;

use serde_yaml::{Mapping, Value};

use super::*;

fn yaml(src: &str, filename: &str) -> String {
    String::from_utf8(to_yaml(src.as_bytes(), filename).expect("to_yaml")).unwrap()
}

fn get<'a>(m: &'a Mapping, key: &str) -> &'a Value {
    m.get(key)
        .unwrap_or_else(|| panic!("missing key {key:?} in {m:?}"))
}

/// Go `m["agents"].(yaml.MapSlice)[0].Value.(map[string]any)`.
fn first_agent(m: &Mapping) -> &Mapping {
    let agents = get(m, "agents").as_mapping().expect("agents mapping");
    agents
        .iter()
        .next()
        .expect("one agent")
        .1
        .as_mapping()
        .expect("agent mapping")
}

fn instruction_of(m: &Mapping) -> &str {
    get(first_agent(m), "instruction")
        .as_str()
        .expect("string instruction")
}

fn dir_file(dir: &Path, name: &str) -> String {
    dir.join(name).display().to_string()
}

// --- hcl_test.go ---

#[test]
fn to_yaml_pirate() {
    let got = yaml(
        r#"
agent "root" {
  description = "An agent that talks like a pirate"
  instruction = "Always answer by talking like a pirate."
  model       = "auto"

  welcome_message = <<-EOT
  Ahoy! I be yer pirate guide, ready to set sail on the seas o' knowledge!
  EOT
}
"#,
        "pirate.hcl",
    );
    for want in [
        "agents:",
        "  root:",
        "    description: An agent that talks like a pirate",
        "    instruction: Always answer by talking like a pirate.",
        "    model: auto",
        "    welcome_message: ",
        "Ahoy!",
    ] {
        assert!(got.contains(want), "missing {want:?} in:\n{got}");
    }
}

#[test]
fn to_yaml_labeled_blocks_become_keyed_maps() {
    let m = to_map(
        br#"
model "claude" {
  provider = "anthropic"
  model    = "claude-opus-4-6"
}

model "haiku" {
  provider = "anthropic"
  model    = "claude-haiku-4-5"
}

agent "root" {
  model       = "claude"
  instruction = "Test"
}
"#,
        "test.hcl",
    )
    .unwrap();
    let models = get(&m, "models").as_mapping().unwrap();
    assert_eq!(models.len(), 2);
    assert!(get(&m, "agents").is_mapping());
}

#[test]
fn to_yaml_toolset_label_becomes_type() {
    let got = yaml(
        r#"
agent "root" {
  instruction = "x"
  model       = "auto"

  toolset "filesystem" {}
  toolset "shell" {}
  toolset "mcp" {
    command = "gopls"
    args    = ["mcp"]
  }
}
"#,
        "test.hcl",
    );
    for want in [
        "toolsets:",
        "type: filesystem",
        "type: shell",
        "type: mcp",
        "command: gopls",
        "- mcp",
    ] {
        assert!(got.contains(want), "missing {want:?} in:\n{got}");
    }
}

#[test]
fn to_yaml_preserves_agent_declaration_order() {
    let got = yaml(
        r#"
agent "root" {
  instruction = "x"
  model       = "auto"
}
agent "planner" {
  instruction = "y"
  model       = "auto"
}
agent "reviewer" {
  instruction = "z"
  model       = "auto"
}
"#,
        "test.hcl",
    );
    let root = got.find("root:").expect("root");
    let planner = got.find("planner:").expect("planner");
    let reviewer = got.find("reviewer:").expect("reviewer");
    assert!(root < planner, "root should come before planner");
    assert!(planner < reviewer, "planner should come before reviewer");
}

#[test]
fn to_yaml_command_shortcut_only_supported_as_block() {
    let got = yaml(
        r#"
agent "root" {
  instruction = "x"
  model       = "auto"

  command "fix" {
    instruction = "Fix the lint"
  }
  command "init" {
    description = "Initialize"
    instruction = "Set things up"
  }
}
"#,
        "test.hcl",
    );
    for want in ["commands:", "fix:", "init:", "Fix the lint"] {
        assert!(got.contains(want), "missing {want:?} in:\n{got}");
    }
}

#[test]
fn to_yaml_permissions_singleton() {
    let got = yaml(
        r#"
agent "root" {
  instruction = "x"
  model       = "auto"
}

permissions {
  allow = ["a", "b"]
  deny  = ["c"]
}
"#,
        "test.hcl",
    );
    for want in ["permissions:", "  allow:", "  - a"] {
        assert!(got.contains(want), "missing {want:?} in:\n{got}");
    }
}

#[test]
fn to_yaml_duplicate_labeled_block() {
    let err = to_yaml(
        br#"
agent "root" {
  instruction = "x"
  model       = "auto"
}
agent "root" {
  instruction = "y"
  model       = "auto"
}
"#,
        "test.hcl",
    )
    .unwrap_err();
    assert!(err.to_string().contains("Duplicate"), "{err}");
}

#[test]
fn to_yaml_escaped_interpolation() {
    let m = to_map(
        br#"
agent "root" {
  instruction = "$${shell()}"
  model       = "auto"
}
"#,
        "test.hcl",
    )
    .unwrap();
    assert_eq!(get(&m, "agents").as_mapping().unwrap().len(), 1);
    assert_eq!(
        instruction_of(&m),
        "${shell()}",
        "escaped $${{...}} should decode to literal ${{...}}"
    );
}

#[test]
fn looks_like_hcl_cases() {
    for (name, data, want) in [
        ("empty", "", false),
        ("yaml", "agents:\n  root:\n    instruction: hi\n", false),
        (
            "yaml with comment",
            "# a comment\nagents:\n  root: {}\n",
            false,
        ),
        (
            "yaml quoted key",
            "agent \"root\":\n  instruction: hi\n",
            false,
        ),
        (
            "hcl with shebang",
            "#!/usr/bin/env docker agent run\n\nagent \"root\" {\n  model = \"auto\"\n}\n",
            true,
        ),
        (
            "hcl permissions block",
            "permissions {\n  allow = [\"a\"]\n}\n",
            true,
        ),
        (
            "hcl with line comment",
            "// a comment\nagent \"root\" {}\n",
            true,
        ),
    ] {
        assert_eq!(looks_like_hcl(data.as_bytes()), want, "{name}");
    }
}

#[test]
fn to_yaml_tool_phase_hook_blocks_aggregate_into_lists() {
    let m = to_map(
        br#"
agent "root" {
  instruction = "x"
  model       = "auto"

  hooks {
    tool_input_transform {
      matcher = "shell"
      hook {
        type    = "builtin"
        command = "redact_secrets"
      }
    }
    tool_guard {
      hook {
        type    = "command"
        command = "./guard-a.sh"
      }
    }
    tool_guard {
      hook {
        type    = "command"
        command = "./guard-b.sh"
      }
    }
  }
}
"#,
        "test.hcl",
    )
    .unwrap();
    let hooks = get(first_agent(&m), "hooks").as_mapping().unwrap();
    let transform = get(hooks, "tool_input_transform").as_sequence().unwrap();
    assert_eq!(transform.len(), 1);
    assert_eq!(transform[0]["matcher"], Value::from("shell"));
    let guards = get(hooks, "tool_guard").as_sequence().unwrap();
    assert_eq!(
        guards.len(),
        2,
        "repeated 0-label blocks aggregate into a list"
    );
}

// --- hcl_file_test.go ---

#[test]
fn to_yaml_file_function() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("instructions.txt"), "Line 1\nLine 2\n").unwrap();
    let m = to_map(
        br#"
agent "root" {
  instruction = file("instructions.txt")
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap();
    assert_eq!(instruction_of(&m), "Line 1\nLine 2\n");
}

#[test]
fn to_yaml_file_function_template() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("prompt.md"),
        "You are ${name}, level ${level}.\n",
    )
    .unwrap();
    let m = to_map(
        br#"
agent "root" {
  instruction = file("prompt.md", { name = "Gopher", level = 3 })
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap();
    assert_eq!(instruction_of(&m), "You are Gopher, level 3.\n");
}

#[test]
fn to_yaml_file_function_template_has_no_functions() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("prompt.md"), "${file(\"prompt.md\")}").unwrap();
    let err = to_map(
        br#"
agent "root" {
  instruction = file("prompt.md", {})
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("rendering template"), "{err}");
}

#[test]
fn to_yaml_file_function_template_directives() {
    let dir = tempfile::tempdir().unwrap();
    let tmpl = "Rules:\n%{ for rule in rules ~}\n- ${rule}\n%{ endfor ~}\n";
    fs::write(dir.path().join("rules.md"), tmpl).unwrap();
    let m = to_map(
        br#"
agent "root" {
  instruction = file("rules.md", { rules = ["be brief", "be kind"] })
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap();
    assert_eq!(instruction_of(&m), "Rules:\n- be brief\n- be kind\n");
}

#[test]
fn to_yaml_file_function_template_missing_variable() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("prompt.md"), "Hello ${name} ${missing}").unwrap();
    let err = to_map(
        br#"
agent "root" {
  instruction = file("prompt.md", { name = "Gopher" })
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("rendering template"), "{err}");
    assert!(err.contains("missing"), "{err}");
}

// Adapted: Go passes `cty.UnknownVal(cty.Map(cty.String))`; hcl-rs has no
// unknown values, so `null` exercises the same rejection branch.
#[test]
fn render_template_rejects_unknown_vars() {
    let err = render_template(b"Hello", "prompt.md", &::hcl::Value::Null).unwrap_err();
    assert!(
        err.to_string()
            .contains("template variables must be an object"),
        "{err}"
    );
}

#[test]
fn to_yaml_file_function_template_vars_must_be_object() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("prompt.md"), "Hello").unwrap();
    let err = to_map(
        br#"
agent "root" {
  instruction = file("prompt.md", "nope")
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("template variables must be an object"),
        "{err}"
    );
}

#[test]
fn to_yaml_file_function_without_vars_keeps_interpolation_literal() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("prompt.md"),
        "Run ${shell({cmd: \"ls\"})}\n",
    )
    .unwrap();
    let m = to_map(
        br#"
agent "root" {
  instruction = file("prompt.md")
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap();
    assert_eq!(instruction_of(&m), "Run ${shell({cmd: \"ls\"})}\n");
}

#[test]
fn to_yaml_file_function_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let err = to_map(
        br#"
agent "root" {
  instruction = file("missing.txt")
  model       = "auto"
}
"#,
        &dir_file(dir.path(), "agent.hcl"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("reading file"), "{err}");
    assert!(err.contains("missing.txt"), "{err}");
}

#[test]
fn to_yaml_file_function_rejects_traversal() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("config");
    fs::create_dir(&dir).unwrap();
    fs::write(parent.path().join("secret.txt"), "nope").unwrap();
    let err = to_map(
        br#"
agent "root" {
  instruction = file("../secret.txt")
  model       = "auto"
}
"#,
        &dir_file(&dir, "agent.hcl"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("reading file"), "{err}");
    assert!(err.contains("../secret.txt"), "{err}");
    assert!(err.contains("local relative path"), "{err}");
}

#[cfg(unix)]
#[test]
fn to_yaml_file_function_rejects_symlink_escape() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("config");
    fs::create_dir(&dir).unwrap();
    fs::write(parent.path().join("outside.txt"), "secret").unwrap();
    let link = dir.join("instructions.txt");
    std::os::unix::fs::symlink("../outside.txt", &link).unwrap();
    let err = to_map(
        br#"
agent "root" {
  instruction = file("instructions.txt")
  model       = "auto"
}
"#,
        &dir_file(&dir, "agent.hcl"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("reading file"), "{err}");
    assert!(
        err.contains(&format!("{:?}", link.display().to_string())),
        "{err}"
    );
}

// --- edge cases beyond Go ---

#[test]
fn to_map_rejects_label_mismatches_and_duplicate_singletons() {
    for (src, want) in [
        (
            "permissions \"x\" {}\n",
            "Block \"permissions\" does not take any label.",
        ),
        ("agent {}\n", "Block \"agent\" expects exactly one label."),
        (
            "toolset {}\n",
            "Block \"toolset\" expects exactly one label.",
        ),
        (
            "permissions {}\npermissions {}\n",
            "Block \"permissions\" can only appear once in this scope.",
        ),
    ] {
        let err = to_map(src.as_bytes(), "t.hcl").unwrap_err().to_string();
        assert!(err.starts_with("converting HCL t.hcl: "), "{err}");
        assert!(err.contains(want), "{src:?}: {err}");
    }
    let err = to_map(b"agent \"a\" {\n", "t.hcl").unwrap_err().to_string();
    assert!(err.starts_with("parsing HCL t.hcl: "), "{err}");
}

#[test]
fn to_map_converts_values_and_defaults_unknown_blocks() {
    let m = to_map(
        br#"
n = 3
f = 1.5
whole = 2.0
b = true
obj = { z = 1, a = "x" }
custom "lbl" { k = "v" }
single { k = "v" }
"#,
        "",
    )
    .unwrap();
    assert_eq!(m["n"], Value::from(3));
    assert_eq!(m["f"], Value::from(1.5));
    assert_eq!(m["whole"], Value::from(2));
    assert_eq!(m["b"], Value::from(true));
    let keys: Vec<_> = m["obj"].as_mapping().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        vec![Value::from("a"), Value::from("z")],
        "object keys sort like a Go map"
    );
    assert_eq!(m["custom"]["lbl"]["k"], Value::from("v"));
    assert_eq!(m["single"]["k"], Value::from("v"));
}

#[test]
fn labeled_keyed_map_out_keys_cover_top_level_maps() {
    let keys = label_keyed_map_out_keys();
    for k in [
        "agents",
        "models",
        "providers",
        "mcps",
        "rag",
        "toolsets",
        "budgets",
        "flavors",
    ] {
        assert!(keys.contains(k), "{k}");
    }
    assert!(!keys.contains("permissions"));
}

#[test]
fn read_source_converts_only_hcl() {
    let yaml_in = b"agents:\n  root: {}\n".to_vec();
    assert_eq!(read_source("a.yaml", yaml_in.clone()).unwrap(), yaml_in);
    let out = read_source("a.HCL", b"agent \"root\" {}\n".to_vec()).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("agents:"));
    // Sniffed without the extension (OCI artifacts).
    let out = read_source("artifact", b"agent \"root\" {}\n".to_vec()).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("root:"));
    let err = read_source("bad.hcl", b"agent {".to_vec()).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("parsing HCL config file: parsing HCL bad.hcl"),
        "{err}"
    );
    assert!(is_hcl_source(".hcl", b""));
}
