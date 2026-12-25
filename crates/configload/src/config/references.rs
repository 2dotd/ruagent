//! Port of `pkg/config/references.go`.

use std::path::Path;

use super::source::is_url_reference;
use crate::name;

/// Go `StableSourceKey`: a Sources map key reduced to its stable identity.
/// URL keys (query-escaped) drop their query and fragment; other keys are
/// returned unchanged.
pub fn stable_source_key(key: &str) -> String {
    let Some(decoded) = query_unescape(key) else {
        return key.to_string();
    };
    if !is_url_reference(&decoded) {
        return key.to_string();
    }
    let Ok(mut u) = url::Url::parse(&decoded) else {
        return key.to_string();
    };
    u.set_query(None);
    u.set_fragment(None);
    u.to_string()
}

/// Go `IsOCIReference`.
pub fn is_oci_reference(input: &str) -> bool {
    !is_local_file(input) && name::parse_reference(input).is_ok()
}

/// Go `IsDigestReference`: pinned by digest (`ref@sha256:...`).
pub fn is_digest_reference(input: &str) -> bool {
    name::parse_reference(input).is_ok_and(|r| r.is_digest())
}

/// Go `isLocalFile`: a known config extension, `/dev/fd/`, or an existing file.
pub(crate) fn is_local_file(input: &str) -> bool {
    let ext = Path::new(input)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "yaml" | "yml" | "hcl") || input.starts_with("/dev/fd/") {
        return true;
    }
    std::fs::metadata(input).is_ok_and(|m| !m.is_dir())
}

/// Go `fileNameWithoutExt`.
pub(crate) fn file_name_without_ext(path: &str) -> String {
    let base = go_base(path);
    match base.rfind('.') {
        Some(i) => base[..i].to_string(),
        None => base.to_string(),
    }
}

/// Go `filepath.Base` on `/`-separated input (also splits on `\` on Windows).
fn go_base(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', std::path::MAIN_SEPARATOR]);
    if trimmed.is_empty() {
        return if path.is_empty() { "." } else { "/" };
    }
    match trimmed.rfind(['/', std::path::MAIN_SEPARATOR]) {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

/// Go `IsExternalReference`: an OCI image or URL rather than a local agent
/// name (local names never contain "/"). Handles `name:ref` too.
pub fn is_external_reference(input: &str) -> bool {
    let (_, r) = parse_external_agent_ref(input);
    is_external_ref(&r)
}

/// Go `ParseExternalAgentRef`: splits `name:reference`, or derives the name
/// from the reference (OCI: last path segment without tag; URL: file stem).
pub fn parse_external_agent_ref(input: &str) -> (String, String) {
    if is_external_ref(input) {
        return (external_ref_base_name(input), input.to_string());
    }
    if let Some(i) = input.find(':').filter(|i| *i > 0) {
        let candidate = &input[..i];
        let remainder = &input[i + 1..];
        if !candidate.contains('/') && is_external_ref(remainder) {
            return (candidate.to_string(), remainder.to_string());
        }
    }
    (input.to_string(), input.to_string())
}

fn is_external_ref(input: &str) -> bool {
    is_url_reference(input) || (input.contains('/') && is_oci_reference(input))
}

/// Go `externalRefBaseName`.
pub(crate) fn external_ref_base_name(r: &str) -> String {
    if is_url_reference(r) {
        return file_name_without_ext(r);
    }
    let mut base = r.rsplit_once('@').map_or(r, |(b, _)| b);
    // A colon before the last slash is a registry port, not a tag.
    if let Some((before, after)) = base.rsplit_once(':') {
        if !after.contains('/') {
            base = before;
        }
    }
    if let Some((_, after)) = base.rsplit_once('/') {
        base = after;
    }
    base.to_string()
}

/// Go `url.QueryEscape`.
pub fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Go `url.QueryUnescape`; `None` on a malformed escape.
pub fn query_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_support::reference::oci_ref_to_filename;

    #[test]
    fn test_oci_ref_to_filename() {
        for (name, input, want) in [
            ("simple reference", "myagent", "myagent.yaml"),
            ("reference with registry and tag", "docker.io/myorg/agent:v1", "docker.io_myorg_agent_v1.yaml"),
            ("localhost with port", "localhost:5000/test", "localhost_5000_test.yaml"),
            ("reference with digest", "myregistry.io/org/app@sha256:abc123", "myregistry.io_org_app_sha256_abc123.yaml"),
            ("already has .yaml extension", "myagent.yaml", "myagent.yaml"),
            (
                "complex path",
                "registry.example.com:443/project/subproject/agent:latest",
                "registry.example.com_443_project_subproject_agent_latest.yaml",
            ),
        ] {
            assert_eq!(oci_ref_to_filename(input), want, "{name}");
        }
    }

    #[test]
    fn test_is_external_reference() {
        for (name, input, want) in [
            ("OCI reference with namespace", "myorg/agent:tag", true),
            ("OCI reference with registry", "docker.io/myorg/myagent:v1", true),
            ("HTTPS URL", "https://example.com/agent.yaml", true),
            ("HTTP URL", "http://example.com/agent.yaml", true),
            ("simple agent name is not external", "my_agent", false),
            ("agent name with hyphen is not external", "my-local-agent", false),
            ("empty string is not external", "", false),
            ("named OCI reference is external", "reviewer:myorg/review-pr", true),
            ("named URL reference is external", "myagent:https://example.com/agent.yaml", true),
        ] {
            assert_eq!(is_external_reference(input), want, "{name}");
        }
    }

    #[test]
    fn test_parse_external_agent_ref() {
        let d = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let digest_ref = format!("docker.io/myorg/myagent@{d}");
        for (name, input, want_name, want_ref) in [
            ("simple OCI reference derives base name", "myorg/agent:tag", "agent", "myorg/agent:tag"),
            ("OCI reference with tag derives base name without tag", "docker.io/myorg/myagent:v1", "myagent", "docker.io/myorg/myagent:v1"),
            ("OCI reference with digest derives base name", digest_ref.as_str(), "myagent", digest_ref.as_str()),
            ("explicit name prefix", "reviewer:myorg/review-pr", "reviewer", "myorg/review-pr"),
            ("explicit name with tagged OCI ref", "myreviewer:docker.io/myorg/review-pr:v2", "myreviewer", "docker.io/myorg/review-pr:v2"),
            ("URL reference derives filename", "https://example.com/agent.yaml", "agent", "https://example.com/agent.yaml"),
            ("named URL reference", "myagent:https://example.com/agent.yaml", "myagent", "https://example.com/agent.yaml"),
            ("simple name without slash is not split", "my_agent", "my_agent", "my_agent"),
            ("OCI ref with registry port is not confused with name prefix", "localhost:5000/test/agent", "agent", "localhost:5000/test/agent"),
            ("deeply nested OCI path", "registry.example.com/org/sub/agent:latest", "agent", "registry.example.com/org/sub/agent:latest"),
        ] {
            let (n, r) = parse_external_agent_ref(input);
            assert_eq!((n.as_str(), r.as_str()), (want_name, want_ref), "{name}");
        }
    }

    #[test]
    fn test_external_ref_base_name() {
        for (name, input, want) in [
            ("empty", "", ""),
            ("bare name", "agent", "agent"),
            ("path", "myorg/agent", "agent"),
            ("tag", "myorg/agent:v1", "agent"),
            ("registry port", "localhost:5000/myorg/agent", "agent"),
            ("registry port and tag", "localhost:5000/myorg/agent:v1", "agent"),
            ("digest", "myorg/agent@sha256:abc123", "agent"),
            ("registry port and digest", "localhost:5000/myorg/agent@sha256:abc123", "agent"),
            ("tag and digest", "myorg/agent:v1@sha256:abc123", "agent"),
            ("last digest separator", "myorg/agent@other@sha256:abc123", "agent@other"),
            ("last tag separator", "myorg/agent:v1:v2", "agent:v1"),
            ("trailing slash", "myorg/", ""),
            ("empty tag", "myorg/agent:", "agent"),
            ("empty digest", "myorg/agent@", "agent"),
            ("URL", "https://example.com/agent.yaml", "agent"),
        ] {
            assert_eq!(external_ref_base_name(input), want, "{name}");
        }
    }

    #[test]
    fn test_stable_source_key() {
        let base = "http://localhost:7777/gordon-agent";
        for (name, key, want) in [
            ("strips query from url key", query_escape("http://localhost:7777/gordon-agent?gordonTag=v9-light&desktopVersion=4.81.0&origin=desktop"), base),
            ("another variant normalises to the same identity", query_escape("http://localhost:7777/gordon-agent?gordonTag=v9-dev&desktopVersion=4.81.0&origin=desktop"), base),
            ("strips all query params, keeping the path identity", query_escape("http://localhost:7777/gordon-agent?team=blue&gordonTag=v9"), base),
            ("strips fragment as well", query_escape("http://localhost:7777/gordon-agent?gordonTag=v9#section"), base),
            ("distinct paths keep distinct identities", query_escape("http://localhost:7777/other-agent?gordonTag=v9"), "http://localhost:7777/other-agent"),
            ("non-url key is returned unchanged", "docker_gordon.yaml".to_string(), "docker_gordon.yaml"),
            ("local file key is returned unchanged", "my-agent".to_string(), "my-agent"),
            ("malformed escape is returned unchanged", "%zz".to_string(), "%zz"),
        ] {
            assert_eq!(stable_source_key(&key), want, "{name}");
        }
    }

    #[test]
    fn test_stable_source_key_variants_collide() {
        let light = query_escape("http://localhost:7777/gordon-agent?gordonTag=v9-light&origin=desktop");
        let dev = query_escape("http://localhost:7777/gordon-agent?gordonTag=v9-dev&origin=desktop");
        assert_eq!(stable_source_key(&light), stable_source_key(&dev));
    }

    #[test]
    fn query_escape_round_trip() {
        for s in ["a b&c=d/é", "", "~-_."] {
            assert_eq!(query_unescape(&query_escape(s)).unwrap(), s);
        }
        assert_eq!(query_escape("a b"), "a+b");
    }

    #[test]
    fn digest_reference() {
        let d = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert!(is_digest_reference(&format!("myorg/a@{d}")));
        assert!(!is_digest_reference("myorg/a:v1"));
        assert!(!is_oci_reference("agent.yaml"));
    }
}
