//! Port of `pkg/oci/package_test.go` against a fake [`ArtifactStore`] and
//! [`Protector`] (content/protect are not ported). Go fixtures with legacy
//! versions ("2", "11") use the latest version here until legacy lands; the
//! protect-specific envelope assertions belong to the protect port.

use std::sync::Mutex;

use tempfile::TempDir;

use super::*;
use crate::config::sources::{resolve, ResolveOptions};

#[derive(Default)]
struct FakeStore {
    stored: Mutex<BTreeMap<String, Artifact>>,
}

impl ArtifactStore for FakeStore {
    fn store_artifact(&self, a: &Artifact, reference: &str) -> std::result::Result<String, String> {
        if reference.is_empty() || reference.starts_with(':') {
            return Err(format!("invalid reference {reference:?}"));
        }
        self.stored.lock().unwrap().insert(reference.to_string(), a.clone());
        Ok(format!("sha256:{:064x}", a.layer.len()))
    }
}

impl FakeStore {
    fn get(&self, r: &str) -> Artifact {
        self.stored.lock().unwrap()[r].clone()
    }
}

fn ctx() -> Context {
    Context::background()
}

async fn package(dir: &Path, file: &str, content: &str, tag: &str, opts: PackageOptions) -> (FakeStore, Result<String>) {
    let p = dir.join(file);
    std::fs::write(&p, content).unwrap();
    let src = resolve(&p.to_string_lossy(), None, &ResolveOptions::default()).unwrap();
    let store = FakeStore::default();
    let res = package_file_as_oci_to_store(&ctx(), &*src, tag, &store, opts).await;
    (store, res)
}

const AGENT: &str = "version: \"16\"\nagents:\n  root:\n    model: auto\n    description: A helpful AI assistant\n";

#[tokio::test]
async fn test_package_file_as_oci_to_store() {
    let d = TempDir::new().unwrap();
    let (store, res) = package(d.path(), "test.yaml", AGENT, "test-app:v1.0.0", PackageOptions::new()).await;
    let digest = res.unwrap();
    assert!(!digest.is_empty());
    let a = store.get("test-app:v1.0.0");
    assert!(a.annotations.contains_key("org.opencontainers.image.created"));
    assert_eq!(a.annotations["org.opencontainers.image.description"], "OCI artifact containing test.yaml");
    assert_eq!(a.layer, AGENT.as_bytes(), "a versioned config keeps the author's bytes");
    assert_eq!(a.layer_media_type, "application/yaml");
    assert_eq!(a.config_media_type, "application/vnd.docker.agent.config.v1+json");
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_metadata_tags_annotation() {
    let d = TempDir::new().unwrap();
    let content = "version: \"16\"\nmetadata:\n  tags:\n    - coding\n    - review\n  author: me\n  license: MIT\n  version: \"1.2\"\nagents:\n  root:\n    model: auto\n    description: A helpful AI assistant\n";
    let (store, res) = package(d.path(), "test.yaml", content, "test-tags:v1.0.0", PackageOptions::new()).await;
    res.unwrap();
    let a = store.get("test-tags:v1.0.0").annotations;
    assert_eq!(a["io.docker.agent.tags"], "coding,review");
    assert_eq!(a["org.opencontainers.image.authors"], "me");
    assert_eq!(a["org.opencontainers.image.licenses"], "MIT");
    assert_eq!(a["org.opencontainers.image.revision"], "1.2");
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_inlines_instruction_file() {
    let d = TempDir::new().unwrap();
    std::fs::create_dir_all(d.path().join("instructions")).unwrap();
    std::fs::write(d.path().join("instructions/root.md"), "You are a self-contained agent.").unwrap();
    let content = "version: \"16\"\nagents:\n  root:\n    model: auto\n    description: Test agent\n    instruction_file: instructions/root.md\n";
    let (store, res) = package(d.path(), "test.yaml", content, "test-instr:v1", PackageOptions::new()).await;
    res.unwrap();
    let layer = store.get("test-instr:v1").layer;
    let text = String::from_utf8(layer.clone()).unwrap();
    assert!(!text.contains("instruction_file"), "{text}");
    let pulled = crate::config::new_bytes_source("pulled.yaml", layer);
    let cfg = load(&ctx(), &*pulled, LoadOptions::new()).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "You are a self-contained agent.");
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_utf8_bom() {
    let d = TempDir::new().unwrap();
    let with_bom = format!("\u{feff}{AGENT}");
    let (store, res) = package(d.path(), "test.yaml", &with_bom, "test-bom:v1", PackageOptions::new()).await;
    res.unwrap();
    let layer = store.get("test-bom:v1").layer;
    assert_eq!(layer, with_bom.as_bytes(), "the preserved bytes keep the BOM");
    let pulled = crate::config::new_bytes_source("pulled.yaml", layer);
    let cfg = load(&ctx(), &*pulled, LoadOptions::new()).await.unwrap();
    assert_eq!(cfg.agents.first().description, "A helpful AI assistant");
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_invalid_tag() {
    let d = TempDir::new().unwrap();
    let (_, res) = package(d.path(), "test.txt", "test content", "", PackageOptions::new()).await;
    assert!(res.is_err());
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_with_providers() {
    let d = TempDir::new().unwrap();
    let content = "providers:\n  my_gateway:\n    api_type: openai_chatcompletions\n    base_url: http://localhost:8080\n    token_key: MY_API_KEY\n\nagents:\n  root:\n    model: my_gateway/gpt-4o\n    description: Test agent\n";
    let (store, res) = package(d.path(), "test.yaml", content, "test-providers:v1.0.0", PackageOptions::new()).await;
    assert!(!res.unwrap().is_empty());
    let data = String::from_utf8(store.get("test-providers:v1.0.0").layer).unwrap();
    for want in ["providers:", "my_gateway:", "api_type:", "base_url:", "token_key:", "version: '16'"] {
        assert!(data.contains(want), "{want} missing from:\n{data}");
    }
}

struct FakeProtector;

impl Protector for FakeProtector {
    fn protect(
        &self,
        a: &mut BTreeMap<String, String>,
        data: &[u8],
        reference: &str,
        _: SystemTime,
        mode: ProtectMode,
    ) -> std::result::Result<(), String> {
        a.insert("test.subject".into(), reference.into());
        a.insert("test.len".into(), data.len().to_string());
        if mode == ProtectMode::Encrypt {
            a.insert("test.encrypted".into(), "x".into());
        }
        Ok(())
    }
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_with_protection() {
    for (mode, tag) in [(ProtectMode::Sign, "test-protected:sign"), (ProtectMode::Encrypt, "test-protected:encrypt")] {
        let d = TempDir::new().unwrap();
        let opts = PackageOptions::new().with_protection(Arc::new(FakeProtector), mode);
        let (store, res) = package(d.path(), "test.yaml", AGENT, tag, opts).await;
        res.unwrap();
        let a = store.get(tag).annotations;
        assert_eq!(a["test.subject"], tag, "the statement attests the published reference");
        assert_eq!(a["test.len"], AGENT.len().to_string(), "the attested data is the layer");
        assert_eq!(a.contains_key("test.encrypted"), mode == ProtectMode::Encrypt);
    }
}

#[tokio::test]
async fn test_package_file_as_oci_to_store_without_protection_has_no_annotations() {
    let d = TempDir::new().unwrap();
    let (store, res) = package(d.path(), "test.yaml", AGENT, "test-plain:v1", PackageOptions::new()).await;
    res.unwrap();
    assert!(!store.get("test-plain:v1").annotations.keys().any(|k| k.starts_with("test.")));
}

#[tokio::test]
async fn test_package_defaults_latest_tag() {
    let d = TempDir::new().unwrap();
    let (store, res) = package(d.path(), "test.yaml", AGENT, "noversion", PackageOptions::new()).await;
    res.unwrap();
    store.get("noversion:latest");
}

#[test]
fn test_config_uses_instruction_file() {
    assert!(config_uses_instruction_file(b"agents:\n  a:\n    instruction_file: x.md\n"));
    assert!(config_uses_instruction_file(b"agents:\n  a:\n    instruction_file: ['', y.md]\n"));
    assert!(!config_uses_instruction_file(b"agents:\n  a:\n    instruction_file: ''\n"));
    assert!(!config_uses_instruction_file(b"agents: [1]\n"));
    assert!(!config_uses_instruction_file(b"agent \"x\" {}"));
}

#[test]
fn test_rfc3339() {
    assert_eq!(rfc3339(SystemTime::UNIX_EPOCH), "1970-01-01T00:00:00Z");
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_709_251_199);
    assert_eq!(rfc3339(t), "2024-02-29T23:59:59Z");
}

#[tokio::test]
async fn test_package_into_content_store() {
    let d = TempDir::new().unwrap();
    let base = TempDir::new().unwrap();
    let store = ruagent_platform_ext::content::Store::with_base_dir(base.path()).unwrap();
    let p = d.path().join("test.yaml");
    std::fs::write(&p, AGENT).unwrap();
    let src = resolve(&p.to_string_lossy(), None, &ResolveOptions::default()).unwrap();
    let digest = package_file_as_oci_to_store(&ctx(), &*src, "test-app:v1", &store, PackageOptions::new()).await.unwrap();
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(store.get_artifact("test-app:v1").unwrap(), AGENT);
    let meta = store.get_artifact_metadata("test-app:v1").unwrap();
    assert_eq!(meta.annotations["org.opencontainers.image.description"], "OCI artifact containing test.yaml");
}

/// Go `TestPackageFileAsOCIToStore_HCLInlinesLocalFiles`: HCL resolves
/// instruction_file and file() locally, so the artifact is always the
/// resolved YAML and loads without the original directory.
#[tokio::test]
async fn test_package_file_as_oci_to_store_hcl_inlines_local_files() {
    let d = TempDir::new().unwrap();
    std::fs::create_dir_all(d.path().join("prompts")).unwrap();
    std::fs::write(d.path().join("prompts/root.md"), "You are the root.").unwrap();
    std::fs::write(d.path().join("prompts/helper.md"), "You are the helper.").unwrap();
    let content = r#"agent "root" {
  model            = "auto"
  description      = "Root agent"
  instruction_file = "prompts/root.md"
  sub_agents       = ["helper"]
}

agent "helper" {
  model       = "auto"
  description = "Helper agent"
  instruction = file("prompts/helper.md")
}
"#;
    let (store, res) = package(d.path(), "agent.hcl", content, "test-hcl-instruction-file:v1.0.0", PackageOptions::new()).await;
    res.unwrap();
    let layer = store.get("test-hcl-instruction-file:v1.0.0").layer;
    let text = String::from_utf8(layer.clone()).unwrap();
    assert!(text.contains("You are the root."), "{text}");
    assert!(text.contains("You are the helper."), "{text}");
    assert!(!text.contains("instruction_file"), "{text}");
    assert!(!text.contains("file("), "{text}");

    let pulled = crate::config::new_bytes_source("pulled.yaml", layer);
    let cfg = load(&ctx(), &*pulled, LoadOptions::new()).await.unwrap();
    assert_eq!(cfg.agents.first().instruction, "You are the root.");
}
