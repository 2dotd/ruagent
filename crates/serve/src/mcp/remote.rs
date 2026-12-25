//! Port of the subset of docker-agent `pkg/runtime/remote/client.go` that
//! `pkg/mcp/attach.go` consumes: the HTTP control-plane client.
//!
//! Go's `remote.NewClient` only parses the base URL — it performs no I/O, and
//! the Go test suite relies on that (`TestAttachServer_BuildsWithValidArgs`
//! builds a client for an address nothing listens on). The Rust port keeps
//! that property: [`new_client`] parses and stores the URL, nothing more.
//!
//! The full Go client covers agents, models, configs and more; attach only
//! needs the four session endpoints below, so they are the whole [`ControlPlane`]
//! seam. [`HttpClient`] is the production implementation (reqwest); tests
//! inject fakes through the same trait.

use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_server::api::{Message, SessionResponse, SessionsResponse, SteerSessionRequest};
use url::Url;

/// The `remote.Client` methods `pkg/mcp/attach.go` calls.
#[async_trait]
pub trait ControlPlane: Send + Sync {
    /// Go `Client.SteerSession`: `POST /api/sessions/{id}/steer`.
    async fn steer_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: Vec<Message>,
    ) -> Result<(), String>;

    /// Go `Client.FollowUpSession`: `POST /api/sessions/{id}/followup`.
    async fn follow_up_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: Vec<Message>,
    ) -> Result<(), String>;

    /// Go `Client.GetSession`: `GET /api/sessions/{id}`.
    async fn get_session(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<SessionResponse, String>;

    /// Go `Client.GetActiveSessions`: `GET /api/sessions?active=true`.
    async fn get_active_sessions(&self, ctx: &Context) -> Result<Vec<SessionsResponse>, String>;
}

/// Go `remote.NewClient`: parse the base URL and build a client. No network
/// I/O happens here.
pub fn new_client(base_url: &str) -> Result<HttpClient, String> {
    let parsed = Url::parse(base_url).map_err(|e| format!("invalid base URL: {e}"))?;
    // Go `timeoutFor("crud")` = 30s; every attach call is a CRUD call.
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("building client: {e}"))?;
    Ok(HttpClient {
        base_url: parsed,
        http,
    })
}

/// Go `remote.Client` (attach subset), speaking the `ruagent-server` control
/// plane over reqwest.
pub struct HttpClient {
    base_url: Url,
    http: reqwest::Client,
}

impl HttpClient {
    /// Go `doRequest` URL construction: `path.Join(base.Path, endpointPath)`
    /// with the endpoint's query kept out of the path.
    fn url_for(&self, endpoint: &str) -> Result<Url, String> {
        let (path, query) = match endpoint.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (endpoint, None),
        };
        let mut url = self.base_url.clone();
        let base = url.path().trim_end_matches('/');
        url.set_path(&format!("{base}{path}"));
        url.set_query(query);
        Ok(url)
    }

    /// Go `doRequestWithTimeout`: send, apply the >=400 error mapping, return
    /// the response body. Cancellation mirrors Go's request-context
    /// cancellation; the 30s CRUD timeout lives on the reqwest client. The
    /// body is read as text (Go reads raw bytes; every control-plane response
    /// is JSON, so the two are equivalent here).
    async fn send<B>(
        &self,
        ctx: &Context,
        method: reqwest::Method,
        endpoint: &str,
        body: Option<B>,
    ) -> Result<String, String>
    where
        B: serde::Serialize,
    {
        let url = self.url_for(endpoint)?;
        let mut req = self.http.request(method, url);
        if let Some(body) = body {
            // Go sets Content-Type only when a body is present.
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .json(&body);
        }
        let req = req
            .build()
            .map_err(|e| format!("creating request: {e}"))?;
        let resp = tokio::select! {
            r = self.http.execute(req) => {
                r.map_err(|e| format!("performing request: {e}"))?
            }
            _ = ctx.cancelled() => {
                return Err("performing request: context canceled".to_string());
            }
        };
        let status = resp.status();
        let resp_body = resp
            .text()
            .await
            .map_err(|e| format!("reading response body: {e}"))?;

        if status.as_u16() >= 400 {
            // Go: try the structured error first, fall back to the raw body.
            if let Ok(err) = serde_json::from_str::<ruagent_server::api::ErrorResponse>(&resp_body)
            {
                if !err.message.is_empty() {
                    return Err(format!("API error ({}): {}", status.as_u16(), err.message));
                }
            }
            return Err(format!("HTTP error {}: {}", status.as_u16(), resp_body));
        }
        Ok(resp_body)
    }

    /// Go `doRequest` with `result != nil`: decode the response body.
    async fn get_json<B, R>(
        &self,
        ctx: &Context,
        method: reqwest::Method,
        endpoint: &str,
        body: Option<B>,
    ) -> Result<R, String>
    where
        B: serde::Serialize,
        R: serde::de::DeserializeOwned,
    {
        let resp_body = self.send(ctx, method, endpoint, body).await?;
        serde_json::from_str(&resp_body).map_err(|e| format!("unmarshaling response: {e}"))
    }
}

#[async_trait]
impl ControlPlane for HttpClient {
    async fn steer_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: Vec<Message>,
    ) -> Result<(), String> {
        // Go passes result=nil: the response body is never decoded.
        let body = SteerSessionRequest { messages };
        self.send(
            ctx,
            reqwest::Method::POST,
            &format!("/api/sessions/{session_id}/steer"),
            Some(body),
        )
        .await?;
        Ok(())
    }

    async fn follow_up_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: Vec<Message>,
    ) -> Result<(), String> {
        let body = SteerSessionRequest { messages };
        self.send(
            ctx,
            reqwest::Method::POST,
            &format!("/api/sessions/{session_id}/followup"),
            Some(body),
        )
        .await?;
        Ok(())
    }

    async fn get_session(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<SessionResponse, String> {
        self.get_json(
            ctx,
            reqwest::Method::GET,
            &format!("/api/sessions/{session_id}"),
            Option::<()>::None,
        )
        .await
    }

    async fn get_active_sessions(&self, ctx: &Context) -> Result<Vec<SessionsResponse>, String> {
        self.get_json(
            ctx,
            reqwest::Method::GET,
            "/api/sessions?active=true",
            Option::<()>::None,
        )
        .await
    }
}
