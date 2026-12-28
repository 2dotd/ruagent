//! Port of docker-agent `pkg/tools/mcp/oauth_login.go`: the standalone
//! CLI OAuth login (`PerformOAuthLogin`) for a remote MCP server.
//!
//! Probes the server unauthenticated, discovers protected-resource and
//! authorization-server metadata, resolves an OAuth client (explicit config
//! or Dynamic Client Registration), opens the browser for user
//! authorization, and stores the resulting token in the keyring store.
//!
//! Deviations from Go (docs/port/mcp.md):
//! - Go's package-level `oauthLoginHTTPClient` var + setter maps to a
//!   process-wide `RwLock<reqwest::Client>` slot; the production client is
//!   [`crate::oauth_http::oauth_login_base_client`] (Go
//!   `httpclient.NewSafeClient(5*time.Second, false)`).
//! - Go's `requestCode` function parameter maps to a generic `Fn`-shaped
//!   closure returning a boxed future (the callback-server entry is async).
//! - Go's `probeUnauthenticated` honors ctx via
//!   `http.NewRequestWithContext`; reqwest requests carry no context (same
//!   seam as `OauthHttp`), so the ctx parameter is accepted but unused.

use std::sync::{Arc, OnceLock, RwLock};

use anyhow::{anyhow, Context as _, Result};
use futures::future::BoxFuture;
use ruagent_config::latest::Remote;
use ruagent_core::Context;
use tracing::debug;

use crate::oauth::{
    callback_port_from, callback_redirect_url_from, challenge_scopes_from_www_auth,
    configured_scopes, fetch_protected_resource_metadata, select_dcr_scopes, OAuth,
    ProtectedResourceMetadataOptions,
};
use crate::oauth_http::oauth_login_base_client;
use crate::oauthflow::server::{
    request_authorization_code, AuthorizationRequest, CallbackAddress, PrepareAuthorization,
};
use crate::oauthflow::{self, AuthorizationServerMetadata};
use crate::remote::sanitize_url_for_log;
use crate::tokenstore;

/// Go `oauthLoginHTTPClient` (oauth_login.go:27): the process-wide
/// SSRF-safe client every [`perform_oauth_login`] request goes through.
/// Tests replace it via [`set_oauth_login_http_client_for_testing`].
fn oauth_login_client_slot() -> &'static RwLock<reqwest::Client> {
    static SLOT: OnceLock<RwLock<reqwest::Client>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(oauth_login_base_client()))
}

fn oauth_login_http_client() -> reqwest::Client {
    oauth_login_client_slot().read().unwrap().clone()
}

/// Go `setOAuthLoginHTTPClientForTesting` (oauth_login.go:34): replaces
/// the client `performOAuthLogin` uses and returns a function restoring
/// the previous one. Never call this outside tests.
#[cfg(test)]
pub(crate) fn set_oauth_login_http_client_for_testing(client: reqwest::Client) -> impl FnOnce() {
    let prev = std::mem::replace(&mut *oauth_login_client_slot().write().unwrap(), client);
    move || {
        *oauth_login_client_slot().write().unwrap() = prev;
    }
}

/// Go `PerformOAuthLogin` (oauth_login.go:72): performs a standalone OAuth
/// flow for the given remote MCP server using the production callback
/// server entry ([`request_authorization_code`]).
///
/// remote.url is used verbatim as the probe target, the RFC 8707 resource
/// indicator for both /authorize and the token exchange, and the
/// token-store key — even when protected-resource metadata reports a
/// different resource — so this command and `debug oauth remove` operate on
/// the exact same token the runtime would use for the same configured
/// remote.
pub async fn perform_oauth_login(ctx: &Context, remote: Remote) -> Result<()> {
    perform_oauth_login_with(ctx, remote, |ctx, port, prepare| {
        Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
    })
    .await
}

/// Go `performOAuthLogin` (oauth_login.go:76). `request_code` is Go's
/// `requestCode func(context.Context, int, PrepareAuthorization) (string,
/// string, error)` parameter — the callback-server seam tests replace to
/// drive a reserved loopback listener.
async fn perform_oauth_login_with<F>(ctx: &Context, remote: Remote, request_code: F) -> Result<()>
where
    F: Fn(Context, u16, PrepareAuthorization) -> BoxFuture<'static, Result<(String, String)>>
        + Send
        + Sync,
{
    let token_store = tokenstore::new_keyring_token_store();
    let client = oauth_login_http_client();

    let server_url = remote.url.clone();
    let parsed = url::Url::parse(&server_url).map_err(|e| anyhow!("invalid server URL: {e}"))?;
    let auth_origin = origin_with_port(&parsed);

    let www_auth = probe_unauthenticated(ctx, &client, &server_url).await?;

    let (resource_url, opts) =
        protected_resource_metadata_candidates(&parsed, &auth_origin, &www_auth);
    let resource_metadata =
        fetch_protected_resource_metadata(&client, &resource_url, &auth_origin, &opts)
            .await
            .map_err(|e| {
                anyhow!(
                    "protected resource metadata discovery for {} failed: {e}",
                    sanitize_url_for_log(&resource_url)
                )
            })?;

    let oauth = OAuth::new(client.clone());
    let auth_server_url = resource_metadata.authorization_servers[0].clone();
    let auth_server_metadata = oauth
        .get_authorization_server_metadata(&auth_server_url)
        .await
        .context("failed to fetch authorization server metadata")?;

    // Go's prepare closure assigns the outer variables (redirectURI,
    // clientID, …, prepared) by reference; the boxed `'static` future
    // reports them back through this shared cell instead.
    let resource_indicator = server_url.clone();
    let prepared = Arc::new(std::sync::Mutex::new(LoginPrepared::default()));
    let prepare: PrepareAuthorization = {
        let client_for_prepare = client.clone();
        let oauth_config = remote.oauth.clone();
        let auth_server_metadata = auth_server_metadata.clone();
        let www_auth = www_auth.clone();
        let resource_indicator = resource_indicator.clone();
        let prm_scopes_supported = resource_metadata.scopes_supported.clone();
        let prepared = prepared.clone();
        Arc::new(move |ctx: Context, address: CallbackAddress| {
            let client_for_prepare = client_for_prepare.clone();
            let oauth_config = oauth_config.clone();
            let auth_server_metadata = auth_server_metadata.clone();
            let www_auth = www_auth.clone();
            let resource_indicator = resource_indicator.clone();
            let prm_scopes_supported = prm_scopes_supported.clone();
            let prepared = prepared.clone();
            Box::pin(async move {
                let redirect_uri = address
                    .resolve_redirect_uri(&callback_redirect_url_from(oauth_config.as_ref()));
                let (client_id, client_secret, scopes, auth_method) =
                    resolve_standalone_client_credentials(
                        &ctx,
                        &client_for_prepare,
                        oauth_config.as_ref(),
                        &auth_server_metadata,
                        &redirect_uri,
                        challenge_scopes_from_www_auth(&www_auth).as_deref(),
                        &prm_scopes_supported,
                    )
                    .await?;

                let state = oauthflow::generate_state().context("failed to generate state")?;
                let verifier = oauthflow::generate_pkce_verifier();
                let auth_url = oauthflow::build_authorization_url(
                    &auth_server_metadata.authorization_endpoint,
                    &client_id,
                    &redirect_uri,
                    &state,
                    &oauthflow::s256_challenge_from_verifier(&verifier),
                    &resource_indicator,
                    scopes.as_deref().unwrap_or(&[]),
                );

                *prepared.lock().unwrap() = LoginPrepared {
                    redirect_uri,
                    client_id,
                    client_secret,
                    scopes,
                    auth_method,
                    state: state.clone(),
                    verifier: verifier.clone(),
                    prepared: true,
                };
                Ok(AuthorizationRequest {
                    url: auth_url,
                    state,
                })
            })
        })
    };

    let code_result = request_code(
        ctx.clone(),
        callback_port_from(remote.oauth.as_ref()),
        prepare,
    )
    .await;
    let prepared = Arc::try_unwrap(prepared)
        .map(|m| m.into_inner().unwrap())
        .unwrap_or_default();
    let (code, received_state) = match code_result {
        Ok(result) => result,
        Err(e) => {
            if !prepared.prepared {
                return Err(e);
            }
            return Err(e.context("failed to get authorization code"));
        }
    };
    if received_state != prepared.state {
        return Err(anyhow!("state mismatch in authorization response"));
    }

    // Exchange the code for a token.
    let mut token = oauthflow::exchange_code_for_token_with_client(
        &client,
        &auth_server_metadata.token_endpoint,
        &code,
        &prepared.verifier,
        &prepared.client_id,
        &prepared.client_secret,
        &prepared.redirect_uri,
        &resource_indicator,
        &prepared.auth_method,
    )
    .await
    .map_err(|e| anyhow!("failed to exchange code for token: {e}"))?;

    token.client_id = prepared.client_id;
    token.client_secret = prepared.client_secret;
    token.token_endpoint_auth_method = prepared.auth_method;
    token.auth_server = auth_server_url;
    token.requested_scopes = prepared.scopes.unwrap_or_default();

    token_store
        .store_token(&server_url, &token)
        .map_err(|e| anyhow!("failed to store token: {e}"))?;

    Ok(())
}

/// The outer variables Go's prepare closure assigns by reference; the
/// boxed `'static` prepare future reports them back through this shared
/// cell instead (mirrors the runtime managed flow's equivalent).
#[derive(Default)]
struct LoginPrepared {
    redirect_uri: String,
    client_id: String,
    client_secret: String,
    scopes: Option<Vec<String>>,
    auth_method: String,
    state: String,
    verifier: String,
    /// Go `prepared`: set once the prepare closure ran to completion
    /// (all fallible steps succeeded); drives the error wrap below.
    prepared: bool,
}

/// Go `u.Scheme + "://" + u.Host` (oauth_login.go:85,211): the origin
/// including an explicitly configured port. Deviation: Go keeps an
/// explicit *default* port (`https://x:443`) in Host while
/// `url::Url::port()` normalizes it away; only that edge case differs.
fn origin_with_port(u: &url::Url) -> String {
    match u.port() {
        Some(p) => format!("{}://{}:{}", u.scheme(), u.host_str().unwrap_or(""), p),
        None => format!("{}://{}", u.scheme(), u.host_str().unwrap_or("")),
    }
}

/// Go `probeUnauthenticated` (oauth_login.go:166): issues a single
/// unauthenticated GET request to serverURL and returns the response's
/// WWW-Authenticate header, if any. Deviation: the request carries no ctx
/// (reqwest requests are context-free — the `OauthHttp` seam); Go's
/// `http.NewRequestWithContext` binding has no counterpart.
async fn probe_unauthenticated(
    _ctx: &Context,
    client: &reqwest::Client,
    server_url: &str,
) -> Result<String> {
    let req = client
        .get(server_url)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .build()
        .map_err(|e| anyhow!("failed to create probe request: {e}"))?;

    let resp = client
        .execute(req)
        .await
        .map_err(|e| anyhow!("failed to probe {}: {e}", sanitize_url_for_log(server_url)))?;

    let www_auth = resp
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    // Go drains the body (io.Copy(io.Discard)) before returning.
    let _ = resp.bytes().await;

    Ok(www_auth)
}

/// Go `protectedResourceMetadataCandidates` (oauth_login.go:196): decides
/// the primary protected-resource metadata URL and any opt-in fallback
/// candidates for [`fetch_protected_resource_metadata`].
///
/// It consults only the challenge's resource_metadata auth-param, never the
/// bare resource auth-param. When resource_metadata names an exact URL,
/// that URL is authoritative: sole candidate, no fallback, and
/// `not_found_is_hard_error` set. Otherwise the RFC 9728 §3.1
/// path-insertion URL is tried first, with the origin-root well-known URL
/// as the one fallback candidate tried only if the path-insertion URL 404s.
fn protected_resource_metadata_candidates(
    server_url: &url::Url,
    auth_origin: &str,
    www_auth: &str,
) -> (String, ProtectedResourceMetadataOptions) {
    if let Some(challenged) = crate::oauth::parse_auth_params(www_auth).get("resource_metadata") {
        if !challenged.is_empty() {
            return (
                challenged.clone(),
                ProtectedResourceMetadataOptions {
                    not_found_is_hard_error: true,
                    ..Default::default()
                },
            );
        }
    }

    (
        protected_resource_metadata_path_insertion_url(server_url),
        ProtectedResourceMetadataOptions {
            fallback_candidate_urls: vec![format!(
                "{auth_origin}/.well-known/oauth-protected-resource"
            )],
            ..Default::default()
        },
    )
}

/// Go `protectedResourceMetadataPathInsertionURL` (oauth_login.go:210):
/// the RFC 9728 §3.1 path-aware protected-resource metadata URL for
/// resourceURL: the well-known suffix is inserted between origin and path,
/// e.g. https://mcp.atlassian.com/v1/mcp/authv2 becomes
/// https://mcp.atlassian.com/.well-known/oauth-protected-resource/v1/mcp/authv2.
fn protected_resource_metadata_path_insertion_url(resource_url: &url::Url) -> String {
    let origin = origin_with_port(resource_url);
    // Go `strings.TrimSuffix(path, "/")` removes at most one trailing slash.
    let path = resource_url
        .path()
        .strip_suffix('/')
        .unwrap_or(resource_url.path());
    format!("{origin}/.well-known/oauth-protected-resource{path}")
}

/// Go `resolveStandaloneClientCredentials` (oauth_login.go:227): picks the
/// OAuth client_id (and optional secret + scopes) for the standalone CLI
/// login. It mirrors the runtime's explicit-credentials/DCR selector, but
/// this is a non-interactive CLI command: a missing or failing Dynamic
/// Client Registration is a hard error rather than falling back to an
/// interactive credentials prompt.
async fn resolve_standalone_client_credentials(
    _ctx: &Context,
    client: &reqwest::Client,
    oauth_config: Option<&ruagent_config::latest::RemoteOAuthConfig>,
    auth_server_metadata: &AuthorizationServerMetadata,
    redirect_uri: &str,
    challenge_scopes: Option<&[String]>,
    prm_scopes_supported: &[String],
) -> Result<(String, String, Option<Vec<String>>, String)> {
    if let Some(c) = oauth_config {
        if !c.client_id.is_empty() {
            debug!("Using explicit OAuth credentials from config");
            let scopes = if c.scopes.is_empty() {
                None
            } else {
                Some(c.scopes.clone())
            };
            return Ok((
                c.client_id.clone(),
                c.client_secret.clone(),
                scopes,
                String::new(),
            ));
        }
    }

    if auth_server_metadata.registration_endpoint.is_empty() {
        return Err(anyhow!(
            "authorization server does not support dynamic client registration; configure clientId (and clientSecret, if required) to use a pre-registered client"
        ));
    }

    // Select before registering so the exact same scopes go into the DCR
    // request and are returned for reuse at /authorize and on the stored
    // token.
    let requested_scopes = select_dcr_scopes(
        configured_scopes(oauth_config),
        challenge_scopes.unwrap_or(&[]),
        prm_scopes_supported,
    );
    let (client_id, client_secret, auth_method) = oauthflow::register_client_with_client(
        client,
        auth_server_metadata,
        redirect_uri,
        requested_scopes.as_deref().unwrap_or(&[]),
    )
    .await
    .map_err(|e| anyhow!("dynamic client registration failed: {e}"))?;
    Ok((client_id, client_secret, requested_scopes, auth_method))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use ruagent_config::latest::RemoteOAuthConfig;
    use tokio::sync::mpsc;

    use super::*;
    use crate::oauthflow::server::{
        request_authorization_code_on_listener_for_testing, set_browser_opener_for_testing,
    };
    use crate::tokenstore::OAuthTokenStore;

    /// Binds an ephemeral loopback port and serves `app` for the test's
    /// lifetime, returning the bare origin (Go's `srv.URL`). Factory-built
    /// so handlers can embed the origin in JSON bodies the way Go handlers
    /// close over `srv.URL`. (House pattern: oauth.rs tests.)
    async fn spawn_router_with_origin(router: impl FnOnce(String) -> axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let app = router(origin.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        origin
    }

    /// Go `resetDefaultStore` + `NewInMemoryTokenStore` +
    /// `SetDefaultTokenStoreFactory` + `fakeBrowserOpener` +
    /// `setOAuthLoginHTTPClientForTesting`, combined into one guard: the
    /// process-global opener, login client and store factory are restored
    /// on drop (Go `t.Cleanup` / `defer ...()`) . Callers hold
    /// `crate::test_lock` for the whole test so these process-wide swaps
    /// never interleave with another test's.
    struct LoginFixture {
        _store_reset: tokenstore::DefaultStoreReset,
        store: Arc<dyn OAuthTokenStore>,
        /// Go `fakeBrowserOpener`'s channel: captured authorize URLs.
        authorize_urls: mpsc::Receiver<String>,
        restorers: Vec<Box<dyn FnOnce()>>,
    }

    impl Drop for LoginFixture {
        fn drop(&mut self) {
            for restore in self.restorers.drain(..) {
                restore();
            }
        }
    }

    async fn login_fixture() -> LoginFixture {
        let _store_reset = tokenstore::reset_default_store();
        let store = tokenstore::new_in_memory_token_store();
        let factory_store = store.clone();
        tokenstore::set_default_token_store_factory(Some(Arc::new(move || factory_store.clone())));

        // Go `fakeBrowserOpener` (oauth_test.go:3791): captures the
        // authorize URL instead of launching a real browser.
        let (tx, authorize_urls) = mpsc::channel(1);
        let restore_opener =
            set_browser_opener_for_testing(Arc::new(move |_ctx: &Context, url: &str| {
                let tx = tx.clone();
                let url = url.to_string();
                Box::pin(async move {
                    let _ = tx.send(url).await;
                    Ok(())
                })
            }));

        // Go `defer setOAuthLoginHTTPClientForTesting(srv.Client())()`: a
        // plain client reaches the httptest stand-in on 127.0.0.1, which
        // the SSRF-guarded production client refuses to dial by design.
        let restore_client = set_oauth_login_http_client_for_testing(reqwest::Client::new());

        LoginFixture {
            _store_reset,
            store,
            authorize_urls,
            restorers: vec![Box::new(restore_opener), Box::new(restore_client)],
        }
    }

    /// Go `requireCapturedAuthorizeURL` (oauth_login_test.go via
    /// oauth_test.go:3807): waits for the fake browser opener to deliver
    /// the authorize URL, or fails early if the optional login result
    /// channel already produced one (or after 15s).
    async fn require_captured_authorize_url(
        authorize_urls: &mut mpsc::Receiver<String>,
        login_result: Option<&mut mpsc::Receiver<Result<()>>>,
    ) -> String {
        tokio::select! {
            u = authorize_urls.recv() => u.expect("authorize URL channel closed"),
            r = async {
                match login_result {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                panic!("OAuth login ended before opening the browser: {:?}", r.and_then(|r| r.err()));
            }
            _ = tokio::time::sleep(Duration::from_secs(15)) => {
                panic!("timed out waiting for the fake browser opener to receive the authorize URL");
            }
        }
    }

    /// Go `deliverFakeCallback` (oauth_test.go:3829): simulates the browser
    /// completing the consent screen and being redirected back to the local
    /// loopback callback server: extracts redirect_uri and state from
    /// authURL and issues the callback request itself.
    async fn deliver_fake_callback(auth_url: &str, code: &str) {
        let parsed = url::Url::parse(auth_url).unwrap();
        let redirect_uri = query_param(&parsed, "redirect_uri");
        assert!(
            !redirect_uri.is_empty(),
            "authorize URL must carry redirect_uri"
        );
        let state = query_param(&parsed, "state");
        assert!(!state.is_empty(), "authorize URL must carry state");

        let mut cb = url::Url::parse(&redirect_uri).unwrap();
        {
            let mut q = cb.query_pairs_mut();
            q.append_pair("code", code);
            q.append_pair("state", &state);
        }

        let resp = reqwest::get(cb.as_str()).await.unwrap();
        assert_eq!(resp.status(), 200, "fake OAuth callback must be accepted");
    }

    fn query_param(u: &url::Url, key: &str) -> String {
        u.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    }

    /// Go `reserveCallbackListener` (oauth_login_test.go:321): keeps a
    /// loopback listener bound until the flow takes ownership; no
    /// close/rebind race. The returned closure is the `requestCode`
    /// parameter: it rejects an unexpected port, claims the listener
    /// exactly once, and drives the reserved listener through the real
    /// callback-server machinery.
    ///
    /// Deviation: tokio's TcpListener is not Clone (Go's *net.TCPListener
    /// is a shareable pointer), so the listener rides in a shared slot and
    /// the claiming call takes it out — the flow owns it from then on,
    /// exactly like Go's transfer of ownership.
    #[derive(Clone)]
    struct ReservedListener {
        port: u16,
        listener: Arc<std::sync::Mutex<Option<tokio::net::TcpListener>>>,
        claimed: Arc<AtomicBool>,
    }

    impl ReservedListener {
        async fn reserve() -> Self {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let port = listener.local_addr().unwrap().port();
            Self {
                port,
                listener: Arc::new(std::sync::Mutex::new(Some(listener))),
                claimed: Arc::new(AtomicBool::new(false)),
            }
        }

        fn request_code(
            &self,
        ) -> impl Fn(
            Context,
            u16,
            PrepareAuthorization,
        ) -> BoxFuture<'static, Result<(String, String)>>
               + Send
               + Sync {
            let port = self.port;
            let listener = self.listener.clone();
            let claimed = self.claimed.clone();
            move |ctx, requested, prepare| {
                let listener = listener.clone();
                let claimed = claimed.clone();
                Box::pin(async move {
                    if requested != port {
                        return Err(anyhow!("callback port = {requested}, want {port}"));
                    }
                    if claimed.swap(true, Ordering::SeqCst) {
                        return Err(anyhow!("callback listener already claimed"));
                    }
                    let listener = listener
                        .lock()
                        .unwrap()
                        .take()
                        .expect("listener must be available on the first claim");
                    request_authorization_code_on_listener_for_testing(ctx, listener, prepare).await
                })
            }
        }
    }

    /// Spawns the login flow like Go's `startOAuthLogin`/bare `go func()`
    /// in the e2e tests and returns the channel the flow reports its
    /// result on. The task's ctx is the test's; a leaked flow (assertion
    /// fired before the callback was delivered) is reaped by the test
    /// runtime at shutdown.
    fn spawn_login<F>(remote: Remote, request_code: F) -> mpsc::Receiver<Result<()>>
    where
        F: Fn(Context, u16, PrepareAuthorization) -> BoxFuture<'static, Result<(String, String)>>
            + Send
            + Sync
            + 'static,
    {
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let ctx = Context::background();
            let result = perform_oauth_login_with(&ctx, remote, request_code).await;
            let _ = tx.send(result).await;
        });
        rx
    }

    const TOKEN_BODY: &str =
        r#"{"access_token":"exchanged-at","token_type":"Bearer","expires_in":3600}"#;

    /// Go constructs `latest.Remote{...}` directly; `Remote` has no
    /// `Default` impl, so tests build it through this explicit constructor.
    fn test_remote(url: String, oauth: Option<RemoteOAuthConfig>) -> Remote {
        Remote {
            url,
            transport_type: String::new(),
            headers: std::collections::BTreeMap::new(),
            oauth,
            standalone_sse: false,
        }
    }

    // ---- Go oauth_login_test.go: pure helpers ----

    /// Go `TestProbeUnauthenticated` (oauth_login_test.go:29).
    #[tokio::test]
    async fn probe_unauthenticated() {
        let cases: Vec<(u16, &'static str, &'static str)> = vec![
            (
                401,
                r#"Bearer resource_metadata="https://res.example.test/.well-known/oauth-protected-resource""#,
                r#"Bearer resource_metadata="https://res.example.test/.well-known/oauth-protected-resource""#,
            ),
            (200, "", ""),
        ];

        for (status, www_auth, want_header) in cases {
            let got_method = Arc::new(std::sync::Mutex::new(String::new()));
            let got_accept = Arc::new(std::sync::Mutex::new(String::new()));
            let m = got_method.clone();
            let a = got_accept.clone();
            let origin = spawn_router_with_origin(move |_origin| {
                let www_auth = www_auth.to_string();
                axum::Router::new().route(
                    "/mcp",
                    axum::routing::get(
                        move |method: axum::http::Method, headers: axum::http::HeaderMap| {
                            let m = m.clone();
                            let a = a.clone();
                            let www_auth = www_auth.clone();
                            async move {
                                *m.lock().unwrap() = method.to_string();
                                *a.lock().unwrap() = headers
                                    .get(axum::http::header::ACCEPT)
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or_default()
                                    .to_string();
                                let mut builder = axum::http::Response::builder().status(status);
                                if !www_auth.is_empty() {
                                    builder = builder
                                        .header(axum::http::header::WWW_AUTHENTICATE, www_auth);
                                }
                                builder.body(axum::body::Body::from("")).unwrap()
                            }
                        },
                    ),
                )
            })
            .await;

            let got = super::probe_unauthenticated(
                &Context::background(),
                &reqwest::Client::new(),
                &format!("{origin}/mcp"),
            )
            .await
            .unwrap();
            assert_eq!(got, want_header);
            assert_eq!(*got_method.lock().unwrap(), "GET", "probe must use GET");
            assert!(
                !got_accept.lock().unwrap().is_empty(),
                "probe must advertise an Accept header"
            );
        }
    }

    /// Go `TestProtectedResourceMetadataCandidates` (oauth_login_test.go:82).
    #[test]
    fn protected_resource_metadata_candidates_selector() {
        let server_url = url::Url::parse("https://mcp.example.test/v1/mcp/authv2").unwrap();
        const AUTH_ORIGIN: &str = "https://mcp.example.test";

        let cases: Vec<(&str, &str, Vec<String>, bool)> = vec![
            (
                r#"Bearer resource_metadata="https://mcp.example.test/custom-prm""#,
                "https://mcp.example.test/custom-prm",
                vec![],
                true,
            ),
            (
                r#"Bearer error="insufficient_scope""#,
                "https://mcp.example.test/.well-known/oauth-protected-resource/v1/mcp/authv2",
                vec!["https://mcp.example.test/.well-known/oauth-protected-resource".to_string()],
                false,
            ),
            (
                r#"Bearer resource="https://mcp.example.test/v1/mcp/authv2""#,
                "https://mcp.example.test/.well-known/oauth-protected-resource/v1/mcp/authv2",
                vec!["https://mcp.example.test/.well-known/oauth-protected-resource".to_string()],
                false,
            ),
            (
                "",
                "https://mcp.example.test/.well-known/oauth-protected-resource/v1/mcp/authv2",
                vec!["https://mcp.example.test/.well-known/oauth-protected-resource".to_string()],
                false,
            ),
        ];

        for (www_auth, want_primary, want_fallback, want_hard) in cases {
            let (primary, opts) =
                protected_resource_metadata_candidates(&server_url, AUTH_ORIGIN, www_auth);
            assert_eq!(primary, want_primary, "wwwAuth {www_auth:?}");
            assert_eq!(
                opts.fallback_candidate_urls, want_fallback,
                "wwwAuth {www_auth:?}"
            );
            assert_eq!(
                opts.not_found_is_hard_error, want_hard,
                "wwwAuth {www_auth:?}"
            );
        }
    }

    /// Go `TestProtectedResourceMetadataPathInsertionURL` (oauth_login_test.go:136).
    #[test]
    fn protected_resource_metadata_path_insertion_url() {
        let cases: &[(&str, &str)] = &[
            (
                "https://mcp.atlassian.com/v1/mcp/authv2",
                "https://mcp.atlassian.com/.well-known/oauth-protected-resource/v1/mcp/authv2",
            ),
            (
                "https://mcp.example.test/mcp/",
                "https://mcp.example.test/.well-known/oauth-protected-resource/mcp",
            ),
            (
                "https://mcp.example.test",
                "https://mcp.example.test/.well-known/oauth-protected-resource",
            ),
        ];

        for (input, want) in cases {
            let parsed = url::Url::parse(input).unwrap();
            assert_eq!(
                super::protected_resource_metadata_path_insertion_url(&parsed),
                *want,
                "input {input}"
            );
        }
    }

    /// Go `TestResolveStandaloneClientCredentials` (oauth_login_test.go:178).
    #[tokio::test]
    async fn resolve_standalone_client_credentials() {
        // Explicit client ID skips DCR and carries configured scopes exactly.
        {
            let register_calls = Arc::new(AtomicUsize::new(0));
            let c = register_calls.clone();
            let origin = spawn_router_with_origin(move |_origin| {
                axum::Router::new().route(
                    "/register",
                    axum::routing::post(move || {
                        let c = c.clone();
                        async move {
                            c.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR
                        }
                    }),
                )
            })
            .await;

            let oauth_config = RemoteOAuthConfig {
                client_id: "explicit-client".to_string(),
                client_secret: "explicit-secret".to_string(),
                scopes: vec!["explicit-scope".to_string()],
                ..Default::default()
            };
            let auth_meta = AuthorizationServerMetadata {
                registration_endpoint: format!("{origin}/register"),
                ..Default::default()
            };

            let (client_id, client_secret, scopes, _auth_method) =
                super::resolve_standalone_client_credentials(
                    &Context::background(),
                    &reqwest::Client::new(),
                    Some(&oauth_config),
                    &auth_meta,
                    "http://127.0.0.1/callback",
                    Some(&["challenge-scope".to_string()]),
                    &["prm-scope".to_string()],
                )
                .await
                .unwrap();
            assert_eq!(client_id, "explicit-client");
            assert_eq!(client_secret, "explicit-secret");
            assert_eq!(scopes, Some(vec!["explicit-scope".to_string()]));
            assert_eq!(
                register_calls.load(Ordering::SeqCst),
                0,
                "explicit credentials must never trigger DCR"
            );
        }

        // Explicit client ID with no configured scopes omits the scope parameter.
        {
            let oauth_config = RemoteOAuthConfig {
                client_id: "explicit-client".to_string(),
                ..Default::default()
            };
            let auth_meta = AuthorizationServerMetadata {
                registration_endpoint: "http://unused.invalid".to_string(),
                ..Default::default()
            };

            let (client_id, client_secret, scopes, _auth_method) =
                super::resolve_standalone_client_credentials(
                    &Context::background(),
                    &reqwest::Client::new(),
                    Some(&oauth_config),
                    &auth_meta,
                    "http://127.0.0.1/callback",
                    Some(&["challenge-scope".to_string()]),
                    &["prm-scope".to_string()],
                )
                .await
                .unwrap();
            assert_eq!(client_id, "explicit-client");
            assert!(client_secret.is_empty());
            assert_eq!(
                scopes,
                None,
                "no configured scopes must not be backfilled from challenge/PRM when credentials are explicit"
            );
        }

        // No explicit client ID and no registration endpoint hard-errors without prompting.
        {
            let auth_meta = AuthorizationServerMetadata::default();
            let err = super::resolve_standalone_client_credentials(
                &Context::background(),
                &reqwest::Client::new(),
                None,
                &auth_meta,
                "http://127.0.0.1/callback",
                None,
                &[],
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string()
                    .contains("does not support dynamic client registration"),
                "got {err:?}"
            );
        }

        // DCR failure hard-errors without prompting.
        {
            let origin = spawn_router_with_origin(|_origin| {
                axum::Router::new().route(
                    "/register",
                    axum::routing::post(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
                )
            })
            .await;
            let auth_meta = AuthorizationServerMetadata {
                registration_endpoint: format!("{origin}/register"),
                ..Default::default()
            };

            let err = super::resolve_standalone_client_credentials(
                &Context::background(),
                &reqwest::Client::new(),
                None,
                &auth_meta,
                "http://127.0.0.1/callback",
                None,
                &[],
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string()
                    .contains("dynamic client registration failed"),
                "got {err:?}"
            );
        }

        // Successful DCR uses configured over challenge over PRM scopes and reuses them.
        {
            let got_scope = Arc::new(std::sync::Mutex::new(String::new()));
            let g = got_scope.clone();
            let origin = spawn_router_with_origin(move |_origin| {
                axum::Router::new().route(
                    "/register",
                    axum::routing::post(move |body: String| {
                        let g = g.clone();
                        async move {
                            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                            *g.lock().unwrap() =
                                parsed.get("scope").and_then(|v| v.as_str()).unwrap_or_default().to_string();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                r#"{"client_id":"registered-id","client_secret":"registered-secret"}"#.to_string(),
                            )
                        }
                    }),
                )
            })
            .await;

            let auth_meta = AuthorizationServerMetadata {
                registration_endpoint: format!("{origin}/register"),
                ..Default::default()
            };
            let oauth_config = RemoteOAuthConfig {
                scopes: vec!["configured-scope".to_string()],
                ..Default::default()
            };

            let (client_id, client_secret, scopes, _auth_method) =
                super::resolve_standalone_client_credentials(
                    &Context::background(),
                    &reqwest::Client::new(),
                    Some(&oauth_config),
                    &auth_meta,
                    "http://127.0.0.1/callback",
                    Some(&["challenge-scope".to_string()]),
                    &["prm-scope".to_string()],
                )
                .await
                .unwrap();
            assert_eq!(client_id, "registered-id");
            assert_eq!(client_secret, "registered-secret");
            assert_eq!(scopes, Some(vec!["configured-scope".to_string()]));
            assert_eq!(
                *got_scope.lock().unwrap(),
                "configured-scope",
                "the DCR request must carry the exact selected scope"
            );
        }

        // Successful DCR falls back to challenge then PRM scopes when unconfigured.
        {
            let origin = spawn_router_with_origin(|_origin| {
                axum::Router::new().route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"client_id":"registered-id"}"#.to_string(),
                        )
                    }),
                )
            })
            .await;
            let auth_meta = AuthorizationServerMetadata {
                registration_endpoint: format!("{origin}/register"),
                ..Default::default()
            };

            let (_client_id, _client_secret, scopes, _auth_method) =
                super::resolve_standalone_client_credentials(
                    &Context::background(),
                    &reqwest::Client::new(),
                    None,
                    &auth_meta,
                    "http://127.0.0.1/callback",
                    None,
                    &["prm-scope".to_string()],
                )
                .await
                .unwrap();
            assert_eq!(
                scopes,
                Some(vec!["prm-scope".to_string()]),
                "PRM scopes_supported must be used when no configured or challenge scope is available"
            );
        }
    }

    /// Go `TestCallbackConfigAccessors` (oauth_login_test.go:306).
    #[test]
    fn callback_config_accessors() {
        assert_eq!(callback_port_from(None), 0);
        assert!(callback_redirect_url_from(None).is_empty());

        let zero = RemoteOAuthConfig::default();
        assert_eq!(callback_port_from(Some(&zero)), 0);
        assert!(callback_redirect_url_from(Some(&zero)).is_empty());

        let configured = RemoteOAuthConfig {
            callback_port: 8765,
            callback_redirect_url: "https://proxy.example.test/cb".to_string(),
            ..Default::default()
        };
        assert_eq!(callback_port_from(Some(&configured)), 8765);
        assert_eq!(
            callback_redirect_url_from(Some(&configured)),
            "https://proxy.example.test/cb"
        );
    }

    /// Go `TestReserveCallbackListener` (oauth_login_test.go:339).
    #[tokio::test]
    async fn reserve_callback_listener() {
        let _lock = crate::test_lock::lock().await;
        let reserved = ReservedListener::reserve().await;
        let port = reserved.port;

        // The port must stay reserved: a rebind fails while the flow owns it.
        let err = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap_err();
        let _ = err;

        // The factory must reject an unexpected port.
        let err = reserved.request_code()(
            Context::background(),
            0,
            Arc::new(|_ctx, _address| Box::pin(async { unreachable!("prepare must not run") })),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("callback port = 0"), "got {err:?}");

        // A prepare error propagates verbatim.
        let err = reserved.request_code()(
            Context::background(),
            port,
            Arc::new(move |_ctx, address| {
                let addr_port = address.port();
                Box::pin(async move {
                    assert_eq!(addr_port, port);
                    Err(anyhow!("preparation stopped"))
                })
            }),
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("preparation stopped"),
            "got {err:?}"
        );
    }

    // ---- Go oauth_login_test.go: PerformOAuthLogin end-to-end ----

    /// Go `TestPerformOAuthLogin_DefaultCallback_UsesLoopbackRedirect_EndToEnd`
    /// (oauth_login_test.go:373): with no OAuth config at all, the redirect
    /// URI used for /authorize and the token exchange must be the local
    /// callback server's own loopback address, unchanged.
    #[tokio::test]
    async fn perform_oauth_login_default_callback_uses_loopback_redirect_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let token_redirect_uri = Arc::new(std::sync::Mutex::new(String::new()));
        let tr = token_redirect_uri.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let tr = tr.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"client_id":"registered-id"}"#.to_string(),
                        )
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(move |body: String| {
                        let tr = tr.clone();
                        async move {
                            let form = url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect::<std::collections::BTreeMap<_, _>>();
                            *tr.lock().unwrap() =
                                form.get("redirect_uri").cloned().unwrap_or_default();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                TOKEN_BODY.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}/mcp"), None);

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-default-callback").await;

        login_result.recv().await.unwrap().unwrap();

        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        let authorize_redirect_uri = query_param(&parsed_auth_url, "redirect_uri");
        assert!(
            authorize_redirect_uri.starts_with("http://127.0.0.1:")
                && authorize_redirect_uri.ends_with("/callback"),
            "with no OAuth config, the redirect URI must be the local loopback callback server's own address, got {authorize_redirect_uri}"
        );
        assert_eq!(
            authorize_redirect_uri,
            *token_redirect_uri.lock().unwrap(),
            "the token exchange must reuse the exact same redirect_uri as /authorize"
        );
    }

    /// Go `TestPerformOAuthLogin_CallbackPort_UsesConfiguredPort_EndToEnd`
    /// (oauth_login_test.go:443).
    #[tokio::test]
    async fn perform_oauth_login_callback_port_uses_configured_port_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;
        let reserved = ReservedListener::reserve().await;
        let port = reserved.port;

        let token_redirect_uri = Arc::new(std::sync::Mutex::new(String::new()));
        let tr = token_redirect_uri.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let tr = tr.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"client_id":"registered-id"}"#.to_string(),
                        )
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(move |body: String| {
                        let tr = tr.clone();
                        async move {
                            let form = url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect::<std::collections::BTreeMap<_, _>>();
                            *tr.lock().unwrap() =
                                form.get("redirect_uri").cloned().unwrap_or_default();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                TOKEN_BODY.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(
            format!("{origin}/mcp"),
            Some(RemoteOAuthConfig {
                callback_port: port as i64,
                ..Default::default()
            }),
        );

        let mut login_result = spawn_login(remote.clone(), reserved.request_code());

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-configured-port").await;

        login_result.recv().await.unwrap().unwrap();

        let want_redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        assert_eq!(
            query_param(&parsed_auth_url, "redirect_uri"),
            want_redirect_uri,
            "the /authorize redirect_uri must carry the configured CallbackPort"
        );
        assert_eq!(
            *token_redirect_uri.lock().unwrap(),
            want_redirect_uri,
            "the token exchange must reuse the exact same configured-port redirect_uri as /authorize"
        );
    }

    /// Go `TestPerformOAuthLogin_CallbackPortAlreadyInUse_HardErrors`
    /// (oauth_login_test.go:515).
    #[tokio::test]
    async fn perform_oauth_login_callback_port_already_in_use_hard_errors() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        // Hold a loopback port so the configured CallbackPort cannot bind.
        let held = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = held.local_addr().unwrap().port();

        let origin = spawn_router_with_origin(|origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(
            format!("{origin}/mcp"),
            Some(RemoteOAuthConfig {
                callback_port: port as i64,
                ..Default::default()
            }),
        );

        let err = perform_oauth_login(&Context::background(), remote.clone())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("failed to start callback server"),
            "got {err:?}"
        );

        assert!(
            fixture.authorize_urls.try_recv().is_err(),
            "no browser must be opened when the configured callback port cannot be bound"
        );
        assert!(
            fixture.store.get_token(&remote.url).is_err(),
            "no token must be stored when the configured callback port cannot be bound"
        );
    }

    /// Go `TestPerformOAuthLogin_CallbackRedirectURL_SubstitutedPlaceholderReachesEverySurface_EndToEnd`
    /// (oauth_login_test.go:576).
    #[tokio::test]
    async fn perform_oauth_login_callback_redirect_url_substituted_placeholder_reaches_every_surface_end_to_end(
    ) {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let register_redirect_uris = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let rr = register_redirect_uris.clone();
        let token_redirect_uri = Arc::new(std::sync::Mutex::new(String::new()));
        let tr = token_redirect_uri.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let rr = rr.clone();
            let tr = tr.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(move |body: String| {
                        let rr = rr.clone();
                        async move {
                            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                            *rr.lock().unwrap() = parsed
                                .get("redirect_uris")
                                .and_then(|v| v.as_array())
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|v| v.as_str().map(str::to_string))
                                        .collect()
                                })
                                .unwrap_or_default();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                r#"{"client_id":"registered-id"}"#.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(move |body: String| {
                        let tr = tr.clone();
                        async move {
                            let form = url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect::<std::collections::BTreeMap<_, _>>();
                            *tr.lock().unwrap() =
                                form.get("redirect_uri").cloned().unwrap_or_default();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                TOKEN_BODY.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(
            format!("{origin}/mcp"),
            Some(RemoteOAuthConfig {
                callback_redirect_url: "http://127.0.0.1:${callbackPort}/callback?viaProxy=1"
                    .to_string(),
                ..Default::default()
            }),
        );

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-redirect-override").await;

        login_result.recv().await.unwrap().unwrap();

        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        let authorize_redirect_uri = query_param(&parsed_auth_url, "redirect_uri");
        assert!(
            authorize_redirect_uri.starts_with("http://127.0.0.1:")
                && authorize_redirect_uri.ends_with("/callback?viaProxy=1"),
            "the /authorize redirect_uri must be the override with ${{callbackPort}} substituted, not the default loopback address, got {authorize_redirect_uri}"
        );
        let register_redirect_uris = register_redirect_uris.lock().unwrap().clone();
        assert_eq!(register_redirect_uris.len(), 1);
        assert_eq!(
            register_redirect_uris[0], authorize_redirect_uri,
            "the DCR request's redirect_uris must carry the exact same resolved redirect URI as /authorize"
        );
        assert_eq!(
            *token_redirect_uri.lock().unwrap(),
            authorize_redirect_uri,
            "the token exchange must reuse the exact same resolved redirect URI as /authorize"
        );
    }

    /// Go `TestPerformOAuthLogin_CallbackPortWithExplicitClient_EndToEnd`
    /// (oauth_login_test.go:659).
    #[tokio::test]
    async fn perform_oauth_login_callback_port_with_explicit_client_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;
        let reserved = ReservedListener::reserve().await;
        let port = reserved.port;

        let register_calls = Arc::new(AtomicUsize::new(0));
        let rc = register_calls.clone();
        let token_redirect_uri = Arc::new(std::sync::Mutex::new(String::new()));
        let tr = token_redirect_uri.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let rc = rc.clone();
            let tr = tr.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(move || {
                        let rc = rc.clone();
                        async move {
                            rc.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR
                        }
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(move |body: String| {
                        let tr = tr.clone();
                        async move {
                            let form = url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect::<std::collections::BTreeMap<_, _>>();
                            *tr.lock().unwrap() =
                                form.get("redirect_uri").cloned().unwrap_or_default();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                TOKEN_BODY.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(
            format!("{origin}/mcp"),
            Some(RemoteOAuthConfig {
                client_id: "explicit-client".to_string(),
                client_secret: "explicit-secret".to_string(),
                callback_port: port as i64,
                ..Default::default()
            }),
        );

        let mut login_result = spawn_login(remote.clone(), reserved.request_code());

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-explicit-client-port").await;

        login_result.recv().await.unwrap().unwrap();

        assert_eq!(
            register_calls.load(Ordering::SeqCst),
            0,
            "explicit client credentials must never trigger DCR"
        );

        let want_redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        assert_eq!(
            query_param(&parsed_auth_url, "redirect_uri"),
            want_redirect_uri
        );
        assert_eq!(*token_redirect_uri.lock().unwrap(), want_redirect_uri);
    }

    /// Go `TestPerformOAuthLogin_ChallengeResourceMetadataAuthoritative_EndToEnd`
    /// (oauth_login_test.go:738).
    #[tokio::test]
    async fn perform_oauth_login_challenge_resource_metadata_authoritative_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        const MCP_PATH: &str = "/v1/mcp/authv2";
        const MCP_QUERY: &str = "tenant=42";

        let probe_request_uri = Arc::new(std::sync::Mutex::new(String::new()));
        let pr = probe_request_uri.clone();
        let path_insertion_calls = Arc::new(AtomicUsize::new(0));
        let pic = path_insertion_calls.clone();
        let origin_root_calls = Arc::new(AtomicUsize::new(0));
        let orc = origin_root_calls.clone();
        let register_calls = Arc::new(AtomicUsize::new(0));
        let rgc = register_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let pr = pr.clone();
            let pic = pic.clone();
            let orc = orc.clone();
            let rgc = rgc.clone();
            let prm = serde_json::json!({
                "resource": format!("{origin}{MCP_PATH}"),
                "authorization_servers": [origin],
                "scopes_supported": ["prm-scope"],
            });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            axum::Router::new()
                .route(
                    MCP_PATH,
                    axum::routing::get(move |uri: axum::http::Uri| {
                        let pr = pr.clone();
                        let uri = uri.clone();
                        async move {
                            *pr.lock().unwrap() = format!("{}?{}", uri.path(), uri.query().unwrap_or_default());
                            (
                                [
                                    (
                                        axum::http::header::WWW_AUTHENTICATE,
                                        format!(r#"Bearer resource_metadata="{origin}/custom-prm""#),
                                    ),
                                ],
                                axum::http::StatusCode::UNAUTHORIZED,
                            )
                        }
                    }),
                )
                .route(
                    "/custom-prm",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    &format!("/.well-known/oauth-protected-resource{MCP_PATH}"),
                    axum::routing::get(move || {
                        let pic = pic.clone();
                        async move {
                            pic.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let orc = orc.clone();
                        async move {
                            orc.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(move || {
                        let rgc = rgc.clone();
                        async move {
                            rgc.fetch_add(1, Ordering::SeqCst);
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                r#"{"client_id":"registered-id","client_secret":"registered-secret"}"#.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            TOKEN_BODY.to_string(),
                        )
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}{MCP_PATH}?{MCP_QUERY}"), None);

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-challenge-exact-prm").await;

        login_result.recv().await.unwrap().unwrap();

        assert_eq!(
            *probe_request_uri.lock().unwrap(),
            format!("{MCP_PATH}?{MCP_QUERY}"),
            "the probe must hit Remote.URL verbatim, including its query string"
        );
        assert_eq!(
            path_insertion_calls.load(Ordering::SeqCst),
            0,
            "the exact challenged resource_metadata URL must not fall back to path-insertion"
        );
        assert_eq!(
            origin_root_calls.load(Ordering::SeqCst),
            0,
            "the exact challenged resource_metadata URL must not fall back to origin-root"
        );
        assert_eq!(register_calls.load(Ordering::SeqCst), 1);

        let tok = fixture.store.get_token(&remote.url).unwrap_or_else(|e| {
            panic!(
                "the stored token must be retrievable by Remote.URL verbatim, byte-for-byte: {e}"
            )
        });
        assert_eq!(tok.access_token, "exchanged-at");
        assert_eq!(
            tok.requested_scopes,
            vec!["prm-scope".to_string()],
            "no configured/challenge scope: PRM scopes_supported must be selected and carried to the token"
        );
    }

    /// Go `TestPerformOAuthLogin_PathInsertionThenOriginRootFallback_EndToEnd`
    /// (oauth_login_test.go:821).
    #[tokio::test]
    async fn perform_oauth_login_path_insertion_then_origin_root_fallback_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        const MCP_PATH: &str = "/v1/mcp/authv2";

        let order = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let ord = order.clone();
        let ord_b = ord.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let ord = ord.clone();
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            axum::Router::new()
                .route(
                    MCP_PATH,
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    &format!("/.well-known/oauth-protected-resource{MCP_PATH}"),
                    axum::routing::get(move || {
                        let ord = ord.clone();
                        async move {
                            ord.lock().unwrap().push("path-insertion".to_string());
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let ord = ord_b.clone();
                        let prm = prm.clone();
                        async move {
                            ord.lock().unwrap().push("origin-root".to_string());
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"client_id":"registered-id"}"#.to_string(),
                        )
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            TOKEN_BODY.to_string(),
                        )
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}{MCP_PATH}"), None);

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-path-insertion-fallback").await;

        login_result.recv().await.unwrap().unwrap();

        assert_eq!(
            *order.lock().unwrap(),
            vec!["path-insertion".to_string(), "origin-root".to_string()],
            "path-insertion must be tried before the origin-root fallback, and only after a 404"
        );

        assert!(fixture.store.get_token(&remote.url).is_ok());
    }

    /// Go `TestPerformOAuthLogin_ProtectedResourceMetadataHardError_StopsFlow`
    /// (oauth_login_test.go:897).
    #[tokio::test]
    async fn perform_oauth_login_protected_resource_metadata_hard_error_stops_flow() {
        let cases: Vec<&str> = vec![
            r#"Bearer resource_metadata="__PRM__""#,
            r#"Bearer error="insufficient_scope""#,
        ];

        for www_auth_template in cases {
            let _lock = crate::test_lock::lock().await;
            let mut fixture = login_fixture().await;

            const MCP_PATH: &str = "/v1/mcp/authv2";
            let auth_server_calls = Arc::new(AtomicUsize::new(0));
            let asc = auth_server_calls.clone();
            let origin_root_calls = Arc::new(AtomicUsize::new(0));
            let orc = origin_root_calls.clone();
            let origin = spawn_router_with_origin(move |origin| {
                let asc = asc.clone();
                let orc = orc.clone();
                let www_auth = www_auth_template.replace("__PRM__", &format!("{origin}/prm-error"));
                axum::Router::new()
                    .route(
                        MCP_PATH,
                        axum::routing::get(move || {
                            let www_auth = www_auth.clone();
                            async move {
                                (
                                    [(axum::http::header::WWW_AUTHENTICATE, www_auth)],
                                    axum::http::StatusCode::UNAUTHORIZED,
                                )
                            }
                        }),
                    )
                    // The exact-challenge branch's PRM candidate is /prm-error;
                    // the no-challenge branch's primary candidate is the
                    // path-insertion URL. Both are wired to the same
                    // hard-error handler; only the one the active sub-test's
                    // discovery branch actually reaches gets hit.
                    .route(
                        "/prm-error",
                        axum::routing::get(|| async {
                            (
                                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                "boom".to_string(),
                            )
                        }),
                    )
                    .route(
                        &format!("/.well-known/oauth-protected-resource{MCP_PATH}"),
                        axum::routing::get(|| async {
                            (
                                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                "boom".to_string(),
                            )
                        }),
                    )
                    .route(
                        "/.well-known/oauth-protected-resource",
                        axum::routing::get(move || {
                            let orc = orc.clone();
                            async move {
                                orc.fetch_add(1, Ordering::SeqCst);
                                axum::http::StatusCode::NOT_FOUND
                            }
                        }),
                    )
                    .route(
                        "/.well-known/oauth-authorization-server",
                        axum::routing::get(move || {
                            let asc = asc.clone();
                            async move {
                                asc.fetch_add(1, Ordering::SeqCst);
                                axum::http::StatusCode::NOT_FOUND
                            }
                        }),
                    )
            })
            .await;

            let remote = test_remote(format!("{origin}{MCP_PATH}"), None);
            let err = perform_oauth_login(&Context::background(), remote.clone())
                .await
                .unwrap_err();
            assert!(
                err.to_string()
                    .contains("failed to fetch protected resource metadata"),
                "got {err:?}"
            );

            assert_eq!(
                auth_server_calls.load(Ordering::SeqCst),
                0,
                "a hard PRM error must stop before authorization-server discovery"
            );
            assert_eq!(
                origin_root_calls.load(Ordering::SeqCst),
                0,
                "a hard error on an earlier candidate must not try a later one"
            );
            assert!(
                fixture.authorize_urls.try_recv().is_err(),
                "no browser must be opened after a hard PRM error"
            );
            assert!(
                fixture.store.get_token(&remote.url).is_err(),
                "no token must be stored after a hard PRM error"
            );
        }
    }

    /// Go `TestPerformOAuthLogin_ExplicitClientCredentials_NoDCR`
    /// (oauth_login_test.go:964).
    #[tokio::test]
    async fn perform_oauth_login_explicit_client_credentials_no_dcr() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let register_calls = Arc::new(AtomicUsize::new(0));
        let rc = register_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let rc = rc.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(move || {
                        let rc = rc.clone();
                        async move {
                            rc.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR
                        }
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            TOKEN_BODY.to_string(),
                        )
                    }),
                )
        })
        .await;

        let remote = test_remote(
            format!("{origin}/mcp"),
            Some(RemoteOAuthConfig {
                client_id: "pre-registered-client".to_string(),
                client_secret: "pre-registered-secret".to_string(),
                ..Default::default()
            }),
        );

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        let got_authorize_scope = query_param(&parsed_auth_url, "scope");
        assert_eq!(
            query_param(&parsed_auth_url, "client_id"),
            "pre-registered-client"
        );

        deliver_fake_callback(&auth_url, "code-explicit-client-credentials").await;
        login_result.recv().await.unwrap().unwrap();

        assert_eq!(
            register_calls.load(Ordering::SeqCst),
            0,
            "explicit credentials must never trigger DCR"
        );
        assert!(
            got_authorize_scope.is_empty(),
            "no configured scopes: the scope parameter must be omitted, not backfilled from discovery"
        );

        let tok = fixture.store.get_token(&remote.url).unwrap();
        assert_eq!(tok.client_id, "pre-registered-client");
        assert!(
            tok.requested_scopes.is_empty(),
            "Go asserts nil RequestedScopes; Rust's Vec is empty"
        );
    }

    /// Go `TestPerformOAuthLogin_NoDCR_NoExplicitCredentials_HardErrorsWithoutPrompting`
    /// (oauth_login_test.go:1040).
    #[tokio::test]
    async fn perform_oauth_login_no_dcr_no_explicit_credentials_hard_errors_without_prompting() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let origin = spawn_router_with_origin(|origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            // No registration_endpoint: DCR is unsupported.
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
            });
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}/mcp"), None);
        let err = perform_oauth_login(&Context::background(), remote.clone())
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("does not support dynamic client registration"),
            "got {err:?}"
        );

        assert!(
            fixture.authorize_urls.try_recv().is_err(),
            "no browser must be opened when DCR is unavailable and no explicit credentials are configured"
        );
        assert!(
            fixture.store.get_token(&remote.url).is_err(),
            "no token must be stored when DCR is unavailable and no explicit credentials are configured"
        );
    }

    /// Go `TestPerformOAuthLogin_DCRFails_HardErrorsWithoutPrompting`
    /// (oauth_login_test.go:1088).
    #[tokio::test]
    async fn perform_oauth_login_dcr_fails_hard_errors_without_prompting() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let origin = spawn_router_with_origin(|origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::WWW_AUTHENTICATE,
                                r#"Bearer error="insufficient_scope""#,
                            )],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            "registration unavailable".to_string(),
                        )
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}/mcp"), None);
        let err = perform_oauth_login(&Context::background(), remote.clone())
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("dynamic client registration failed"),
            "got {err:?}"
        );

        assert!(
            fixture.authorize_urls.try_recv().is_err(),
            "no browser must be opened after a DCR failure"
        );
        assert!(
            fixture.store.get_token(&remote.url).is_err(),
            "no token must be stored after a DCR failure"
        );
    }

    /// Go `TestPerformOAuthLogin_ChallengedResourceMetadata404_HardStopsFlow`
    /// (oauth_login_test.go:1145).
    #[tokio::test]
    async fn perform_oauth_login_challenged_resource_metadata_404_hard_stops_flow() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        const MCP_PATH: &str = "/v1/mcp/authv2";
        let path_insertion_calls = Arc::new(AtomicUsize::new(0));
        let pic = path_insertion_calls.clone();
        let origin_root_calls = Arc::new(AtomicUsize::new(0));
        let orc = origin_root_calls.clone();
        let auth_server_calls = Arc::new(AtomicUsize::new(0));
        let asc = auth_server_calls.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let pic = pic.clone();
            let orc = orc.clone();
            let asc = asc.clone();
            axum::Router::new()
                .route(
                    MCP_PATH,
                    axum::routing::get(move || {
                        let origin = origin.clone();
                        async move {
                            (
                                [(
                                    axum::http::header::WWW_AUTHENTICATE,
                                    format!(r#"Bearer resource_metadata="{origin}/custom-prm""#),
                                )],
                                axum::http::StatusCode::UNAUTHORIZED,
                            )
                        }
                    }),
                )
                .route(
                    "/custom-prm",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    &format!("/.well-known/oauth-protected-resource{MCP_PATH}"),
                    axum::routing::get(move || {
                        let pic = pic.clone();
                        async move {
                            pic.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let orc = orc.clone();
                        async move {
                            orc.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let asc = asc.clone();
                        async move {
                            asc.fetch_add(1, Ordering::SeqCst);
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}{MCP_PATH}?secret=shhh"), None);
        let err = perform_oauth_login(&Context::background(), remote.clone())
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string().matches("failed to fetch protected resource metadata").count(),
            1,
            "the underlying helper message must appear exactly once, not doubled by the CLI wrap: {err:?}"
        );
        assert!(
            !err.to_string().contains("secret=shhh"),
            "the error must never leak the query string"
        );

        assert_eq!(
            path_insertion_calls.load(Ordering::SeqCst),
            0,
            "a 404 on the exact challenged URL must not fall back to path-insertion"
        );
        assert_eq!(
            origin_root_calls.load(Ordering::SeqCst),
            0,
            "a 404 on the exact challenged URL must not fall back to origin-root"
        );
        assert_eq!(
            auth_server_calls.load(Ordering::SeqCst),
            0,
            "a hard PRM error must stop before authorization-server discovery"
        );

        assert!(
            fixture.authorize_urls.try_recv().is_err(),
            "no browser must be opened after a challenged-404 hard stop"
        );
        assert!(
            fixture.store.get_token(&remote.url).is_err(),
            "no token must be stored after a challenged-404 hard stop"
        );
    }

    /// Go `TestPerformOAuthLogin_ResourceOnlyChallenge_FallsBackToPathInsertion_EndToEnd`
    /// (oauth_login_test.go:1201).
    #[tokio::test]
    async fn perform_oauth_login_resource_only_challenge_falls_back_to_path_insertion_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        const MCP_PATH: &str = "/v1/mcp/authv2";
        let mcp_endpoint_hits_after_probe = Arc::new(AtomicUsize::new(0));
        let mh = mcp_endpoint_hits_after_probe.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({ "authorization_servers": [origin] });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let mh = mh.clone();
            axum::Router::new()
                .route(
                    MCP_PATH,
                    axum::routing::get(move || {
                        let mh = mh.clone();
                        let origin = origin.clone();
                        async move {
                            mh.fetch_add(1, Ordering::SeqCst);
                            (
                                [(
                                    axum::http::header::WWW_AUTHENTICATE,
                                    format!(r#"Bearer resource="{origin}{MCP_PATH}""#),
                                )],
                                axum::http::StatusCode::UNAUTHORIZED,
                            )
                        }
                    }),
                )
                .route(
                    &format!("/.well-known/oauth-protected-resource{MCP_PATH}"),
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"client_id":"registered-id"}"#.to_string(),
                        )
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            TOKEN_BODY.to_string(),
                        )
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}{MCP_PATH}"), None);

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-resource-only-challenge").await;

        login_result.recv().await.unwrap().unwrap();
        assert_eq!(
            mcp_endpoint_hits_after_probe.load(Ordering::SeqCst),
            1,
            "the MCP endpoint must be fetched exactly once (the probe itself), never again as protected-resource metadata"
        );

        assert!(fixture.store.get_token(&remote.url).is_ok());
    }

    /// Go `TestPerformOAuthLogin_DCRSuccess_EndToEndScopeEquality`
    /// (oauth_login_test.go:1268).
    #[tokio::test]
    async fn perform_oauth_login_dcr_success_end_to_end_scope_equality() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let register_scope = Arc::new(std::sync::Mutex::new(String::new()));
        let have_register_scope = Arc::new(AtomicBool::new(false));
        let rs = register_scope.clone();
        let hrs = have_register_scope.clone();
        let register_method = Arc::new(std::sync::Mutex::new(String::new()));
        let rm = register_method.clone();
        let token_auth = Arc::new(std::sync::Mutex::new(String::new()));
        let ta = token_auth.clone();
        let token_form = Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()));
        let tf = token_form.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({
                "authorization_servers": [origin],
                "scopes_supported": ["prm-scope"],
            });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let rs = rs.clone();
            let hrs = hrs.clone();
            let rm = rm.clone();
            let ta = ta.clone();
            let tf = tf.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    // No challenge scope: the config's scope must still win over PRM.
                    axum::routing::get(|| async {
                        (
                            [(axum::http::header::WWW_AUTHENTICATE, r#"Bearer error="insufficient_scope""#)],
                            axum::http::StatusCode::UNAUTHORIZED,
                        )
                    }),
                )
                .route(
                    "/.well-known/oauth-protected-resource/mcp",
                    axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route(
                    "/.well-known/oauth-protected-resource",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(move |body: String| {
                        let rs = rs.clone();
                        let hrs = hrs.clone();
                        let rm = rm.clone();
                        async move {
                            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                            *rs.lock().unwrap() = parsed
                                .get("scope")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            hrs.store(true, Ordering::SeqCst);
                            *rm.lock().unwrap() = parsed
                                .get("token_endpoint_auth_method")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                r#"{"client_id":"registered-client-id","client_secret":"registered-secret"}"#.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                        let ta = ta.clone();
                        let tf = tf.clone();
                        async move {
                            *ta.lock().unwrap() = headers
                                .get(axum::http::header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_string();
                            *tf.lock().unwrap() = url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect();
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                TOKEN_BODY.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(
            format!("{origin}/mcp"),
            Some(RemoteOAuthConfig {
                scopes: vec!["configured-scope".to_string()],
                ..Default::default()
            }),
        );

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-dcr-scope-equality").await;

        login_result.recv().await.unwrap().unwrap();

        assert!(
            have_register_scope.load(Ordering::SeqCst),
            "DCR request must carry a scope field"
        );
        assert_eq!(
            *register_scope.lock().unwrap(),
            "configured-scope",
            "DCR registration request must carry the selected scope"
        );

        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        assert_eq!(
            query_param(&parsed_auth_url, "scope"),
            "configured-scope",
            "the /authorize URL must carry the exact same scope sent to DCR"
        );

        let tok = fixture.store.get_token(&remote.url).unwrap();
        assert_eq!(
            tok.requested_scopes,
            vec!["configured-scope".to_string()],
            "the stored token's RequestedScopes must match the scope sent to DCR and /authorize"
        );
        assert_eq!(*register_method.lock().unwrap(), "client_secret_basic");
        assert_eq!(tok.token_endpoint_auth_method, "client_secret_basic");
        use base64::Engine as _;
        let want_basic = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD
                .encode("registered-client-id:registered-secret")
        );
        assert_eq!(*token_auth.lock().unwrap(), want_basic);
        let form = token_form.lock().unwrap().clone();
        assert!(form
            .get("client_secret")
            .map(|s| s.is_empty())
            .unwrap_or(true));
        assert!(form.get("client_id").map(|s| s.is_empty()).unwrap_or(true));
    }

    /// Go `TestPerformOAuthLogin_ChallengeScopePrecedenceOverDistinctPRMScopes_EndToEnd`
    /// (oauth_login_test.go:1369).
    #[tokio::test]
    async fn perform_oauth_login_challenge_scope_precedence_over_distinct_prm_scopes_end_to_end() {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        let register_scope = Arc::new(std::sync::Mutex::new(String::new()));
        let have_register_scope = Arc::new(AtomicBool::new(false));
        let rs = register_scope.clone();
        let hrs = have_register_scope.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({
                "authorization_servers": [origin],
                "scopes_supported": ["prm-only-scope"],
            });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let rs = rs.clone();
            let hrs = hrs.clone();
            axum::Router::new()
                .route(
                    "/mcp",
                    axum::routing::get(move || {
                        let origin = origin.clone();
                        async move {
                            (
                                [
                                    (
                                        axum::http::header::WWW_AUTHENTICATE,
                                        format!(r#"Bearer scope="challenge-scope" resource_metadata="{origin}/custom-prm""#),
                                    ),
                                ],
                                axum::http::StatusCode::UNAUTHORIZED,
                            )
                        }
                    }),
                )
                .route(
                    "/custom-prm",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(move |body: String| {
                        let rs = rs.clone();
                        let hrs = hrs.clone();
                        async move {
                            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                            *rs.lock().unwrap() = parsed
                                .get("scope")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            hrs.store(true, Ordering::SeqCst);
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                r#"{"client_id":"registered-client-id","client_secret":"registered-secret"}"#.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            TOKEN_BODY.to_string(),
                        )
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}/mcp"), None);

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-challenge-over-prm").await;

        login_result.recv().await.unwrap().unwrap();

        assert!(
            have_register_scope.load(Ordering::SeqCst),
            "DCR request must carry a scope field"
        );
        assert_eq!(
            *register_scope.lock().unwrap(),
            "challenge-scope",
            "the challenge scope, not the distinct PRM scope, must reach DCR"
        );

        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        assert_eq!(
            query_param(&parsed_auth_url, "scope"),
            "challenge-scope",
            "the /authorize URL must carry the challenge scope, not the distinct PRM scope"
        );

        let tok = fixture.store.get_token(&remote.url).unwrap();
        assert_eq!(
            tok.requested_scopes,
            vec!["challenge-scope".to_string()],
            "the stored token's RequestedScopes must be the challenge scope, with no PRM-only scope leaking in"
        );
    }

    /// Go `TestPerformOAuthLogin_PRMResourceDiffersFromRemoteURL_ResourceIsRemoteURLVerbatim`
    /// (oauth_login_test.go:1453): the regression pin for R2 — the
    /// PRM-reported resource must not leak into any surface; Remote.URL
    /// (byte for byte, query included) is what reaches /authorize, the
    /// token exchange and the token-store key.
    #[tokio::test]
    async fn perform_oauth_login_prm_resource_differs_from_remote_url_resource_is_remote_url_verbatim(
    ) {
        let _lock = crate::test_lock::lock().await;
        let mut fixture = login_fixture().await;

        const MCP_PATH: &str = "/v1/mcp/authv2";
        const MCP_QUERY: &str = "tenant=42";
        const PRM_RESOURCE: &str = "https://prm-reports-a-different-resource.example.test/mcp";

        let token_resource = Arc::new(std::sync::Mutex::new(String::new()));
        let have_token_resource = Arc::new(AtomicBool::new(false));
        let trsc = token_resource.clone();
        let htr = have_token_resource.clone();
        let origin = spawn_router_with_origin(move |origin| {
            let prm = serde_json::json!({
                "resource": PRM_RESOURCE,
                "authorization_servers": [origin],
                "scopes_supported": ["prm-scope"],
            });
            let as_meta = serde_json::json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            });
            let trsc = trsc.clone();
            let htr = htr.clone();
            axum::Router::new()
                .route(
                    MCP_PATH,
                    axum::routing::get(move || {
                        let origin = origin.clone();
                        async move {
                            (
                                [(
                                    axum::http::header::WWW_AUTHENTICATE,
                                    format!(r#"Bearer resource_metadata="{origin}/custom-prm""#),
                                )],
                                axum::http::StatusCode::UNAUTHORIZED,
                            )
                        }
                    }),
                )
                .route(
                    "/custom-prm",
                    axum::routing::get(move || {
                        let prm = prm.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                prm.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/.well-known/oauth-authorization-server",
                    axum::routing::get(move || {
                        let as_meta = as_meta.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                as_meta.to_string(),
                            )
                        }
                    }),
                )
                .route(
                    "/register",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"client_id":"registered-client-id"}"#.to_string(),
                        )
                    }),
                )
                .route(
                    "/token",
                    axum::routing::post(move |body: String| {
                        let trsc = trsc.clone();
                        let htr = htr.clone();
                        async move {
                            let form = url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect::<std::collections::BTreeMap<_, _>>();
                            *trsc.lock().unwrap() =
                                form.get("resource").cloned().unwrap_or_default();
                            htr.store(true, Ordering::SeqCst);
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                TOKEN_BODY.to_string(),
                            )
                        }
                    }),
                )
        })
        .await;

        let remote = test_remote(format!("{origin}{MCP_PATH}?{MCP_QUERY}"), None);

        let mut login_result = spawn_login(remote.clone(), |ctx, port, prepare| {
            Box::pin(async move { request_authorization_code(ctx, port, prepare).await })
        });

        let auth_url =
            require_captured_authorize_url(&mut fixture.authorize_urls, Some(&mut login_result))
                .await;
        deliver_fake_callback(&auth_url, "code-prm-resource-differs").await;

        login_result.recv().await.unwrap().unwrap();

        let parsed_auth_url = url::Url::parse(&auth_url).unwrap();
        let got_authorize_resource = query_param(&parsed_auth_url, "resource");
        assert_eq!(
            got_authorize_resource, remote.url,
            "the /authorize resource parameter must be Remote.URL verbatim, including its query string"
        );

        assert!(
            have_token_resource.load(Ordering::SeqCst),
            "token exchange request must carry a resource field"
        );
        assert_eq!(
            *token_resource.lock().unwrap(),
            remote.url,
            "the token-exchange resource form value must be Remote.URL verbatim, including its query string"
        );

        let tok = fixture
            .store
            .get_token(&remote.url)
            .unwrap_or_else(|e| panic!("the stored token must be retrievable by Remote.URL verbatim, byte-for-byte, including its query string: {e}"));
        assert_eq!(tok.access_token, "exchanged-at");

        assert!(
            fixture.store.get_token(PRM_RESOURCE).is_err(),
            "the PRM-reported resource must never become a token-store key"
        );

        assert_ne!(
            PRM_RESOURCE, got_authorize_resource,
            "the PRM-reported resource must not leak into the /authorize resource parameter"
        );
        assert_ne!(
            PRM_RESOURCE,
            *token_resource.lock().unwrap(),
            "the PRM-reported resource must not leak into the token-exchange resource form value"
        );
    }
}
