//! Checksum config and merging (port of `pkg/toolinstall/checksum.go`).

use serde::{Deserialize, Serialize};

/// Mirrors the aqua registry `checksum` schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checksum {
    #[serde(rename = "type")]
    pub kind: String,
    pub asset: String,
    pub url: String,
    pub algorithm: String,
    pub enabled: Option<bool>,
}

impl Checksum {
    /// Reports whether checksum verification should be attempted.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

/// Overlays the non-empty fields of `override_` onto `base`.
pub fn merge_checksum(base: Option<&Checksum>, override_: Option<&Checksum>) -> Option<Checksum> {
    let Some(base) = base else {
        return override_.cloned();
    };
    let Some(override_) = override_ else {
        return Some(base.clone());
    };

    let mut merged = base.clone();
    if !override_.kind.is_empty() {
        merged.kind.clone_from(&override_.kind);
    }
    if !override_.asset.is_empty() {
        merged.asset.clone_from(&override_.asset);
    }
    if !override_.url.is_empty() {
        merged.url.clone_from(&override_.url);
    }
    if !override_.algorithm.is_empty() {
        merged.algorithm.clone_from(&override_.algorithm);
    }
    if override_.enabled.is_some() {
        merged.enabled = override_.enabled;
    }
    Some(merged)
}
