//! The slice of go-containerregistry `pkg/name` the remote package uses:
//! `ParseReference`, `Reference.Name()`, `Registry.Scheme()`.

use std::sync::OnceLock;

use regex::Regex;

pub const DEFAULT_REGISTRY: &str = "index.docker.io";
const DEFAULT_TAG: &str = "latest";

/// Tag or digest part of a reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pin {
    Tag(String),
    Digest(String),
}

/// Go `name.Reference` (a `name.Tag` or `name.Digest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub registry: String,
    pub repository: String,
    pub pin: Pin,
    /// Go `name.Insecure`: plain HTTP.
    pub insecure: bool,
}

fn repo_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[a-z0-9]+(?:(?:[._]|__|[-]*)[a-z0-9]+)*(?:/[a-z0-9]+(?:(?:[._]|__|[-]*)[a-z0-9]+)*)*$").unwrap()
    })
}
fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\w][\w.-]{0,127}$").unwrap())
}
fn digest_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^sha256:[0-9a-f]{64}$").unwrap())
}

/// Go `name.ParseReference` (non-strict: defaults registry and tag).
pub fn parse_reference(s: &str) -> Result<Reference, String> {
    let bad = |what: &str| format!("could not parse reference: {s}: {what}");
    let (rest, digest) = match s.split_once('@') {
        Some((r, d)) => {
            if !digest_re().is_match(d) {
                return Err(bad("invalid digest"));
            }
            (r, Some(d.to_string()))
        }
        None => (s, None),
    };
    let (repo_part, tag) = match rest.rfind(':') {
        Some(i) if !rest[i + 1..].contains('/') => (&rest[..i], Some(rest[i + 1..].to_string())),
        _ => (rest, None),
    };
    if let Some(t) = &tag {
        if !tag_re().is_match(t) {
            return Err(bad("invalid tag"));
        }
    }
    let (registry, mut repository) = match repo_part.split_once('/') {
        Some((first, r)) if first.contains('.') || first.contains(':') || first == "localhost" => {
            (first.to_string(), r.to_string())
        }
        _ => (DEFAULT_REGISTRY.to_string(), repo_part.to_string()),
    };
    let registry = if registry == "docker.io" {
        DEFAULT_REGISTRY.into()
    } else {
        registry
    };
    if registry == DEFAULT_REGISTRY && !repository.contains('/') {
        repository = format!("library/{repository}");
    }
    if repository.is_empty() || repository.len() > 255 || !repo_re().is_match(&repository) {
        return Err(bad("invalid repository"));
    }
    let pin = match (digest, tag) {
        (Some(d), _) => Pin::Digest(d),
        (None, Some(t)) => Pin::Tag(t),
        (None, None) => Pin::Tag(DEFAULT_TAG.into()),
    };
    Ok(Reference {
        registry,
        repository,
        pin,
        insecure: false,
    })
}

impl Reference {
    /// Go `Reference.Name()`.
    pub fn name(&self) -> String {
        match &self.pin {
            Pin::Tag(t) => format!("{}/{}:{t}", self.registry, self.repository),
            Pin::Digest(d) => format!("{}/{}@{d}", self.registry, self.repository),
        }
    }

    /// The tag or digest used in `/manifests/<identifier>`.
    pub fn identifier(&self) -> &str {
        match &self.pin {
            Pin::Tag(t) | Pin::Digest(t) => t,
        }
    }

    pub fn is_digest(&self) -> bool {
        matches!(self.pin, Pin::Digest(_))
    }

    /// Go `Registry.Scheme()`: http for insecure, localhost, loopback and
    /// RFC1918 registries.
    pub fn scheme(&self) -> &'static str {
        if self.insecure {
            return "http";
        }
        let host = self
            .registry
            .rsplit_once(':')
            .filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit()))
            .map_or(self.registry.as_str(), |(h, _)| h);
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host == "localhost" {
            return "http";
        }
        match host.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(v4)) if v4.is_loopback() || v4.is_private() => "http",
            Ok(std::net::IpAddr::V6(v6)) if v6.is_loopback() => "http",
            _ => "https",
        }
    }

    /// The registry host Docker credential stores key Docker Hub by.
    pub fn auth_key(&self) -> String {
        if self.registry == DEFAULT_REGISTRY {
            "https://index.docker.io/v1/".into()
        } else {
            self.registry.clone()
        }
    }
}
