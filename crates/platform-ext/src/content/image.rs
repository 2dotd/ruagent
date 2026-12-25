//! The slice of go-containerregistry `v1.Image` the content store, remote
//! and protect packages use: an OCI image with a JSON config and layers,
//! its manifest/digest, and the Docker tarball format of `crane.Save` /
//! `tarball.ImageFromPath`. Also Go `content.NewArtifactImage`.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub const OCI_MANIFEST_SCHEMA1: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_CONFIG_JSON: &str = "application/vnd.oci.image.config.v1+json";
pub const OCI_UNCOMPRESSED_LAYER: &str = "application/vnd.oci.image.layer.v1.tar";
pub const DOCKER_MANIFEST_SCHEMA2: &str = "application/vnd.docker.distribution.manifest.v2+json";
pub const DOCKER_CONFIG_JSON: &str = "application/vnd.docker.container.image.v1+json";
pub const DOCKER_LAYER: &str = "application/vnd.docker.image.rootfs.diff.tar.gzip";

/// `sha256:<hex>` of `data`.
pub fn sha256_digest(data: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(data)))
}

/// Go `v1.Descriptor` (the fields manifests carry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Descriptor {
    #[serde(rename = "mediaType")]
    pub media_type: String,
    pub size: i64,
    pub digest: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
    #[serde(rename = "artifactType", default, skip_serializing_if = "String::is_empty")]
    pub artifact_type: String,
}

/// Go `v1.Manifest`; field order matches Go's struct (and thus its JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(rename = "schemaVersion")]
    pub schema_version: i64,
    #[serde(rename = "mediaType", default, skip_serializing_if = "String::is_empty")]
    pub media_type: String,
    pub config: Descriptor,
    pub layers: Vec<Descriptor>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Descriptor>,
    /// Go injects this via `NewArtifactImage` (absent from `v1.Manifest`).
    #[serde(rename = "artifactType", default, skip_serializing_if = "String::is_empty")]
    pub artifact_type: String,
}

/// One layer: the blob as stored/transferred, and whether it is gzipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub media_type: String,
    pub blob: Vec<u8>,
    pub gzip: bool,
}

impl Layer {
    /// Go `static.NewLayer`: uncompressed content as-is.
    pub fn new_static(data: Vec<u8>, media_type: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            blob: data,
            gzip: false,
        }
    }
    pub fn digest(&self) -> String {
        sha256_digest(&self.blob)
    }
    pub fn uncompressed(&self) -> std::io::Result<Vec<u8>> {
        if !self.gzip {
            return Ok(self.blob.clone());
        }
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(self.blob.as_slice()).read_to_end(&mut out)?;
        Ok(out)
    }
    /// Streaming reader over the uncompressed content.
    pub fn uncompressed_reader(&self) -> Box<dyn Read + '_> {
        if self.gzip {
            Box::new(flate2::read::GzDecoder::new(self.blob.as_slice()))
        } else {
            Box::new(self.blob.as_slice())
        }
    }
    pub fn diff_id(&self) -> std::io::Result<String> {
        Ok(sha256_digest(&self.uncompressed()?))
    }
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            media_type: self.media_type.clone(),
            size: self.blob.len() as i64,
            digest: self.digest(),
            annotations: BTreeMap::new(),
            artifact_type: String::new(),
        }
    }
}

/// An OCI image (Go `v1.Image`), immutable once built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub media_type: String,
    pub config_media_type: String,
    pub config: Vec<u8>,
    pub layers: Vec<Layer>,
    pub annotations: BTreeMap<String, String>,
    pub artifact_type: String,
    pub subject: Option<Descriptor>,
    /// The manifest exactly as received from a registry; cleared by every
    /// mutation so the digest always covers what would be pushed.
    pub raw: Option<Vec<u8>>,
}

#[derive(Serialize)]
struct RootFs<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    diff_ids: Vec<String>,
}

#[derive(Serialize)]
struct ConfigFile<'a> {
    architecture: &'a str,
    created: &'a str,
    os: &'a str,
    rootfs: RootFs<'a>,
    config: serde_json::Map<String, serde_json::Value>,
}

impl Image {
    /// Go `mutate.AppendLayers(empty.Image, layers...)` (OCI media types).
    pub fn from_layers(layers: Vec<Layer>) -> Self {
        let mut img = Self {
            media_type: OCI_MANIFEST_SCHEMA1.into(),
            config_media_type: OCI_CONFIG_JSON.into(),
            config: Vec::new(),
            layers,
            annotations: BTreeMap::new(),
            artifact_type: String::new(),
            subject: None,
            raw: None,
        };
        img.config = img.default_config();
        img
    }

    fn default_config(&self) -> Vec<u8> {
        let diff_ids = self.layers.iter().filter_map(|l| l.diff_id().ok()).collect();
        serde_json::to_vec(&ConfigFile {
            architecture: "",
            created: "0001-01-01T00:00:00Z",
            os: "",
            rootfs: RootFs {
                kind: "layers",
                diff_ids,
            },
            config: Default::default(),
        })
        .expect("static config serializes")
    }

    /// Go `mutate.ConfigMediaType`.
    pub fn with_config_media_type(mut self, mt: impl Into<String>) -> Self {
        self.raw = None;
        self.config_media_type = mt.into();
        self
    }
    /// Go `mutate.Annotations`.
    pub fn with_annotations(mut self, a: BTreeMap<String, String>) -> Self {
        self.raw = None;
        self.annotations.extend(a);
        self
    }
    /// Go `content.NewArtifactImage`.
    pub fn with_artifact_type(mut self, t: impl Into<String>) -> Self {
        self.raw = None;
        self.artifact_type = t.into();
        self
    }
    /// Go `mutate.Subject`.
    pub fn with_subject(mut self, d: Descriptor) -> Self {
        self.raw = None;
        self.subject = Some(d);
        self
    }

    pub fn manifest(&self) -> Manifest {
        Manifest {
            schema_version: 2,
            media_type: self.media_type.clone(),
            config: Descriptor {
                media_type: self.config_media_type.clone(),
                size: self.config.len() as i64,
                digest: sha256_digest(&self.config),
                annotations: BTreeMap::new(),
                artifact_type: String::new(),
            },
            layers: self.layers.iter().map(Layer::descriptor).collect(),
            annotations: self.annotations.clone(),
            subject: self.subject.clone(),
            artifact_type: self.artifact_type.clone(),
        }
    }

    /// Serialized manifest. With an artifact type it is re-encoded as a
    /// sorted JSON object, as Go's `artifactImage.RawManifest` does.
    pub fn raw_manifest(&self) -> Vec<u8> {
        if let Some(r) = &self.raw {
            return r.clone();
        }
        let m = self.manifest();
        if self.artifact_type.is_empty() {
            return serde_json::to_vec(&m).expect("manifest serializes");
        }
        let v = serde_json::to_value(&m).expect("manifest serializes");
        let sorted: BTreeMap<String, serde_json::Value> = match v {
            serde_json::Value::Object(o) => o.into_iter().collect(),
            _ => unreachable!(),
        };
        serde_json::to_vec(&sorted).expect("manifest serializes")
    }

    /// Go `img.Digest()`: sha256 of the raw manifest.
    pub fn digest(&self) -> String {
        sha256_digest(&self.raw_manifest())
    }

    pub fn size(&self) -> usize {
        self.raw_manifest().len()
    }

    /// Go `crane.Save`: Docker tarball with `manifest.json`, the config blob
    /// named by its digest and layers as `<hex>.tar.gz`.
    pub fn save_tarball(&self, reference: &str, w: impl Write) -> std::io::Result<()> {
        let cfg_name = sha256_digest(&self.config);
        let layer_names: Vec<String> = self
            .layers
            .iter()
            .map(|l| format!("{}.tar.gz", l.digest().trim_start_matches("sha256:")))
            .collect();
        let tags: Vec<&str> = if reference.contains('@') { vec![] } else { vec![reference] };
        let manifest = serde_json::json!([{
            "Config": cfg_name,
            "RepoTags": tags,
            "Layers": layer_names,
            // Extension (ignored by Docker): lets the reader restore media types.
            "LayerMediaTypes": self.layers.iter().map(|l| l.media_type.clone()).collect::<Vec<_>>(),
            "MediaType": self.media_type,
            "ConfigMediaType": self.config_media_type,
            "Annotations": self.annotations,
            "ArtifactType": self.artifact_type,
        }]);
        let mut tb = tar::Builder::new(w);
        let mut add = |name: &str, data: &[u8]| -> std::io::Result<()> {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tb.append_data(&mut h, name, data)
        };
        add(&cfg_name, &self.config)?;
        for (l, n) in self.layers.iter().zip(&layer_names) {
            add(n, &l.blob)?;
        }
        add("manifest.json", &serde_json::to_vec(&manifest)?)?;
        tb.finish()
    }

    /// Go `tarball.ImageFromPath`.
    pub fn load_tarball(r: impl Read) -> std::io::Result<Self> {
        let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
        let mut files = BTreeMap::new();
        for e in tar::Archive::new(r).entries()? {
            let mut e = e?;
            let name = e.path()?.to_string_lossy().to_string();
            let mut buf = Vec::new();
            e.read_to_end(&mut buf)?;
            files.insert(name, buf);
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Entry {
            config: String,
            #[serde(default)]
            layers: Vec<String>,
            #[serde(default)]
            layer_media_types: Vec<String>,
            #[serde(default)]
            media_type: String,
            #[serde(default)]
            config_media_type: String,
            #[serde(default)]
            annotations: BTreeMap<String, String>,
            #[serde(default)]
            artifact_type: String,
        }
        let m: Vec<Entry> = serde_json::from_slice(files.get("manifest.json").ok_or_else(|| bad("missing manifest.json"))?)?;
        let e = m.into_iter().next().ok_or_else(|| bad("empty manifest.json"))?;
        let config = files.get(&e.config).cloned().ok_or_else(|| bad("missing config"))?;
        let mut layers = Vec::new();
        for (i, n) in e.layers.iter().enumerate() {
            let blob = files.get(n).cloned().ok_or_else(|| bad("missing layer"))?;
            let gzip = blob.starts_with(&[0x1f, 0x8b]);
            let media_type = e.layer_media_types.get(i).cloned().unwrap_or_else(|| {
                if gzip { DOCKER_LAYER } else { OCI_UNCOMPRESSED_LAYER }.into()
            });
            layers.push(Layer { media_type, blob, gzip });
        }
        Ok(Self {
            media_type: if e.media_type.is_empty() { DOCKER_MANIFEST_SCHEMA2.into() } else { e.media_type },
            config_media_type: if e.config_media_type.is_empty() { DOCKER_CONFIG_JSON.into() } else { e.config_media_type },
            config,
            layers,
            annotations: e.annotations,
            artifact_type: e.artifact_type,
            subject: None,
            raw: None,
        })
    }
}
