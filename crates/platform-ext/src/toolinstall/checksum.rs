//! Port of `pkg/toolinstall/checksum.go`.

use std::io::Read;
use std::path::Path;

use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};

use super::archive::{render_template, TemplateData};
use super::error::{Error, Result, ResultExt};
use super::registry::{Package, Registry};

/// Bounds the checksum manifest download; real manifests are a few KiB.
const MAX_CHECKSUM_FILE_SIZE: u64 = 1 << 20;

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
    /// A present checksum block defaults to enabled unless explicitly
    /// disabled. Go's nil receiver case is `Option::None` at call sites.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

pub(crate) fn checksum_enabled(c: Option<&Checksum>) -> bool {
    c.is_some_and(Checksum::is_enabled)
}

/// Overlays the non-empty fields of `override_` onto `base` (aqua platform
/// overrides, commonly `enabled: false` on one OS).
pub fn merge_checksum(base: Option<&Checksum>, override_: Option<&Checksum>) -> Option<Checksum> {
    let Some(base) = base else {
        return override_.cloned();
    };
    let Some(o) = override_ else {
        return Some(base.clone());
    };
    let mut merged = base.clone();
    for (dst, src) in [
        (&mut merged.kind, &o.kind),
        (&mut merged.asset, &o.asset),
        (&mut merged.url, &o.url),
        (&mut merged.algorithm, &o.algorithm),
    ] {
        if !src.is_empty() {
            dst.clone_from(src);
        }
    }
    if o.enabled.is_some() {
        merged.enabled = o.enabled;
    }
    Some(merged)
}

pub(crate) enum Hasher {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    pub(crate) fn update(&mut self, b: &[u8]) {
        match self {
            Hasher::Sha256(h) => h.update(b),
            Hasher::Sha512(h) => h.update(b),
        }
    }
    pub(crate) fn finalize_hex(self) -> String {
        match self {
            Hasher::Sha256(h) => hex::encode(h.finalize()),
            Hasher::Sha512(h) => hex::encode(h.finalize()),
        }
    }
    /// Only exercised by the hasher tests; no production caller yet.
    #[allow(dead_code)]
    pub(crate) fn size(&self) -> usize {
        match self {
            Hasher::Sha256(_) => 32,
            Hasher::Sha512(_) => 64,
        }
    }
}

/// Only strong algorithms; md5/sha1 are reported unsupported so
/// verification is skipped rather than giving false assurance.
pub(crate) fn new_hasher(algorithm: &str) -> Result<Hasher> {
    match algorithm.to_lowercase().as_str() {
        "" | "sha256" => Ok(Hasher::Sha256(Sha256::new())),
        "sha512" => Ok(Hasher::Sha512(Sha512::new())),
        _ => Err(Error::msg(format!(
            "unsupported checksum algorithm {algorithm:?}"
        ))),
    }
}

impl Registry {
    /// Downloads the advertised manifest and compares the asset digest.
    /// Fails closed once an enabled, supported checksum is advertised;
    /// unsupported types/algorithms are skipped with a warning.
    pub(crate) async fn verify_asset_checksum(
        &self,
        pkg: &Package,
        version: &str,
        asset_name: &str,
        asset_path: &Path,
        c: &Checksum,
        data: &TemplateData,
    ) -> Result<()> {
        let pkg_name = format!("{}/{}", pkg.repo_owner, pkg.repo_name);
        if !c.kind.is_empty() && c.kind != "github_release" {
            tracing::warn!(r#type = %c.kind, package = %pkg_name, "Skipping checksum verification: unsupported checksum type");
            return Ok(());
        }
        let mut hasher = match new_hasher(&c.algorithm) {
            Ok(h) => h,
            Err(reason) => {
                tracing::warn!(%reason, package = %pkg_name, "Skipping checksum verification");
                return Ok(());
            }
        };
        let checksum_asset =
            render_template(&c.asset, data).ctx(|| "rendering checksum asset template".into())?;
        if checksum_asset.is_empty() {
            tracing::warn!(package = %pkg_name, "Skipping checksum verification: no checksum asset");
            return Ok(());
        }
        let url = format!(
            "https://github.com/{}/{}/releases/download/{version}/{checksum_asset}",
            pkg.repo_owner, pkg.repo_name
        );
        let body = self
            .download(&url)
            .await
            .ctx(|| format!("downloading checksum file {checksum_asset}"))?;
        let mut manifest = Vec::new();
        let mut body = body;
        while let Some(chunk) = body
            .try_next()
            .await
            .ctx(|| format!("reading checksum file {checksum_asset}"))?
        {
            let room = (MAX_CHECKSUM_FILE_SIZE as usize).saturating_sub(manifest.len());
            manifest.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if room <= chunk.len() {
                break;
            }
        }
        let expected = parse_checksum_file(&manifest, asset_name)
            .ctx(|| format!("checksum file {checksum_asset}"))?;

        let mut f = std::fs::File::open(asset_path)?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f
                .read(&mut buf)
                .ctx(|| format!("hashing asset {asset_name}"))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let actual = hasher.finalize_hex();
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(Error::msg(format!(
                "checksum mismatch for {asset_name}: expected {expected}, got {actual}"
            )));
        }
        tracing::info!(package = %pkg_name, asset = asset_name, algorithm = %c.algorithm, "Verified asset checksum");
        Ok(())
    }
}

/// Extracts the digest for `asset_name` from a `<digest>  <file>` manifest
/// or a single bare-digest file; tolerates the `*` binary-mode marker.
pub(crate) fn parse_checksum_file(data: &[u8], asset_name: &str) -> Result<String> {
    let text = String::from_utf8_lossy(data);
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
    if let [only] = lines.as_slice() {
        let fields: Vec<&str> = only.split_whitespace().collect();
        if fields.len() == 1 {
            return Ok(fields[0].to_string());
        }
    }
    for line in lines {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        let name = fields[fields.len() - 1].trim_start_matches('*');
        let base = Path::new(name)
            .file_name()
            .and_then(|b| b.to_str())
            .unwrap_or(name);
        if name == asset_name || base == asset_name {
            return Ok(fields[0].to_string());
        }
    }
    Err(Error::msg(format!(
        "no checksum entry found for asset {asset_name:?}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_enabled() {
        assert!(!checksum_enabled(None));
        assert!(Checksum::default().is_enabled());
        assert!(Checksum {
            enabled: Some(true),
            ..Default::default()
        }
        .is_enabled());
        assert!(!Checksum {
            enabled: Some(false),
            ..Default::default()
        }
        .is_enabled());
    }

    #[test]
    fn merge_checksum_cases() {
        let base = Checksum {
            kind: "github_release".into(),
            asset: "checksums.txt".into(),
            algorithm: "sha256".into(),
            ..Default::default()
        };
        let merged = merge_checksum(
            Some(&base),
            Some(&Checksum {
                enabled: Some(false),
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!("github_release", merged.kind);
        assert_eq!("checksums.txt", merged.asset);
        assert!(!merged.is_enabled());
        assert!(base.is_enabled(), "base unchanged");
        assert_eq!(Some(base.clone()), merge_checksum(None, Some(&base)));
        assert_eq!(Some(base.clone()), merge_checksum(Some(&base), None));
        assert_eq!(None, merge_checksum(None, None));
        let merged = merge_checksum(
            Some(&base),
            Some(&Checksum {
                asset: "other.txt".into(),
                algorithm: "sha512".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!("other.txt", merged.asset);
        assert_eq!("sha512", merged.algorithm);
    }

    #[test]
    fn new_hasher_cases() {
        for algo in ["", "sha256", "SHA256"] {
            assert_eq!(32, new_hasher(algo).unwrap().size(), "{algo}");
        }
        assert_eq!(64, new_hasher("sha512").unwrap().size());
        for weak in ["md5", "sha1", "bogus"] {
            assert!(new_hasher(weak).is_err(), "{weak}");
        }
    }

    #[test]
    fn parse_checksum_file_table() {
        let cases: [(&str, &str, &str, Option<&str>); 6] = [
            (
                "multi-entry checksums.txt",
                "abc123  tool_linux_amd64.tar.gz\ndef456  tool_darwin_arm64.tar.gz\n",
                "tool_darwin_arm64.tar.gz",
                Some("def456"),
            ),
            (
                "binary-mode marker",
                "abc123 *tool_linux_amd64.tar.gz\n",
                "tool_linux_amd64.tar.gz",
                Some("abc123"),
            ),
            (
                "match by basename",
                "abc123  ./dist/tool_linux_amd64.tar.gz\n",
                "tool_linux_amd64.tar.gz",
                Some("abc123"),
            ),
            (
                "single bare digest",
                "deadbeef\n",
                "anything",
                Some("deadbeef"),
            ),
            (
                "asset not found",
                "abc123  other.tar.gz\n",
                "missing.tar.gz",
                None,
            ),
            ("empty manifest", "\n\n", "x", None),
        ];
        for (name, data, asset, want) in cases {
            let got = parse_checksum_file(data.as_bytes(), asset);
            match want {
                Some(w) => assert_eq!(w, got.unwrap(), "{name}"),
                None => assert!(got.is_err(), "{name}"),
            }
        }
    }

    #[test]
    fn parse_checksum_file_crlf() {
        assert_eq!(
            "def",
            parse_checksum_file(b"abc  a.tgz\r\ndef  b.tgz\r\n", "b.tgz").unwrap()
        );
    }
}
