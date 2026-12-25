//! Port of `pkg/modelsgateway/discovery.go`: queries a gateway's
//! `/v1/models` endpoint and returns the model IDs it serves.

use std::sync::Arc;
use std::time::Duration;

use http::header::HeaderValue;
use reqwest::Url;
use ruagent_core::{Context, Error};

use crate::config::environment;
#[cfg(test)]
use async_trait::async_trait;
use crate::httpclient::{HttpClient, HttpError, RetryPolicy};
#[cfg(test)]
use crate::httpclient::{HttpResult, Middleware, Next};

use super::gateway::{gateway_auth_retry, gateway_auth_token, host_with_port, path_unescape};

/// Go `listTimeout`: bounds the discovery request so an unresponsive gateway
/// doesn't block callers (e.g. opening the model picker) for long.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// Go `listResponse`: the OpenAI-style body returned by GET /v1/models.
#[derive(serde::Deserialize)]
struct ListResponse {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(serde::Deserialize)]
struct ModelEntry {
    #[serde(default)]
    id: String,
}

/// Go `ListModels`: queries `<gatewayURL>/v1/models` and returns the IDs of
/// the models the gateway serves. Query parameters present in gatewayURL are
/// forwarded. When the gateway targets a trusted Docker domain, the Docker
/// Desktop token is required and sent as a Bearer token, mirroring how
/// provider clients authenticate gateway traffic.
///
/// An error is returned when the gateway is unreachable, responds with a
/// non-200 status (e.g. it doesn't implement /v1/models), or returns a body
/// that isn't a valid OpenAI-style model list. Callers are expected to fall
/// back to their non-discovery behavior in that case.
pub async fn list_models(
    ctx: &Context,
    gateway_url: &str,
    env: Option<Arc<dyn environment::Provider>>,
) -> Result<Vec<String>, Error> {
    list_models_with(ctx, gateway_url, env.as_ref(), None).await
}

/// Go `listModelsWith`: `list_models` with an injectable HTTP client. `None`
/// uses the standard client (with the gateway auth-retry middleware, like
/// Go's `httpclient.NewHTTPClient(ctx, base.GatewayAuthRetry(...)...)`);
/// tests inject one to reach a non-trusted hostname without touching the
/// network.
async fn list_models_with(
    ctx: &Context,
    gateway_url: &str,
    env: Option<&Arc<dyn environment::Provider>>,
    client: Option<HttpClient>,
) -> Result<Vec<String>, Error> {
    // Go's url.Parse decodes the path into u.Path; the url crate keeps the
    // encoded form, so decode it for the same endpoint string. A suffix the
    // url crate accepts but PathUnescape rejects maps to the same
    // "invalid gateway URL" error Go's url.Parse would have produced.
    let u = Url::parse(gateway_url)
        .map_err(|e| Error::Provider(format!("invalid gateway URL: {e}")))?;
    let path = path_unescape(u.path())
        .map_err(|e| Error::Provider(format!("invalid gateway URL: {e}")))?;
    // Go: strings.TrimSuffix(u.Path, "/") — exactly one trailing slash.
    let path = path.strip_suffix('/').unwrap_or(&path);

    let mut endpoint = format!("{}://{}", u.scheme(), host_with_port(&u));
    endpoint.push_str(path);
    endpoint.push_str("/v1/models");
    // Go forwards the raw (still percent-encoded) query verbatim.
    if let Some(query) = u.query().filter(|q| !q.is_empty()) {
        endpoint.push('?');
        endpoint.push_str(query);
    }

    let token = gateway_auth_token(env, gateway_url).await?;

    let client = client.unwrap_or_else(|| {
        let mut http = HttpClient::new();
        if let Some(mw) = gateway_auth_retry(env, gateway_url) {
            http = http.with_middleware(mw);
        }
        http
    });
    let mut req = client
        .inner()
        .get(endpoint)
        .build()
        .map_err(|e| Error::Provider(e.to_string()))?;
    if !token.is_empty() {
        let value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|e| Error::Provider(e.to_string()))?;
        req.headers_mut()
            .insert(http::header::AUTHORIZATION, value);
    }

    // Go wraps the request in context.WithTimeout(listTimeout); the caller's
    // own deadline still wins because send() selects on ctx cancellation.
    let resp = match tokio::time::timeout(LIST_TIMEOUT, client.send(ctx, req, RetryPolicy::none()))
        .await
    {
        Ok(Ok(resp)) => resp,
        // Go surfaces cancellation as a wrapped deadline error; Rust keeps
        // the harness's Cancelled semantics for a cancelled caller.
        Ok(Err(HttpError::Cancelled)) => return Err(Error::Cancelled),
        Ok(Err(e)) => {
            return Err(Error::Provider(format!("querying gateway models: {e}")));
        }
        Err(_) => {
            return Err(Error::Provider(format!(
                "querying gateway models: timed out after {}s",
                LIST_TIMEOUT.as_secs()
            )));
        }
    };

    if resp.status() != reqwest::StatusCode::OK {
        return Err(Error::Provider(format!(
            "gateway /v1/models returned status {}",
            resp.status()
        )));
    }

    // Go decodes straight from resp.Body; body-read errors surface as decode
    // errors there, so both stages share the wrapping here.
    let body = resp
        .text()
        .await
        .map_err(|e| Error::Provider(format!("decoding gateway models response: {e}")))?;
    let list: ListResponse = serde_json::from_str(&body)
        .map_err(|e| Error::Provider(format!("decoding gateway models response: {e}")))?;

    Ok(list
        .data
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !id.is_empty())
        .collect())
}

/// Go `hostRewriteTransport` (test-only): rewrites every request to a local
/// mock server, letting tests exercise non-trusted hostnames without
/// touching the network.
#[cfg(test)]
struct HostRewrite {
    scheme: Option<&'static str>,
    host: String,
    port: u16,
}

#[cfg(test)]
#[async_trait]
impl Middleware for HostRewrite {
    async fn handle(&self, ctx: &Context, mut req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let url = req.url_mut();
        if let Some(scheme) = self.scheme {
            // An invalid rewrite leaves the URL untouched, which surfaces as
            // a connection error — never a silent pass-through.
            let _ = url.set_scheme(scheme);
        }
        let _ = url.set_host(Some(self.host.as_str()));
        let _ = url.set_port(Some(self.port));
        next.run(ctx, req).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use ruagent_platform::environment::DOCKER_DESKTOP_TOKEN_ENV;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const MODELS_BODY: &str =
        r#"{"object":"list","data":[{"id":"openai/gpt-4o"},{"id":"anthropic/claude-sonnet-4-0"},{"id":""}]}"#;

    /// Go `tokenEnv`: a map env carrying the Desktop token.
    fn token_env() -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new([(
            DOCKER_DESKTOP_TOKEN_ENV,
            "test-token",
        )]))
    }

    /// Go `environment.NewMapEnvProvider(nil)`.
    fn empty_env() -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::default())
    }

    /// Go `hostRewriteTransport` pointed at `srv` (optionally downgrading
    /// the scheme so a plain-HTTP mock answers a https gateway URL).
    fn rewrite_to(srv: &MockServer, scheme: Option<&'static str>) -> HttpClient {
        let u = Url::parse(&srv.uri()).unwrap();
        let rewrite = HostRewrite {
            scheme,
            host: u.host_str().unwrap().to_owned(),
            port: u.port_or_known_default().unwrap(),
        };
        HttpClient::new().with_middleware(Arc::new(rewrite))
    }

    async fn captured_request(srv: &MockServer) -> Request {
        srv.received_requests().await.unwrap().pop().unwrap()
    }

    // httptest servers use loopback URLs, so they exercise the no-Docker-token
    // path unless a test supplies a Docker hostname with a rewriting transport.

    #[tokio::test]
    async fn test_list_models() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MODELS_BODY))
            .mount(&srv)
            .await;

        let ids = list_models(&Context::background(), &srv.uri(), Some(token_env()))
            .await
            .unwrap();

        assert_eq!(ids, ["openai/gpt-4o", "anthropic/claude-sonnet-4-0"]);
        let req = captured_request(&srv).await;
        assert_eq!(req.url.path(), "/v1/models");
        assert_eq!(
            req.headers.get("authorization").unwrap(),
            "Bearer test-token"
        );
    }

    #[tokio::test]
    async fn test_list_models_gateway_path_and_query() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[{"id":"gpt-4o"}]}"#))
            .mount(&srv)
            .await;

        let gateway = format!("{}/gateway/?api-version=2", srv.uri());
        let ids = list_models(&Context::background(), &gateway, Some(token_env()))
            .await
            .unwrap();

        assert_eq!(ids, ["gpt-4o"]);
        let req = captured_request(&srv).await;
        assert_eq!(req.url.path(), "/gateway/v1/models");
        assert_eq!(req.url.query(), Some("api-version=2"));
    }

    #[tokio::test]
    async fn test_list_models_empty_list() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"object":"list","data":[]}"#))
            .mount(&srv)
            .await;

        let ids = list_models(&Context::background(), &srv.uri(), Some(token_env()))
            .await
            .unwrap();

        assert!(ids.is_empty());
    }

    #[tokio::test]
    async fn test_list_models_unsupported() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
            .mount(&srv)
            .await;

        let result = list_models(&Context::background(), &srv.uri(), Some(token_env())).await;
        let err = result.unwrap_err();

        assert!(err.to_string().contains("404"));
    }

    #[tokio::test]
    async fn test_list_models_invalid_json() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>"))
            .mount(&srv)
            .await;

        let result = list_models(&Context::background(), &srv.uri(), Some(token_env())).await;
        let err = result.unwrap_err();

        assert!(err.to_string().contains("decoding gateway models response"));
    }

    #[tokio::test]
    async fn test_list_models_missing_docker_token() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[{"id":"gpt-4o"}]}"#))
            .mount(&srv)
            .await;

        // models.docker.com is a trusted Docker domain, so the missing token
        // fails before any request leaves — the mock must see nothing.
        let result = list_models_with(
            &Context::background(),
            "https://models.docker.com",
            Some(&empty_env()),
            Some(rewrite_to(&srv, None)),
        )
        .await;
        let err = result.unwrap_err();

        assert!(err.to_string().contains("Docker Desktop"));
        assert!(
            srv.received_requests().await.unwrap().is_empty(),
            "no request must reach the gateway without a token"
        );
    }

    #[tokio::test]
    async fn test_list_models_unreachable_gateway() {
        let result =
            list_models(&Context::background(), "http://127.0.0.1:1", Some(token_env())).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_list_models_invalid_url() {
        let result =
            list_models(&Context::background(), "http://[::1", Some(token_env())).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_list_models_generic_gateway_needs_no_docker_token() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[{"id":"gpt-4o"}]}"#))
            .mount(&srv)
            .await;

        // models.example.com is not a trusted Docker URL, so discovery must
        // neither require the Docker token nor send any Authorization header.
        let ids = list_models_with(
            &Context::background(),
            "https://models.example.com",
            Some(&empty_env()),
            Some(rewrite_to(&srv, Some("http"))),
        )
        .await
        .unwrap();

        assert_eq!(ids, ["gpt-4o"]);
        let req = captured_request(&srv).await;
        assert!(
            req.headers.get("authorization").is_none(),
            "a generic gateway must not receive the Docker token"
        );
    }

    #[tokio::test]
    async fn test_list_models_caller_deadline_wins() {
        let srv = MockServer::start().await;
        // Hold the response well past the caller deadline so the test
        // measures which deadline fires.
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"data":[]}"#)
                    .set_delay(Duration::from_secs(2)),
            )
            .mount(&srv)
            .await;

        let ctx = Context::background();
        let canceller = ctx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            canceller.cancel.cancel();
        });

        let start = tokio::time::Instant::now();
        let result = list_models(&ctx, &srv.uri(), Some(token_env())).await;
        let elapsed = start.elapsed();

        assert!(result.is_err());
        assert!(
            elapsed < LIST_TIMEOUT,
            "a caller deadline shorter than the internal timeout must win"
        );
    }
}