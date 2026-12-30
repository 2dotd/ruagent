//! Port of `pkg/tools/mcp/skills_manifest.go`: spec validation of SEP-2640
//! skill entries, URI resolution inside a skill root, manifest directory
//! listings and content verification.

use std::collections::{BTreeMap, BTreeSet};

use ruagent_tools::skills::mcp::McpSkillSummary;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::skills_protocol::{DirResource, SkillEntry, SkillResource, DIRECTORY_MIME_TYPE};

pub(crate) const MAX_SKILL_RESOURCES: usize = 512;
pub(crate) const MAX_SKILL_TOTAL_BYTES: i64 = 16 * 1024 * 1024;

/// Go `validatedSkill`: an immutable, spec-validated skill entry.
#[derive(Debug, Clone)]
pub(crate) struct ValidatedSkill {
    pub(crate) entry: SkillEntry,
    pub(crate) root: String,
    name: String,
    desc: String,
    pub(crate) manifest: BTreeMap<String, SkillResource>,
}

impl ValidatedSkill {
    /// Go `newValidatedSkill`.
    pub(crate) fn new(entry: SkillEntry) -> Result<Self, String> {
        let Some((root, final_segment)) = skill_root_and_name(&entry.uri) else {
            return Err(format!(
                "skill URI {:?} must have a scheme and end with /SKILL.md",
                entry.uri
            ));
        };
        let Some(fm) = &entry.frontmatter else {
            return Err("missing frontmatter".into());
        };
        let field = |k: &str| {
            fm.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let (name, desc) = (field("name"), field("description"));
        if name.trim().is_empty() {
            return Err("frontmatter missing non-empty name".into());
        }
        if desc.trim().is_empty() {
            return Err("frontmatter missing non-empty description".into());
        }
        if final_segment != name {
            return Err(format!(
                "skill URI final segment {final_segment:?} does not match frontmatter name {name:?}"
            ));
        }
        if !entry.resources.present {
            return Err("missing resources".into());
        }
        let mut vs = ValidatedSkill {
            entry,
            root,
            name,
            desc,
            manifest: BTreeMap::new(),
        };
        if vs.entry.resources.dynamic {
            return Ok(vs);
        }
        let items = &vs.entry.resources.manifest;
        if items.is_empty() {
            return Err("resources manifest must not be empty".into());
        }
        if items.len() > MAX_SKILL_RESOURCES {
            return Err(format!(
                "skill has {} resources, exceeding limit of {MAX_SKILL_RESOURCES}",
                items.len()
            ));
        }
        let prefix = format!("{}/", vs.root);
        let mut manifest = BTreeMap::new();
        let mut total: i64 = 0;
        for r in items {
            if r.uri.is_empty() {
                return Err("manifest resource missing uri".into());
            }
            if manifest.contains_key(&r.uri) {
                return Err(format!("duplicate manifest resource {:?}", r.uri));
            }
            let Some(rel) = r.uri.strip_prefix(&prefix) else {
                return Err(format!(
                    "manifest resource {:?} escapes skill root {:?}",
                    r.uri, vs.root
                ));
            };
            if !is_safe_relative_skill_path(rel) {
                return Err(format!(
                    "manifest resource {:?} has invalid relative path",
                    r.uri
                ));
            }
            if r.size < 0 {
                return Err(format!("manifest resource {:?} has negative size", r.uri));
            }
            if !is_valid_sha256_digest(&r.digest) {
                return Err(format!(
                    "manifest resource {:?} has invalid digest {:?}",
                    r.uri, r.digest
                ));
            }
            if r.size > MAX_SKILL_TOTAL_BYTES - total {
                return Err(format!(
                    "skill total size exceeds limit of {MAX_SKILL_TOTAL_BYTES} bytes"
                ));
            }
            total += r.size;
            manifest.insert(r.uri.clone(), r.clone());
        }
        if !manifest.contains_key(&vs.entry.uri) {
            return Err(format!(
                "resources manifest missing SKILL.md entry {:?}",
                vs.entry.uri
            ));
        }
        vs.manifest = manifest;
        Ok(vs)
    }

    /// Go `isDynamic`.
    pub(crate) fn is_dynamic(&self) -> bool {
        self.entry.resources.dynamic
    }

    /// Go `summary`.
    pub(crate) fn summary(&self) -> McpSkillSummary {
        let mut files = Vec::new();
        if !self.is_dynamic() {
            let prefix = format!("{}/", self.root);
            for uri in self.manifest.keys() {
                if *uri != self.entry.uri {
                    files.push(uri.strip_prefix(&prefix).unwrap_or(uri).to_string());
                }
            }
            files.sort();
        }
        McpSkillSummary {
            uri: self.entry.uri.clone(),
            name: self.name.clone(),
            description: self.desc.clone(),
            files,
            dynamic: self.is_dynamic(),
        }
    }

    /// Go `resolveFileURI`.
    pub(crate) fn resolve_file_uri(&self, raw_path: &str) -> Result<String, String> {
        let p = raw_path.trim();
        if p.is_empty() {
            return Err("file path is required".into());
        }
        let prefix = format!("{}/", self.root);
        if p.contains("://") {
            let Some(rel) = p.strip_prefix(&prefix) else {
                return Err(format!(
                    "file URI {p:?} is outside skill root {:?}",
                    self.root
                ));
            };
            if !is_safe_relative_skill_path(rel) {
                return Err(format!("invalid file URI {p:?}"));
            }
            return Ok(p.to_string());
        }
        if p.starts_with('/') || p.contains('\\') {
            return Err(format!(
                "file path {raw_path:?} must be relative to the skill root"
            ));
        }
        let cleaned = clean_path(p);
        if !is_safe_relative_skill_path(&cleaned) {
            return Err(format!("file path {raw_path:?} escapes skill root"));
        }
        Ok(prefix + &cleaned)
    }

    /// Go `resolveDirURI`.
    pub(crate) fn resolve_dir_uri(&self, raw_path: &str) -> Result<String, String> {
        let p = raw_path.trim();
        if p.is_empty() || p == "." || p == "./" {
            return Ok(self.root.clone());
        }
        let p = p.strip_suffix('/').unwrap_or(p);
        if p.contains("://") {
            if p == self.root {
                return Ok(self.root.clone());
            }
            let prefix = format!("{}/", self.root);
            let Some(rel) = p.strip_prefix(&prefix) else {
                return Err(format!(
                    "directory URI {p:?} is outside skill root {:?}",
                    self.root
                ));
            };
            if !is_safe_relative_skill_path(rel) {
                return Err(format!("invalid directory URI {p:?}"));
            }
            return Ok(p.to_string());
        }
        if p.starts_with('/') || p.contains('\\') {
            return Err(format!(
                "directory path {raw_path:?} must be relative to the skill root"
            ));
        }
        let cleaned = clean_path(p);
        if cleaned == "." {
            return Ok(self.root.clone());
        }
        if !is_safe_relative_skill_path(&cleaned) {
            return Err(format!("directory path {raw_path:?} escapes skill root"));
        }
        Ok(format!("{}/{cleaned}", self.root))
    }

    /// Go `listDir`: direct children of `dir_uri` in the held manifest,
    /// sorted by URI; nested paths collapse into directory entries.
    pub(crate) fn list_dir(&self, dir_uri: &str) -> Vec<DirResource> {
        let prefix = format!("{dir_uri}/");
        let mut seen_dirs = BTreeSet::new();
        let mut entries = Vec::new();
        for uri in self.manifest.keys() {
            let Some(rest) = uri.strip_prefix(&prefix) else {
                continue;
            };
            if let Some(idx) = rest.find('/') {
                let dir_name = &rest[..idx];
                let child = format!("{prefix}{dir_name}");
                if seen_dirs.insert(child.clone()) {
                    entries.push(DirResource {
                        uri: child,
                        name: dir_name.to_string(),
                        mime_type: DIRECTORY_MIME_TYPE.into(),
                    });
                }
                continue;
            }
            entries.push(DirResource {
                uri: uri.clone(),
                name: rest.to_string(),
                mime_type: String::new(),
            });
        }
        entries.sort_by(|a, b| a.uri.cmp(&b.uri));
        entries
    }

    /// Go `verifyFrontmatter`: SKILL.md's YAML frontmatter must equal the
    /// entry's frontmatter after JSON normalization.
    pub(crate) fn verify_frontmatter(&self, raw: &[u8]) -> Result<(), String> {
        let Some(fm) = extract_yaml_frontmatter(raw) else {
            return Err("SKILL.md is missing YAML frontmatter".into());
        };
        let parsed: Value = serde_yaml::from_str::<Option<Value>>(&fm)
            .map_err(|e| format!("parsing SKILL.md frontmatter: {e}"))?
            .unwrap_or(Value::Null);
        let expected = self
            .entry
            .frontmatter
            .clone()
            .map(Value::Object)
            .unwrap_or(Value::Null);
        if normalize_json_value(&parsed) != normalize_json_value(&expected) {
            return Err("SKILL.md frontmatter does not match skill entry metadata".into());
        }
        Ok(())
    }
}

/// Go `verifyDigestAndSize`.
pub(crate) fn verify_digest_and_size(raw: &[u8], expected: &SkillResource) -> Result<(), String> {
    if raw.len() as i64 != expected.size {
        return Err(format!(
            "size mismatch: got {} bytes, manifest expected {}",
            raw.len(),
            expected.size
        ));
    }
    let actual = format!("sha256:{}", hex::encode(Sha256::digest(raw)));
    if actual != expected.digest {
        return Err(format!(
            "digest mismatch: got {actual}, manifest expected {}",
            expected.digest
        ));
    }
    Ok(())
}

/// Go `skillRootAndName`: `(root, final segment)` for a
/// `<scheme>://…/<name>/SKILL.md` URI, with or without an authority.
pub(crate) fn skill_root_and_name(uri: &str) -> Option<(String, String)> {
    let scheme_sep = uri.find("://").filter(|&i| i > 0)?;
    if !uri.ends_with("/SKILL.md") {
        return None;
    }
    let u = url::Url::parse(uri).ok()?;
    if u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    let root = uri.strip_suffix("/SKILL.md")?.to_string();
    let after_scheme = &root[scheme_sep + 3..];
    // Authority-bearing (skill://code-review/SKILL.md) or empty-authority
    // (file:///skills/code-review/SKILL.md) URIs.
    let trimmed = if u.host_str().is_none_or(str::is_empty) {
        after_scheme.strip_prefix('/')?
    } else {
        after_scheme
    };
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.ends_with('/') {
        return None;
    }
    if !trimmed.split('/').all(is_safe_skill_path_segment) {
        return None;
    }
    let final_segment = trimmed.rsplit('/').next().unwrap_or(trimmed).to_string();
    (!final_segment.is_empty()).then_some((root, final_segment))
}

/// Go `isSafeRelativeSkillPath`.
pub(crate) fn is_safe_relative_skill_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.ends_with('/') || rel.contains('\\') {
        return false;
    }
    rel.split('/').all(is_safe_skill_path_segment)
}

/// Go `isSafeSkillPathSegment`: rejects `.`/`..` and separators, also
/// after percent-decoding.
pub(crate) fn is_safe_skill_path_segment(seg: &str) -> bool {
    if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
        return false;
    }
    match path_unescape(seg) {
        Some(d) => !(d.is_empty() || d == "." || d == ".." || d.contains('/') || d.contains('\\')),
        None => false,
    }
}

/// Go `url.PathUnescape`: `None` on a malformed escape or invalid UTF-8.
fn path_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Go `isValidSHA256Digest`: `sha256:` + 64 lowercase hex digits.
pub(crate) fn is_valid_sha256_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|h| {
        h.len() == 64
            && h.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    })
}

/// Go `extractYAMLFrontmatter`.
pub(crate) fn extract_yaml_frontmatter(raw: &[u8]) -> Option<String> {
    let normalized = String::from_utf8_lossy(raw)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let rest = normalized.strip_prefix("---\n")?;
    if let Some((block, _)) = rest.split_once("\n---\n") {
        return Some(block.to_string());
    }
    rest.strip_suffix("\n---").map(str::to_string)
}

/// Go `normalizeJSONValue`: a JSON round trip, under which every number is a
/// float64 (`1` and `1.0` compare equal).
pub(crate) fn normalize_json_value(v: &Value) -> Value {
    match v {
        Value::Number(n) => n
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| v.clone()),
        Value::Array(a) => Value::Array(a.iter().map(normalize_json_value).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), normalize_json_value(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Go `path.Clean` for a relative, slash-separated path.
fn clean_path(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|s| *s != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    if out.is_empty() {
        ".".into()
    } else {
        out.join("/")
    }
}
