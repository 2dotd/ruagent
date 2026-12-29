//! Port of `pkg/oci`: packages an agent config as an OCI artifact in the
//! local content store.
//!
//! The image building and storing (`go-containerregistry` + `content.Store`)
//! and the signing (`protect.Key`) are not ported yet; they sit behind the
//! [`ArtifactStore`] and [`Protector`] traits (see docs/port/configload.md).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use ruagent_config::latest;
use ruagent_core::Context;
use ruagent_support::version;

use crate::config::{load, LoadOptions, Source};
use crate::error::{Error, Result};

/// Media type of the single YAML layer.
pub const LAYER_MEDIA_TYPE: &str = "application/yaml";
/// Config media type of the OCI manifest.
pub const CONFIG_MEDIA_TYPE: &str = "application/vnd.docker.agent.config.v1+json";

/// What [`package_file_as_oci_to_store`] hands to the store: one YAML layer
/// in an OCI manifest with the given annotations.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub layer: Vec<u8>,
    pub layer_media_type: &'static str,
    pub config_media_type: &'static str,
    pub annotations: BTreeMap<String, String>,
}

/// Go `content.Store.StoreArtifact`: returns the manifest digest.
pub trait ArtifactStore: Send + Sync {
    fn store_artifact(&self, artifact: &Artifact, reference: &str) -> std::result::Result<String, String>;
}

impl ArtifactStore for ruagent_platform_ext::content::Store {
    fn store_artifact(&self, a: &Artifact, reference: &str) -> std::result::Result<String, String> {
        use ruagent_platform_ext::content::image::{Image, Layer};
        let img = Image::from_layers(vec![Layer::new_static(a.layer.clone(), a.layer_media_type)])
            .with_config_media_type(a.config_media_type)
            .with_annotations(a.annotations.clone());
        ruagent_platform_ext::content::Store::store_artifact(self, &img, reference).map_err(|e| e.to_string())
    }
}

/// Go `protect.Mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectMode {
    Sign,
    Encrypt,
}

/// Go `protect.NewStatement` + `Key.Protect`: adds the signature (or
/// encrypted copy) annotations attesting `reference` and `data`.
pub trait Protector: Send + Sync {
    fn protect(
        &self,
        annotations: &mut BTreeMap<String, String>,
        data: &[u8],
        reference: &str,
        created_at: SystemTime,
        mode: ProtectMode,
    ) -> std::result::Result<(), String>;
}

/// Go `packageOptions` / `PackageOption`.
#[derive(Clone, Default)]
pub struct PackageOptions {
    protection: Option<(Arc<dyn Protector>, ProtectMode)>,
    versions: Option<ruagent_config::versions::VersionRegistrar>,
}

impl PackageOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `WithProtection`.
    pub fn with_protection(mut self, key: Arc<dyn Protector>, mode: ProtectMode) -> Self {
        self.protection = Some((key, mode));
        self
    }

    /// Go hardcodes `legacy.Register`; until `ruagent_config::legacy` lands the
    /// caller supplies the registrar (None = latest only).
    pub fn with_versions(mut self, v: Option<ruagent_config::versions::VersionRegistrar>) -> Self {
        self.versions = v;
        self
    }
}

/// Go `PackageFileAsOCIToStore`.
pub async fn package_file_as_oci_to_store(
    ctx: &Context,
    agent_source: &dyn Source,
    artifact_ref: &str,
    store: &dyn ArtifactStore,
    opts: PackageOptions,
) -> Result<String> {
    let mut artifact_ref = artifact_ref.to_string();
    if !artifact_ref.contains(':') {
        artifact_ref.push_str(":latest");
    }

    let cfg = load(ctx, agent_source, LoadOptions::new().with_versions(opts.versions))
        .await
        .map_err(|e| e.wrap("loading config"))?;

    let mut data = agent_source
        .read(ctx)
        .await
        .map_err(|e| e.wrap("reading file"))?;
    // Match load's BOM handling without changing the preserved bytes.
    let parse_data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data).to_vec();
    let is_hcl = ruagent_config::hcl::is_hcl_source(&agent_source.name(), &parse_data);
    let version = if is_hcl {
        String::new()
    } else {
        crate::config::sniff_version(&parse_data)
            .map_err(|e| Error::msg(format!("looking for version in config file\n{e}")))?
    };

    // Push a self-contained artifact: keep the author's bytes unless the
    // version was injected, the config is HCL (its file() calls resolve
    // locally and artifacts are always YAML) or instruction_file contents
    // were inlined.
    if version.is_empty() || is_hcl || config_uses_instruction_file(&parse_data) {
        data = serde_yaml::to_string(&cfg)
            .map_err(|e| Error::msg(format!("marshaling config: {e}")))?
            .into_bytes();
    }

    let created_at = SystemTime::now();
    let annotations = annotations(&cfg, agent_source, created_at);
    let mut annotations = annotations;
    if let Some((key, mode)) = &opts.protection {
        key.protect(&mut annotations, &data, &artifact_ref, created_at, *mode)
            .map_err(|e| Error::msg(format!("protecting config: {e}")))?;
    }

    let artifact = Artifact {
        layer: data,
        layer_media_type: LAYER_MEDIA_TYPE,
        config_media_type: CONFIG_MEDIA_TYPE,
        annotations,
    };
    store
        .store_artifact(&artifact, &artifact_ref)
        .map_err(|e| Error::msg(format!("storing artifact in content store: {e}")))
}

fn annotations(cfg: &latest::Config, source: &dyn Source, created_at: SystemTime) -> BTreeMap<String, String> {
    let base = Path::new(&source.name())
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut a = BTreeMap::from([
        ("io.docker.cagent.version".to_string(), version::VERSION.to_string()),
        ("io.docker.agent.version".to_string(), version::VERSION.to_string()),
        ("org.opencontainers.image.created".to_string(), rfc3339(created_at)),
        (
            "org.opencontainers.image.description".to_string(),
            format!("OCI artifact containing {base}"),
        ),
    ]);
    let m = &cfg.metadata;
    for (k, v) in [
        ("org.opencontainers.image.authors", &m.author),
        ("org.opencontainers.image.licenses", &m.license),
        ("org.opencontainers.image.revision", &m.version),
    ] {
        if !v.is_empty() {
            a.insert(k.to_string(), v.clone());
        }
    }
    if !m.tags.is_empty() {
        a.insert("io.docker.agent.tags".to_string(), m.tags.join(","));
    }
    a
}

/// UTC RFC 3339 timestamp (Go `time.RFC3339`).
fn rfc3339(t: SystemTime) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Go `configUsesInstructionFile`: a tolerant probe for a non-empty
/// `instruction_file` on any agent.
pub(crate) fn config_uses_instruction_file(data: &[u8]) -> bool {
    let Ok(serde_yaml::Value::Mapping(probe)) = serde_yaml::from_slice::<serde_yaml::Value>(data) else {
        return false;
    };
    let Some(serde_yaml::Value::Mapping(agents)) = probe.get("agents") else {
        return false;
    };
    agents.values().any(|agent| match agent.get("instruction_file") {
        Some(serde_yaml::Value::String(s)) => !s.is_empty(),
        Some(serde_yaml::Value::Sequence(items)) => {
            items.iter().any(|i| i.as_str().is_some_and(|s| !s.is_empty()))
        }
        _ => false,
    })
}

#[cfg(test)]
#[path = "oci_tests.rs"]
mod tests;
