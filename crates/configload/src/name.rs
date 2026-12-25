//! Minimal port of `github.com/google/go-containerregistry/pkg/name`
//! (non-strict `ParseReference`), which `pkg/config/references.go` and
//! `pkg/remote` use to classify OCI references.

const DEFAULT_REGISTRY: &str = "index.docker.io";
const DEFAULT_TAG: &str = "latest";
const REPOSITORY_CHARS: &str = "abcdefghijklmnopqrstuvwxyz0123456789_-./";
const TAG_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-.";
const DIGEST_CHARS: &str = "sh:0123456789abcdef";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// Empty means the default registry (Docker Hub).
    pub registry: String,
    pub repository: String,
}

impl Repository {
    pub fn registry_str(&self) -> &str {
        if self.registry.is_empty() {
            DEFAULT_REGISTRY
        } else {
            &self.registry
        }
    }

    /// Go `Repository.RepositoryStr`: Docker Hub single names get `library/`.
    pub fn repository_str(&self) -> String {
        if self.registry_str() == DEFAULT_REGISTRY && !self.repository.contains('/') {
            format!("library/{}", self.repository)
        } else {
            self.repository.clone()
        }
    }

    /// Go `Repository.Name`: fully qualified `registry/repository`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.registry_str(), self.repository_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Tag { repo: Repository, tag: String },
    Digest { repo: Repository, digest: String },
}

impl Reference {
    pub fn repository(&self) -> &Repository {
        match self {
            Reference::Tag { repo, .. } | Reference::Digest { repo, .. } => repo,
        }
    }

    pub fn is_digest(&self) -> bool {
        matches!(self, Reference::Digest { .. })
    }

    /// Go `Reference.Name()` (`Tag.Name` / `Digest.Name`).
    pub fn name(&self) -> String {
        match self {
            Reference::Tag { repo, tag } => format!("{}:{tag}", repo.name()),
            Reference::Digest { repo, digest } => format!("{}@{digest}", repo.name()),
        }
    }
}

fn check_element(what: &str, s: &str, chars: &str, min: usize, max: usize) -> Result<(), String> {
    if s.len() < min || s.len() > max {
        return Err(format!(
            "invalid {what} length: {s}, must be between {min} and {max} runes"
        ));
    }
    if let Some(c) = s.chars().find(|c| !chars.contains(*c)) {
        return Err(format!("invalid character {c:?} in {what}: {s}"));
    }
    Ok(())
}

/// Go `checkRegistry`: `url.Parse("//"+name).Host` must equal name.
fn check_registry(name: &str) -> Result<(), String> {
    // A non-special scheme keeps the port and does not normalize the host.
    let ok = url::Url::parse(&format!("x://{name}")).ok().is_some_and(|u| {
        let host = match u.port() {
            Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
            None => u.host_str().unwrap_or("").to_string(),
        };
        host == name
    });
    if ok && !name.contains(['/', '?', '#', '@']) {
        Ok(())
    } else {
        Err(format!("registries must be valid RFC 3986 URI authorities: {name}"))
    }
}

/// Go `NewRepository`.
pub fn new_repository(name: &str) -> Result<Repository, String> {
    if name.is_empty() {
        return Err("a repository name must be specified".into());
    }
    let (mut registry, mut repo) = (String::new(), name.to_string());
    if let Some((first, rest)) = name.split_once('/') {
        if first.contains('.') || first.contains(':') {
            registry = first.to_string();
            repo = rest.to_string();
        }
    }
    check_element("repository", &repo, REPOSITORY_CHARS, 2, 255)?;
    if !registry.is_empty() {
        check_registry(&registry)?;
    }
    Ok(Repository {
        registry,
        repository: repo,
    })
}

/// Go `NewTag` (non-strict: a missing tag defaults to `latest`).
pub fn new_tag(name: &str) -> Result<(Repository, String), String> {
    let (mut base, mut tag) = (name, DEFAULT_TAG);
    if let Some((b, t)) = name.rsplit_once(':') {
        if !t.contains('/') {
            base = b;
            tag = t;
        }
    }
    check_element("tag", tag, TAG_CHARS, 1, 128)?;
    Ok((new_repository(base)?, tag.to_string()))
}

/// Go `NewDigest`.
pub fn new_digest(name: &str) -> Result<(Repository, String), String> {
    let parts: Vec<&str> = name.split('@').collect();
    if parts.len() != 2 {
        return Err("a digest must contain exactly one '@' separator (e.g. registry/repository@digest)".into());
    }
    let (mut base, digest) = (parts[0].to_string(), parts[1]);
    check_element("digest", digest, DIGEST_CHARS, 7 + 64, 7 + 64)?;
    // A tag before the digest is allowed and ignored.
    if let Ok((repo, _)) = new_tag(&base) {
        base = if repo.registry.is_empty() {
            repo.repository
        } else {
            format!("{}/{}", repo.registry, repo.repository)
        };
    }
    Ok((new_repository(&base)?, digest.to_string()))
}

/// Go `ParseReference` (non-strict): tag first, then digest.
pub fn parse_reference(s: &str) -> Result<Reference, String> {
    if let Ok((repo, tag)) = new_tag(s) {
        return Ok(Reference::Tag { repo, tag });
    }
    if let Ok((repo, digest)) = new_digest(s) {
        return Ok(Reference::Digest { repo, digest });
    }
    Err(format!("could not parse reference: {s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn parses_like_go_containerregistry() {
        for ok in [
            "myagent",
            "myorg/agent:tag",
            "docker.io/myorg/myagent:v1",
            "localhost:5000/test/agent",
            "registry.example.com/org/sub/agent:latest",
        ] {
            assert!(parse_reference(ok).is_ok(), "{ok}");
        }
        assert!(parse_reference(&format!("docker.io/myorg/myagent@{DIGEST}")).unwrap().is_digest());
        assert!(parse_reference(&format!("myorg/a:v1@{DIGEST}")).unwrap().is_digest());
        for bad in ["", "a", "My/Agent", "agent:", "a/b@sha256:abc", "https://x/y", "a b"] {
            assert!(parse_reference(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fully_qualified_names() {
        assert_eq!(parse_reference("agent").unwrap().name(), "index.docker.io/library/agent:latest");
        assert_eq!(parse_reference("myorg/agent:v1").unwrap().name(), "index.docker.io/myorg/agent:v1");
        assert_eq!(
            parse_reference("localhost:5000/test").unwrap().name(),
            "localhost:5000/test:latest"
        );
    }
}
