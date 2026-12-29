//! Port of `pkg/config/sources/sources_test.go`. Go re-homes `userconfig`
//! via HOME and saves aliases; here a [`MapAliases`] store is passed in
//! [`ResolveOptions`]. Alias option variants (yolo, model, sandbox, ...) are
//! userconfig behaviour; they collapse to `has_options` here.

use std::collections::HashMap;

use ruagent_config::latest;
use ruagent_core::Context;
use tempfile::TempDir;

use super::*;
use crate::config::{load, LoadOptions};

struct TestAlias {
    path: String,
    has_options: bool,
}

impl Alias for TestAlias {
    fn path(&self) -> &str {
        &self.path
    }
    fn has_options(&self) -> bool {
        self.has_options
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[derive(Default)]
struct MapAliases(HashMap<String, Arc<dyn Alias>>);

impl MapAliases {
    fn with(mut self, name: &str, path: &str, has_options: bool) -> Self {
        let a: Arc<dyn Alias> = Arc::new(TestAlias {
            path: path.into(),
            has_options,
        });
        self.0.insert(name.into(), a);
        self
    }
    fn opts(self) -> ResolveOptions {
        ResolveOptions {
            aliases: Some(Arc::new(self)),
            ..Default::default()
        }
    }
}

impl AliasStore for MapAliases {
    fn get_alias(&self, name: &str) -> std::result::Result<Option<Arc<dyn Alias>>, String> {
        Ok(self.0.get(name).cloned())
    }
}

struct BrokenAliases;
impl AliasStore for BrokenAliases {
    fn get_alias(&self, _: &str) -> std::result::Result<Option<Arc<dyn Alias>>, String> {
        Err("bad config".into())
    }
}

fn none() -> ResolveOptions {
    ResolveOptions {
        aliases: Some(Arc::new(MapAliases::default())),
        ..Default::default()
    }
}

fn abs(p: &Path) -> String {
    std::path::absolute(p).unwrap().to_string_lossy().into_owned()
}

const AGENT_V1: &str = "version: \"1\"\nagents:\n  root:\n    model: openai/gpt-4o\n    description: Test agent\n    instruction: You are a test agent\n";

fn write_agent(dir: &Path, name: &str, desc: &str) -> String {
    let p = dir.join(name);
    std::fs::write(
        &p,
        format!("agents:\n  root:\n    model: openai/gpt-4o\n    description: {desc}\n"),
    )
    .unwrap();
    p.to_string_lossy().into_owned()
}

#[test]
fn test_resolve_agent_file_local_file() {
    let d = TempDir::new().unwrap();
    let f = d.path().join("test-agent.yaml");
    std::fs::write(&f, AGENT_V1).unwrap();
    assert_eq!(resolve_ref(&f.to_string_lossy(), &none()).unwrap(), abs(&f));
}

#[test]
fn test_resolve_agent_file_empty_default_minimal() {
    assert_eq!(resolve_ref("", &none()).unwrap(), "default");
    assert_eq!(resolve_ref("default", &none()).unwrap(), "default");
    assert_eq!(resolve_ref("minimal", &none()).unwrap(), "minimal");
}

#[test]
fn test_resolve_agent_file_replace_alias_with_actual_file() {
    let d = TempDir::new().unwrap();
    let f = write_agent(d.path(), "aliased.yaml", "x");
    let opts = MapAliases::default()
        .with("other", "another_file.yaml", false)
        .with("alias", &f, false)
        .opts();
    assert_eq!(resolve_ref("alias", &opts).unwrap(), abs(Path::new(&f)));
}

#[test]
fn test_resolve_agent_file_replace_default_and_empty_alias_with_actual_file() {
    let d = TempDir::new().unwrap();
    let f = write_agent(d.path(), "aliased.yaml", "x");
    let opts = MapAliases::default()
        .with("other", "another_file.yaml", false)
        .with("default", &f, false)
        .opts();
    assert_eq!(resolve_ref("default", &opts).unwrap(), abs(Path::new(&f)));
    assert_eq!(resolve_ref("", &opts).unwrap(), abs(Path::new(&f)));
}

#[test]
fn test_resolve_agent_file_directories() {
    let d = TempDir::new().unwrap();
    assert_eq!(resolve_ref(&d.path().to_string_lossy(), &none()).unwrap(), abs(d.path()));

    std::fs::write(d.path().join("agent.yaml"), AGENT_V1).unwrap();
    assert_eq!(resolve_ref(&d.path().to_string_lossy(), &none()).unwrap(), abs(d.path()));

    // Non-existent paths still resolve (OCI is tried later).
    let missing = d.path().join("does-not-exist");
    assert!(resolve_ref(&missing.to_string_lossy(), &none()).is_ok());

    let sub = d.path().join("subdir");
    std::fs::create_dir(&sub).unwrap();
    let file = d.path().join("subdir.yaml");
    std::fs::write(&file, AGENT_V1).unwrap();
    let rd = resolve_ref(&sub.to_string_lossy(), &none()).unwrap();
    let rf = resolve_ref(&file.to_string_lossy(), &none()).unwrap();
    assert_eq!(rd, abs(&sub));
    assert_eq!(rf, abs(&file));
    assert_ne!(rd, rf);

    let empty = d.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert_eq!(resolve_ref(&empty.to_string_lossy(), &none()).unwrap(), abs(&empty));
}

#[test]
fn test_resolve_sources() {
    let s = resolve_sources("./testdata/v1.yaml", None, &none()).unwrap();
    assert_eq!(s.len(), 1);
    assert!(s.contains_key("v1"));
}

#[test]
fn test_resolve_sources_directory() {
    let d = TempDir::new().unwrap();
    write_agent(d.path(), "a.yaml", "A");
    write_agent(d.path(), "b.yml", "B");
    std::fs::write(d.path().join("notes.txt"), "x").unwrap();
    std::fs::create_dir(d.path().join("nested.yaml")).unwrap();
    let s = resolve_sources(&d.path().to_string_lossy(), None, &none()).unwrap();
    assert_eq!(s.keys().cloned().collect::<Vec<_>>(), vec!["a", "b"]);
}

#[tokio::test]
async fn test_resolve_default_alias_override() {
    let d = TempDir::new().unwrap();
    let f = write_agent(d.path(), "custom-agent.yaml", "Custom agent");
    let opts = MapAliases::default().with("default", &f, false).opts();
    for r in ["default", ""] {
        let src = resolve(r, None, &opts).unwrap();
        assert_eq!(src.name(), abs(Path::new(&f)), "{r:?}");
        let data = src.read(&Context::background()).await.unwrap();
        assert!(String::from_utf8_lossy(&data).contains("Custom agent"));
    }
    for r in ["default", ""] {
        let s = resolve_sources(r, None, &opts).unwrap();
        assert_eq!(s.len(), 1);
        let data = s["custom-agent"].read(&Context::background()).await.unwrap();
        assert!(String::from_utf8_lossy(&data).contains("Custom agent"), "{r:?}");
    }
}

#[tokio::test]
async fn test_resolve_builtin_agents() {
    for r in ["", "default", "minimal"] {
        let name = or_default(r);
        let src = resolve(r, None, &none()).unwrap();
        assert_eq!(src.name(), name);
        assert!(src.parent_dir().is_empty());
        let data = src.read(&Context::background()).await.unwrap();
        assert_eq!(data, builtin_agent(name).unwrap());

        let resolved = resolve_sources(r, None, &none()).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[name].name(), name);

        let (from_cfg, alias) = resolve_with_config(r, &MapAliases::default(), None).unwrap();
        assert!(alias.is_none());
        assert_eq!(from_cfg.name(), name);

        let cfg: latest::Config = load(&Context::background(), &*src, LoadOptions::new()).await.unwrap();
        assert_eq!(cfg.agents.len(), 1);
        let root = cfg.agents.first();
        assert_eq!(root.name, "root");
        assert!(!root.description.is_empty());
        assert!(!root.instruction.is_empty());
        assert!(root.sub_agents.is_empty());
        let toolsets: Vec<&str> = root.toolsets.iter().map(|t| t.r#type.as_str()).collect();
        if name == "default" {
            assert!(root.instruction.contains("expert software engineer"));
            assert!(!cfg.models[&root.model].first_available.as_ref().is_some_and(|v| v.is_empty()));
            assert!(root.skills.has_local());
            assert!(root.add_environment_info);
            assert_eq!(root.add_prompt_files, vec!["AGENTS.md"]);
            assert_eq!(toolsets, vec!["file", "shell"]);
        } else {
            assert_eq!(root.model, "auto");
            assert!(cfg.models.is_empty());
            assert!(!root.skills.enabled());
            assert!(!root.add_environment_info);
            assert!(root.add_prompt_files.is_empty());
            assert!(root.welcome_message.is_empty());
            assert_eq!(toolsets, vec!["file", "shell", "fetch"]);
        }
    }
}

#[tokio::test]
async fn test_resolve_default_alias_to_minimal() {
    let opts = MapAliases::default().with("default", "minimal", false).opts();
    for r in ["", "default"] {
        let src = resolve(r, None, &opts).unwrap();
        assert_eq!(src.name(), "minimal");
        assert_eq!(src.read(&Context::background()).await.unwrap(), MINIMAL_AGENT);
    }
}

#[test]
fn test_builtin_agent_names() {
    assert_eq!(builtin_agent_names(), vec!["default", "minimal"]);
}

#[test]
fn test_resolve_default_alias_to_oci_reference() {
    let opts = MapAliases::default().with("default", "docker/gordon", false).opts();
    assert_eq!(resolve("default", None, &opts).unwrap().name(), "docker/gordon");
    let s = resolve_sources("default", None, &opts).unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s["docker_gordon.yaml"].name(), "docker/gordon");
}

#[test]
fn test_resolve_alias_options() {
    // Go: WithYoloOption, WithModelOption, WithBothOptions, WithSandboxOption,
    // WithHideToolResultsOption, WithAllOptions all reduce to has_options.
    for name in ["yolo-agent", "model-agent", "turbo", "safe-coder", "hidden-tools", "full"] {
        let opts = MapAliases::default().with(name, "myorg/coder", true).opts();
        let a = resolve_alias(name, &opts).expect(name);
        assert_eq!(a.path(), "myorg/coder");
    }
}

#[test]
fn test_resolve_alias_no_options_and_not_an_alias() {
    let opts = MapAliases::default().with("plain", "myorg/plain", false).opts();
    assert!(resolve_alias("plain", &opts).is_none());
    assert!(resolve_alias("not-an-alias", &opts).is_none());
}

#[test]
fn test_resolve_alias_empty_uses_default() {
    let opts = MapAliases::default().with("default", "myorg/default", true).opts();
    assert_eq!(resolve_alias("", &opts).unwrap().path(), "myorg/default");
}

#[test]
fn test_resolve_alias_store_failure_is_not_fatal() {
    let opts = ResolveOptions {
        aliases: Some(Arc::new(BrokenAliases)),
        ..Default::default()
    };
    assert!(resolve_alias("x", &opts).is_none());
    assert_eq!(resolve("minimal", None, &opts).unwrap().name(), "minimal");
}

#[test]
fn test_resolve_sources_url_encoded_key() {
    let u = "https://example.com/agent.yaml?agentTag=v1.0.0-dev&origin=cli";
    let s = resolve_sources(u, None, &none()).unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[&query_escape(u)].name(), u);
}

#[test]
fn test_resolve_url_reference() {
    let src = resolve("https://example.com/agent.yaml", None, &none()).unwrap();
    assert_eq!(src.name(), "https://example.com/agent.yaml");
    assert!(src.parent_dir().is_empty());
    let s = resolve_sources("https://example.com/agent.yaml", None, &none()).unwrap();
    assert_eq!(s[&query_escape("https://example.com/agent.yaml")].name(), "https://example.com/agent.yaml");
}

#[test]
fn test_resolve_with_config_uses_provided_snapshot() {
    let aliases = MapAliases::default().with("coder", "docker/reviewed:latest", true);
    let (src, alias) = resolve_with_config("coder", &aliases, None).unwrap();
    assert_eq!(src.name(), "docker/reviewed:latest");
    assert!(Arc::ptr_eq(alias.as_ref().unwrap(), &aliases.0["coder"]));
    let (src, alias) = resolve_with_config("default", &aliases, None).unwrap();
    assert_eq!(src.name(), "default");
    assert!(alias.is_none());
}

#[test]
fn test_resolve_oci_reference_key() {
    let s = resolve_sources("myorg/agent:v1", None, &none()).unwrap();
    assert_eq!(s["myorg_agent_v1.yaml"].name(), "myorg/agent:v1");
}

#[tokio::test]
async fn test_user_config_aliases_default_store() {
    let _g = crate::testutil::GLOBAL.lock().await;
    let dir = TempDir::new().unwrap();
    ruagent_support::paths::set_config_dir(dir.path());
    std::fs::write(
        dir.path().join("config.yaml"),
        "version: v1\naliases:\n  coder:\n    path: docker/coder:latest\n    yolo: true\n  plain:\n    path: myorg/plain\n",
    )
    .unwrap();
    let opts = ResolveOptions::default();
    let src = resolve("coder", None, &opts).map(|s| s.name());
    let alias = resolve_alias("coder", &opts).map(|a| {
        let ua = a.as_any().downcast_ref::<userconfig::Alias>().map(|u| u.yolo);
        (a.path().to_string(), ua)
    });
    let plain = resolve_alias("plain", &opts).is_none();
    let snap = userconfig::load().unwrap();
    let (snap_src, snap_alias) = resolve_with_config("coder", &snap, None).unwrap();
    ruagent_support::paths::set_config_dir("");
    assert_eq!(src.unwrap(), "docker/coder:latest");
    assert_eq!(alias, Some(("docker/coder:latest".to_string(), Some(true))));
    assert!(plain, "aliases without options are not returned");
    assert_eq!(snap_src.name(), "docker/coder:latest");
    assert!(snap_alias.is_some());
}

// Go resolveOne wraps file/URL/OCI sources in hcl.NewSource: a local `.hcl`
// agent loads like its YAML equivalent, with file() resolved next to it.
#[tokio::test]
async fn test_resolve_local_hcl_file_loads() {
    let d = TempDir::new().unwrap();
    std::fs::write(d.path().join("prompt.md"), "Be ${tone}.").unwrap();
    let f = d.path().join("agent.hcl");
    std::fs::write(
        &f,
        "agent \"root\" {\n  model = \"openai/gpt-4o\"\n  description = \"HCL agent\"\n  instruction = file(\"prompt.md\", { tone = \"brief\" })\n}\n",
    )
    .unwrap();
    let src = resolve(&f.to_string_lossy(), None, &none()).unwrap();
    assert_eq!(src.name(), abs(&f));
    let cfg = load(&Context::background(), src.as_ref(), LoadOptions::new())
        .await
        .unwrap();
    let root = cfg.agents.lookup("root").unwrap();
    assert_eq!(root.description, "HCL agent");
    assert_eq!(root.instruction, "Be brief.");
}
