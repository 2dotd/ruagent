//! The part of go-containerregistry `pkg/name` that `build.go` uses:
//! `ParseReference`, `NewDigest` and `Context().Name()` (registry +
//! repository, with Docker Hub defaults applied).

const DEFAULT_REGISTRY: &str = "index.docker.io";
const DEFAULT_TAG: &str = "latest";

/// Go `name.ParseReference(s).Context().Name()`; `None` when invalid.
pub(crate) fn parse_reference_repository(s: &str) -> Option<String> {
    parse_tag(s).or_else(|| parse_digest(s))
}

/// Go `name.NewDigest(s).Context().Name()`; `None` when invalid.
pub(crate) fn parse_digest(s: &str) -> Option<String> {
    let (base, digest) = s.split_once('@')?;
    if digest.contains('@') || !valid_digest(digest) {
        return None;
    }
    parse_tag(base)
}

/// `sha256:` followed by 64 lowercase hex characters.
fn valid_digest(d: &str) -> bool {
    d.len() == 71
        && d.chars().all(|c| "sh:0123456789abcdef".contains(c))
        && d.strip_prefix("sha256:")
            .is_some_and(|hex| hex.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Go `name.NewTag`: repository with an optional `:tag`.
fn parse_tag(s: &str) -> Option<String> {
    if s.contains('@') {
        return None;
    }
    let (base, tag) = match s.rsplit_once(':') {
        Some((b, t)) if !t.contains('/') => (b, t),
        _ => (s, DEFAULT_TAG),
    };
    if !valid_tag(tag) {
        return None;
    }
    repository_name(base)
}

fn valid_tag(t: &str) -> bool {
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    t.len() <= 128
        && (first.is_ascii_alphanumeric() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// Go `name.NewRepository(..).Name()`.
fn repository_name(name: &str) -> Option<String> {
    let (registry, repo) = match name.split_once('/') {
        Some((first, rest))
            if first.contains('.') || first.contains(':') || first == "localhost" =>
        {
            (first, rest.to_string())
        }
        _ => (DEFAULT_REGISTRY, name.to_string()),
    };
    let registry = if registry == "docker.io" {
        DEFAULT_REGISTRY
    } else {
        registry
    };
    let repo = if registry == DEFAULT_REGISTRY && !repo.contains('/') {
        format!("library/{repo}")
    } else {
        repo
    };
    if repo.is_empty()
        || repo.len() > 255
        || !repo
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c))
    {
        return None;
    }
    Some(format!("{registry}/{repo}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_docker_hub_names() {
        let d = format!("sha256:{}", "a".repeat(64));
        assert_eq!(
            parse_reference_repository("docker/docker-agent:edge").as_deref(),
            Some("index.docker.io/docker/docker-agent")
        );
        assert_eq!(
            parse_digest(&format!("docker.io/docker/docker-agent@{d}")).as_deref(),
            Some("index.docker.io/docker/docker-agent")
        );
        assert_eq!(
            parse_reference_repository("alpine").as_deref(),
            Some("index.docker.io/library/alpine")
        );
        assert_eq!(
            parse_reference_repository("localhost:5000/x:1").as_deref(),
            Some("localhost:5000/x")
        );
        assert_eq!(parse_digest("docker/docker-agent@bad"), None);
        assert_eq!(parse_reference_repository("Upper/Case"), None);
    }
}
