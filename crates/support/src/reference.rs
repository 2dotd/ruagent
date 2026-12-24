//! Port of docker-agent `pkg/reference`: OCI reference → filename helpers.

/// Go `OciRefToFilename`: converts an OCI reference to a safe, consistent
/// filename, e.g. `docker.io/myorg/agent:v1` → `docker.io_myorg_agent_v1.yaml`.
pub fn oci_ref_to_filename(oci_ref: &str) -> String {
    let mut safe: String = oci_ref
        .chars()
        .map(|c| match c {
            '/' | ':' | '@' | '\\' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    if !safe.ends_with(".yaml") {
        safe.push_str(".yaml");
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_oci_ref_to_filename() {
        let cases = [
            ("ordinary ref with tag", "docker.io/myorg/agent:v1", "docker.io_myorg_agent_v1.yaml"),
            ("registry with port", "localhost:5000/test", "localhost_5000_test.yaml"),
            ("ref with digest", "myorg/agent@sha256:deadbeef", "myorg_agent_sha256_deadbeef.yaml"),
            (
                "port tag and digest",
                "registry.example.com:443/org/agent:v2@sha256:abc123",
                "registry.example.com_443_org_agent_v2_sha256_abc123.yaml",
            ),
            ("no tag", "myorg/agent", "myorg_agent.yaml"),
            ("slash", "a/b", "a_b.yaml"),
            ("colon", "a:b", "a_b.yaml"),
            ("at sign", "a@b", "a_b.yaml"),
            ("backslash", r"a\b", "a_b.yaml"),
            ("asterisk", "a*b", "a_b.yaml"),
            ("question mark", "a?b", "a_b.yaml"),
            ("double quote", "a\"b", "a_b.yaml"),
            ("less than", "a<b", "a_b.yaml"),
            ("greater than", "a>b", "a_b.yaml"),
            ("pipe", "a|b", "a_b.yaml"),
            ("all replaced characters", r#"/:@\*?"<>|"#, "__________.yaml"),
            ("empty input", "", ".yaml"),
            ("existing .yaml suffix", "agent.yaml", "agent.yaml"),
            ("ref with .yaml suffix", "myorg/agent.yaml", "myorg_agent.yaml"),
            ("safe characters kept", "already_safe-name.v1", "already_safe-name.v1.yaml"),
        ];
        for (name, input, want) in cases {
            assert_eq!(oci_ref_to_filename(input), want, "{name}");
        }
    }

    // Go FuzzOciRefToFilename invariants, over the seeds plus unicode input.
    #[test]
    fn invariants() {
        let seeds = [
            "docker.io/myorg/agent:v1",
            "localhost:5000/test",
            "myorg/agent@sha256:deadbeef",
            "",
            ".yaml",
            "agent.yaml",
            r#"/:@\*?"<>|"#,
            "already_safe",
            "hAcllo/wArld:tag",
            "héllo/wörld:täg",
        ];
        for s in seeds {
            let got = oci_ref_to_filename(s);
            assert!(got.ends_with(".yaml"), "{s}");
            assert!(!got.contains(['/', ':', '@', '\\', '*', '?', '"', '<', '>', '|']), "{s}");
            assert_eq!(oci_ref_to_filename(&got), got, "idempotent {s}");
        }
    }
}
