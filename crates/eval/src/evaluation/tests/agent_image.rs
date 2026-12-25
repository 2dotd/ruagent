//! Port of `agent_image_test.go`.

use crate::evaluation::agent_image::{default_agent_image_for, EDGE_AGENT_IMAGE};
use crate::evaluation::*;

#[test]
fn test_default_agent_image() {
    for (name, version, want) in [
        ("release version with v prefix", "v1.133.0", "docker/docker-agent:1.133.0"),
        ("release version without v prefix", "1.133.0", "docker/docker-agent:1.133.0"),
        ("dev build", "dev", EDGE_AGENT_IMAGE),
        ("main build", "main", EDGE_AGENT_IMAGE),
        ("pr build", "pr", EDGE_AGENT_IMAGE),
        ("empty version", "", EDGE_AGENT_IMAGE),
    ] {
        assert_eq!(default_agent_image_for(version), want, "{name}");
    }
}

#[test]
fn default_agent_image_semver_edge_cases() {
    assert_eq!(default_agent_image_for("1.2"), "docker/docker-agent:1.2.0");
    assert_eq!(
        default_agent_image_for("v2.0.0-rc.1+build.5"),
        "docker/docker-agent:2.0.0-rc.1+build.5"
    );
    assert_eq!(default_agent_image_for("1.2.3.4"), EDGE_AGENT_IMAGE);
    assert_eq!(default_agent_image_for("ünïcode"), EDGE_AGENT_IMAGE);
}

#[test]
fn test_resolved_agent_image() {
    for (name, image, want) in [
        ("default", "", default_agent_image()),
        ("skip injection", NO_AGENT_IMAGE, String::new()),
        (
            "explicit override",
            "docker/docker-agent:1.100.0",
            "docker/docker-agent:1.100.0".into(),
        ),
        (
            "explicit override, different registry",
            "myregistry.example.com/docker-agent:custom",
            "myregistry.example.com/docker-agent:custom".into(),
        ),
    ] {
        let cfg = Config {
            agent_image: image.into(),
            ..Default::default()
        };
        assert_eq!(resolved_agent_image(&cfg), want, "{name}");
    }
}
