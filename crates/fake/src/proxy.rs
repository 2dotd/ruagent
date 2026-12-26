//! Port of `pkg/fake/proxy.go`: the local AI proxy that replays (or records)
//! provider traffic. Clients reach it through `--models-gateway <url>` and say
//! which provider they meant with `X-Cagent-Forward: <provider base URL>`.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::environment::{is_trusted_docker_url, remove_encrypted_config};
use crate::matcher::default_matcher;
use crate::streaming_recorder::StreamingRecorder;
use crate::transport::{
    Body, HttpTransport, ProxyRequest, ProxyResponse, RoundTripper, SharedTransport,
};
use crate::vcr::cassette::MatcherFn;
use crate::vcr::recorder::{HookKind, Miss, Mode, Recorder};
use crate::FakeError;

/// Default `StreamChunkDelay` for [`start_proxy`].
pub const DEFAULT_STREAM_CHUNK_DELAY: Duration = Duration::from_millis(15);
/// `StreamCopy` reads (and flushes) at most this many bytes at a time.
pub const STREAM_COPY_CHUNK: usize = 256;
/// Cleanup waits at most this long for the recorder to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

pub type GateFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
/// `StreamEventGate`: called after each SSE event (or EOF fragment) is
/// flushed; `Some(fut)` pauses the stream until `fut` resolves or the request
/// is cancelled.
pub type StreamEventGate = Arc<dyn Fn(&[u8]) -> Option<GateFuture> + Send + Sync>;
/// `headerUpdater func(host string, req *http.Request)`.
pub type HeaderUpdater = Arc<dyn Fn(&str, &mut ProxyRequest) + Send + Sync>;

/// `ProxyOptions`.
#[derive(Clone, Default)]
pub struct ProxyOptions {
    pub simulate_stream: bool,
    pub stream_chunk_delay: Duration,
    pub stream_event_gate: Option<StreamEventGate>,
    pub upstream_gateway: String,
    pub replay_only: bool,
}

/// `ProxyOption`.
pub type ProxyOption = Box<dyn FnOnce(&mut ProxyOptions)>;

/// `WithSimulateStream`.
pub fn with_simulate_stream(enabled: bool) -> ProxyOption {
    Box::new(move |o| o.simulate_stream = enabled)
}

/// `WithStreamChunkDelay`.
pub fn with_stream_chunk_delay(d: Duration) -> ProxyOption {
    Box::new(move |o| o.stream_chunk_delay = d)
}

// ---------------------------------------------------------------------------
// Running proxy + cleanup
// ---------------------------------------------------------------------------

type Stopper = Box<dyn FnOnce() -> Result<(), FakeError> + Send>;

/// A running proxy (Go returns `proxyURL, cleanup`). Dropping it shuts the
/// server down without saving; call [`Proxy::cleanup`] to persist recordings.
pub struct Proxy {
    url: String,
    shutdown: CancellationToken,
    tracker: TaskTracker,
    stopper: Mutex<Option<Stopper>>,
    recorder: Option<Arc<Recorder>>,
}

impl Proxy {
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Replay misses so far (Rust-only; see [`Miss`]). Empty for streaming recorders.
    pub fn misses(&self) -> Vec<Miss> {
        self.recorder
            .as_ref()
            .map(|r| r.misses())
            .unwrap_or_default()
    }

    /// The cleanup func: closes client connections, then stops the recorder
    /// (bounded by 3s). Idempotent.
    pub async fn cleanup(&self) -> Result<(), FakeError> {
        self.shutdown.cancel();
        self.tracker.close();
        let _ = tokio::time::timeout(STOP_TIMEOUT, self.tracker.wait()).await;
        let Some(stop) = self.stopper.lock().unwrap().take() else {
            return Ok(());
        };
        match tokio::time::timeout(STOP_TIMEOUT, tokio::task::spawn_blocking(stop)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => Err(FakeError::Http(format!("recorder stop panicked: {e}"))),
            Err(_) => {
                tracing::warn!("Recording proxy cleanup timed out, cassette may be incomplete");
                Ok(())
            }
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn serve(
    handler: Arc<Handler>,
    stopper: Stopper,
    recorder: Option<Arc<Recorder>>,
) -> Result<Proxy, FakeError> {
    // 127.0.0.1 (httptest.NewServer binds loopback too).
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let shutdown = CancellationToken::new();
    let tracker = TaskTracker::new();
    {
        let (shutdown, tracker2) = (shutdown.clone(), tracker.clone());
        tracker.spawn(async move {
            loop {
                let stream = tokio::select! {
                    _ = shutdown.cancelled() => break,
                    r = listener.accept() => match r { Ok((s, _)) => s, Err(_) => continue },
                };
                let (handler, shutdown, tracker3) =
                    (handler.clone(), shutdown.clone(), tracker2.clone());
                tracker2.spawn(async move {
                    let svc = hyper::service::service_fn(move |req| {
                        let (handler, tracker3) = (handler.clone(), tracker3.clone());
                        async move { Ok::<_, Infallible>(handler.serve_http(req, &tracker3).await) }
                    });
                    let builder = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    );
                    let conn = builder.serve_connection(hyper_util::rt::TokioIo::new(stream), svc);
                    tokio::select! {
                        _ = conn => {}
                        // CloseClientConnections: drop in-flight connections.
                        _ = shutdown.cancelled() => {}
                    }
                });
            }
        });
    }
    Ok(Proxy {
        url,
        shutdown,
        tracker,
        stopper: Mutex::new(Some(stopper)),
        recorder,
    })
}

// ---------------------------------------------------------------------------
// Start functions
// ---------------------------------------------------------------------------

/// `StartProxy`: replays a cassette (15ms chunk delay when simulating).
pub async fn start_proxy(cassette_path: &str, opts: Vec<ProxyOption>) -> Result<Proxy, FakeError> {
    let mut options = ProxyOptions {
        stream_chunk_delay: DEFAULT_STREAM_CHUNK_DELAY,
        ..Default::default()
    };
    for o in opts {
        o(&mut options);
    }
    start_replay_proxy(cassette_path, options, None).await
}

/// `StartReplayProxy`: never forwards upstream.
pub async fn start_replay_proxy(
    cassette_path: &str,
    options: ProxyOptions,
    on_match_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<Proxy, FakeError> {
    start_proxy_with_options(
        cassette_path,
        Mode::ReplayOnly,
        Some(default_matcher(on_match_error)),
        None,
        Some(options),
    )
    .await
}

/// `StartRecordingProxy`: env API keys without a gateway, gateway auth with one.
pub async fn start_recording_proxy(
    cassette_path: &str,
    upstream_gateway: &str,
) -> Result<Proxy, FakeError> {
    let updater = if upstream_gateway.is_empty() {
        Arc::new(api_key_header_updater) as HeaderUpdater
    } else {
        gateway_auth_header_updater(upstream_gateway)
    };
    start_streaming_recording_proxy(cassette_path, upstream_gateway, Some(updater)).await
}

/// `StartStreamingRecordingProxy`.
pub async fn start_streaming_recording_proxy(
    cassette_path: &str,
    upstream_gateway: &str,
    header_updater: Option<HeaderUpdater>,
) -> Result<Proxy, FakeError> {
    start_streaming_recording_proxy_with_transport(
        cassette_path,
        upstream_gateway,
        header_updater,
        Arc::new(HttpTransport::default()),
    )
    .await
}

/// `startStreamingRecordingProxy` (test seam: custom upstream transport).
pub async fn start_streaming_recording_proxy_with_transport(
    cassette_path: &str,
    upstream_gateway: &str,
    header_updater: Option<HeaderUpdater>,
    transport: SharedTransport,
) -> Result<Proxy, FakeError> {
    // Fail fast on a bad gateway URL instead of returning 500s per request.
    if !upstream_gateway.is_empty() {
        match url::Url::parse(upstream_gateway) {
            Ok(u) if u.has_host() && !u.scheme().is_empty() => {}
            _ => return Err(FakeError::InvalidGateway(upstream_gateway.to_owned())),
        }
    }
    let mut rec = StreamingRecorder::new(cassette_path).with_transport(transport);
    rec.set_capture_request(Arc::new(|req: &ProxyRequest| {
        let mut recorded = req.clone();
        remove_encrypted_config(&mut recorded)?;
        Ok(recorded.body)
    }));
    let rec = Arc::new(rec);
    let handler = Arc::new(Handler {
        transport: rec.clone(),
        header_updater,
        options: ProxyOptions {
            upstream_gateway: upstream_gateway.to_owned(),
            ..Default::default()
        },
    });
    let stopper: Stopper = Box::new(move || rec.stop());
    serve(handler, stopper, None).await
}

/// `StartProxyWithOptions` (go-vcr transport; `matcher: None` = DefaultMatcher).
pub async fn start_proxy_with_options(
    cassette_path: &str,
    mode: Mode,
    matcher: Option<MatcherFn>,
    header_updater: Option<HeaderUpdater>,
    options: Option<ProxyOptions>,
) -> Result<Proxy, FakeError> {
    let recorder = Arc::new(
        Recorder::builder(cassette_path)
            .with_mode(mode)
            .with_matcher(matcher.unwrap_or_else(|| default_matcher(None)))
            .with_skip_request_latency(true)
            .with_hook(Arc::new(remove_headers_hook), HookKind::AfterCapture)
            .with_replayable_interactions(false)
            .build()?,
    );
    let mut options = options.unwrap_or_default();
    options.replay_only = mode == Mode::ReplayOnly;
    let handler = Arc::new(Handler {
        transport: recorder.clone(),
        header_updater,
        options,
    });
    let r2 = recorder.clone();
    serve(handler, Box::new(move || r2.stop()), Some(recorder)).await
}

/// `RemoveHeadersHook`: recorded interactions never keep headers.
pub fn remove_headers_hook(i: &mut crate::vcr::cassette::Interaction) -> Result<(), FakeError> {
    i.request.headers = Some(Default::default());
    i.response.headers = Some(Default::default());
    Ok(())
}

// ---------------------------------------------------------------------------
// Auth header updaters
// ---------------------------------------------------------------------------

/// `APIKeyHeaderUpdater` (keys from the process environment).
pub fn api_key_header_updater(host: &str, req: &mut ProxyRequest) {
    api_key_header_updater_with(&|k| std::env::var(k).ok(), host, req)
}

/// [`api_key_header_updater`] with an explicit env lookup (tests avoid racing on process env).
pub fn api_key_header_updater_with(
    env: &dyn Fn(&str) -> Option<String>,
    host: &str,
    req: &mut ProxyRequest,
) {
    if req.header("X-Cagent-Evaluator-Recording") == "1"
        && (!req.header("Authorization").is_empty() || !req.header("X-Goog-Api-Key").is_empty())
    {
        return;
    }
    let key = env_api_key_for_host(env, host);
    match host {
        "https://api.openai.com/v1"
        | "https://api.typesafe.ai"
        | "https://api.mistral.ai/v1"
        | "https://openrouter.ai/api/v1" => {
            req.set_header("authorization", &format!("Bearer {key}"));
        }
        "https://api.anthropic.com" => {
            req.headers.remove("authorization");
            req.set_header("x-api-key", &key);
        }
        "https://generativelanguage.googleapis.com" => {
            req.headers.remove("authorization");
            req.set_header("x-goog-api-key", &key);
        }
        _ => {}
    }
}

/// `envAPIKeyForHost`.
fn env_api_key_for_host(env: &dyn Fn(&str) -> Option<String>, host: &str) -> String {
    let var = match host {
        "https://api.openai.com/v1" => "OPENAI_API_KEY",
        "https://api.typesafe.ai" => "TYPESAFE_API_KEY",
        "https://api.anthropic.com" => "ANTHROPIC_API_KEY",
        "https://generativelanguage.googleapis.com" => "GOOGLE_API_KEY",
        "https://api.mistral.ai/v1" => "MISTRAL_API_KEY",
        "https://openrouter.ai/api/v1" => "OPENROUTER_API_KEY",
        _ => return String::new(),
    };
    env(var).unwrap_or_default()
}

/// `gatewayAuthHeaderUpdater`.
pub fn gateway_auth_header_updater(gateway: &str) -> HeaderUpdater {
    gateway_auth_header_updater_with(gateway, Arc::new(|k: &str| std::env::var(k).ok()))
}

pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub fn gateway_auth_header_updater_with(gateway: &str, env: EnvLookup) -> HeaderUpdater {
    if is_trusted_docker_url(gateway) {
        // The Desktop token the client attached is what the gateway expects.
        return Arc::new(|_: &str, _: &mut ProxyRequest| {});
    }
    // Non-Docker gateways must never see the Desktop token.
    Arc::new(move |host: &str, req: &mut ProxyRequest| {
        req.headers.remove("authorization");
        req.headers.remove("x-api-key");
        req.headers.remove("x-goog-api-key");
        if !is_evaluator_request(req) && !env_api_key_for_host(&*env, host).is_empty() {
            api_key_header_updater_with(&*env, host, req);
        }
    })
}

/// `isEvaluatorRequest`.
pub fn is_evaluator_request(req: &ProxyRequest) -> bool {
    if req.header("X-Cagent-Evaluator") == "1" {
        return true;
    }
    let path = req.path();
    req.method == Method::POST
        && (path.ends_with("/v1/systemone")
            || path.ends_with("/v1/decisions")
            || path.ends_with("/v1beta/decisions"))
}

// ---------------------------------------------------------------------------
// Evaluator transports
// ---------------------------------------------------------------------------

/// `recordingTransport`: routes evaluator calls through the local proxy.
pub struct RecordingTransport {
    base: SharedTransport,
    gateway: String,
    replay: bool,
}

/// `RecordingTransport(gateway)` applied to `base`.
pub fn recording_transport(gateway: &str, base: SharedTransport) -> RecordingTransport {
    RecordingTransport {
        base,
        gateway: gateway.to_owned(),
        replay: false,
    }
}

/// `ReplayTransport(gateway)` applied to `base`.
pub fn replay_transport(gateway: &str, base: SharedTransport) -> RecordingTransport {
    RecordingTransport {
        base,
        gateway: gateway.to_owned(),
        replay: true,
    }
}

#[async_trait]
impl RoundTripper for RecordingTransport {
    async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
        let u = url::Url::parse(&req.url).map_err(|e| FakeError::Http(e.to_string()))?;
        let mut forward = format!("{}://{}", u.scheme(), host_port(&u));
        if forward == "https://api.openai.com" {
            forward.push_str("/v1");
        }
        // Only known provider origins are recorded; private endpoints stay direct.
        if !self.replay && target_url_for_host(&forward, "").is_none() {
            return self.base.round_trip(req).await;
        }
        let uri = request_uri(&u);
        let mut recorded = req.clone();
        recorded.url = gateway_target_url(&self.gateway, &uri)?;
        recorded.set_header("x-cagent-forward", &forward);
        recorded.set_header("x-cagent-evaluator", "1");
        if self.replay {
            recorded.headers.remove("authorization");
            recorded.headers.remove("x-api-key");
            recorded.headers.remove("x-goog-api-key");
            remove_encrypted_config(&mut recorded)?;
        } else {
            recorded.set_header("x-cagent-evaluator-recording", "1");
        }
        self.base.round_trip(recorded).await
    }
}

fn host_port(u: &url::Url) -> String {
    match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => String::new(),
    }
}

fn request_uri(u: &url::Url) -> String {
    match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().to_owned(),
    }
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

/// `TargetURLForHost(host)(req)`: provider base → provider URL for the request
/// URI. `None` for unknown hosts.
pub fn target_url_for_host(host: &str, request_uri: &str) -> Option<String> {
    let origin = match host {
        "https://api.openai.com/v1" => "https://api.openai.com",
        "https://api.typesafe.ai" => "https://api.typesafe.ai",
        "https://api.anthropic.com" => "https://api.anthropic.com",
        "https://generativelanguage.googleapis.com" => "https://generativelanguage.googleapis.com",
        "https://api.mistral.ai/v1" => "https://api.mistral.ai",
        "https://openrouter.ai/api/v1" => "https://openrouter.ai/api",
        _ => return None,
    };
    Some(format!("{origin}{request_uri}"))
}

/// `GatewayTargetURL`: gateway path + request path (escaping preserved), both
/// query sets merged and encoded sorted by key (`url.Values.Encode`).
pub fn gateway_target_url(gateway: &str, request_uri: &str) -> Result<String, FakeError> {
    let invalid = || FakeError::Http("invalid upstream gateway URL".into());
    let base = url::Url::parse(gateway.trim_end_matches('/')).map_err(|_| invalid())?;
    let (req_path, req_query) = request_uri.split_once('?').unwrap_or((request_uri, ""));
    let base_path = base.path().trim_end_matches('/');
    let mut query: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in base
        .query_pairs()
        .chain(form_urlencoded::parse(req_query.as_bytes()))
    {
        query
            .entry(k.into_owned())
            .or_default()
            .push(v.into_owned());
    }
    let mut out = format!(
        "{}://{}{base_path}{req_path}",
        base.scheme(),
        host_port(&base)
    );
    if !query.is_empty() {
        let mut ser = form_urlencoded::Serializer::new(String::new());
        for (k, vs) in &query {
            for v in vs {
                ser.append_pair(k, v);
            }
        }
        out.push('?');
        out.push_str(&ser.finish());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Handle
// ---------------------------------------------------------------------------

/// `Handle(transport, headerUpdater, options)`.
pub struct Handler {
    pub transport: SharedTransport,
    pub header_updater: Option<HeaderUpdater>,
    pub options: ProxyOptions,
}

/// echo `HTTPError`.
#[derive(Debug, Clone, PartialEq)]
pub struct HandlerError {
    pub status: StatusCode,
    pub message: String,
}

fn herr(status: StatusCode, message: impl Into<String>) -> HandlerError {
    HandlerError {
        status,
        message: message.into(),
    }
}

impl Handler {
    pub fn new(
        transport: SharedTransport,
        header_updater: Option<HeaderUpdater>,
        options: ProxyOptions,
    ) -> Self {
        Self {
            transport,
            header_updater,
            options,
        }
    }

    /// Target selection, header handling and scrubbing — everything before the
    /// round trip. `uri` is the incoming request URI (path + query).
    pub fn prepare(
        &self,
        method: Method,
        uri: &str,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<(String, ProxyRequest), HandlerError> {
        let host = headers
            .get("x-cagent-forward")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim_end_matches('/')
            .to_owned();
        let known = target_url_for_host(&host, uri);
        let mut record_url = None;
        let target = if !self.options.upstream_gateway.is_empty() {
            let t = gateway_target_url(&self.options.upstream_gateway, uri)
                .map_err(|e| herr(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            // Record the canonical provider URL, never the gateway URL (its query may carry secrets).
            record_url = Some(match &known {
                Some(k) => k.clone(),
                None => match url::Url::parse(&host) {
                    Ok(u) if u.has_host() => format!("{}://{}{uri}", u.scheme(), host_port(&u)),
                    _ => {
                        return Err(herr(
                            StatusCode::BAD_REQUEST,
                            format!("unknown service host {host}"),
                        ))
                    }
                },
            });
            t
        } else if let Some(k) = known {
            k
        } else if self.options.replay_only {
            match url::Url::parse(&host) {
                Ok(u)
                    if (u.scheme() == "http" || u.scheme() == "https")
                        && u.has_host()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none() =>
                {
                    format!("{}://{}{uri}", u.scheme(), host_port(&u))
                }
                _ => return Err(herr(StatusCode::BAD_REQUEST, "invalid replay origin")),
            }
        } else {
            return Err(herr(
                StatusCode::BAD_REQUEST,
                format!("unknown service host {host}"),
            ));
        };

        let mut req = ProxyRequest {
            method,
            url: target.clone(),
            headers,
            body,
            record_url,
            no_redirect: false,
        };
        for h in ["host", "content-length", "connection", "transfer-encoding"] {
            req.headers.remove(h);
        }
        if let Some(u) = &self.header_updater {
            u(&host, &mut req);
        }
        req.headers.remove("x-cagent-evaluator-recording");
        if !is_trusted_docker_url(&self.options.upstream_gateway) {
            remove_encrypted_config(&mut req).map_err(|_| {
                herr(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to scrub encrypted agent config",
                )
            })?;
        }
        req.no_redirect = is_evaluator_request(&req);
        Ok((host, req))
    }

    /// Full request handling; the response body is produced by a task tracked
    /// on `tracker` so cleanup can wait for it.
    pub async fn handle(
        &self,
        method: Method,
        uri: &str,
        headers: HeaderMap,
        body: Bytes,
        tracker: &TaskTracker,
    ) -> HttpResponse {
        let (_, req) = match self.prepare(method, uri, headers, body) {
            Ok(r) => r,
            Err(e) => return error_response(&e),
        };
        let (method, url) = (req.method.clone(), req.url.clone());
        let mut resp = match self.transport.round_trip(req).await {
            Ok(r) => r,
            Err(e) => {
                let redacted = crate::transport::redact(&url);
                tracing::error!(url = %redacted, error = %e, "VCR proxy request failed");
                let msg = match e {
                    // Same shape as Go's *url.Error around go-vcr's ErrInteractionNotFound.
                    FakeError::InteractionNotFound => format!("{} \"{url}\": {e}", go_op(&method)),
                    other => other.to_string(),
                };
                return error_response(&herr(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to run request: {msg}"),
                ));
            }
        };

        let streaming = is_stream_response(&mut resp).await;
        let mut builder = http::Response::builder().status(resp.status);
        for (k, v) in &resp.headers {
            if !matches!(
                k.as_str(),
                "content-length" | "transfer-encoding" | "connection"
            ) {
                builder = builder.header(k, v);
            }
        }
        if !resp.headers.contains_key("content-type") {
            // net/http sniffs a Content-Type on first write; every recorded
            // body (SSE text or JSON) sniffs as this.
            builder = builder.header(
                "content-type",
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
        }
        let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(16);
        let writer = Writer::new(tx);
        let options = self.options.clone();
        let body = resp.body;
        tracker.spawn(async move {
            let r = if !streaming {
                stream_copy_all(&writer, body).await
            } else if let Some(gate) = &options.stream_event_gate {
                gated_stream_copy(&writer, body, gate).await
            } else if options.simulate_stream {
                simulated_stream_copy(&writer, body, options.stream_chunk_delay).await
            } else {
                stream_copy(&writer, body).await
            };
            if let Err(e) = r {
                tracing::error!(error = %e, "stream read error");
                writer.fail(e).await;
            }
            // End of stream: the copy is done, so release the writer's
            // monitor task (it holds the channel's last sender until the
            // receiver drops). Without this `channel_body` never sees EOF
            // and a client reading the response body would hang forever —
            // Go's net/http ends the response when the handler returns.
            writer.cancel_token().cancel();
        });
        builder.body(channel_body(rx)).unwrap_or_else(|_| {
            error_response(&herr(StatusCode::INTERNAL_SERVER_ERROR, "bad response"))
        })
    }

    async fn serve_http(
        &self,
        req: http::Request<Incoming>,
        tracker: &TaskTracker,
    ) -> HttpResponse {
        let (parts, body) = req.into_parts();
        let uri = parts
            .uri
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_else(|| "/".into());
        let body = match body.collect().await {
            Ok(b) => b.to_bytes(),
            Err(e) => return error_response(&herr(StatusCode::BAD_REQUEST, e.to_string())),
        };
        self.handle(parts.method, &uri, parts.headers, body, tracker)
            .await
    }
}

/// Go's `url.Error.Op` for a method (`Post`, `Get`, …).
fn go_op(m: &Method) -> String {
    let s = m.as_str().to_ascii_lowercase();
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

pub type HttpResponse = http::Response<BoxBody<Bytes, io::Error>>;

fn channel_body(rx: mpsc::Receiver<io::Result<Bytes>>) -> BoxBody<Bytes, io::Error> {
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|i| (i.map(Frame::data), rx))
    });
    BodyExt::boxed(StreamBody::new(stream))
}

fn error_response(e: &HandlerError) -> HttpResponse {
    let body = format!("{}\n", serde_json::json!({ "message": e.message }));
    http::Response::builder()
        .status(e.status)
        .header("content-type", "application/json; charset=UTF-8")
        .body(
            http_body_util::Full::new(Bytes::from(body))
                .map_err(|n| match n {})
                .boxed(),
        )
        .expect("static response")
}

// ---------------------------------------------------------------------------
// Stream copies
// ---------------------------------------------------------------------------

/// The response writer handed to the copy functions. Every write is flushed
/// (one body frame). `done()` resolves when the client is gone (Go: request
/// context cancelled).
#[derive(Clone)]
pub struct Writer {
    tx: mpsc::Sender<io::Result<Bytes>>,
    cancel: CancellationToken,
}

impl Writer {
    pub fn new(tx: mpsc::Sender<io::Result<Bytes>>) -> Self {
        let cancel = CancellationToken::new();
        let (t, c) = (tx.clone(), cancel.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = t.closed() => c.cancel(),
                _ = c.cancelled() => {}
            }
        });
        Self { tx, cancel }
    }

    /// Explicit cancellation (tests; mirrors `cancel()` on the request ctx).
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn is_done(&self) -> bool {
        self.cancel.is_cancelled() || self.tx.is_closed()
    }

    pub async fn done(&self) {
        self.cancel.cancelled().await
    }

    pub async fn write(&self, b: Bytes) -> io::Result<()> {
        if b.is_empty() {
            return Ok(());
        }
        tokio::select! {
            r = self.tx.send(Ok(b)) => r.map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client disconnected")),
            _ = self.cancel.cancelled() => Err(io::Error::new(io::ErrorKind::BrokenPipe, "client disconnected")),
        }
    }

    async fn fail(&self, e: io::Error) {
        let _ = self.tx.send(Err(e)).await;
    }
}

/// Non-streaming `io.Copy`.
async fn stream_copy_all(w: &Writer, mut body: Body) -> io::Result<()> {
    while let Some(chunk) = body.next().await {
        if w.write(chunk?).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

/// `StreamCopy`: forwards ≤256-byte reads, flushing each; returns `Ok` on EOF
/// or when the client disconnects (the upstream body is dropped).
pub async fn stream_copy(w: &Writer, mut body: Body) -> io::Result<()> {
    loop {
        let next = tokio::select! {
            _ = w.done() => {
                tracing::warn!("client disconnected, stop streaming");
                return Ok(());
            }
            n = body.next() => n,
        };
        match next {
            None => return Ok(()),
            Some(Err(e)) => return if w.is_done() { Ok(()) } else { Err(e) },
            Some(Ok(chunk)) => {
                for part in chunk.chunks(STREAM_COPY_CHUNK) {
                    if w.write(Bytes::copy_from_slice(part)).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

/// Splits a body stream into `\n`-terminated lines (`bufio.Reader.ReadBytes`);
/// the last item may lack the newline.
struct LineReader {
    body: Body,
    buf: Vec<u8>,
    eof: bool,
}

impl LineReader {
    fn new(body: Body) -> Self {
        Self {
            body,
            buf: Vec::new(),
            eof: false,
        }
    }

    /// `Ok(None)` at EOF with nothing buffered.
    async fn next_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                return Ok(Some(self.buf.drain(..=i).collect()));
            }
            if self.eof {
                return Ok((!self.buf.is_empty()).then(|| std::mem::take(&mut self.buf)));
            }
            match self.body.next().await {
                Some(chunk) => self.buf.extend_from_slice(&chunk?),
                None => self.eof = true,
            }
        }
    }
}

/// `SimulatedStreamCopy`: writes line by line, sleeping `delay` after each
/// `data:` line; stops quietly when the client disconnects.
pub async fn simulated_stream_copy(w: &Writer, body: Body, delay: Duration) -> io::Result<()> {
    let mut lines = LineReader::new(body);
    loop {
        if w.is_done() {
            tracing::warn!("client disconnected, stop streaming");
            return Ok(());
        }
        let line = tokio::select! {
            _ = w.done() => return Ok(()),
            l = lines.next_line() => l?,
        };
        let Some(line) = line else { return Ok(()) };
        let is_data = line.starts_with(b"data:");
        w.write(Bytes::from(line)).await?;
        if is_data {
            tokio::select! {
                _ = w.done() => return Ok(()),
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }
}

/// `gatedStreamCopy`: flushes whole SSE events (terminated by a blank line, or
/// the EOF fragment) and pauses on the gate after each.
pub async fn gated_stream_copy(w: &Writer, body: Body, gate: &StreamEventGate) -> io::Result<()> {
    let mut lines = LineReader::new(body);
    let mut event: Vec<u8> = Vec::new();
    loop {
        let line = lines.next_line().await?;
        let eof = match &line {
            None => true,
            Some(l) => !l.ends_with(b"\n"),
        };
        if let Some(l) = &line {
            event.extend_from_slice(l);
        }
        let blank = matches!(line.as_deref(), Some(b"\n") | Some(b"\r\n"));
        if !eof && !blank {
            continue;
        }
        if !event.is_empty() {
            w.write(Bytes::from(event.clone())).await?;
            if let Some(resume) = gate(&event) {
                tokio::select! {
                    _ = resume => {}
                    _ = w.done() => return Ok(()),
                }
            }
            event.clear();
        }
        if eof {
            return Ok(());
        }
    }
}

/// `IsStreamResponse`: headers first, then peeks the first body read for an
/// SSE prefix (`data:` / `event:`), restoring it to the body.
pub async fn is_stream_response(resp: &mut ProxyResponse) -> bool {
    let get = |n: &str| {
        resp.headers
            .get(n)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let (ct, te) = (get("content-type"), get("transfer-encoding"));
    if ct.contains("text/event-stream")
        || (te.contains("chunked") && !ct.contains("application/json"))
    {
        return true;
    }
    if [
        "application/octet-stream",
        "application/x-ndjson",
        "application/stream+json",
    ]
    .iter()
    .any(|t| ct.contains(t))
    {
        return true;
    }
    let body = std::mem::replace(&mut resp.body, Box::pin(futures::stream::empty()));
    let mut body = body;
    let first = body.next().await;
    let is_sse =
        matches!(&first, Some(Ok(b)) if b.starts_with(b"data:") || b.starts_with(b"event:"));
    resp.body = match first {
        Some(item) => Box::pin(futures::stream::once(async move { item }).chain(body)),
        None => body,
    };
    is_sse
}

// Ported as integration tests: tests/proxy_test.rs, tests/proxy_gateway_test.rs
// (parity ledger in docs/port/fake.md).
