//! Port of `pkg/environment/docker-desktop.go`.
//!
//! Go reads the values from `pkg/desktop`; that package is not ported yet, so
//! the values come from an injectable [`DesktopInfo`] (default: Desktop not
//! running, every value empty — what Go returns when Desktop is down).

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;
use url::{Host, Url};

use super::chatgpt::credential_presence_only;
use super::Provider;

pub const DOCKER_DESKTOP_EMAIL: &str = "DOCKER_EMAIL";
pub const DOCKER_DESKTOP_USERNAME: &str = "DOCKER_USERNAME";
pub const DOCKER_DESKTOP_TOKEN_ENV: &str = "DOCKER_TOKEN";

/// Go `IsDockerDomainURL`: https and host docker.com or *.docker.com.
pub fn is_docker_domain_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else { return false };
    if u.scheme() != "https" {
        return false;
    }
    let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
    host == "docker.com" || host.ends_with(".docker.com")
}

/// Go `IsTrustedDockerURL`: Docker domains plus http(s) loopback.
pub fn is_trusted_docker_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else { return false };
    if u.scheme() != "https" && u.scheme() != "http" {
        return false;
    }
    let loopback = match u.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip.octets() == [127, 0, 0, 1],
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    loopback || is_docker_domain_url(raw)
}

/// Docker Desktop identity (Go `desktop.GetUserInfo` / `desktop.GetToken`).
#[async_trait]
pub trait DesktopInfo: Send + Sync {
    async fn email(&self, ctx: &Context) -> String;
    async fn username(&self, ctx: &Context) -> String;
    async fn token(&self, ctx: &Context) -> String;
}

struct NoDesktop;

#[async_trait]
impl DesktopInfo for NoDesktop {
    async fn email(&self, _: &Context) -> String {
        String::new()
    }
    async fn username(&self, _: &Context) -> String {
        String::new()
    }
    async fn token(&self, _: &Context) -> String {
        String::new()
    }
}

#[derive(Clone)]
pub struct DockerDesktopProvider {
    desktop: Arc<dyn DesktopInfo>,
}

impl Default for DockerDesktopProvider {
    fn default() -> Self {
        DockerDesktopProvider {
            desktop: Arc::new(NoDesktop),
        }
    }
}

impl DockerDesktopProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_desktop(desktop: Arc<dyn DesktopInfo>) -> Self {
        DockerDesktopProvider { desktop }
    }
}

#[async_trait]
impl Provider for DockerDesktopProvider {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        if credential_presence_only(ctx) {
            return None;
        }
        match name {
            DOCKER_DESKTOP_EMAIL => Some(self.desktop.email(ctx).await),
            DOCKER_DESKTOP_USERNAME => Some(self.desktop.username(ctx).await),
            DOCKER_DESKTOP_TOKEN_ENV => Some(self.desktop.token(ctx).await),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_domain_url() {
        for (u, want) in [
            ("https://docker.com", true),
            ("https://api.docker.com/models", true),
            ("https://DOCKER.COM", true),
            ("http://docker.com", false),
            ("https://docker.com.evil.com", false),
            ("https://notdocker.com", false),
            ("http://localhost:8080", false),
            ("https://127.0.0.1:8080", false),
            ("not-a-url", false),
        ] {
            assert_eq!(is_docker_domain_url(u), want, "{u}");
        }
    }

    #[test]
    fn trusted_docker_url() {
        for (u, want) in [
            ("https://docker.com/some/path", true),
            (
                "https://desktop.docker.com/mcp/catalog/v3/catalog.yaml",
                true,
            ),
            ("https://api.docker.com/events/v1/track", true),
            ("https://api-stage.docker.com/events/v1/track", true),
            ("https://hub.docker.com/mcp/server", true),
            ("https://sub.sub.docker.com/path", true),
            ("http://localhost:8080/agent.yaml", true),
            ("https://localhost/agent.yaml", true),
            ("http://localhost/v1/models", true),
            ("http://127.0.0.1:8080/agent.yaml", true),
            ("http://127.0.0.1/path", true),
            ("http://[::1]:8080/agent.yaml", true),
            ("http://[::1]/path", true),
            ("https://example.com/agent.yaml", false),
            ("https://github.com/docker/repo", false),
            ("", false),
            ("http://docker.com/path", false),
            ("http://desktop.docker.com/agent.yaml", false),
            ("ftp://docker.com/file.yaml", false),
            ("ftp://localhost/file.yaml", false),
            ("https://evil.com/docker.com/file.yaml", false),
            ("https://notdocker.com/file.yaml", false),
            ("https://docker.com.attacker.com/file.yaml", false),
            ("https://fakedocker.com/agent.yaml", false),
            ("https://attacker.com?redirect=docker.com", false),
            ("https://my-docker.com/agent.yaml", false),
            ("https://xdocker.com/agent.yaml", false),
        ] {
            assert_eq!(is_trusted_docker_url(u), want, "{u}");
        }
    }

    #[tokio::test]
    async fn desktop_provider_names() {
        let p = DockerDesktopProvider::new();
        let ctx = Context::background();
        assert_eq!(
            p.get(&ctx, DOCKER_DESKTOP_TOKEN_ENV).await.as_deref(),
            Some("")
        );
        assert_eq!(p.get(&ctx, "OTHER").await, None);
    }
}
