//! Port of docker-agent `pkg/useragent` (`useragent.go`).
//!
//! Centralizes the HTTP identity headers that built-in tools (api, fetch,
//! openapi, …) attach to every outbound request.
//!
//! Go imports `pkg/version` (ported as `ruagent_support::version`) and
//! `pkg/desktop` for the Desktop-version header. `pkg/desktop` is not ported
//! yet, so the lookup goes through a settable [`DesktopVersion`] provider
//! (default: none → empty string, what Go returns when Desktop is down).

use std::sync::{Arc, OnceLock, RwLock};

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_support::version::VERSION;

/// Go `useragent.Header`: the User-Agent value sent by built-in HTTP tools.
/// It also doubles as the agent name fed to robots.txt checks so site
/// operators see the same identity in both places.
///
/// Go exposes it as a package-level `var`; computed once here (the version
/// is a compile-time constant, so the value never changes at runtime).
pub fn header() -> &'static str {
    static HEADER: OnceLock<String> = OnceLock::new();
    HEADER.get_or_init(|| format!("Cagent/{VERSION} ({}; {})", goos(), goarch()))
}

/// Go `runtime.GOOS` naming (Rust spells macOS "macos").
fn goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// Go `runtime.GOARCH` naming (Rust spells x86_64/aarch64 differently).
fn goarch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// HTTP header names emitted by [`set_identity`] in addition to User-Agent.
pub const HEADER_AGENT_VERSION: &str = "X-Docker-Agent-Version";
pub const HEADER_DESKTOP_VERSION: &str = "X-Docker-Desktop-Version";

/// Go `desktop.GetVersion`: the running Docker Desktop version (e.g.
/// "4.74.0") or "" when Desktop is not running or the lookup fails.
#[async_trait]
pub trait DesktopVersion: Send + Sync {
    async fn get_version(&self, ctx: &Context) -> String;
}

static DESKTOP_VERSION: RwLock<Option<Arc<dyn DesktopVersion>>> = RwLock::new(None);

/// `HeaderName::from_static` only accepts lowercase bytes; these names keep
/// Go's casing on the wire.
fn header_name(name: &'static str) -> reqwest::header::HeaderName {
    reqwest::header::HeaderName::from_bytes(name.as_bytes()).expect("static header name")
}

/// Installs (or clears, with `None`) the desktop-version provider. Go calls
/// `desktop.GetVersion` directly; the seam stands in until `pkg/desktop` is
/// ported into this crate. Tests that install a provider must hold the
/// crate-wide [`crate::test_lock`].
pub fn set_desktop_version(provider: Option<Arc<dyn DesktopVersion>>) {
    *DESKTOP_VERSION
        .write()
        .expect("desktop-version lock poisoned") = provider;
}

fn desktop_version() -> Option<Arc<dyn DesktopVersion>> {
    DESKTOP_VERSION
        .read()
        .expect("desktop-version lock poisoned")
        .clone()
}

/// Go `desktop.GetUUID` (pkg/desktop/uuid.go:11): the Desktop installation
/// UUID, or "" when Desktop is not running or the lookup fails. Go blocks
/// on a memoized HTTP call (`ClientBackend.Get(ctx, "/uuid")`); `pkg/desktop`
/// is not ported and this crate's reqwest has no blocking feature, so the
/// lookup goes through a settable provider (default: none → empty string,
/// what Go returns when Desktop is down) — same seam convention as
/// [`DesktopVersion`]. The ctx rides along for the future real lookup; wire
/// it when `pkg/desktop` lands.
pub trait DesktopUuid: Send + Sync {
    fn get_uuid(&self, ctx: &Context) -> String;
}

static DESKTOP_UUID: RwLock<Option<Arc<dyn DesktopUuid>>> = RwLock::new(None);

/// Installs (or clears, with `None`) the desktop-UUID provider. Tests that
/// install a provider must hold the crate-wide [`crate::test_lock`].
pub fn set_desktop_uuid(provider: Option<Arc<dyn DesktopUuid>>) {
    *DESKTOP_UUID.write().expect("desktop-uuid lock poisoned") = provider;
}

/// Go `desktop.GetUUID`: "" when no provider is installed (Desktop down).
pub fn desktop_uuid(ctx: &Context) -> String {
    match DESKTOP_UUID
        .read()
        .expect("desktop-uuid lock poisoned")
        .clone()
    {
        Some(provider) => provider.get_uuid(ctx),
        None => String::new(),
    }
}

/// Go `useragent.SetIdentity`: stamps the request with User-Agent,
/// X-Docker-Agent-Version, and (when Docker Desktop is reachable)
/// X-Docker-Desktop-Version. Callers that want operator-supplied overrides
/// should apply those headers AFTER calling this.
///
/// Deviation: Go's is synchronous; this port is async because the Desktop
/// version lookup is an HTTP call — `desktop.GetVersion` carries a ctx for
/// the underlying call (bounded by a 2s internal timeout there). Header
/// values that are not valid HTTP header values (only possible for a
/// build-injected `VERSION` with control characters) are skipped, as
/// reqwest cannot represent them.
pub async fn set_identity(req: &mut reqwest::Request, ctx: &Context) {
    let headers = req.headers_mut();
    if let Ok(v) = reqwest::header::HeaderValue::from_str(header()) {
        headers.insert(reqwest::header::USER_AGENT, v);
    }
    if let Ok(v) = reqwest::header::HeaderValue::from_str(VERSION) {
        headers.insert(header_name(HEADER_AGENT_VERSION), v);
    }
    if let Some(provider) = desktop_version() {
        let v = provider.get_version(ctx).await;
        // Go: `if v := desktop.GetVersion(...); v != "" { ... }` — an
        // unreachable/failed lookup yields "" and no header.
        if !v.is_empty() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&v) {
                headers.insert(header_name(HEADER_DESKTOP_VERSION), v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedDesktop(&'static str);

    #[async_trait]
    impl DesktopVersion for FixedDesktop {
        async fn get_version(&self, _: &Context) -> String {
            self.0.to_string()
        }
    }

    fn request() -> reqwest::Request {
        reqwest::Request::new(reqwest::Method::GET, "http://example.com/".parse().unwrap())
    }

    fn get<'a>(req: &'a reqwest::Request, name: &str) -> Option<&'a str> {
        req.headers().get(name).and_then(|v| v.to_str().ok())
    }

    // Go TestSetIdentity.
    #[tokio::test]
    async fn set_identity_stamps_user_agent_and_agent_version() {
        let _lock = crate::test_lock::lock().await;
        let mut req = request();
        set_identity(&mut req, &Context::background()).await;
        assert_eq!(get(&req, "user-agent"), Some(header()));
        assert_eq!(get(&req, HEADER_AGENT_VERSION), Some(VERSION));
        // No Desktop running → no desktop header.
        assert!(get(&req, HEADER_DESKTOP_VERSION).is_none());
    }

    #[tokio::test]
    async fn desktop_version_header_when_provider_returns_version() {
        let _lock = crate::test_lock::lock().await;
        set_desktop_version(Some(Arc::new(FixedDesktop("4.74.0"))));
        let mut req = request();
        set_identity(&mut req, &Context::background()).await;
        assert_eq!(get(&req, HEADER_DESKTOP_VERSION), Some("4.74.0"));
        set_desktop_version(None);
    }

    #[tokio::test]
    async fn no_desktop_header_when_provider_absent() {
        let _lock = crate::test_lock::lock().await;
        set_desktop_version(None);
        let mut req = request();
        set_identity(&mut req, &Context::background()).await;
        assert!(get(&req, HEADER_DESKTOP_VERSION).is_none());
    }

    // Go ignores the lookup error and yields "" → no header (edge path).
    #[tokio::test]
    async fn empty_provider_version_omits_header() {
        let _lock = crate::test_lock::lock().await;
        set_desktop_version(Some(Arc::new(FixedDesktop(""))));
        let mut req = request();
        set_identity(&mut req, &Context::background()).await;
        assert!(get(&req, HEADER_DESKTOP_VERSION).is_none());
        set_desktop_version(None);
    }

    // Go `Header.Set` replaces; a pre-set value must not survive as a
    // second entry (edge path).
    #[tokio::test]
    async fn set_identity_replaces_existing_values() {
        let _lock = crate::test_lock::lock().await;
        let mut req = request();
        req.headers_mut().insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static("stale/0.0"),
        );
        req.headers_mut().insert(
            header_name(HEADER_AGENT_VERSION),
            reqwest::header::HeaderValue::from_static("0.0.0"),
        );
        set_identity(&mut req, &Context::background()).await;
        assert_eq!(get(&req, "user-agent"), Some(header()));
        assert_eq!(get(&req, HEADER_AGENT_VERSION), Some(VERSION));
        assert_eq!(
            req.headers()
                .get_all(reqwest::header::USER_AGENT)
                .into_iter()
                .count(),
            1
        );
    }

    // fetch.go/api client.go apply operator headers AFTER SetIdentity so
    // they win (edge path documented on set_identity).
    #[tokio::test]
    async fn caller_overrides_win_when_applied_after() {
        let _lock = crate::test_lock::lock().await;
        let mut req = request();
        set_identity(&mut req, &Context::background()).await;
        req.headers_mut().insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static("operator-agent/1.0"),
        );
        assert_eq!(get(&req, "user-agent"), Some("operator-agent/1.0"));
    }

    // Go Header format: Cagent/<version> (<goos>; <goarch>).
    #[test]
    fn header_shape_and_stability() {
        let h = header();
        assert!(h.starts_with("Cagent/"), "{h}");
        let (version, os_arch) = h
            .trim_start_matches("Cagent/")
            .split_once(" (")
            .expect("version and (os; arch)");
        assert_eq!(version, VERSION);
        let (os, arch) = os_arch
            .trim_end_matches(')')
            .split_once("; ")
            .expect("os; arch");
        assert!(!os.is_empty());
        assert!(!arch.is_empty());
        assert_eq!(h, header()); // computed once, stable
    }

    // Go `desktop.GetUUID` seam (telemetry client.go:126): provider wins,
    // default "" — same as Go when Desktop is down.
    struct FixedUuid(&'static str);

    impl DesktopUuid for FixedUuid {
        fn get_uuid(&self, _: &Context) -> String {
            self.0.to_string()
        }
    }

    #[test]
    fn desktop_uuid_defaults_empty_and_provider_wins() {
        let _lock = crate::test_lock::lock_blocking();
        let ctx = Context::background();
        set_desktop_uuid(None);
        assert_eq!("", desktop_uuid(&ctx), "Desktop down → empty UUID like Go");
        set_desktop_uuid(Some(Arc::new(FixedUuid("desk-123"))));
        assert_eq!("desk-123", desktop_uuid(&ctx));
        set_desktop_uuid(None);
    }
}
