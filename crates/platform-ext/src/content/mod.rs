//! Port of docker-agent `pkg/content` (`store.go`, `artifact.go`): the local
//! content store for OCI artifacts (agent packages). Artifacts are kept as
//! Docker tarballs named by digest, with a JSON metadata file and a
//! `refs/<sha256(reference)>` index, byte-compatible in layout with Go.

pub mod image;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub use image::{Descriptor, Image, Layer, Manifest};

/// Go `content` errors; messages match Go.
#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    /// Go `ErrInvalidDigest` wrapped with the digest.
    #[error("invalid artifact digest: {0:?}")]
    InvalidDigest(String),
    /// Go `ErrStoreCorrupted`: safe to re-fetch from the remote.
    #[error("local artifact store corrupted")]
    StoreCorrupted,
    /// Go `configsize.ErrTooLarge` from an oversized first layer.
    #[error("{0}")]
    TooLarge(String),
    #[error("{0}")]
    Other(String),
}

impl ContentError {
    fn wrap(ctx: &str, e: impl std::fmt::Display) -> Self {
        ContentError::Other(format!("{ctx}: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, ContentError>;

fn digest_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^sha256:[0-9a-f]{64}$").unwrap())
}

/// Go `validateDigest`: guards digests used as filename components.
pub fn validate_digest(digest: &str) -> Result<()> {
    if digest_re().is_match(digest) {
        Ok(())
    } else {
        Err(ContentError::InvalidDigest(digest.into()))
    }
}

/// Go `ArtifactMetadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactMetadata {
    pub digest: String,
    pub reference: String,
    pub size: i64,
    pub stored_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
}

/// Go `Store`.
#[derive(Debug, Clone)]
pub struct Store {
    base_dir: PathBuf,
}

fn digest_filename(digest: &str, ext: &str) -> String {
    format!("{}{ext}", digest.replace(':', "-"))
}

fn ref_hash(reference: &str) -> String {
    hex::encode(Sha256::digest(reference.as_bytes()))
}

fn not_found_is_corrupt(e: std::io::Error, ctx: &str) -> ContentError {
    if e.kind() == std::io::ErrorKind::NotFound {
        ContentError::StoreCorrupted
    } else {
        ContentError::wrap(ctx, e)
    }
}

impl Store {
    /// Go `NewStore()`: `<data dir>/store`.
    pub fn new() -> Result<Self> {
        Self::with_base_dir(ruagent_support::paths::get_data_dir().join("store"))
    }

    /// Go `NewStore(WithBaseDir(dir))`.
    pub fn with_base_dir(dir: impl Into<PathBuf>) -> Result<Self> {
        let base_dir = dir.into();
        create_private_dir(&base_dir).map_err(|e| ContentError::wrap("creating store directory", e))?;
        Ok(Self { base_dir })
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    fn tar_path(&self, digest: &str) -> PathBuf {
        self.base_dir.join(digest_filename(digest, ".tar"))
    }

    /// Go `StoreArtifact`: returns the image digest.
    pub fn store_artifact(&self, img: &Image, reference: &str) -> Result<String> {
        let digest = img.digest();
        validate_digest(&digest)?;
        let tar_path = self.tar_path(&digest);
        let mut buf = Vec::new();
        img.save_tarball(reference, &mut buf)
            .map_err(|e| ContentError::wrap("saving image to tar", e))?;
        ruagent_support::atomicfile::write(&tar_path, buf.as_slice(), 0o600)
            .map_err(|e| ContentError::wrap("saving image to tar", e))?;
        let size = std::fs::metadata(&tar_path)
            .map_err(|e| ContentError::wrap("getting file stats", e))?
            .len() as i64;
        let md = ArtifactMetadata {
            digest: digest.clone(),
            reference: reference.into(),
            size,
            stored_at: Utc::now(),
            labels: BTreeMap::new(),
            annotations: img.annotations.clone(),
        };
        self.save_metadata(&digest, &md)
            .map_err(|e| ContentError::wrap("saving metadata", e))?;
        self.create_reference_link(reference, &digest)
            .map_err(|e| ContentError::wrap("creating reference link", e))?;
        Ok(digest)
    }

    /// Go `GetArtifactImage`.
    pub fn get_artifact_image(&self, identifier: &str) -> Result<Image> {
        let path = self.get_artifact_path(identifier)?;
        let f = std::fs::File::open(&path).map_err(|e| not_found_is_corrupt(e, "checking artifact file"))?;
        Image::load_tarball(std::io::BufReader::new(f)).map_err(|_| ContentError::StoreCorrupted)
    }

    /// Go `GetArtifactPath`.
    pub fn get_artifact_path(&self, identifier: &str) -> Result<PathBuf> {
        let digest = self.resolve_identifier(identifier)?;
        let p = self.tar_path(&digest);
        std::fs::metadata(&p).map_err(|e| not_found_is_corrupt(e, "checking artifact file"))?;
        Ok(p)
    }

    /// Go `GetArtifactMetadata`.
    pub fn get_artifact_metadata(&self, identifier: &str) -> Result<ArtifactMetadata> {
        let digest = self.resolve_identifier(identifier)?;
        self.load_metadata(&digest)
    }

    /// Go `GetArtifact`: the first layer's uncompressed content, capped by
    /// `configsize`.
    pub fn get_artifact(&self, identifier: &str) -> Result<String> {
        let img = self.get_artifact_image(identifier)?;
        let layer = img.layers.first().ok_or(ContentError::StoreCorrupted)?;
        match ruagent_support::configsize::read(layer.uncompressed_reader()) {
            Ok(data) => String::from_utf8(data).map_err(|_| ContentError::StoreCorrupted),
            Err(e) if ruagent_support::configsize::is_too_large(&e) => Err(ContentError::TooLarge(e.to_string())),
            Err(_) => Err(ContentError::StoreCorrupted),
        }
    }

    /// Go `ListArtifacts`: entries without readable metadata are skipped.
    pub fn list_artifacts(&self) -> Result<Vec<ArtifactMetadata>> {
        let rd = std::fs::read_dir(&self.base_dir).map_err(|e| ContentError::wrap("reading store directory", e))?;
        let mut out = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() || !name.ends_with(".tar") {
                continue;
            }
            let digest = name.trim_end_matches(".tar").replacen("sha256-", "sha256:", 1);
            if let Ok(md) = self.load_metadata(&digest) {
                out.push(md);
            }
        }
        Ok(out)
    }

    /// Go `DeleteArtifact`.
    pub fn delete_artifact(&self, identifier: &str) -> Result<()> {
        let digest = self.resolve_identifier(identifier)?;
        let rm = |p: PathBuf, what: &str| match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(ContentError::wrap(what, e)),
            _ => Ok(()),
        };
        rm(self.tar_path(&digest), "removing tar file")?;
        rm(self.base_dir.join(digest_filename(&digest, ".json")), "removing metadata file")?;
        if self.base_dir.join("refs").exists() {
            self.remove_reference_links(&digest)
                .map_err(|e| ContentError::wrap("removing reference links", e))?;
        }
        Ok(())
    }

    /// Go `resolveIdentifier`: bare digest, `repo@sha256:…`, or a reference
    /// (tag-less defaults to `:latest`).
    pub fn resolve_identifier(&self, identifier: &str) -> Result<String> {
        if identifier.starts_with("sha256:") {
            validate_digest(identifier)?;
            return Ok(identifier.into());
        }
        if let Some(i) = identifier.rfind("@sha256:") {
            let d = &identifier[i + 1..];
            validate_digest(d)?;
            return Ok(d.into());
        }
        let mut r = identifier.to_string();
        if !r.contains(':') {
            r.push_str(":latest");
        }
        self.resolve_reference(&r)
    }

    fn resolve_reference(&self, reference: &str) -> Result<String> {
        let f = self.base_dir.join("refs").join(ref_hash(reference));
        let data = std::fs::read_to_string(f).map_err(|e| not_found_is_corrupt(e, "reading reference file"))?;
        let d = data.trim().to_string();
        validate_digest(&d).map_err(|e| ContentError::Other(format!("ref {reference:?}: {e}")))?;
        Ok(d)
    }

    fn create_reference_link(&self, reference: &str, digest: &str) -> std::io::Result<()> {
        let dir = self.base_dir.join("refs");
        create_private_dir(&dir)?;
        ruagent_support::atomicfile::write(dir.join(ref_hash(reference)), digest.as_bytes(), 0o600)
    }

    fn remove_reference_links(&self, digest: &str) -> std::io::Result<()> {
        for e in std::fs::read_dir(self.base_dir.join("refs"))?.flatten() {
            let p = e.path();
            if p.is_dir() {
                continue;
            }
            if std::fs::read_to_string(&p).is_ok_and(|d| d.trim() == digest) {
                let _ = std::fs::remove_file(&p);
            }
        }
        Ok(())
    }

    fn save_metadata(&self, digest: &str, md: &ArtifactMetadata) -> std::io::Result<()> {
        let data = serde_json::to_vec_pretty(md)?;
        ruagent_support::atomicfile::write(
            self.base_dir.join(digest_filename(digest, ".json")),
            data.as_slice(),
            0o600,
        )
    }

    fn load_metadata(&self, digest: &str) -> Result<ArtifactMetadata> {
        let p = self.base_dir.join(digest_filename(digest, ".json"));
        let data = std::fs::read(p).map_err(|e| not_found_is_corrupt(e, "reading metadata file"))?;
        serde_json::from_slice(&data).map_err(|e| ContentError::wrap("unmarshaling metadata", e))
    }
}

fn create_private_dir(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
