//! Port of docker-agent `pkg/ahphost/server.go`: assembles the AHP host
//! (trust, chats, files, terminals) over the agents backend and serves it
//! over WebSocket until the context is cancelled.
//!
//! The telemetry relay (`pkg/ahphost/telemetry`) relays logs, traces and
//! metrics; see
//! `telemetry.rs` for its deviations.

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::any;
use axum::Router;
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::session::SafetyPolicy;
use ruagent_teamloader::loader::LoadOptions;
use tokio::sync::{watch, Mutex};
use tokio_util::sync::CancellationToken;

use super::agents::{self, OnSafety};
use super::chats::{self, Chats};
use super::files::Files;
use super::protocol::conn::{Transport, TransportError};
use super::protocol::jsonrpc::Error as RpcError;
use super::protocol::server::Server;
use super::telemetry;
use super::terminals::{self, Terminals};
use super::trust::Trust;
use super::types::common::URI;
use super::types::gen_commands::{HostEnvironment, Implementation};
use super::wire;

/// Go `telemetryInterval`: how often telemetry batches reach subscribers.
const TELEMETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Go `ahphost.Options`.
#[derive(Default)]
pub struct Options {
    /// Limits the host to one agent of the team.
    pub agent_name: String,
    pub run_config: Option<Arc<RuntimeConfig>>,
    pub cli_safety: SafetyPolicy,
    pub on_safety_policy: Option<OnSafety>,
    /// Bearer token required to open a connection; empty disables auth.
    pub auth_token: String,
    /// Go `loaderdefaults.Opts()`.
    pub load_opts: LoadOptions,
}

impl terminals::FolderPolicy for Trust {
    fn check(&self, dir: &str) -> Result<(), RpcError> {
        Trust::check(self, dir)
    }
}

impl terminals::Sessions for Chats {
    fn chat_session(&self, chat: &URI) -> Option<URI> {
        Chats::chat_session(self, chat)
    }
    fn on_session_disposed(&self, f: Box<dyn Fn(URI) + Send + Sync>) {
        Chats::on_session_disposed(self, move |uri| f(uri.clone()));
    }
}

/// Go `newServer`.
pub fn new_server(backend: Arc<dyn chats::Backend>, working_dir: &str) -> Arc<Server> {
    let s = Arc::new(Server::new(Implementation {
        name: "docker-agent".into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        title: None,
    }));
    let hub = s.hub().clone();
    let folders = Arc::new(Trust::new(hub.clone()));
    let sessions = Chats::new(hub.clone(), backend, working_dir, folders.clone());
    folders.register(&s);
    sessions.register(&s);
    Files::new(hub.clone(), folders.clone()).register(&s);
    Terminals::new(hub, working_dir, folders, sessions.clone()).register(&s);
    s.on_initialize(|r| {
        r.environment = Some(HostEnvironment {
            path_style: Some(wire::path_style()),
        });
    });
    s
}

/// An axum WebSocket as the protocol [`Transport`].
struct WsTransport {
    sink: Mutex<SplitSink<WebSocket, Message>>,
    stream: Mutex<SplitStream<WebSocket>>,
    closed: CancellationToken,
}

#[async_trait]
impl Transport for WsTransport {
    async fn read(&self) -> Result<Vec<u8>, TransportError> {
        let mut stream = self.stream.lock().await;
        loop {
            let next = tokio::select! {
                _ = self.closed.cancelled() => return Err(TransportError::Closed),
                n = stream.next() => n,
            };
            match next {
                Some(Ok(Message::Text(t))) => return Ok(t.as_bytes().to_vec()),
                Some(Ok(Message::Binary(b))) => return Ok(b.to_vec()),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_))) | None => return Err(TransportError::Closed),
                Some(Err(e)) => return Err(TransportError::Other(e.to_string())),
            }
        }
    }

    async fn write(&self, frame: Vec<u8>) -> Result<(), TransportError> {
        if self.closed.is_cancelled() {
            return Err(TransportError::Closed);
        }
        let text = String::from_utf8_lossy(&frame).into_owned();
        self.sink
            .lock()
            .await
            .send(Message::Text(text.into()))
            .await
            .map_err(|e| TransportError::Other(e.to_string()))
    }

    fn close(&self) {
        self.closed.cancel();
    }
}

#[derive(Clone)]
struct HandlerState {
    server: Arc<Server>,
    shutdown: watch::Receiver<bool>,
}

async fn upgrade(State(st): State<HandlerState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| async move {
        let (sink, stream) = socket.split();
        let transport = Arc::new(WsTransport {
            sink: Mutex::new(sink),
            stream: Mutex::new(stream),
            closed: CancellationToken::new(),
        });
        let _ = st.server.spawn_connection(transport, st.shutdown).await;
    })
}

/// Go `handler`: bearer auth when a token is set; the DNS-rebinding host
/// guard for unauthenticated loopback listeners.
pub fn handler(
    server: Arc<Server>,
    shutdown: watch::Receiver<bool>,
    auth_token: &str,
    addr: SocketAddr,
) -> Router {
    let mut router = Router::new()
        .route("/", any(upgrade))
        .fallback(upgrade)
        .with_state(HandlerState { server, shutdown });
    if !auth_token.is_empty() {
        router = router.layer(ruagent_support::httpsec::bearer_auth(auth_token));
    }
    if addr.ip().is_loopback() && auth_token.is_empty() {
        router = router.layer(ruagent_support::httpsec::loopback_host());
    }
    router
}

/// Go `ahphost.Run`.
pub async fn run(
    ctx: &Context,
    agent_filename: &str,
    options: Options,
    listener: tokio::net::TcpListener,
) -> anyhow::Result<()> {
    let source = resolve(agent_filename, None, &ResolveOptions::default())?;
    let configured_wd = options
        .run_config
        .as_ref()
        .map(|c| c.working_dir.clone())
        .unwrap_or_default();
    let working_dir =
        ruagent_runtime::session::working_dir::capture_local_working_dir(&configured_wd)?;
    let backend = agents::Backend::new(
        ctx,
        &working_dir,
        agents::Options {
            source: Some(source),
            run_config: options.run_config,
            agent_name: options.agent_name,
            cli_safety: options.cli_safety,
            on_safety: options.on_safety_policy,
            load_opts: options.load_opts,
        },
    )
    .await?;
    let server = new_server(backend, &working_dir);
    let relay = telemetry::start(server.hub().clone(), TELEMETRY_INTERVAL)
        .map_err(|e| anyhow::anyhow!("start telemetry relay: {e:?}"))?;
    relay.register(&server);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let addr = listener.local_addr()?;
    let app = handler(server.clone(), shutdown_rx, &options.auth_token, addr);
    let cancel = ctx.cancel.clone();
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            cancel.cancelled().await;
            let _ = shutdown_tx.send(true);
        })
        .await;
    server.close().await;
    result.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn bare_server() -> Arc<Server> {
        Arc::new(Server::new(Implementation::default()))
    }

    /// Go `handler`: a token-protected host rejects requests without the
    /// bearer token before any upgrade.
    #[tokio::test]
    async fn handler_requires_bearer_token() {
        let (_tx, rx) = watch::channel(false);
        let app = handler(
            bare_server(),
            rx,
            "secret",
            "127.0.0.1:8085".parse().unwrap(),
        );
        let res = app
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    /// Go `handler`: an unauthenticated loopback host refuses foreign Host
    /// headers (DNS rebinding guard).
    #[tokio::test]
    async fn handler_guards_loopback_host() {
        let (_tx, rx) = watch::channel(false);
        let app = handler(bare_server(), rx, "", "127.0.0.1:8085".parse().unwrap());
        let res = app
            .oneshot(
                Request::get("/")
                    .header("host", "evil.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(res.status(), StatusCode::SWITCHING_PROTOCOLS);
        assert!(res.status().is_client_error(), "{}", res.status());
    }
}
