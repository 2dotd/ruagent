//! Port of `pkg/evaluation/agent_image.go`.

use std::sync::LazyLock;

use regex::Regex;

use super::types::Config;

/// Docker Hub repository CI publishes the docker-agent binary to.
const DEFAULT_AGENT_IMAGE_REPO: &str = "docker/docker-agent";

/// Injected when the host CLI is not a release build.
pub(crate) const EDGE_AGENT_IMAGE: &str = "docker/docker-agent:edge";

/// Host CLI version (Go `version.Version`). Deviation: `ruagent_support`
/// does not export its `version` module yet, so the same build-time
/// `RUAGENT_VERSION` injection is read here.
const HOST_VERSION: &str = match option_env!("RUAGENT_VERSION") {
    Some(v) => v,
    None => "dev",
};

/// Go `NoAgentImage`: skip injecting a docker-agent binary entirely.
pub const NO_AGENT_IMAGE: &str = "none";

/// Go `DefaultAgentImage`: the release image matching the host CLI version,
/// or the rolling `:edge` image for non-release builds.
pub fn default_agent_image() -> String {
    default_agent_image_for(HOST_VERSION)
}

/// Pure core of [`default_agent_image`], taking the host version explicitly.
pub(crate) fn default_agent_image_for(host_version: &str) -> String {
    match parse_semver(host_version) {
        Some(v) => format!("{DEFAULT_AGENT_IMAGE_REPO}:{v}"),
        None => EDGE_AGENT_IMAGE.to_string(),
    }
}

/// Go `ResolvedAgentImage`: explicit override, default when unset, or "" for
/// [`NO_AGENT_IMAGE`].
pub fn resolved_agent_image(cfg: &Config) -> String {
    match cfg.agent_image.as_str() {
        "" => default_agent_image(),
        NO_AGENT_IMAGE => String::new(),
        other => other.to_string(),
    }
}

/// Masterminds `semver.NewVersion` (lenient: optional `v`, minor and patch)
/// followed by `Version.String()`.
fn parse_semver(s: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^v?([0-9]+)(\.[0-9]+)?(\.[0-9]+)?(-([0-9A-Za-z\-]+(\.[0-9A-Za-z\-]+)*))?(\+([0-9A-Za-z\-]+(\.[0-9A-Za-z\-]+)*))?$",
        )
        .unwrap()
    });
    let c = RE.captures(s)?;
    let num = |i: usize| -> Option<u64> {
        match c.get(i) {
            None => Some(0),
            Some(m) => m.as_str().trim_start_matches('.').parse().ok(),
        }
    };
    let mut out = format!("{}.{}.{}", num(1)?, num(2)?, num(3)?);
    if let Some(pre) = c.get(5) {
        out.push('-');
        out.push_str(pre.as_str());
    }
    if let Some(meta) = c.get(8) {
        out.push('+');
        out.push_str(meta.as_str());
    }
    Some(out)
}
