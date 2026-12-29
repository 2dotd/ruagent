//! Port of `desktop_transport_test.go`.
//!
//! Fake transports answer from a local wiremock server: the platform crate has
//! no `http` dependency to build a `reqwest::Response` in memory.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};
use wiremock::MockServer;

use super::*;
use crate::desktop::transport::set_desktop_running_for_test;

/// The retired name that must remain inert.
const LEGACY_DISABLE_DESKTOP_PROXY_ENV: &str = "CAGENT_DISABLE_DESKTOP_PROXY";

/// Serializes tests that touch the kill-switch env vars or the process-wide
/// Desktop detector (Go runs them without `t.Parallel`).
static GLOBAL_STATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard(Vec<(&'static str, Option<String>)>);

impl EnvGuard {
    fn set(pairs: &[(&'static str, &str)]) -> Self {
        let saved = pairs
            .iter()
            .map(|(name, value)| {
                let previous = std::env::var(name).ok();
                std::env::set_var(name, value);
                (*name, previous)
            })
            .collect();
        Self(saved)
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, previous) in self.0.drain(..) {
            match previous {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

/// Go `t.Cleanup(SetDesktopRunningForTest(...))`.
struct DetectorGuard(Option<Box<dyn FnOnce()>>);

impl Drop for DetectorGuard {
    fn drop(&mut self) {
        if let Some(restore) = self.0.take() {
            restore();
        }
    }
}

fn desktop_running(running: bool) -> DetectorGuard {
    let restore =
        set_desktop_running_for_test(Arc::new(move |_| Box::pin(async move { Ok(running) })));
    DetectorGuard(Some(Box::new(restore)))
}

fn resolver_of(ips: &[&str]) -> IpResolver {
    let ips: Vec<IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
    Arc::new(move |_| {
        let ips = ips.clone();
        Box::pin(async move { Ok(ips) })
    })
}

fn failing_resolver(message: &'static str) -> IpResolver {
    Arc::new(move |_| Box::pin(async move { Err(message.to_owned()) }))
}

fn stalled_resolver() -> IpResolver {
    Arc::new(|_| Box::pin(futures::future::pending()))
}

fn request_for_host(host: &str) -> reqwest::Request {
    reqwest::Client::new()
        .get(format!("https://{host}"))
        .build()
        .unwrap()
}

/// Go `roundTrip(t, transport)`.
async fn round_trip(transport: &DesktopAwareTransport) {
    transport
        .round_trip(&Context::background(), request_for_host("example.com"))
        .await
        .unwrap();
}

async fn respond(server: &str) -> HttpResult {
    Ok(reqwest::Client::new().get(server).send().await?)
}

/// Go `countingTransport` / `roundTripperFunc` answering 204.
struct Counting {
    server: String,
    calls: AtomicUsize,
    compression_disabled: AtomicBool,
}

impl Counting {
    fn new(server: &MockServer) -> Arc<Self> {
        Arc::new(Self {
            server: server.uri(),
            calls: AtomicUsize::new(0),
            compression_disabled: AtomicBool::new(false),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RoundTripper for Counting {
    async fn round_trip(&self, _: &Context, _: reqwest::Request) -> HttpResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        respond(&self.server).await
    }

    fn disable_compression(&self) -> bool {
        self.compression_disabled.store(true, Ordering::SeqCst);
        true
    }
}

/// Go `compressionTransport`.
struct Compression {
    server: String,
    disabled: AtomicBool,
    calls: AtomicUsize,
}

impl Compression {
    fn new(server: &MockServer) -> Arc<Self> {
        Arc::new(Self {
            server: server.uri(),
            disabled: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl RoundTripper for Compression {
    async fn round_trip(&self, _: &Context, _: reqwest::Request) -> HttpResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        respond(&self.server).await
    }

    fn disable_compression(&self) -> bool {
        self.disabled.store(true, Ordering::SeqCst);
        true
    }
}

/// Go `cooldownTransport`: the first call takes the proxy, later calls the
/// fallback, as the Desktop branch does after a proxy-socket failure.
struct Cooldown {
    server: String,
    proxy_calls: AtomicUsize,
    direct_calls: AtomicUsize,
    disabled: AtomicBool,
}

#[async_trait]
impl RoundTripper for Cooldown {
    async fn round_trip(&self, _: &Context, _: reqwest::Request) -> HttpResult {
        if !self.disabled.swap(true, Ordering::SeqCst) {
            self.proxy_calls.fetch_add(1, Ordering::SeqCst);
        }
        self.direct_calls.fetch_add(1, Ordering::SeqCst);
        respond(&self.server).await
    }
}

/// Factory that records how often the Desktop branch is built.
fn factory_of(branch: Arc<dyn RoundTripper>, calls: Arc<AtomicUsize>) -> DesktopTransportFactory {
    Arc::new(move |_, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Arc::clone(&branch)
    })
}

fn forbidden_factory() -> DesktopTransportFactory {
    Arc::new(|_, _| panic!("Desktop transport must not be used"))
}

/// Go `TestDesktopAwareTransportProxySafe` (9 rows).
#[tokio::test]
async fn desktop_aware_transport_proxy_safe() {
    let rows: Vec<(&str, &str, Option<IpResolver>, bool)> = vec![
        ("literal private address", "127.0.0.1", None, false),
        (
            "all resolved addresses private",
            "internal.example",
            Some(resolver_of(&["10.0.0.1", "192.168.1.1"])),
            false,
        ),
        (
            "mixed public and private addresses stay direct",
            "mixed.example",
            Some(resolver_of(&["10.0.0.1", "1.1.1.1"])),
            false,
        ),
        (
            "all resolved addresses public",
            "public.example",
            Some(resolver_of(&["1.1.1.1", "2606:4700:4700::1111"])),
            true,
        ),
        (
            "empty DNS response stays direct",
            "empty.example",
            Some(resolver_of(&[])),
            false,
        ),
        (
            "temporary DNS error stays direct",
            "temporary.example",
            Some(failing_resolver("temporary DNS failure")),
            false,
        ),
        (
            "non-DNS resolver error stays direct",
            "failed.example",
            Some(failing_resolver("resolver failed")),
            false,
        ),
        (
            "NXDOMAIN fails closed",
            "proxy-only.example",
            Some(failing_resolver("no such host")),
            false,
        ),
        (
            "resolver stalled beyond lookup budget falls open",
            "stalled-resolver.example",
            Some(stalled_resolver()),
            true,
        ),
    ];
    for (name, host, resolver, want) in rows {
        let mut transport = new_desktop_aware_transport(true);
        transport.proxy_safe_lookup_timeout = Duration::from_millis(20);
        if let Some(resolver) = resolver {
            transport.resolver = resolver;
        }
        assert_eq!(
            transport.proxy_safe(&Context::background(), host).await,
            want,
            "{name}"
        );
    }
}

/// Go `TestDesktopAwareTransportProxySafeParentCancellationStaysClosed`: an
/// expired caller context tears the request down rather than falling open.
#[tokio::test]
async fn desktop_aware_transport_proxy_safe_parent_cancellation_stays_closed() {
    let mut transport = new_desktop_aware_transport(true);
    transport.proxy_safe_lookup_timeout = Duration::from_secs(1);
    transport.resolver = stalled_resolver();

    let ctx = Context::background();
    ctx.cancel.cancel();
    assert!(!transport.proxy_safe(&ctx, "cancelled.example").await);
}

/// Go `TestDesktopAwareTransportLoopbackIsNeverProxied`.
#[test]
fn desktop_aware_transport_loopback_is_never_proxied() {
    assert!(is_loopback_host("localhost"));
    assert!(is_loopback_host("localhost."));
    assert!(is_loopback_host("LOCALHOST"));
    assert!(is_loopback_host("service.localhost"));
    assert!(is_loopback_host("127.0.0.1"));
    assert!(is_loopback_host("::1"));
    assert!(!is_loopback_host("example.com"));
}

/// Go `TestDesktopAwareTransportProxyFunc` (3 rows).
#[test]
fn desktop_aware_transport_proxy_func() {
    let proxy = proxy_func(ProxyConfig {
        https_proxy: "http://proxy.example:8443".into(),
        no_proxy: "bypass.example,.internal.example".into(),
        ..Default::default()
    });
    for (host, want_proxy) in [
        ("public.example", true),
        ("bypass.example", false),
        ("service.internal.example", false),
    ] {
        let url = Url::parse(&format!("https://{host}")).unwrap();
        assert_eq!(proxy(&url).is_some(), want_proxy, "{host}");
    }
}

/// Go `TestDesktopAwareTransportDesktopWinsOverNoProxyUntilKillSwitch`.
/// Go swaps the direct `http.Transport`'s Proxy and DialContext hooks; the
/// Rust direct fake applies the same NO_PROXY selection and dial counting.
#[tokio::test]
async fn desktop_aware_transport_desktop_wins_over_no_proxy_until_kill_switch() {
    struct ObservingDirect {
        proxy: ProxyFunc,
        proxy_selections: AtomicUsize,
        direct_dials: AtomicUsize,
    }

    #[async_trait]
    impl RoundTripper for ObservingDirect {
        async fn round_trip(&self, _: &Context, req: reqwest::Request) -> HttpResult {
            self.proxy_selections.fetch_add(1, Ordering::SeqCst);
            if (self.proxy)(req.url()).is_none() {
                self.direct_dials.fetch_add(1, Ordering::SeqCst);
                return Err(HttpError::Other("direct dial".into()));
            }
            Err(HttpError::Other("proxied".into()))
        }
    }

    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let _env = EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "")]);
    let _detector = desktop_running(true);

    let direct = Arc::new(ObservingDirect {
        proxy: proxy_func(ProxyConfig {
            http_proxy: "http://proxy.example:8080".into(),
            no_proxy: "hub.docker.com".into(),
            ..Default::default()
        }),
        proxy_selections: AtomicUsize::new(0),
        direct_dials: AtomicUsize::new(0),
    });
    let desktop = Counting::new(&server);
    let mut transport = new_desktop_aware_transport(true);
    transport.resolver = resolver_of(&["52.0.0.1"]);
    transport.direct = direct.clone();
    transport.new_desktop_transport = factory_of(desktop.clone(), Arc::new(AtomicUsize::new(0)));

    let request = || {
        reqwest::Client::new()
            .get("http://hub.docker.com")
            .build()
            .unwrap()
    };
    transport
        .round_trip(&Context::background(), request())
        .await
        .unwrap();
    assert_eq!(desktop.calls(), 1);
    assert_eq!(direct.proxy_selections.load(Ordering::SeqCst), 0);
    assert_eq!(direct.direct_dials.load(Ordering::SeqCst), 0);

    let _kill = EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "1")]);
    let err = transport
        .round_trip(&Context::background(), request())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "direct dial");
    assert_eq!(desktop.calls(), 1);
    assert_eq!(
        direct.proxy_selections.load(Ordering::SeqCst),
        1,
        "the direct path must apply NO_PROXY"
    );
    assert_eq!(
        direct.direct_dials.load(Ordering::SeqCst),
        1,
        "NO_PROXY must select a direct connection"
    );
}

/// Go `TestDesktopAwareTransportCachesDesktopTransport`.
#[tokio::test]
async fn desktop_aware_transport_caches_desktop_transport() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let _detector = desktop_running(true);

    let mut transport = new_desktop_aware_transport(false);
    let factory_calls = Arc::new(AtomicUsize::new(0));
    let branch = Counting::new(&server);
    transport.new_desktop_transport = factory_of(branch.clone(), factory_calls.clone());

    for _ in 0..2 {
        round_trip(&transport).await;
    }
    assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    assert_eq!(branch.calls(), 2);
}

/// Go `TestDesktopAwareTransportDisabledOrGuardedUsesDirect` (5 rows).
#[tokio::test]
async fn desktop_aware_transport_disabled_or_guarded_uses_direct() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    for (name, guarded, host, disabled) in [
        ("kill switch", false, "example.com", true),
        ("guarded loopback", true, "127.0.0.1", false),
        ("unguarded loopback", false, "127.0.0.1", false),
        (
            "guarded non-Docker goes direct (allowlist)",
            true,
            "example.com",
            false,
        ),
        (
            "guarded non-Docker arbitrary subdomain goes direct",
            true,
            "evil.docker.com.attacker.com",
            false,
        ),
    ] {
        let _env = disabled.then(|| EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "1")]));
        let mut transport = new_desktop_aware_transport(guarded);
        transport.resolver = resolver_of(&["10.0.0.1"]);
        transport.new_desktop_transport = forbidden_factory();
        let direct = Counting::new(&server);
        transport.direct = direct.clone();

        transport
            .round_trip(&Context::background(), request_for_host(host))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(direct.calls(), 1, "{name}");
    }
}

/// Go `TestDesktopAwareTransportConsultsDesktopDetectionPerRequest`.
#[tokio::test]
async fn desktop_aware_transport_consults_desktop_detection_per_request() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let running = Arc::new(AtomicBool::new(false));
    let detections = Arc::new(AtomicUsize::new(0));
    let restore = {
        let running = Arc::clone(&running);
        let detections = Arc::clone(&detections);
        set_desktop_running_for_test(Arc::new(move |_| {
            detections.fetch_add(1, Ordering::SeqCst);
            let value = running.load(Ordering::SeqCst);
            Box::pin(async move { Ok(value) })
        }))
    };
    let _detector = DetectorGuard(Some(Box::new(restore)));

    let mut transport = new_desktop_aware_transport(false);
    let direct = Counting::new(&server);
    transport.direct = direct.clone();
    let factory_calls = Arc::new(AtomicUsize::new(0));
    let branch = Counting::new(&server);
    transport.new_desktop_transport = factory_of(branch.clone(), factory_calls.clone());

    for _ in 0..2 {
        round_trip(&transport).await;
    }
    assert_eq!(detections.load(Ordering::SeqCst), 2);
    assert_eq!(direct.calls(), 2);
    assert_eq!(factory_calls.load(Ordering::SeqCst), 0);

    running.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        round_trip(&transport).await;
    }
    assert_eq!(detections.load(Ordering::SeqCst), 4);
    assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    assert_eq!(branch.calls(), 2);

    running.store(false, Ordering::SeqCst);
    round_trip(&transport).await;
    assert_eq!(detections.load(Ordering::SeqCst), 5);
    assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    assert_eq!(direct.calls(), 3);
}

/// Go `TestDesktopAwareTransportDisableCompressionBeforeDesktopTransport`.
#[tokio::test]
async fn desktop_aware_transport_disable_compression_before_desktop_transport() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let _detector = desktop_running(true);

    let mut transport = new_desktop_aware_transport(false);
    transport.direct = Counting::new(&server);
    transport.disable_compression();
    let proxy = Compression::new(&server);
    transport.new_desktop_transport = factory_of(proxy.clone(), Arc::new(AtomicUsize::new(0)));

    round_trip(&transport).await;
    assert!(proxy.disabled.load(Ordering::SeqCst));
}

/// Go `TestDesktopAwareTransportDisableCompressionConcurrentDesktopCreation`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_aware_transport_disable_compression_concurrent_desktop_creation() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let _detector = desktop_running(true);

    let mut transport = new_desktop_aware_transport(false);
    let proxy = Compression::new(&server);
    transport.new_desktop_transport = factory_of(proxy.clone(), Arc::new(AtomicUsize::new(0)));
    let transport = Arc::new(transport);

    let disabler = {
        let transport = Arc::clone(&transport);
        std::thread::spawn(move || {
            for _ in 0..100 {
                transport.disable_compression();
            }
        })
    };
    for _ in 0..100 {
        round_trip(&transport).await;
    }
    disabler.join().unwrap();
    assert!(proxy.disabled.load(Ordering::SeqCst));
}

/// Go `TestDesktopAwareTransportDisableCompressionAcrossDirectAndDesktopFlaps`.
#[tokio::test]
async fn desktop_aware_transport_disable_compression_across_direct_and_desktop_flaps() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let running = Arc::new(AtomicBool::new(false));
    let restore = {
        let running = Arc::clone(&running);
        set_desktop_running_for_test(Arc::new(move |_| {
            let value = running.load(Ordering::SeqCst);
            Box::pin(async move { Ok(value) })
        }))
    };
    let _detector = DetectorGuard(Some(Box::new(restore)));

    let mut transport = new_desktop_aware_transport(false);
    let direct = Counting::new(&server);
    transport.direct = direct.clone();
    let desktop = Compression::new(&server);
    let factory_calls = Arc::new(AtomicUsize::new(0));
    transport.new_desktop_transport = factory_of(desktop.clone(), factory_calls.clone());

    transport.disable_compression();
    assert!(direct.compression_disabled.load(Ordering::SeqCst));

    round_trip(&transport).await;
    assert_eq!(direct.calls(), 1);
    assert_eq!(desktop.calls.load(Ordering::SeqCst), 0);

    running.store(true, Ordering::SeqCst);
    round_trip(&transport).await;
    assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    assert_eq!(desktop.calls.load(Ordering::SeqCst), 1);
    assert!(desktop.disabled.load(Ordering::SeqCst));

    running.store(false, Ordering::SeqCst);
    round_trip(&transport).await;
    assert_eq!(direct.calls(), 2);

    running.store(true, Ordering::SeqCst);
    round_trip(&transport).await;
    assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    assert_eq!(desktop.calls.load(Ordering::SeqCst), 2);
    assert!(desktop.disabled.load(Ordering::SeqCst));
}

/// Go `TestDesktopAwareTransportRetainsDesktopBranchCooldown`.
#[tokio::test]
async fn desktop_aware_transport_retains_desktop_branch_cooldown() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let _detector = desktop_running(true);

    let mut transport = new_desktop_aware_transport(false);
    let branch = Arc::new(Cooldown {
        server: server.uri(),
        proxy_calls: AtomicUsize::new(0),
        direct_calls: AtomicUsize::new(0),
        disabled: AtomicBool::new(false),
    });
    let factory_calls = Arc::new(AtomicUsize::new(0));
    transport.new_desktop_transport = factory_of(branch.clone(), factory_calls.clone());

    for _ in 0..2 {
        round_trip(&transport).await;
    }
    assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
    assert_eq!(branch.proxy_calls.load(Ordering::SeqCst), 1);
    assert_eq!(branch.direct_calls.load(Ordering::SeqCst), 2);
}

/// Go `TestIsDockerHost` (22 rows).
#[test]
fn is_docker_host_rows() {
    for (host, expected) in [
        ("docker.com", true),
        ("docker.io", true),
        ("DOCKER.COM", true),
        ("hub.docker.com", true),
        ("registry-1.docker.io", true),
        ("auth.docker.io", true),
        ("index.docker.io", true),
        ("cdn.registry.docker.io", true),
        ("desktop.docker.com", true),
        ("api.docker.com", true),
        ("docker.com.", true),
        ("hub.docker.com.", true),
        ("example.com", false),
        ("jenkins.internal", false),
        ("evil.localhost", false),
        ("notdocker.com", false),
        ("docker.com.attacker.com", false),
        ("evil.docker.com.attacker.com", false),
        ("fakedocker.com", false),
        ("xdocker.com", false),
        ("docker.org", false),
        ("", false),
    ] {
        assert_eq!(is_docker_host(host), expected, "{host:?}");
    }
}

/// Go `TestDesktopAwareTransportUnguardedUsesDesktopForNonDockerHost`.
#[tokio::test]
async fn desktop_aware_transport_unguarded_uses_desktop_for_non_docker_host() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let mut transport = new_desktop_aware_transport(false);
    transport.resolver = resolver_of(&["1.1.1.1"]);
    let desktop = Counting::new(&server);
    transport.new_desktop_transport = factory_of(desktop.clone(), Arc::new(AtomicUsize::new(0)));
    let _detector = desktop_running(true);

    transport
        .round_trip(&Context::background(), request_for_host("example.com"))
        .await
        .unwrap();
    assert_eq!(
        desktop.calls(),
        1,
        "unguarded transport should route non-Docker host through Desktop"
    );
}

/// Go `TestDesktopAwareTransportGuardedDockerHostUsesDesktop`.
#[tokio::test]
async fn desktop_aware_transport_guarded_docker_host_uses_desktop() {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let mut transport = new_desktop_aware_transport(true);
    transport.resolver = resolver_of(&["52.0.0.1"]);
    let desktop = Counting::new(&server);
    transport.new_desktop_transport = factory_of(desktop.clone(), Arc::new(AtomicUsize::new(0)));
    let _detector = desktop_running(true);

    let req = reqwest::Client::new()
        .get("https://hub.docker.com/v2/")
        .build()
        .unwrap();
    transport
        .round_trip(&Context::background(), req)
        .await
        .unwrap();
    assert_eq!(
        desktop.calls(),
        1,
        "guarded transport should route Docker host through Desktop when it resolves to a public IP"
    );
}

/// Shared body of the guarded Docker-host rows that must stay direct.
async fn assert_guarded_docker_host_stays_direct(resolver: IpResolver, reason: &str) {
    let _lock = GLOBAL_STATE.lock().await;
    let server = MockServer::start().await;
    let mut transport = new_desktop_aware_transport(true);
    transport.resolver = resolver;
    let desktop = Counting::new(&server);
    transport.new_desktop_transport = factory_of(desktop.clone(), Arc::new(AtomicUsize::new(0)));
    let direct = Counting::new(&server);
    transport.direct = direct.clone();
    let _detector = desktop_running(true);

    let req = reqwest::Client::new()
        .get("https://hub.docker.com/v2/")
        .build()
        .unwrap();
    transport
        .round_trip(&Context::background(), req)
        .await
        .unwrap();
    assert_eq!(
        desktop.calls(),
        0,
        "Desktop RoundTrip must not be called when proxySafe returns false ({reason})"
    );
    assert_eq!(
        direct.calls(),
        1,
        "direct transport must handle the request when proxySafe returns false"
    );
}

/// Go `TestDesktopAwareTransportGuardedDockerHostNXDOMAINStaysDirect`.
#[tokio::test]
async fn desktop_aware_transport_guarded_docker_host_nxdomain_stays_direct() {
    assert_guarded_docker_host_stays_direct(failing_resolver("no such host"), "NXDOMAIN").await;
}

/// Go `TestDesktopAwareTransportGuardedDockerHostPrivateIPStaysDirect`.
#[tokio::test]
async fn desktop_aware_transport_guarded_docker_host_private_ip_stays_direct() {
    assert_guarded_docker_host_stays_direct(resolver_of(&["10.0.0.1"]), "private IP").await;
}

/// Go `TestDesktopProxyDisabled` (9 rows + the inert legacy name).
#[test]
fn desktop_proxy_disabled_rows() {
    let _lock = GLOBAL_STATE.blocking_lock();
    for (value, want) in [
        ("", false),
        ("0", false),
        ("false", false),
        ("anything", false),
        ("1", true),
        ("true", true),
        ("TRUE", true),
        (" yes ", true),
        ("On", true),
    ] {
        let _env = EnvGuard::set(&[
            (DISABLE_DESKTOP_PROXY_ENV, value),
            (LEGACY_DISABLE_DESKTOP_PROXY_ENV, ""),
        ]);
        assert_eq!(desktop_proxy_disabled(), want, "{value:?}");
    }

    let _env = EnvGuard::set(&[
        (DISABLE_DESKTOP_PROXY_ENV, ""),
        (LEGACY_DISABLE_DESKTOP_PROXY_ENV, "1"),
    ]);
    assert!(!desktop_proxy_disabled());
}

const INVALID_WARNING: &str = "unrecognized DOCKER_AGENT_DISABLE_DESKTOP_PROXY value";

/// Counts WARN events carrying the invalid-setting message.
struct WarningCounter(Arc<AtomicUsize>);

struct MessageVisitor<'a>(&'a mut String);

impl Visit for MessageVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            *self.0 = format!("{value:?}");
        }
    }
}

impl Subscriber for WarningCounter {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::always()
    }
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut message = String::new();
        event.record(&mut MessageVisitor(&mut message));
        if message.contains(INVALID_WARNING) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// Go `TestDesktopProxyDisabledWarnsOncePerInvalidValue`.
#[test]
fn desktop_proxy_disabled_warns_once_per_invalid_value() {
    let _lock = GLOBAL_STATE.blocking_lock();
    let warnings = Arc::new(AtomicUsize::new(0));
    tracing::subscriber::with_default(WarningCounter(Arc::clone(&warnings)), || {
        reset_invalid_desktop_proxy_setting();

        let _env = EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "unexpected")]);
        assert!(!desktop_proxy_disabled());
        assert!(!desktop_proxy_disabled());
        assert_eq!(warnings.load(Ordering::SeqCst), 1);

        let _env = EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "other")]);
        assert!(!desktop_proxy_disabled());
        assert_eq!(warnings.load(Ordering::SeqCst), 2);

        let _env = EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "")]);
        assert!(!desktop_proxy_disabled());
        let _env = EnvGuard::set(&[(DISABLE_DESKTOP_PROXY_ENV, "unexpected")]);
        assert!(!desktop_proxy_disabled());
        assert_eq!(warnings.load(Ordering::SeqCst), 3);
    });
}
