//! `pkg/config/references.go` helpers (shim until ruagent-configload lands).

use std::sync::OnceLock;

use regex::Regex;

fn is_local_file(input: &str) -> bool {
    let ext = std::path::Path::new(input)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "yaml" | "yml" | "hcl") || input.starts_with("/dev/fd/") {
        return true;
    }
    std::fs::metadata(input).is_ok_and(|m| !m.is_dir())
}

/// Approximates go-containerregistry `name.ParseReference` (non-strict).
pub fn is_oci_reference(input: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    if is_local_file(input) {
        return false;
    }
    let re = RE.get_or_init(|| {
        let comp = r"[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*";
        // Registry hostname must contain '.', ':', or be "localhost" (per OCI distribution spec).
        let registry = r"(?:(?:[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+(?::[0-9]+)?|(?:[a-zA-Z0-9-]+:[0-9]+)|localhost)/)?";
        Regex::new(&format!(
            r"^{registry}{comp}(?:/{comp})*(?::[A-Za-z0-9_][A-Za-z0-9_.-]{{0,127}})?(?:@sha256:[a-f0-9]{{64}})?$"
        ))
        .expect("valid regex")
    });
    re.is_match(input)
}

pub fn is_url_reference(input: &str) -> bool {
    input.starts_with("http://") || input.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references() {
        for oci in [
            "myorg/coder",
            "docker.io/org/agent:v1",
            "agent",
            "localhost:5000/a/b:tag",
        ] {
            assert!(is_oci_reference(oci), "{oci}");
        }
        for not in [
            "./agent.yaml",
            "agent.yaml",
            "x.YML",
            "/dev/fd/3",
            "Has Space",
            "UPPER/case",
            "",
        ] {
            assert!(!is_oci_reference(not), "{not}");
        }
        assert!(is_url_reference("https://x/a.yaml"));
        assert!(!is_url_reference("ftp://x"));
    }
}
