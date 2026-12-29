//! Port of `hooks_test.go`, `hooks_dropin_test.go`, `hooks_dropin_strict_test.go`
//! and the `EffectiveCompactionModelRef` / `EffectiveTitleModelRef` tables.

use tempfile::TempDir;

use ruagent_core::Context;

use super::*;
use crate::config::effective::{effective_compaction_model_ref, effective_title_model_ref};
use crate::config::runtime::Config as RunConfig;
use crate::config::{load, new_bytes_source, LoadOptions};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn def(cmd: &str) -> HookDefinition {
    HookDefinition {
        r#type: "command".into(),
        command: cmd.into(),
        ..Default::default()
    }
}

#[test]
fn test_hooks_from_cli_empty_and_blank() {
    assert!(hooks_from_cli(&[], &[], &[], &[], &[], &[]).is_none());
    assert!(hooks_from_cli(&s(&[""]), &s(&["  "]), &s(&[""]), &s(&["  \t"]), &[], &s(&["  "])).is_none());
}

#[test]
fn test_hooks_from_cli_mixed_empty_and_valid() {
    let h = hooks_from_cli(&s(&["", "echo pre", "  "]), &[], &s(&["echo start", ""]), &[], &[], &[]).unwrap();
    assert_eq!(h.pre_tool_use.0.len(), 1);
    assert_eq!(h.pre_tool_use.0[0].hooks.0.len(), 1);
    assert_eq!(h.pre_tool_use.0[0].hooks.0[0].command, "echo pre");
    assert_eq!(h.session_start.0.len(), 1);
    assert_eq!(h.session_start.0[0].command, "echo start");
}

#[test]
fn test_hooks_from_cli_pre_tool_use() {
    let h = hooks_from_cli(&s(&["echo pre1", "echo pre2"]), &[], &[], &[], &[], &[]).unwrap();
    let m = &h.pre_tool_use.0[0];
    assert_eq!(h.pre_tool_use.0.len(), 1);
    assert_eq!(m.hooks.0.len(), 2);
    assert_eq!(m.hooks.0[0].r#type, "command");
    assert_eq!(m.hooks.0[0].command, "echo pre1");
    assert_eq!(m.hooks.0[1].command, "echo pre2");
    assert!(m.matcher.is_empty());
}

#[test]
fn test_hooks_from_cli_all_types() {
    let h = hooks_from_cli(
        &s(&["pre-cmd"]),
        &s(&["post-cmd"]),
        &s(&["start-cmd"]),
        &s(&["end-cmd"]),
        &s(&["input-cmd"]),
        &s(&["stop-cmd"]),
    )
    .unwrap();
    assert_eq!(h.pre_tool_use.0[0].hooks.0[0].command, "pre-cmd");
    assert_eq!(h.post_tool_use.0[0].hooks.0[0].command, "post-cmd");
    assert_eq!(h.session_start.0[0].command, "start-cmd");
    assert_eq!(h.session_end.0[0].command, "end-cmd");
    assert_eq!(h.on_user_input.0[0].command, "input-cmd");
    assert_eq!(h.stop.0[0].command, "stop-cmd");
}

#[test]
fn test_merge_hooks_nil_cases() {
    assert!(merge_hooks(None, None).is_none());
    let base = HooksConfig {
        session_start: HookDefinitions(vec![def("echo base")]),
        ..Default::default()
    };
    assert_eq!(merge_hooks(Some(&base), None).as_ref(), Some(&base));
    assert_eq!(merge_hooks(None, Some(&base)).as_ref(), Some(&base));
}

#[test]
fn test_merge_hooks_both_non_nil() {
    let base = HooksConfig {
        session_start: HookDefinitions(vec![def("echo base")]),
        pre_tool_use: HookMatcherConfigs(vec![HookMatcherConfig {
            matcher: "shell".into(),
            hooks: HookDefinitions(vec![def("echo base-pre")]),
            ..Default::default()
        }]),
        ..Default::default()
    };
    let cli = HooksConfig {
        session_start: HookDefinitions(vec![def("echo cli")]),
        pre_tool_use: HookMatcherConfigs(vec![HookMatcherConfig {
            hooks: HookDefinitions(vec![def("echo cli-pre")]),
            ..Default::default()
        }]),
        ..Default::default()
    };
    let r = merge_hooks(Some(&base), Some(&cli)).unwrap();
    assert_eq!(r.session_start.0.iter().map(|d| d.command.as_str()).collect::<Vec<_>>(), ["echo base", "echo cli"]);
    assert_eq!(r.pre_tool_use.0.len(), 2);
    assert_eq!(r.pre_tool_use.0[0].matcher, "shell");
    assert_eq!(r.pre_tool_use.0[0].hooks.0[0].command, "echo base-pre");
    assert!(r.pre_tool_use.0[1].matcher.is_empty());
    assert_eq!(r.pre_tool_use.0[1].hooks.0[0].command, "echo cli-pre");
    // Originals are not mutated.
    assert_eq!(base.session_start.0.len(), 1);
    assert_eq!(cli.session_start.0.len(), 1);
}

/// Go event keys of `HooksConfig` (every field of the struct).
const EVENTS: &[&str] = &[
    "prompt_file_guard", "skill_content_guard", "pre_tool_use", "post_tool_use", "permission_request",
    "session_start", "user_prompt_submit", "user_steering_messages_submit", "user_followup_submit",
    "turn_start", "turn_end", "before_llm_call", "after_llm_call", "session_end", "pre_compact",
    "subagent_stop", "on_user_input", "stop", "notification", "on_error", "on_max_iterations",
    "on_agent_switch", "on_session_resume", "on_tool_approval_decision", "before_compaction",
    "after_compaction", "tool_response_transform", "tool_input_transform", "tool_guard",
    "before_agent_run", "after_agent_complete", "worktree_create",
];

/// Go `hooksConfigWithEveryField`: one entry per event, as plain
/// definitions or as matcher configs depending on what the event accepts.
fn every_field(label: &str) -> serde_yaml::Mapping {
    let mut m = serde_yaml::Mapping::new();
    for ev in EVENTS {
        let cmd = format!("{label}-{ev}");
        let plain = format!("{ev}:\n  - type: command\n    command: {cmd}\n");
        let doc = if serde_yaml::from_str::<HooksConfig>(&plain).is_ok_and(|h| !HooksConfig::is_empty(Some(&h))) {
            plain
        } else {
            format!("{ev}:\n  - matcher: {cmd}\n    hooks:\n      - type: command\n        command: {cmd}\n")
        };
        let v: serde_yaml::Mapping = serde_yaml::from_str(&doc).unwrap();
        m.extend(v);
    }
    m
}

#[test]
fn test_merge_hooks_merges_every_hook_field() {
    let base: HooksConfig = serde_yaml::from_value(serde_yaml::Value::Mapping(every_field("base"))).unwrap();
    let cli: HooksConfig = serde_yaml::from_value(serde_yaml::Value::Mapping(every_field("cli"))).unwrap();
    let r = merge_hooks(Some(&base), Some(&cli)).unwrap();
    let Value::Mapping(rm) = serde_yaml::to_value(&r).unwrap() else { panic!() };
    let Value::Mapping(bm) = serde_yaml::to_value(&base).unwrap() else { panic!() };
    let Value::Mapping(cm) = serde_yaml::to_value(&cli).unwrap() else { panic!() };
    assert_eq!(rm.len(), EVENTS.len(), "every HooksConfig field is set");
    for ev in EVENTS {
        let got = rm[*ev].as_sequence().unwrap_or_else(|| panic!("{ev}"));
        assert_eq!(got.len(), 2, "{ev}");
        assert_eq!(got[0], bm[*ev][0], "{ev}");
        assert_eq!(got[1], cm[*ev][0], "{ev}");
    }
}

#[test]
fn test_runtime_config_cli_hooks_and_clone() {
    let mut rc = RuntimeConfig::default();
    assert!(rc.cli_hooks().is_none());
    rc.hook_session_start = s(&["echo start"]);
    let h = rc.cli_hooks().unwrap();
    assert_eq!(h.session_start.0[0].command, "echo start");

    let mut rc = RuntimeConfig::from(RunConfig {
        hook_pre_tool_use: s(&["a"]),
        hook_stop: s(&["b"]),
        ..Default::default()
    });
    rc.env_provider_override = Some(std::sync::Arc::new(ruagent_platform::environment::NoEnvProvider));
    let mut clone = rc.clone_config();
    clone.hook_pre_tool_use.push("c".into());
    assert_eq!(rc.hook_pre_tool_use, s(&["a"]));
    assert_eq!(clone.hook_stop, s(&["b"]));
}

#[test]
fn test_merge_agent_hooks() {
    let mut cfg = latest::Config::default();
    cfg.agents.push(latest::AgentConfig { name: "a".into(), ..Default::default() });
    let inherited = HooksConfig { stop: HookDefinitions(vec![def("x")]), ..Default::default() };
    merge_agent_hooks(&mut cfg, Some(&inherited));
    assert_eq!(cfg.agents[0].hooks.as_ref().unwrap().stop.0[0].command, "x");
}

fn write(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).unwrap();
}

fn lenient(dir: &Path) -> Option<HooksConfig> {
    load_hook_drop_ins_from_dir(dir, false).unwrap()
}

/// Go `TestLoadHookDropIns_UsesConfigDir` (hooks_dropin_test.go): drop-ins are
/// read from `<config dir>/hooks.d`. Takes the GLOBAL lock because it
/// overrides the process-global config dir (Go marks the test non-parallel).
#[tokio::test]
async fn test_load_hook_drop_ins_uses_config_dir() {
    let _g = crate::testutil::GLOBAL.lock().await;
    let dir = TempDir::new().unwrap();
    ruagent_support::paths::set_config_dir(dir.path());
    let hooks_dir = dir.path().join("hooks.d");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    write(&hooks_dir, "a.yaml", "stop:\n  - type: command\n    command: echo hi\n");

    let hooks = load_hook_drop_ins();
    ruagent_support::paths::set_config_dir("");
    let hooks = hooks.unwrap();
    assert_eq!(hooks.stop.0.len(), 1);
    assert_eq!(hooks.stop.0[0].command, "echo hi");
}

#[test]
fn test_load_hook_drop_ins_missing_dir() {
    let d = TempDir::new().unwrap();
    assert!(lenient(&d.path().join("hooks.d")).is_none());
}

#[test]
fn test_load_hook_drop_ins_lexicographic_order() {
    let d = TempDir::new().unwrap();
    write(d.path(), "20-second.yaml", "stop:\n  - type: command\n    command: echo second\n");
    write(d.path(), "10-first.yaml", "stop:\n  - type: command\n    command: echo first\n");
    let h = lenient(d.path()).unwrap();
    assert_eq!(h.stop.0.iter().map(|d| d.command.as_str()).collect::<Vec<_>>(), ["echo first", "echo second"]);
}

#[test]
fn test_load_hook_drop_ins_merges_across_events() {
    let d = TempDir::new().unwrap();
    write(d.path(), "a.yaml", "session_start:\n  - type: command\n    command: echo start\npre_tool_use:\n  - matcher: shell\n    hooks:\n      - type: command\n        command: audit.sh\n");
    write(d.path(), "b.yml", "stop:\n  - type: command\n    command: echo stop\n");
    let h = lenient(d.path()).unwrap();
    assert_eq!(h.session_start.0[0].command, "echo start");
    assert_eq!(h.pre_tool_use.0[0].matcher, "shell");
    assert_eq!(h.stop.0[0].command, "echo stop");
}

#[test]
fn test_read_hook_drop_in_single_mapping() {
    let d = TempDir::new().unwrap();
    write(d.path(), "10-notify.yaml", "stop:\n  type: command\n  command: echo done\n");
    let h = read_hook_drop_in(&d.path().join("10-notify.yaml")).unwrap();
    assert_eq!(h.stop.0[0].command, "echo done");
    write(d.path(), "20-typo.yaml", "stop:\n  type: command\n  commannd: typo\n");
    assert!(read_hook_drop_in(&d.path().join("20-typo.yaml")).is_err());
}

#[test]
fn test_read_hook_drop_in_utf8_bom() {
    let d = TempDir::new().unwrap();
    write(d.path(), "a.yaml", "\u{feff}stop:\n  - type: command\n    command: echo bom\n");
    assert_eq!(read_hook_drop_in(&d.path().join("a.yaml")).unwrap().stop.0[0].command, "echo bom");
}

#[test]
fn test_load_hook_drop_ins_skips_malformed_files() {
    let d = TempDir::new().unwrap();
    write(d.path(), "10-broken-yaml.yaml", "stop: [unclosed\n");
    write(d.path(), "20-unknown-key.yaml", "not_a_hook_event:\n  - type: command\n    command: echo hi\n");
    write(d.path(), "30-invalid-hook-type.yaml", "stop:\n  - type: teleport\n    command: echo hi\n");
    write(d.path(), "40-valid.yaml", "stop:\n  - type: command\n    command: echo ok\n");
    let h = lenient(d.path()).unwrap();
    assert_eq!(h.stop.0.len(), 1);
    assert_eq!(h.stop.0[0].command, "echo ok");
}

#[test]
fn test_load_hook_drop_ins_ignores_non_yaml_and_subdirs() {
    let d = TempDir::new().unwrap();
    write(d.path(), "README.md", "# not yaml");
    write(d.path(), "50-disabled.yaml.bak", "stop:\n  - type: command\n    command: echo no\n");
    std::fs::create_dir_all(d.path().join("sub.yaml")).unwrap();
    write(&d.path().join("sub.yaml"), "inner.yaml", "stop:\n  - type: command\n    command: echo nested\n");
    assert!(lenient(d.path()).is_none());
}

#[test]
fn test_load_hook_drop_ins_empty_and_comment_only_files() {
    let d = TempDir::new().unwrap();
    write(d.path(), "a.yaml", "");
    write(d.path(), "b.yaml", "# comment only\n");
    assert!(lenient(d.path()).is_none());
}

#[test]
fn test_load_hook_drop_ins_strict() {
    let d = TempDir::new().unwrap();
    assert!(load_hook_drop_ins_from_dir(&d.path().join("missing"), true).unwrap().is_none());
    write(d.path(), "10-good.yaml", "stop:\n  - type: command\n    command: echo ok\n");
    write(d.path(), "README.md", "invalid yaml [");
    let h = load_hook_drop_ins_from_dir(d.path(), true).unwrap().unwrap();
    assert_eq!(h.stop.0.len(), 1);
    write(d.path(), "20-bad.yml", "pre_tool_uss: []\n");
    let err = load_hook_drop_ins_from_dir(d.path(), true).unwrap_err();
    assert!(err.to_string().contains("20-bad.yml"), "{err}");
    let file = d.path().join("not-a-directory");
    std::fs::write(&file, "").unwrap();
    assert!(load_hook_drop_ins_from_dir(&file, true).is_err());
}

#[test]
fn test_effective_compaction_model_ref() {
    let mut cfg = latest::Config::default();
    cfg.providers.insert("corp".into(), latest::ProviderConfig { provider: "anthropic".into(), compaction_model: "provider-default".into(), ..Default::default() });
    let m = |p: &str, c: &str| latest::ModelConfig { provider: p.into(), model: "claude-sonnet-5-5".into(), compaction_model: c.into(), ..Default::default() };
    cfg.models.insert("plain".into(), m("anthropic", ""));
    cfg.models.insert("with".into(), m("anthropic", "model-level"));
    cfg.models.insert("corporate".into(), m("corp", ""));
    for (name, model, agent_cm, want) in [
        ("agent-level wins", "with", "agent-level", "agent-level"),
        ("model-level wins over provider-level", "corporate,with", "", "model-level"),
        ("provider-level default", "corporate", "", "provider-default"),
        ("first model with a value wins", "plain,with", "", "model-level"),
        ("none set", "plain", "", ""),
        ("unknown model", "missing", "", ""),
    ] {
        let a = latest::AgentConfig { model: model.into(), compaction_model: agent_cm.into(), ..Default::default() };
        assert_eq!(effective_compaction_model_ref(&cfg, &a), want, "{name}");
    }
}

#[test]
fn test_effective_title_model_ref() {
    let mut cfg = latest::Config::default();
    let m = |t: &str| latest::ModelConfig { provider: "anthropic".into(), model: "claude-sonnet-5-5".into(), title_model: t.into(), ..Default::default() };
    cfg.models.insert("plain".into(), m(""));
    cfg.models.insert("with".into(), m("title-two"));
    cfg.models.insert("second".into(), m("title-three"));
    for (name, model, want) in [
        ("model-level title model", "with", "title-two"),
        ("first model with a value wins", "plain,with,second", "title-two"),
        ("later model when earlier has none", "plain,second", "title-three"),
        ("none set", "plain", ""),
        ("unknown model", "missing", ""),
    ] {
        let a = latest::AgentConfig { model: model.into(), ..Default::default() };
        assert_eq!(effective_title_model_ref(&cfg, &a), want, "{name}");
    }
}

/// Go `routingYAML` fixture (routing_test.go): evaluator-based routing on
/// root plus quick/specialist targets.
const ROUTING_YAML: &str = r#"
evaluators:
  task_route:
    provider: typesafe
    model: jev-latest
    type: choice
    instructions: Classify the request in input.
    choices:
      simple: Direct.
      complex: Hard.
agents:
  root:
    model: openai/gpt-5-mini
    instruction: route
    routing:
      allowed_agents: [quick, specialist]
      default_agent: quick
    hooks:
      before_agent_run:
        - type: evaluator
          evaluator: task_route
          routing_policy:
            routes: {simple: quick, complex: specialist}
            min_probability: 0.9
  quick:
    model: openai/gpt-5-mini
    instruction: quick
  specialist:
    model: openai/gpt-5
    instruction: specialist
"#;

/// Go `TestInheritedControlHooksAreNotSilentlyDropped` (routing_test.go):
/// hooks merged in from a global/inherited config must surface as routing
/// validation errors, never be silently dropped.
#[tokio::test]
async fn test_inherited_control_hooks_are_not_silently_dropped() {
    let src = new_bytes_source("routing.yaml", ROUTING_YAML.as_bytes().to_vec());
    let mut c = load(&Context::background(), &*src, LoadOptions::new()).await.unwrap();

    // A global selector joins the agent's own selector: two distinct selectors conflict.
    let inherited = HooksConfig { before_agent_run: HookDefinitions(vec![def("./global.sh")]), ..Default::default() };
    merge_agent_hooks(&mut c, Some(&inherited));
    let err = c.validate_evaluators().unwrap_err();
    assert!(err.contains("at most one selector"), "{err}");

    // An inherited selector on an agent without routing is reported, never ignored.
    let mut plain = latest::Config::default();
    plain.agents.0.push(latest::AgentConfig { name: "root".into(), model: "openai/gpt-5-mini".into(), ..Default::default() });
    let inherited = HooksConfig { after_agent_complete: HookDefinitions(vec![def("./global.sh")]), ..Default::default() };
    merge_agent_hooks(&mut plain, Some(&inherited));
    let err = plain.validate_evaluators().unwrap_err();
    assert!(err.contains("require routing.allowed_agents"), "{err}");
}

/// Go `routingHCL` fixture: the HCL twin of [`ROUTING_YAML`].
const ROUTING_HCL: &str = r#"
evaluator "task_route" {
  provider     = "typesafe"
  model        = "jev-latest"
  type         = "choice"
  instructions = "Classify the request in input."
  choices = {
    simple  = "Direct."
    complex = "Hard."
  }
}

agent "root" {
  model       = "openai/gpt-5-mini"
  instruction = "route"
  routing = {
    allowed_agents = ["quick", "specialist"]
    default_agent  = "quick"
  }
  hooks {
    before_agent_run {
      type      = "evaluator"
      evaluator = "task_route"
      routing_policy {
        routes         = { simple = "quick", complex = "specialist" }
        min_probability = 0.9
      }
    }
  }
}

agent "quick" {
  model       = "openai/gpt-5-mini"
  instruction = "quick"
}

agent "specialist" {
  model       = "openai/gpt-5"
  instruction = "specialist"
}
"#;

/// Go `TestRoutingLoadsFromYAMLAndHCL` + `TestRoutingHCLBlockFormIsRejectedNotDiscarded`:
/// HCL must not discard agent routing, and the `routing {}` block form (model
/// routing rules) must fail rather than be silently dropped.
#[tokio::test]
async fn test_routing_loads_from_yaml_and_hcl() {
    use crate::config::new_hcl_source;
    let ctx = Context::background();
    let from_yaml = load(&ctx, &*new_bytes_source("routing.yaml", ROUTING_YAML), LoadOptions::new())
        .await
        .unwrap();
    let hcl_src = new_hcl_source(new_bytes_source("routing.hcl", ROUTING_HCL));
    let from_hcl = load(&ctx, &*hcl_src, LoadOptions::new()).await.unwrap();

    let (y, h) = (from_yaml.agents.first(), from_hcl.agents.first());
    assert!(h.routing.is_some(), "HCL must not discard routing");
    assert_eq!(y.routing, h.routing);
    assert_eq!(
        y.hooks.as_ref().map(|x| &x.before_agent_run),
        h.hooks.as_ref().map(|x| &x.before_agent_run)
    );
    assert_eq!(from_yaml.evaluators, from_hcl.evaluators);

    let block = "agent \"root\" {\n  model = \"openai/gpt-5-mini\"\n  instruction = \"route\"\n  routing {\n    allowed_agents = [\"quick\"]\n  }\n}\n";
    let src = new_hcl_source(new_bytes_source("routing.hcl", block));
    assert!(load(&ctx, &*src, LoadOptions::new()).await.is_err());
}
