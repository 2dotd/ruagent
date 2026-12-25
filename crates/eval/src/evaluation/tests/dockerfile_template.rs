//! Port of `dockerfile_template_test.go`.

use crate::evaluation::build::{
    render_dockerfile, DockerfileData, DOCKERFILE_CUSTOM_TEMPLATE, DOCKERFILE_TEMPLATE,
};

const ENTRYPOINT: &str =
    r#"ENTRYPOINT ["/run.sh", "/docker-agent", "run", "--exec", "--yolo", "--json"]"#;

fn render(custom: bool, copy_working_dir: bool, base_image: &str, agent_image: &str) -> String {
    let tmpl = if custom {
        DOCKERFILE_CUSTOM_TEMPLATE
    } else {
        DOCKERFILE_TEMPLATE
    };
    render_dockerfile(
        tmpl,
        &DockerfileData {
            copy_working_dir,
            base_image: base_image.into(),
            agent_image: agent_image.into(),
        },
    )
}

/// Regression guard for docker/docker-agent#796: the custom template must copy
/// the binary and wrap it with the /run.sh entrypoint like the default one.
#[test]
fn test_dockerfile_custom_template_parity() {
    let out = render(true, true, "python:3.12", "docker/docker-agent:1.2.3");
    assert!(out.contains("FROM python:3.12"));
    assert!(out.contains("COPY --from=docker/docker-agent:1.2.3 /docker-agent /"));
    assert!(out.contains(ENTRYPOINT));
    assert!(out.contains("/run.sh"));
}

#[test]
fn test_dockerfile_templates_render() {
    for custom in [false, true] {
        for copy in [false, true] {
            let out = render(custom, copy, "alpine:latest", "docker/docker-agent:edge");
            assert!(out.contains("ENTRYPOINT ["));
            assert_eq!(out.contains("COPY . ./"), copy, "custom={custom} copy={copy}");
        }
    }
}

#[test]
fn test_dockerfile_templates_skip_injection_when_agent_image_empty() {
    for custom in [false, true] {
        let out = render(custom, false, "alpine:latest", "");
        assert!(!out.contains("COPY --from="));
        assert!(out.contains(ENTRYPOINT));
    }
}

#[test]
fn default_template_renders_exactly_like_go() {
    assert_eq!(
        render(false, true, "", "docker/docker-agent:edge"),
        "# syntax=docker/dockerfile:1\n\n\
FROM alpine:latest\n\
LABEL \"io.docker.agent.evals.image\"=\"default\"\n\
COPY --from=docker/docker-agent:edge /docker-agent /\n\
RUN printf '#!/usr/bin/env sh\\nset -euo pipefail\\nexec \"$@\"\\n' > /run.sh && chmod +x /run.sh\n\
WORKDIR /working_dir\n\
ENV TELEMETRY_ENABLED=false\n\
ENV DOCKER_AGENT_HIDE_TELEMETRY_BANNER=1\n\
ENTRYPOINT [\"/run.sh\", \"/docker-agent\", \"run\", \"--exec\", \"--yolo\", \"--json\"]\n\
COPY . ./\n\n"
    );
}
