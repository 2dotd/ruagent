//! Port of docker-agent `pkg/config/httprelay/httprelay.go`: relays an agent
//! configuration from a trusted HTTP endpoint behind a generic-error facade.
//! Upstream detail (status text, bodies, headers other than Content-Type)
//! never reaches the client; failures carry a detailed cause for logging.
//!
//! Go's `*http.Client` maps to `reqwest`; the relay always enforces a
//! no-redirect policy so request credentials cannot be replayed to another
//! endpoint (deviation 8 in docs/port/config.md).

use std::sync::Arc;
use std::time::Duration;

use http::header::{ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE};
use http::{Method, Request, Response, StatusCode};
use url::Url;

use crate::error::{Error, Result};

/// `httprelay.defaultMaxBytes`.
const DEFAULT_MAX_BYTES: i64 = 1 << 20;
/// `httprelay.defaultTimeout`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Message of every failure response: Go `http.Error(w, "agent configuration unavailable", 502)`.
const GENERIC_ERROR: &str = "agent configuration unavailable";

/// `httprelay.Source`: resolves the trusted upstream URL for a request.
/// Implementations must not return unvalidated user input. Go's nil-source
/// check is mirrored by `Handler::new` taking an `Option`.
pub type Source = Arc<dyn Fn(&Request<()>) -> Result<Url> + Send + Sync>;

/// `httprelay.Option`.
pub enum RelayOption {
    /// `WithClient`. reqwest bakes the redirect policy into the client at
    /// build time with no post-hoc override, so callers hand in a builder and
    /// the relay re-applies `Policy::none()` after their options (deviation 8).
    Client(Box<reqwest::ClientBuilder>),
    /// `WithMaxBytes`.
    MaxBytes(i64),
    /// `WithTimeout`.
    Timeout(Duration),
}

/// `httprelay.WithClient`.
pub fn with_client(builder: reqwest::ClientBuilder) -> RelayOption {
    RelayOption::Client(Box::new(builder))
}

/// `httprelay.WithMaxBytes`.
pub fn with_max_bytes(n: i64) -> RelayOption {
    RelayOption::MaxBytes(n)
}

/// `httprelay.WithTimeout`.
pub fn with_timeout(timeout: Duration) -> RelayOption {
    RelayOption::Timeout(timeout)
}

/// `httprelay.Handler`: relays an agent configuration from a trusted HTTP
/// endpoint.
pub struct Handler {
    source: Source,
    client: reqwest::Client,
    max_bytes: i64,
    timeout: Duration,
}

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handler")
            .field("max_bytes", &self.max_bytes)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Handler {
    /// `httprelay.New`. Redirects are always refused so request credentials
    /// cannot be replayed to another endpoint.
    pub fn new(
        source: Option<Source>,
        opts: impl IntoIterator<Item = RelayOption>,
    ) -> Result<Handler> {
        let Some(source) = source else {
            return Err(Error::msg("config relay source is required"));
        };
        let mut builder = reqwest::Client::builder();
        let mut max_bytes = DEFAULT_MAX_BYTES;
        let mut timeout = DEFAULT_TIMEOUT;
        for opt in opts {
            match opt {
                RelayOption::Client(b) => builder = *b,
                RelayOption::MaxBytes(n) => max_bytes = n,
                RelayOption::Timeout(t) => timeout = t,
            }
        }
        if max_bytes <= 0 {
            return Err(Error::msg("config relay maximum size must be positive"));
        }
        if timeout.is_zero() {
            return Err(Error::msg("config relay timeout must be positive"));
        }
        // Go clones the caller's client and replaces CheckRedirect on the
        // clone; the builder clone + forced policy below is the same shape.
        let client = builder
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::msg(e.to_string()).wrap("config relay client"))?;
        Ok(Handler {
            source,
            client,
            max_bytes,
            timeout,
        })
    }

    /// `httprelay.Serve` + `ServeHTTP`: fetches and returns the configuration.
    /// Returns the client-facing response plus Go's detailed cause (for
    /// logging); the client only ever sees the generic error body.
    pub async fn serve(&self, req: &Request<()>) -> (Response<Vec<u8>>, Option<Error>) {
        if req.method() != Method::GET && req.method() != Method::HEAD {
            let mut res = error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed", // Go http.StatusText(405).
            );
            res.headers_mut()
                .insert(ALLOW, http::HeaderValue::from_static("GET, HEAD"));
            return (res, None);
        }

        let target = match (self.source)(req) {
            Ok(target) => target,
            Err(e) => return generic_error(e.wrap("resolve agent configuration")),
        };
        if !valid_target(&target) {
            return generic_error(
                Error::msg("invalid upstream URL").wrap("resolve agent configuration"),
            );
        }

        // Go builds the request under a timeout context; reqwest takes the
        // per-request timeout directly. The `create agent configuration
        // request` failure branch is unreachable because `target` is already
        // a parsed, validated Url (deviation 8).
        let resp = match self.client.get(target).timeout(self.timeout).send().await {
            Ok(resp) => resp,
            Err(e) => {
                return generic_error(Error::msg(e.to_string()).wrap("fetch agent configuration"))
            }
        };
        if resp.status() != StatusCode::OK {
            return generic_error(
                Error::msg(format!("upstream returned {}", resp.status()))
                    .wrap("fetch agent configuration"),
            );
        }
        // Read before the body consumes `resp`.
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("application/yaml")
            .to_owned();
        let body = match read_bounded(resp, self.max_bytes).await {
            Ok(body) => body,
            Err(e) => return generic_error(e.wrap("read agent configuration")),
        };
        if body.is_empty() {
            return generic_error(Error::msg("empty response").wrap("read agent configuration"));
        }
        let body_len = body.len();
        // HEAD gets the headers a GET would, but no body.
        let body_out = if req.method() == Method::GET {
            body
        } else {
            Vec::new()
        };
        let res = Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, content_type)
            .header(CACHE_CONTROL, "no-store")
            .header(CONTENT_LENGTH, body_len.to_string())
            .body(body_out)
            .expect("static response");
        (res, None)
    }
}

/// `httprelay.validTarget`.
fn valid_target(target: &Url) -> bool {
    !target.host_str().unwrap_or("").is_empty()
        && target.username().is_empty()
        && target.password().is_none()
        && matches!(target.scheme(), "http" | "https")
}

/// `httprelay.readBounded`: Go reads `maxBytes+1` then rejects; bailing out
/// the moment the cap is exceeded is equivalent (same error, less memory).
async fn read_bounded(mut resp: reqwest::Response, max_bytes: i64) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| Error::msg(e.to_string()))? {
        body.extend_from_slice(&chunk);
        if body.len() as u64 > max_bytes as u64 {
            return Err(Error::msg("response exceeds maximum size"));
        }
    }
    Ok(body)
}

/// Go `http.Error` response shape: text/plain body + nosniff + Content-Length.
fn error_response(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    let body = format!("{message}\n").into_bytes();
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("x-content-type-options", "nosniff")
        .header(CONTENT_LENGTH, body.len().to_string())
        .body(body)
        .expect("static error response")
}

/// The 502 facade + Go's detailed cause (which `Serve` returns for logging).
fn generic_error(cause: Error) -> (Response<Vec<u8>>, Option<Error>) {
    (
        error_response(StatusCode::BAD_GATEWAY, GENERIC_ERROR),
        Some(cause),
    )
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    /// Go's `source(raw)`: every request resolves to the same fixed URL.
    fn source(raw: &str) -> Source {
        let url = Url::parse(raw).expect("test URL");
        Arc::new(move |_| Ok(url.clone()))
    }

    fn request(method: Method, uri: &str) -> Request<()> {
        Request::builder()
            .method(method)
            .uri(uri)
            .body(())
            .expect("test request")
    }

    // Go TestHandlerRelaysConfiguration (GET + HEAD legs). The wiremock
    // `method("GET")` matcher stands in for Go's in-handler method assert: a
    // non-GET upstream call would 404 and fail the relay with 502.
    #[tokio::test]
    async fn handler_relays_configuration() {
        let upstream = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-internal", "secret")
                    // set_body_string would force text/plain.
                    .set_body_raw("version: 1\n", "application/yaml"),
            )
            .mount(&upstream)
            .await;
        let url = upstream.uri().to_string();

        let handler = Handler::new(Some(source(&url)), [with_max_bytes(64)]).expect("valid relay");
        for m in [Method::GET, Method::HEAD] {
            let (res, cause) = handler.serve(&request(m.clone(), "/agent")).await;
            assert_eq!(res.status(), StatusCode::OK, "{m}");
            assert_eq!(res.headers().get(CONTENT_TYPE).unwrap(), "application/yaml");
            assert_eq!(res.headers().get(CACHE_CONTROL).unwrap(), "no-store");
            // Upstream-only headers must not leak.
            assert!(res.headers().get("x-internal").is_none(), "{m}");
            assert!(cause.is_none(), "{m}");
            // Both methods advertise the length a GET would receive.
            assert_eq!(res.headers().get(CONTENT_LENGTH).unwrap(), "11", "{m}");
            if m == Method::GET {
                assert_eq!(res.body(), b"version: 1\n");
            } else {
                assert!(res.body().is_empty(), "{m}");
            }
        }
    }

    // Go TestHandlerRejectsInvalidResponses (empty / oversized / status rows).
    #[tokio::test]
    async fn handler_rejects_invalid_responses() {
        for (case, respond) in [
            ("empty", ResponseTemplate::new(200)),
            (
                "oversized",
                ResponseTemplate::new(200).set_body_string("xxxxxxxxx"),
            ),
            (
                "status",
                ResponseTemplate::new(404).set_body_string("private detail"),
            ),
        ] {
            let upstream = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(respond)
                .mount(&upstream)
                .await;
            let url = upstream.uri().to_string();

            let handler =
                Handler::new(Some(source(&url)), [with_max_bytes(8)]).expect("valid relay");
            let (res, cause) = handler.serve(&request(Method::GET, "/")).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{case}");
            let body = String::from_utf8_lossy(res.body()).into_owned();
            assert!(!body.contains("private detail"), "{case}");
            assert_eq!(body, format!("{GENERIC_ERROR}\n"), "{case}");
            assert!(cause.is_some(), "{case}");
        }
    }

    // Go TestHandlerRefusesRedirects — adapted (deviation 8): Go installs a
    // caller CheckRedirect that fails the test if invoked; the reqwest port
    // proves the override behaviorally by handing in a builder that tries to
    // ENABLE following and asserting the relay still never follows.
    #[tokio::test]
    async fn handler_refuses_redirects() {
        let upstream = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(ResponseTemplate::new(307).insert_header("location", "/target"))
            .mount(&upstream)
            .await;
        Mock::given(method("GET"))
            .and(path("/target"))
            .respond_with(ResponseTemplate::new(200).set_body_string("target"))
            .mount(&upstream)
            .await;
        let url = upstream.uri().to_string();

        let handler = Handler::new(
            Some(source(&url)),
            [with_client(
                reqwest::ClientBuilder::new().redirect(reqwest::redirect::Policy::default()),
            )],
        )
        .expect("valid relay");
        let (res, cause) = handler.serve(&request(Method::GET, "/")).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let followed = upstream
            .received_requests()
            .await
            .expect("request recording on")
            .iter()
            .any(|r| r.url.path() == "/target");
        assert!(!followed);
        assert!(res.headers().get("location").is_none());
        assert!(cause.is_some());
    }

    // Go TestHandlerMethodAndOptions (New validation legs + 405 leg).
    #[tokio::test]
    async fn handler_method_and_options() {
        let err = Handler::new(None, []).unwrap_err();
        assert_eq!(err.to_string(), "config relay source is required");
        let err =
            Handler::new(Some(source("https://example.com")), [with_max_bytes(0)]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "config relay maximum size must be positive"
        );
        let err = Handler::new(
            Some(source("https://example.com")),
            [with_timeout(Duration::ZERO)],
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "config relay timeout must be positive");

        let handler = Handler::new(Some(source("https://example.com")), []).unwrap();
        let (res, cause) = handler.serve(&request(Method::POST, "/")).await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(res.headers().get(ALLOW).unwrap(), "GET, HEAD");
        assert_eq!(res.body(), b"Method Not Allowed\n");
        assert!(cause.is_none());
    }

    // Edge cases beyond Go: invalid upstream targets and source failures stay
    // behind the 502 facade with a detailed cause.
    #[tokio::test]
    async fn handler_rejects_invalid_targets() {
        for raw in [
            "https://user:pw@example.com",
            "ftp://example.com",
            "file:///etc/passwd",
        ] {
            let handler = Handler::new(Some(source(raw)), []).unwrap();
            let (res, cause) = handler.serve(&request(Method::GET, "/")).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{raw}");
            assert_eq!(
                cause.unwrap().to_string(),
                "resolve agent configuration: invalid upstream URL",
                "{raw}"
            );
        }
        let failing: Source = Arc::new(|_| Err(Error::msg("boom")));
        let handler = Handler::new(Some(failing), []).unwrap();
        let (res, cause) = handler.serve(&request(Method::HEAD, "/")).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            cause.unwrap().to_string(),
            "resolve agent configuration: boom"
        );
    }
}
