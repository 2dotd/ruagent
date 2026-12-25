//! Port of docker-agent `pkg/a2a/pushsender/sender.go`: asynchronous A2A push
//! notification delivery to client webhooks.
//!
//! It replaces the SDK's `push.HTTPPushSender`, which posts synchronously on
//! the task event path, honors environment proxies even when its SSRF guard is
//! on (the dial-time IP check then validates the proxy, not the webhook), and
//! logs raw URL errors that can include signed query strings.
//!
//! # Deviations from Go (see docs/port/a2a.md)
//!
//! - Go's `http.Client{CheckRedirect}` is replaced by a manual redirect loop:
//!   reqwest's `Policy::custom` cannot see the response status/method pair
//!   the way `checkRedirect` does, and 301/302/303 must fail (Go replays the
//!   POST as a bodiless GET) rather than silently deliver a GET. The loop
//!   reproduces `redirectBehavior` + `checkRedirect` ordering exactly:
//!   hop budget → same-origin → body-dropping.
//! - Go's dial-time `guardDial` (`net.Dialer.Control`) has no reqwest
//!   equivalent, so the guard runs where the platform crate already puts it:
//!   IP-literal hosts are checked per request hop, hostnames through
//!   [`GuardResolver`] (a `reqwest::dns::Resolve` that filters blocked
//!   addresses), covering DNS rebinding and redirect hops alike.
//! - `*slog.Logger` becomes the [`PushLogger`] seam (default: `tracing`), so
//!   tests capture log text without a global handler.
//! - `Close(ctx)` becomes `close(timeout)`: Rust has no context-cancellation
//!   value to pass; the timeout plays the role of the caller's deadline.
//! - The TLS-redirector test subcase (`https` → `http`) cannot run against
//!   reqwest+rustls without shipping a test certificate, so the scheme
//!   mismatch is pinned by a direct [`same_origin`] unit assertion.
//! - `fe80::1%eth0` (Go `netip` zone): std `IpAddr` parsing rejects zones, so
//!   the test strips `%zone` before parsing — the zone never affects the
//!   public/blocked classification (Go `Unmap`s and drops it too).
//! - Go's `TLSHandshakeTimeout`/`ExpectContinueTimeout` transport knobs have
//!   no reqwest equivalents and are left at library defaults.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::gourl::{self, GoUrl};
use crate::types::{PushConfig, StreamResponse, TaskId, TaskState};

/// Go `defaultTimeout`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Go `defaultQueueSize`.
const DEFAULT_QUEUE_SIZE: usize = 64;
/// Go `defaultMaxConcurrent`.
const DEFAULT_MAX_CONCURRENT: usize = 8;
/// Go `maxRedirects`.
const MAX_REDIRECTS: usize = 10;
/// Go `maxResponseDrain`.
const MAX_RESPONSE_DRAIN: usize = 64 << 10;
/// Go dialer `Timeout`/`KeepAlive`.
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Go `tokenHeader = http.CanonicalHeaderKey("A2A-Notification-Token")`.
const TOKEN_HEADER: &str = "A2A-Notification-Token";
/// Marker embedded by [`GuardResolver`] errors so [`classify_reqwest`] can
/// recover the Go `errBlockedTarget` category through reqwest's error chain.
const BLOCKED_MARK: &str = "push notification target resolves to a blocked address range";

/// Go pushsender error sentinels (`errBlockedTarget` … `errRequestFailed`).
/// Messages match the Go `errors.New` texts because they surface in logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    #[error("push notification target resolves to a blocked address range")]
    BlockedTarget,
    #[error("redirect to another origin rejected")]
    CrossOriginRedirect,
    #[error("redirect that drops the POST body rejected")]
    MethodRedirect,
    #[error("stopped after {0} redirects")]
    TooManyRedirects(u16),
    #[error("timed out")]
    Timeout,
    #[error("host lookup failed")]
    Dns,
    #[error("connection failed")]
    Connect,
    #[error("request failed")]
    RequestFailed,
    #[error("context canceled")]
    Cancelled,
    #[error("webhook returned non-success status {0}")]
    WebhookStatus(u16),
}

/// Delivery failure as logged by the drain task.
///
/// [`DeliverError::Redacted`] mirrors Go `redactError`: the original error is
/// reduced to `op target: category` so inner messages (which may embed signed
/// paths, queries or a raw `Location` header) never reach the log.
/// [`DeliverError::WebhookStatus`] mirrors Go's raw
/// `fmt.Errorf("webhook returned non-success status %d", code)` — the peer's
/// reason phrase is deliberately not included.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeliverError {
    #[error("{op} {target}: {kind}")]
    Redacted {
        op: &'static str,
        target: String,
        kind: PushError,
    },
    #[error("webhook returned non-success status {0}")]
    WebhookStatus(u16),
}

impl DeliverError {
    /// The sentinel category, for Go `errors.Is`-style assertions.
    pub fn kind(&self) -> PushError {
        match self {
            Self::Redacted { kind, .. } => *kind,
            Self::WebhookStatus(code) => PushError::WebhookStatus(*code),
        }
    }
}

/// Go `redactError` wrapper: `fmt.Errorf("%s %s: %w", op, RedactURL(target), category)`.
fn redacted(op: &'static str, url_raw: &str, kind: PushError) -> DeliverError {
    DeliverError::Redacted {
        op,
        target: redact_url(url_raw),
        kind,
    }
}

/// Log sink seam replacing Go `*slog.Logger` (Config.Logger).
pub trait PushLogger: Send + Sync + std::fmt::Debug {
    fn log(&self, level: LogLevel, message: String);
}

/// Go slog levels used by the sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Warn,
    Error,
}

/// Go `slog.Default()` equivalent: structured output via `tracing`.
#[derive(Debug)]
struct TracingLogger;

impl PushLogger for TracingLogger {
    fn log(&self, level: LogLevel, message: String) {
        match level {
            LogLevel::Warn => tracing::warn!(target: "a2a_pushsender", "{message}"),
            LogLevel::Error => tracing::error!(target: "a2a_pushsender", "{message}"),
        }
    }
}

/// Test-hook type for Go's `blocked func(netip.Addr) bool`.
pub type BlockedHook = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

/// Configures a [`Sender`]. Go `Config`; `None`/zero numeric fields fall back
/// to the Go defaults (Go tests `<= 0`).
#[derive(Default)]
pub struct Config {
    /// `AllowPrivateNetworks` disables the SSRF guard so webhooks may resolve
    /// to loopback/private/link-local addresses. Environment proxies are only
    /// honored in this mode (Go `newTransport`: guarded mode nils the proxy).
    pub allow_private_networks: bool,
    /// `Timeout` bounds a single delivery attempt (the whole redirect chain,
    /// as Go's `Client.Timeout` + per-delivery ctx). Defaults to 10s.
    pub timeout: Option<Duration>,
    /// `QueueSize` bounds pending notifications per (task, config). Beyond
    /// it, intermediate events are dropped; final ones (terminal, input or
    /// auth required) evict the oldest intermediate one. Defaults to 64.
    pub queue_size: Option<usize>,
    /// `MaxConcurrent` bounds in-flight HTTP deliveries. Defaults to 8.
    pub max_concurrent: Option<usize>,
    /// `Logger` receives delivery failures. Defaults to a tracing logger.
    pub logger: Option<Arc<dyn PushLogger>>,
    /// Test hook replacing `http.ProxyFromEnvironment` with a static proxy.
    /// Ignored in guarded mode (Go sets `transport.Proxy = nil`).
    pub proxy: Option<url::Url>,
    /// Test hook replacing [`is_blocked_ip`].
    pub blocked: Option<BlockedHook>,
}

/// Go `queueKey`.
type QueueKey = (TaskId, String);

/// Go `delivery`: `final` marks events a webhook-only client waits for;
/// never dropped.
struct Delivery {
    config: PushConfig,
    body: Vec<u8>,
    final_event: bool,
}

/// Go `queue`.
#[derive(Default)]
struct Queue {
    pending: VecDeque<Delivery>,
}

/// Go `Sender`'s `mu`-protected fields, under one mutex like the original.
struct State {
    queues: HashMap<QueueKey, Queue>,
    closed: bool,
}

/// Go `Sender`.
struct Inner {
    client: reqwest::Client,
    logger: Arc<dyn PushLogger>,
    timeout: Duration,
    queue_size: usize,
    sem: Semaphore,
    allow_private: bool,
    blocked: BlockedHook,

    /// Go `baseCtx`/`cancel`: aborts in-flight deliveries when `Close` gives
    /// up.
    cancel: CancellationToken,
    state: Mutex<State>,
    /// Live drain tasks; `close` waits for this to hit zero (Go `wg`).
    live: AtomicUsize,
    exited: Notify,
}

/// Port of Go `pushsender.Sender`: an asynchronous push sender.
/// [`Sender::send_push`] serializes the event and enqueues it; per-(task,
/// config) order is preserved and a slow webhook never delays task
/// processing.
#[derive(Clone)]
pub struct Sender {
    inner: Arc<Inner>,
}

/// Go `isBlockedIP`: `!httpclient.IsPublicIP(Unmap(ip))`.
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    let unmapped = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => ip,
        },
        IpAddr::V4(_) => ip,
    };
    !ruagent_platform::httpclient::ssrf::is_public_ip(unmapped)
}

/// Go `RedactURL`: keeps only scheme and host — paths and queries of webhook
/// URLs often carry signatures or tokens.
pub fn redact_url(raw: &str) -> String {
    match gourl::parse(raw) {
        Ok(u) if !u.host.is_empty() => format!("{}://{}", u.scheme, u.host),
        _ => "<invalid url>".to_string(),
    }
}

/// Go `isFinal`: reports whether the event ends the task or hands it back to
/// the client.
pub fn is_final(event: &StreamResponse) -> bool {
    let state = match event {
        StreamResponse::Task(t) => t.status.state,
        StreamResponse::StatusUpdate(e) => e.status.state,
        StreamResponse::Message(_) | StreamResponse::ArtifactUpdate(_) => return false,
    };
    state.terminal()
        || state == TaskState::InputRequired
        || state == TaskState::AuthRequired
}

/// Go `sameOrigin`.
fn same_origin(a: &GoUrl, b: &GoUrl) -> bool {
    a.scheme == b.scheme
        && a.hostname.eq_ignore_ascii_case(&b.hostname)
        && effective_port(a) == effective_port(b)
}

/// Go `effectivePort`.
fn effective_port(u: &GoUrl) -> &str {
    let port = port_of(&u.host);
    if !port.is_empty() {
        port
    } else if u.scheme == "https" {
        "443"
    } else {
        "80"
    }
}

/// Port component of a [`GoUrl`] host (`gourl` guarantees a numeric port).
fn port_of(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        match rest.find(']') {
            Some(close) => rest[close + 1..].strip_prefix(':').unwrap_or(""),
            None => "",
        }
    } else {
        match host.rfind(':') {
            Some(i) => &host[i + 1..],
            None => "",
        }
    }
}

/// IP literal of a request URL, if any (hostnames resolve via DNS).
fn literal_ip(u: &url::Url) -> Option<IpAddr> {
    match u.host() {
        Some(url::Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
        _ => None,
    }
}

/// Go `guardDial` equivalent: DNS answers are filtered so every dialled
/// address passed [`Inner::blocked`]; when nothing is left the request fails
/// with the blocked-target category (Go dials each address and rejects the
/// blocked ones, failing only when none is usable).
struct GuardResolver {
    blocked: BlockedHook,
}

impl Resolve for GuardResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let blocked = Arc::clone(&self.blocked);
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .collect();
            let allowed: Vec<SocketAddr> =
                addrs.into_iter().filter(|a| !blocked(a.ip())).collect();
            if allowed.is_empty() {
                return Err(format!("{BLOCKED_MARK}: {host}").into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// Category mapping for reqwest transport errors, mirroring Go
/// `errorCategory`: timeouts, the blocked-target marker from
/// [`GuardResolver`], DNS lookup failures and connect failures.
fn classify_reqwest(e: &reqwest::Error) -> PushError {
    use std::error::Error as _;
    if e.is_timeout() {
        return PushError::Timeout;
    }
    let mut text = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        text.push(' ');
        text.push_str(&s.to_string());
        src = s.source();
    }
    if text.contains(BLOCKED_MARK) {
        PushError::BlockedTarget
    } else if text.contains("failed to lookup address")
        || text.contains("no such host")
        || text.contains("Name or service not known")
        || text.contains("dns")
    {
        PushError::Dns
    } else if e.is_connect() {
        PushError::Connect
    } else {
        PushError::RequestFailed
    }
}

/// Drain the response body up to Go `maxResponseDrain` (keeps the connection
/// reusable without buffering unbounded peer data). reqwest::Response is not
/// an `AsyncRead`, so chunks are pulled with [`reqwest::Response::chunk`].
async fn drain_body(mut resp: reqwest::Response) {
    let mut remaining = MAX_RESPONSE_DRAIN;
    while remaining > 0 {
        match resp.chunk().await {
            Ok(Some(chunk)) => remaining = remaining.saturating_sub(chunk.len()),
            Ok(None) => break,
            Err(_) => break,
        }
    }
}

/// Decrements the live-drain counter on every exit path (Go `defer wg.Done`).
struct ExitGuard<'a> {
    inner: &'a Inner,
}

impl Drop for ExitGuard<'_> {
    fn drop(&mut self) {
        self.inner.live.fetch_sub(1, Ordering::AcqRel);
        self.inner.exited.notify_waiters();
    }
}

impl Inner {
    /// Go `SendPush` (push.Sender). It never blocks on the network and never
    /// surfaces errors: delivery failures are logged, not propagated to the
    /// task. Must run inside a tokio runtime (the drain task is spawned).
    fn send_push(self: &Arc<Self>, config: &PushConfig, event: StreamResponse) {
        let body = match serde_json::to_vec(&event) {
            Ok(b) => b,
            Err(e) => {
                self.logger.log(
                    LogLevel::Error,
                    format!(
                        "Failed to serialize push notification task_id={} error={}",
                        config.task_id, e
                    ),
                );
                return;
            }
        };

        // Go deep-copies the Auth struct before enqueueing; the PushConfig
        // clone covers it.
        let d = Delivery {
            config: config.clone(),
            body,
            final_event: is_final(&event),
        };
        let key = (config.task_id.clone(), config.id.clone());
        let log_task = d.config.task_id.clone();
        let log_target = redact_url(&d.config.url);

        let mut st = self.state.lock().unwrap();
        if st.closed {
            drop(st);
            self.logger.log(
                LogLevel::Warn,
                format!("Dropping push notification: sender closed task_id={log_task} target={log_target}"),
            );
            return;
        }
        let running = st.queues.contains_key(&key);
        if !running {
            st.queues.insert(key.clone(), Queue::default());
        }
        let mut dropped_full = false;
        {
            let q = st.queues.get_mut(&key).expect("queue ensured above");
            if q.pending.len() >= self.queue_size && !evict_intermediate(q, &d) {
                dropped_full = true;
            } else {
                q.pending.push_back(d);
            }
        }
        if dropped_full {
            drop(st);
            self.logger.log(
                LogLevel::Warn,
                format!("Dropping push notification: queue full task_id={log_task} target={log_target}"),
            );
            return;
        }
        if !running {
            self.live.fetch_add(1, Ordering::AcqRel);
            let inner = Arc::clone(self);
            tokio::spawn(inner.drain_task(key));
        }
    }

    /// Go `drain`: one task per (task, config) queue; order preserved.
    async fn drain_task(self: Arc<Self>, key: QueueKey) {
        let _guard = ExitGuard { inner: &self };
        loop {
            let d = {
                let mut st = self.state.lock().unwrap();
                match st.queues.get_mut(&key) {
                    Some(q) => match q.pending.pop_front() {
                        Some(d) => d,
                        None => {
                            st.queues.remove(&key);
                            return;
                        }
                    },
                    None => return,
                }
            };

            // Go: select { case s.sem <- struct{}{}: case <-baseCtx.Done(): abandon }
            let permit = tokio::select! {
                r = self.sem.acquire() => match r {
                    Ok(p) => p,
                    Err(_) => return,
                },
                _ = self.cancel.cancelled() => {
                    self.abandon(&key);
                    return;
                }
            };
            let result = self.deliver(&d).await;
            drop(permit);

            if let Err(e) = result {
                let target = redact_url(&d.config.url);
                self.logger.log(
                    LogLevel::Warn,
                    format!(
                        "Push notification delivery failed task_id={} target={} error={}",
                        key.0, target, e
                    ),
                );
            }
        }
    }

    /// Go `abandon`: drops whatever is still queued for key once shutdown
    /// gave up.
    fn abandon(&self, key: &QueueKey) {
        let count = {
            let mut st = self.state.lock().unwrap();
            let n = st.queues.get(key).map_or(0, |q| q.pending.len());
            st.queues.remove(key);
            n
        };
        if count > 0 {
            self.logger.log(
                LogLevel::Warn,
                format!(
                    "Dropping push notifications on shutdown task_id={} count={count}",
                    key.0
                ),
            );
        }
    }

    /// Go `deliver` wrapped in the per-delivery timeout and the shutdown
    /// cancellation (Go `context.WithTimeout(baseCtx, s.timeout)`).
    async fn deliver(&self, d: &Delivery) -> Result<(), DeliverError> {
        // Tracks the hop the failure happened at, for the redacted target.
        let last_hop = Mutex::new(d.config.url.clone());
        tokio::select! {
            r = tokio::time::timeout(self.timeout, self.deliver_loop(d, &last_hop)) => match r {
                Ok(inner) => inner,
                Err(_) => Err(DeliverError::Redacted {
                    op: "Post",
                    target: redact_url(&last_hop.lock().unwrap()),
                    kind: PushError::Timeout,
                }),
            },
            _ = self.cancel.cancelled() => Err(DeliverError::Redacted {
                op: "Post",
                target: redact_url(&last_hop.lock().unwrap()),
                kind: PushError::Cancelled,
            }),
        }
    }

    /// The manual redirect loop: Go `redirectBehavior` + `checkRedirect`
    /// semantics, since reqwest must not follow redirects on its own.
    async fn deliver_loop(
        &self,
        d: &Delivery,
        last_hop: &Mutex<String>,
    ) -> Result<(), DeliverError> {
        let raw = d.config.url.clone();
        // Go http.NewRequestWithContext rejects an unparsable URL up front;
        // redact it like the other delivery errors (op is the POST method).
        let original =
            gourl::parse(&raw).map_err(|_| redacted("Post", &raw, PushError::RequestFailed))?;
        let mut hop = url::Url::parse(&raw)
            .map_err(|_| redacted("Post", &raw, PushError::RequestFailed))?;
        // Go `via`: requests sent so far; the budget check compares against
        // maxRedirects before the next hop is created.
        let mut hops = 0usize;
        loop {
            *last_hop.lock().unwrap() = hop.to_string();
            // Go guardDial checks resolved addresses at dial time; IP literals
            // skip DNS, so they are checked here, on every hop.
            if !self.allow_private {
                if let Some(ip) = literal_ip(&hop) {
                    if (self.blocked)(ip) {
                        return Err(redacted(
                            "Post",
                            hop.as_ref(),
                            PushError::BlockedTarget,
                        ));
                    }
                }
            }

            let mut req = self
                .client
                .post(hop.clone())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(d.body.clone());
            if !d.config.token.is_empty() {
                req = req.header(TOKEN_HEADER, &d.config.token);
            }
            if let Some(auth) = &d.config.auth {
                if !auth.credentials.is_empty() {
                    match auth.scheme.to_ascii_lowercase().as_str() {
                        "bearer" => {
                            req = req.header(
                                reqwest::header::AUTHORIZATION,
                                format!("Bearer {}", auth.credentials),
                            );
                        }
                        "basic" => {
                            req = req.header(
                                reqwest::header::AUTHORIZATION,
                                format!("Basic {}", auth.credentials),
                            );
                        }
                        _ => {}
                    }
                }
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    let kind = classify_reqwest(&e);
                    return Err(redacted("Post", hop.as_ref(), kind));
                }
            };
            let code = resp.status().as_u16();
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            drain_body(resp).await;

            // Go redirectBehavior: only 301/302/303/307/308 with a Location
            // are followed; anything else falls through to the status check.
            let redirectable = matches!(code, 301 | 302 | 303 | 307 | 308) && location.is_some();
            if !redirectable {
                if (200..300).contains(&code) {
                    return Ok(());
                }
                return Err(DeliverError::WebhookStatus(code));
            }
            let loc_raw = location.expect("redirectable implies Location");
            // Go req.URL.Parse(loc): a parse failure surfaces with the hop
            // URL as target (the raw Location stays inside the discarded
            // message — see TestDeliveryErrorsRedactMalformedRedirect).
            gourl::parse(&loc_raw)
                .map_err(|_| redacted("Post", hop.as_ref(), PushError::RequestFailed))?;
            let next = hop
                .join(&loc_raw)
                .map_err(|_| redacted("Post", hop.as_ref(), PushError::RequestFailed))?;
            let next_url = gourl::parse(next.as_str())
                .map_err(|_| redacted("Post", hop.as_ref(), PushError::RequestFailed))?;

            // Go checkRedirect order: hop budget → same origin → method.
            if hops >= MAX_REDIRECTS {
                return Err(redacted(
                    "Post",
                    &loc_raw,
                    PushError::TooManyRedirects(MAX_REDIRECTS as u16),
                ));
            }
            if !same_origin(&next_url, &original) {
                return Err(redacted(
                    "Post",
                    &loc_raw,
                    PushError::CrossOriginRedirect,
                ));
            }
            // 301/302/303 replay the POST as a bodiless GET in Go: the
            // delivered request would not be the registered one.
            if matches!(code, 301..=303) {
                return Err(redacted("Post", &loc_raw, PushError::MethodRedirect));
            }
            // 307/308: re-POST to the hop with the same body and headers.
            hops += 1;
            hop = next;
        }
    }

    /// Go `Close(ctx)`: stops accepting notifications and waits for pending
    /// ones until `timeout` elapses, then aborts the remaining deliveries.
    async fn close(&self, timeout: Duration) -> Result<(), PushError> {
        {
            let mut st = self.state.lock().unwrap();
            st.closed = true;
        }
        let idle = tokio::time::timeout(timeout, self.wait_idle()).await.is_ok();
        self.cancel.cancel();
        if idle {
            return Ok(());
        }
        // Go: after the ctx is done, cancel and <-done — the drain tasks
        // abort via the cancelled token, which is prompt, so wait it out.
        self.wait_idle().await;
        Err(PushError::Timeout)
    }

    /// Waits for the live-drain counter (Go `wg`) to hit zero.
    async fn wait_idle(&self) {
        loop {
            let f = self.exited.notified();
            tokio::pin!(f);
            // Register before checking so a notify_waiters between the two is
            // not missed.
            f.as_mut().enable();
            if self.live.load(Ordering::Acquire) == 0 {
                return;
            }
            f.await;
        }
    }
}

impl Sender {
    /// Go `New`: creates a Sender. Call [`Sender::close`] to drain pending
    /// deliveries.
    pub fn new(cfg: Config) -> Sender {
        let timeout = cfg
            .timeout
            .filter(|t| !t.is_zero())
            .unwrap_or(DEFAULT_TIMEOUT);
        let queue_size = cfg
            .queue_size
            .filter(|q| *q > 0)
            .unwrap_or(DEFAULT_QUEUE_SIZE);
        let max_concurrent = cfg
            .max_concurrent
            .filter(|m| *m > 0)
            .unwrap_or(DEFAULT_MAX_CONCURRENT);
        let logger: Arc<dyn PushLogger> = cfg.logger.unwrap_or_else(|| Arc::new(TracingLogger));
        let blocked: BlockedHook = cfg.blocked.unwrap_or_else(|| Arc::new(is_blocked_ip));
        let allow_private = cfg.allow_private_networks;

        // Go newTransport: guarded mode disables proxies entirely (through a
        // proxy the dial guard would check the proxy, not the webhook) and
        // filters DNS answers; open mode honors the proxy hook or the
        // environment proxies (reqwest's default, Go http.ProxyFromEnvironment).
        let mut builder = reqwest::Client::builder()
            .connect_timeout(DIAL_TIMEOUT)
            .tcp_keepalive(DIAL_TIMEOUT)
            // The manual redirect loop in deliver_loop mirrors Go's
            // CheckRedirect; reqwest must not follow on its own.
            .redirect(reqwest::redirect::Policy::none());
        if allow_private {
            if let Some(proxy) = cfg.proxy {
                let proxy =
                    reqwest::Proxy::all(proxy).expect("static reqwest proxy config");
                builder = builder.proxy(proxy);
            }
        } else {
            builder = builder
                .no_proxy()
                .dns_resolver(Arc::new(GuardResolver {
                    blocked: Arc::clone(&blocked),
                }));
        }
        let client = builder.build().expect("static reqwest client config");

        Sender {
            inner: Arc::new(Inner {
                client,
                logger,
                timeout,
                queue_size,
                sem: Semaphore::new(max_concurrent),
                allow_private,
                blocked,
                cancel: CancellationToken::new(),
                state: Mutex::new(State {
                    queues: HashMap::new(),
                    closed: false,
                }),
                live: AtomicUsize::new(0),
                exited: Notify::new(),
            }),
        }
    }

    /// Go `SendPush`: serialize + enqueue, never blocking on the network.
    /// See [`Inner::send_push`] for the error contract (always "success";
    /// failures are logged).
    pub fn send_push(&self, config: &PushConfig, event: StreamResponse) {
        self.inner.send_push(config, event)
    }

    /// Go `Close(ctx)`. Returns [`PushError::Timeout`] when the deadline
    /// gave up before the queues drained.
    pub async fn close(&self, timeout: Duration) -> Result<(), PushError> {
        self.inner.close(timeout).await
    }

    /// One delivery attempt including the redirect chain. Test-only seam: the
    /// Go tests call the private `deliver` directly (the production caller is
    /// [`Inner::drain_task`]).
    #[cfg(test)]
    async fn deliver(&self, d: &Delivery) -> Result<(), DeliverError> {
        self.inner.deliver(d).await
    }
}

/// Go `evictIntermediate`: makes room for a final event in a full queue by
/// dropping the oldest intermediate one. With none left, the final event
/// still goes in: a task emits only a handful of them.
fn evict_intermediate(q: &mut Queue, d: &Delivery) -> bool {
    if !d.final_event {
        return false;
    }
    if let Some(i) = q.pending.iter().position(|p| !p.final_event) {
        q.pending.remove(i);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::extract::State as AxumState;
    use axum::http::{header, HeaderMap, Method, StatusCode};
    use axum::routing::{any, post};
    use axum::Router;
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicBool, AtomicI32};
    use std::time::Instant;
    use tokio::sync::mpsc;

    use crate::types::{
        Artifact, PushAuthInfo, TaskArtifactUpdateEvent, TaskStatus, TaskStatusUpdateEvent,
    };

    /// Go `syncBuffer`: a goroutine-safe log sink.
    #[derive(Clone, Debug, Default)]
    struct SyncBuffer {
        lines: Arc<Mutex<Vec<String>>>,
    }

    impl SyncBuffer {
        fn string(&self) -> String {
            self.lines.lock().unwrap().join("\n")
        }
    }

    #[derive(Clone, Debug)]
    struct TestLogger {
        buf: SyncBuffer,
    }

    impl PushLogger for TestLogger {
        fn log(&self, _level: LogLevel, message: String) {
            self.buf.lines.lock().unwrap().push(message);
        }
    }

    /// Go `testLogger`.
    fn test_logger() -> (TestLogger, SyncBuffer) {
        let buf = SyncBuffer::default();
        (TestLogger { buf: buf.clone() }, buf)
    }

    /// Go `statusEvent`.
    fn status_event(state: TaskState) -> StreamResponse {
        StreamResponse::StatusUpdate(Box::new(TaskStatusUpdateEvent {
            task_id: "t1".into(),
            context_id: "ctx".into(),
            status: TaskStatus {
                state,
                ..Default::default()
            },
            ..Default::default()
        }))
    }

    /// Go `closeSender` (`t.Context()` has no deadline; 30s is generous).
    async fn close_sender(s: &Sender) {
        s.close(Duration::from_secs(30)).await.expect("close");
    }

    /// Go `assert.Equal(t, "tok", h.header.Get(...))`: `Header.Get` yields ""
    /// when missing, so compare text, never Option.
    fn header(headers: &HeaderMap, name: &str) -> String {
        headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default()
    }

    /// Release gate for slow webhooks (Go's `release chan struct{}`).
    #[derive(Clone)]
    struct Gate {
        open: Arc<AtomicBool>,
        notify: Arc<Notify>,
    }

    impl Default for Gate {
        fn default() -> Self {
            Self {
                open: Arc::new(AtomicBool::new(false)),
                notify: Arc::new(Notify::new()),
            }
        }
    }

    impl Gate {
        async fn wait(&self) {
            while !self.open.load(Ordering::Acquire) {
                let f = self.notify.notified();
                tokio::pin!(f);
                f.as_mut().enable();
                f.await;
            }
        }

        fn open(&self) {
            self.open.store(true, Ordering::Release);
            self.notify.notify_waiters();
        }
    }

    /// httptest.NewServer equivalent: axum on an ephemeral loopback port.
    /// The server task ends with the test runtime.
    async fn spawn_server(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("webhook server");
        });
        format!("http://{addr}")
    }

    /// Go `TestDeliversInOrderWithHeaders`.
    #[tokio::test]
    async fn delivers_in_order_with_headers() {
        #[derive(Clone)]
        struct St {
            hits: mpsc::Sender<(HeaderMap, TaskState)>,
        }
        async fn handler(
            AxumState(st): AxumState<St>,
            headers: HeaderMap,
            body: Bytes,
        ) -> StatusCode {
            let decoded: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let state: TaskState =
                serde_json::from_value(decoded["statusUpdate"]["status"]["state"].clone())
                    .unwrap();
            let _ = st.hits.send((headers, state)).await;
            StatusCode::OK
        }
        let (tx, mut rx) = mpsc::channel(8);
        let url = spawn_server(
            Router::new()
                .fallback(post(handler))
                .with_state(St { hits: tx }),
        )
        .await;

        let s = Sender::new(Config {
            allow_private_networks: true,
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url,
            token: "tok".into(),
            auth: Some(PushAuthInfo {
                scheme: "Bearer".into(),
                credentials: "cred".into(),
            }),
            ..Default::default()
        };
        for state in [
            TaskState::Submitted,
            TaskState::Working,
            TaskState::Completed,
        ] {
            s.send_push(&cfg, status_event(state));
        }
        close_sender(&s).await;

        let mut states = Vec::new();
        for _ in 0..3 {
            let (headers, state) = rx.recv().await.expect("hit");
            assert_eq!(header(&headers, "A2A-Notification-Token"), "tok");
            assert_eq!(header(&headers, "Authorization"), "Bearer cred");
            assert_eq!(header(&headers, "Content-Type"), "application/json");
            states.push(state);
        }
        assert_eq!(
            states,
            vec![
                TaskState::Submitted,
                TaskState::Working,
                TaskState::Completed
            ]
        );
    }

    /// Go `TestSendPushDoesNotBlockOnSlowWebhook`.
    #[tokio::test]
    async fn send_push_does_not_block_on_slow_webhook() {
        let gate = Gate::default();
        let delivered = Arc::new(AtomicI32::new(0));
        #[derive(Clone)]
        struct St {
            gate: Gate,
            delivered: Arc<AtomicI32>,
        }
        async fn handler(AxumState(st): AxumState<St>) {
            st.gate.wait().await;
            st.delivered.fetch_add(1, Ordering::SeqCst);
        }
        let url = spawn_server(
            Router::new()
                .fallback(post(handler))
                .with_state(St {
                    gate: gate.clone(),
                    delivered: delivered.clone(),
                }),
        )
        .await;

        let s = Sender::new(Config {
            allow_private_networks: true,
            timeout: Some(Duration::from_secs(30)),
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url,
            ..Default::default()
        };

        let start = Instant::now();
        for _ in 0..3 {
            s.send_push(&cfg, status_event(TaskState::Working));
        }
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "SendPush must not wait for the webhook"
        );
        assert_eq!(delivered.load(Ordering::SeqCst), 0);

        gate.open();
        close_sender(&s).await;
        assert_eq!(delivered.load(Ordering::SeqCst), 3);
    }

    /// Go `TestQueueFullDropsAndLogs`.
    #[tokio::test]
    async fn queue_full_drops_and_logs() {
        let gate = Gate::default();
        #[derive(Clone)]
        struct St {
            gate: Gate,
        }
        async fn handler(AxumState(st): AxumState<St>) {
            st.gate.wait().await;
        }
        let url = spawn_server(
            Router::new()
                .fallback(post(handler))
                .with_state(St { gate: gate.clone() }),
        )
        .await;

        let (logger, logs) = test_logger();
        let s = Sender::new(Config {
            allow_private_networks: true,
            queue_size: Some(1),
            logger: Some(Arc::new(logger)),
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url: format!("{url}/hook?sig=secret"),
            ..Default::default()
        };
        for _ in 0..3 {
            s.send_push(&cfg, status_event(TaskState::Working));
        }
        gate.open();
        close_sender(&s).await;

        let out = logs.string();
        assert!(out.contains("queue full"), "{out}");
        assert!(!out.contains("secret"), "{out}");
    }

    /// Go `TestQueueFullKeepsFinalEvents`.
    #[tokio::test]
    async fn queue_full_keeps_final_events() {
        let gate = Gate::default();
        let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        #[derive(Clone)]
        struct St {
            gate: Gate,
            received: Arc<Mutex<Vec<String>>>,
        }
        async fn handler(AxumState(st): AxumState<St>, body: Bytes) {
            st.gate.wait().await;
            let decoded: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let kind = match decoded.get("statusUpdate") {
                Some(su) => su["status"]["state"].as_str().unwrap().to_string(),
                None => "artifact".to_string(),
            };
            st.received.lock().unwrap().push(kind);
        }
        let url = spawn_server(
            Router::new()
                .fallback(post(handler))
                .with_state(St {
                    gate: gate.clone(),
                    received: received.clone(),
                }),
        )
        .await;

        let (logger, logs) = test_logger();
        let s = Sender::new(Config {
            allow_private_networks: true,
            queue_size: Some(2),
            logger: Some(Arc::new(logger)),
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url,
            ..Default::default()
        };
        for _ in 0..10 {
            let artifact = TaskArtifactUpdateEvent {
                task_id: "t1".into(),
                context_id: "ctx".into(),
                artifact: Artifact {
                    artifact_id: "a1".into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            s.send_push(&cfg, StreamResponse::ArtifactUpdate(Box::new(artifact)));
        }
        for state in [
            TaskState::InputRequired,
            TaskState::Failed,
            TaskState::Completed,
        ] {
            s.send_push(&cfg, status_event(state));
        }
        gate.open();
        close_sender(&s).await;

        let kinds = received.lock().unwrap().clone();
        let out = logs.string();
        assert!(out.contains("queue full"), "{out}");
        assert!(kinds.len() >= 3, "{kinds:?}");
        assert_eq!(
            &kinds[kinds.len() - 3..],
            &[
                TaskState::InputRequired.as_str(),
                TaskState::Failed.as_str(),
                TaskState::Completed.as_str()
            ],
            "final events must survive backpressure, in order"
        );
    }

    /// Go `TestGuardedSenderBypassesProxy`: the guard must check the webhook
    /// itself — through a proxy, the dial-time IP check would only see the
    /// proxy address.
    #[tokio::test]
    async fn guarded_sender_bypasses_proxy() {
        let proxied = Arc::new(AtomicI32::new(0));
        #[derive(Clone)]
        struct St {
            proxied: Arc<AtomicI32>,
        }
        async fn handler(AxumState(st): AxumState<St>) {
            st.proxied.fetch_add(1, Ordering::SeqCst);
        }
        let proxy = spawn_server(
            Router::new()
                .fallback(post(handler))
                .with_state(St {
                    proxied: proxied.clone(),
                }),
        )
        .await;
        let proxy_url: url::Url = proxy.parse().unwrap();

        // Let the loopback proxy through so only the destination check can
        // block (Go `allowLoopback`).
        let allow_loopback: BlockedHook =
            Arc::new(|ip: IpAddr| !ip.is_loopback() && super::is_blocked_ip(ip));
        let private_target = || Delivery {
            config: PushConfig {
                url: "http://10.0.0.1:9/hook".into(),
                ..Default::default()
            },
            body: b"{}".to_vec(),
            final_event: false,
        };

        let guarded = Sender::new(Config {
            timeout: Some(Duration::from_secs(2)),
            proxy: Some(proxy_url.clone()),
            blocked: Some(Arc::clone(&allow_loopback)),
            ..Default::default()
        });
        let err = guarded
            .deliver(&private_target())
            .await
            .expect_err("blocked target");
        assert_eq!(err.kind(), PushError::BlockedTarget);
        assert_eq!(
            proxied.load(Ordering::SeqCst),
            0,
            "guarded delivery must not go through a proxy"
        );

        let open = Sender::new(Config {
            allow_private_networks: true,
            proxy: Some(proxy_url),
            ..Default::default()
        });
        open.deliver(&private_target()).await.expect("via proxy");
        assert_eq!(
            proxied.load(Ordering::SeqCst),
            1,
            "unguarded delivery honors the proxy"
        );

        close_sender(&guarded).await;
        close_sender(&open).await;
    }

    /// Go `TestBlocksPrivateTargets`.
    #[tokio::test]
    async fn blocks_private_targets() {
        let s = Sender::new(Config {
            timeout: Some(Duration::from_secs(2)),
            ..Default::default()
        });
        for target in [
            "http://127.0.0.1:9/hook",
            "http://[::1]:9/hook",
            "http://169.254.169.254/latest/meta-data",
            "http://192.168.1.1/hook",
            "http://100.100.100.200/hook",
            "http://[::ffff:10.0.0.1]/hook",
            "http://[2002:a9fe:a9fe::]:9/hook",
        ] {
            let d = Delivery {
                config: PushConfig {
                    url: target.into(),
                    ..Default::default()
                },
                body: b"{}".to_vec(),
                final_event: false,
            };
            let err = s.deliver(&d).await.expect_err(target);
            assert_eq!(err.kind(), PushError::BlockedTarget, "{target}");
        }
        close_sender(&s).await;
    }

    /// Go `TestIsBlockedIP` — 34 table subcases (Go `t.Run` per IP), one
    /// assert each here.
    #[test]
    fn is_blocked_ip() {
        let cases: [(&str, bool); 34] = [
            // Public controls
            ("8.8.8.8", false),
            ("1.1.1.1", false),
            ("2001:4860:4860::8888", false),
            // Existing blocked ranges
            ("127.0.0.1", true),
            ("::1", true),
            ("10.0.0.1", true),
            ("172.16.0.1", true),
            ("192.168.0.1", true),
            ("169.254.169.254", true),
            ("fe80::1", true),
            ("fe80::1%eth0", true),
            ("224.0.0.1", true),
            ("0.0.0.0", true),
            ("::", true),
            // CGNAT RFC 6598 (100.64.0.0/10)
            ("100.64.0.1", true),
            ("100.127.255.254", true),
            ("100.63.255.255", false),
            ("100.128.0.1", false),
            // IPv4-mapped form
            ("::ffff:10.0.0.1", true),
            ("::ffff:8.8.8.8", false),
            // 6to4 (RFC 3056, 2002::/16)
            ("2002:a9fe:a9fe::", true),
            ("2002:0a00:0001::", true),
            ("2002::1", true),
            ("2001::1", false),
            ("2003::1", false),
            // NAT64 well-known (RFC 6052, 64:ff9b::/96)
            ("64:ff9b::a9fe:a9fe", true),
            ("64:ff9b::a00:1", true),
            ("64:ff9c::1", false),
            // NAT64 local-use (RFC 8215, 64:ff9b:1::/48)
            ("64:ff9b:1::1", true),
            ("64:ff9b:1:abcd::", true),
            ("64:ff9b:2::1", false),
            // Site-local (RFC 3879, fec0::/10)
            ("fec0::1", true),
            ("feff::1", true),
            ("febf::1", true), // below fec0::/10 and within link-local fe80::/10
        ];
        for (ip_str, blocked) in cases {
            // std IpAddr does not parse IPv6 zones; Go netip does. The zone
            // never affects classification (Go Unmaps before IsPublicIP).
            let bare = ip_str.split('%').next().unwrap();
            let ip: IpAddr = bare
                .parse()
                .unwrap_or_else(|e| panic!("failed to parse IP {ip_str:?}: {e}"));
            assert_eq!(super::is_blocked_ip(ip), blocked, "case {ip_str:?}");
        }
    }

    /// Go `TestDeliveryErrorsRedactURL`.
    #[tokio::test]
    async fn delivery_errors_redact_url() {
        let (logger, logs) = test_logger();
        let s = Sender::new(Config {
            logger: Some(Arc::new(logger)),
            timeout: Some(Duration::from_secs(2)),
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url: "https://user:pass-secret@127.0.0.1:9/hooks/path-secret?sig=query-secret"
                .into(),
            ..Default::default()
        };
        s.send_push(&cfg, status_event(TaskState::Completed));
        close_sender(&s).await;

        let out = logs.string();
        assert!(out.contains("Push notification delivery failed"), "{out}");
        assert!(out.contains("https://127.0.0.1:9"), "{out}");
        for secret in ["pass-secret", "path-secret", "query-secret"] {
            assert!(!out.contains(secret), "{out}");
        }
    }

    /// Go `TestDeliveryErrorsRedactMalformedRedirect`: net/http quotes an
    /// unparsable Location header verbatim in its error; the ported
    /// redaction drops it the same way.
    #[tokio::test]
    async fn delivery_errors_redact_malformed_redirect() {
        async fn handler() -> (StatusCode, HeaderMap) {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::LOCATION,
                "/hooks/path-secret%zz?sig=query-secret".parse().unwrap(),
            );
            (StatusCode::TEMPORARY_REDIRECT, headers)
        }
        let url = spawn_server(Router::new().fallback(post(handler))).await;

        let (logger, logs) = test_logger();
        let s = Sender::new(Config {
            allow_private_networks: true,
            logger: Some(Arc::new(logger)),
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url: format!("{url}/hook"),
            ..Default::default()
        };
        s.send_push(&cfg, status_event(TaskState::Completed));
        close_sender(&s).await;

        let out = logs.string();
        assert!(out.contains("Push notification delivery failed"), "{out}");
        assert!(out.contains("request failed"), "{out}");
        for secret in ["path-secret", "query-secret", "Location"] {
            assert!(!out.contains(secret), "{out}");
        }
    }

    /// Go `TestRedirectsStayOnRegisteredOrigin`. The TLS subcase
    /// ("https to http") needs a self-signed certificate that
    /// reqwest+rustls would have to be told to trust; the scheme mismatch is
    /// pinned by the direct [`same_origin`] assertion at the end instead
    /// (module docs).
    #[tokio::test]
    async fn redirects_stay_on_registered_origin() {
        let reached = Arc::new(AtomicI32::new(0));
        #[derive(Clone)]
        struct TargetSt {
            reached: Arc<AtomicI32>,
        }
        async fn target_handler(AxumState(st): AxumState<TargetSt>) {
            st.reached.fetch_add(1, Ordering::SeqCst);
        }
        let target = spawn_server(
            Router::new()
                .fallback(post(target_handler))
                .with_state(TargetSt {
                    reached: reached.clone(),
                }),
        )
        .await;
        let target_port = url::Url::parse(&target)
            .unwrap()
            .port_or_known_default()
            .unwrap();

        #[derive(Clone)]
        struct RedirectSt {
            location: String,
        }
        async fn redirect_handler(
            AxumState(st): AxumState<RedirectSt>,
        ) -> (StatusCode, HeaderMap) {
            let mut headers = HeaderMap::new();
            headers.insert(header::LOCATION, st.location.parse().unwrap());
            (StatusCode::TEMPORARY_REDIRECT, headers)
        }

        for (name, location) in [
            ("cross host", format!("http://localhost:{target_port}/hook")),
            ("cross port", format!("{target}/hook")),
            ("scheme-relative", format!("//localhost:{target_port}/hook")),
        ] {
            let srv = spawn_server(
                Router::new()
                    .fallback(post(redirect_handler))
                    .with_state(RedirectSt { location }),
            )
            .await;
            let s = Sender::new(Config {
                allow_private_networks: true,
                ..Default::default()
            });
            let before = reached.load(Ordering::SeqCst);
            let d = Delivery {
                config: PushConfig {
                    url: format!("{srv}/hook?sig=x"),
                    token: "tok".into(),
                    ..Default::default()
                },
                body: b"{}".to_vec(),
                final_event: false,
            };
            let err = s.deliver(&d).await.expect_err(name);
            assert_eq!(err.kind(), PushError::CrossOriginRedirect, "{name}");
            assert_eq!(
                reached.load(Ordering::SeqCst),
                before,
                "{name}: redirect target must not be reached"
            );
            close_sender(&s).await;
        }

        // Go subcase "https to http": TLS redirector → plain-HTTP target.
        let https_u = gourl::parse("https://example.com/hook").unwrap();
        let http_u = gourl::parse("http://example.com:80/hook").unwrap();
        assert!(
            !same_origin(&https_u, &http_u),
            "https and http are different origins"
        );
    }

    /// Go `TestRedirectWithinOriginKeepsCredentialsDropsReferer`
    /// (307/308 subcases).
    #[tokio::test]
    async fn redirect_within_origin_keeps_credentials_drops_referer() {
        #[derive(Clone, Debug)]
        struct Hit {
            method: String,
            body: String,
            headers: HeaderMap,
        }
        #[derive(Clone)]
        struct St {
            code: StatusCode,
            got: mpsc::Sender<Hit>,
        }
        async fn old_handler(
            AxumState(st): AxumState<St>,
        ) -> (StatusCode, HeaderMap) {
            let mut headers = HeaderMap::new();
            headers.insert(header::LOCATION, "/new".parse().unwrap());
            (st.code, headers)
        }
        async fn new_handler(
            AxumState(st): AxumState<St>,
            method: Method,
            headers: HeaderMap,
            body: Bytes,
        ) -> StatusCode {
            let _ = st
                .got
                .send(Hit {
                    method: method.as_str().to_string(),
                    body: String::from_utf8_lossy(&body).into_owned(),
                    headers,
                })
                .await;
            StatusCode::OK
        }

        for code in [
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            let (tx, mut rx) = mpsc::channel(1);
            let srv = spawn_server(
                Router::new()
                    .route("/old", post(old_handler))
                    .route("/new", any(new_handler))
                    .with_state(St { code, got: tx }),
            )
            .await;

            let s = Sender::new(Config {
                allow_private_networks: true,
                ..Default::default()
            });
            let d = Delivery {
                config: PushConfig {
                    url: format!("{srv}/old?sig=secret"),
                    token: "tok".into(),
                    auth: Some(PushAuthInfo {
                        scheme: "Bearer".into(),
                        credentials: "cred".into(),
                    }),
                    ..Default::default()
                },
                body: br#"{"event":1}"#.to_vec(),
                final_event: false,
            };
            s.deliver(&d).await.expect("redirect followed");
            let h = rx.recv().await.expect("hit");
            assert_eq!(h.method, "POST");
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&h.body).unwrap(),
                serde_json::json!({"event": 1})
            );
            assert_eq!(header(&h.headers, "A2A-Notification-Token"), "tok");
            assert_eq!(header(&h.headers, "Authorization"), "Bearer cred");
            assert_eq!(header(&h.headers, "Referer"), "");
            close_sender(&s).await;
        }
    }

    /// Go `TestRedirectDroppingBodyFails` (301/302/303 subcases): Go follows
    /// those with a bodiless GET — a 200 there is not a delivery.
    #[tokio::test]
    async fn redirect_dropping_body_fails() {
        #[derive(Clone)]
        struct St {
            code: StatusCode,
            reached: Arc<AtomicI32>,
        }
        async fn old_handler(
            AxumState(st): AxumState<St>,
        ) -> (StatusCode, HeaderMap) {
            let mut headers = HeaderMap::new();
            headers.insert(header::LOCATION, "/new".parse().unwrap());
            (st.code, headers)
        }
        async fn new_handler(AxumState(st): AxumState<St>) {
            st.reached.fetch_add(1, Ordering::SeqCst);
        }

        for code in [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::SEE_OTHER,
        ] {
            let reached = Arc::new(AtomicI32::new(0));
            let srv = spawn_server(
                Router::new()
                    .route("/old", post(old_handler))
                    .route("/new", any(new_handler))
                    .with_state(St {
                        code,
                        reached: reached.clone(),
                    }),
            )
            .await;

            let s = Sender::new(Config {
                allow_private_networks: true,
                ..Default::default()
            });
            let d = Delivery {
                config: PushConfig {
                    url: format!("{srv}/old"),
                    ..Default::default()
                },
                body: b"{}".to_vec(),
                final_event: false,
            };
            let err = s
                .deliver(&d)
                .await
                .expect_err("body-dropping redirect must fail");
            assert_eq!(err.kind(), PushError::MethodRedirect);
            assert_eq!(
                reached.load(Ordering::SeqCst),
                0,
                "redirect target must not be reached"
            );
            close_sender(&s).await;
        }
    }

    /// Go `TestDeliveryErrorsRedactReasonPhrase`: net/http servers cannot
    /// send a custom reason phrase, so answer from raw TCP.
    #[tokio::test]
    async fn delivery_errors_redact_reason_phrase() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    // Read until the header terminator, like http.ReadRequest.
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 1024];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 502 /hooks/path-secret?sig=query-secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let (logger, logs) = test_logger();
        let s = Sender::new(Config {
            allow_private_networks: true,
            logger: Some(Arc::new(logger)),
            ..Default::default()
        });
        let cfg = PushConfig {
            id: "c1".into(),
            task_id: "t1".into(),
            url: format!("http://{addr}/hook"),
            ..Default::default()
        };
        s.send_push(&cfg, status_event(TaskState::Completed));
        close_sender(&s).await;

        let out = logs.string();
        assert!(out.contains("non-success status 502"), "{out}");
        for secret in ["path-secret", "query-secret"] {
            assert!(!out.contains(secret), "{out}");
        }
    }

    /// Go `TestSendAfterCloseIsDropped`.
    #[tokio::test]
    async fn send_after_close_is_dropped() {
        let hits = Arc::new(AtomicI32::new(0));
        #[derive(Clone)]
        struct St {
            hits: Arc<AtomicI32>,
        }
        async fn handler(AxumState(st): AxumState<St>) {
            st.hits.fetch_add(1, Ordering::SeqCst);
        }
        let url = spawn_server(
            Router::new()
                .fallback(post(handler))
                .with_state(St { hits: hits.clone() }),
        )
        .await;

        let s = Sender::new(Config {
            allow_private_networks: true,
            ..Default::default()
        });
        close_sender(&s).await;
        s.send_push(
            &PushConfig {
                task_id: "t1".into(),
                url,
                ..Default::default()
            },
            status_event(TaskState::Completed),
        );
        // No drain task was spawned; give a (wrongly) spawned one room to run.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    /// Go `TestRedactURL`.
    #[test]
    fn redact_url() {
        assert_eq!(
            super::redact_url("https://u:p@hook.example:8443/a/b?sig=x#frag"),
            "https://hook.example:8443"
        );
        assert_eq!(super::redact_url("/relative?sig=x"), "<invalid url>");
        assert_eq!(super::redact_url("https://hook.example/%zz"), "<invalid url>");
    }
}
