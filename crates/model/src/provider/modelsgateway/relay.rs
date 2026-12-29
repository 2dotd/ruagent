//! Secure relay for validated model API requests (`pkg/modelsgateway/relay`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use http::header::{HeaderMap, HeaderName, HeaderValue};
use http::{Method, Request, StatusCode};
use reqwest::Url;
use ruagent_core::Context;

use crate::httpclient::{HttpClient, RetryPolicy};

const DEFAULT_MAX_REQUEST_BYTES: usize = 1 << 20;
const DEFAULT_MAX_STREAM_LINE: usize = 1 << 20;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_UNAUTHORIZED_BODY: usize = 64 << 10;

pub type Query = BTreeMap<String, Vec<String>>;
pub type Target =
    Arc<dyn Fn(&Request<Vec<u8>>) -> std::result::Result<Url, RelayError> + Send + Sync>;
pub type Credentials = Arc<dyn Fn(&mut HeaderMap, &str) + Send + Sync>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestInfo {
    pub stream: bool,
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayResult {
    pub status: u16,
    pub info: RequestInfo,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct RelayError(pub String);

#[async_trait]
pub trait TokenSource: Send + Sync {
    async fn token(&self, ctx: &Context) -> std::result::Result<String, RelayError>;
    fn invalidate(&self, token: &str);
}

pub trait Validator: Send + Sync {
    fn validate(&self, body: &[u8], query: &Query) -> std::result::Result<RequestInfo, RelayError>;
}

/// Minimal response-writer seam corresponding to Go's `http.ResponseWriter`.
pub trait ResponseWriter {
    fn headers_mut(&mut self) -> &mut HeaderMap;
    fn write_status(&mut self, status: u16);
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    fn flush(&mut self) -> std::io::Result<()>;
}

#[derive(Clone)]
pub struct RelayOptions {
    client: HttpClient,
    max_request_bytes: usize,
    max_stream_line: usize,
    timeout: Duration,
    request_headers: Vec<String>,
    response_headers: Vec<String>,
    stream_error: Vec<u8>,
    credentials: Option<Credentials>,
}

impl Default for RelayOptions {
    fn default() -> Self {
        Self {
            client: HttpClient::new(),
            max_request_bytes: DEFAULT_MAX_REQUEST_BYTES,
            max_stream_line: DEFAULT_MAX_STREAM_LINE,
            timeout: DEFAULT_TIMEOUT,
            request_headers: vec!["Content-Type".into(), "Accept".into()],
            response_headers: vec!["Content-Type".into(), "Request-Id".into()],
            stream_error: Vec::new(),
            credentials: Some(Arc::new(|headers, token| {
                if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
                    headers.insert(http::header::AUTHORIZATION, value);
                }
            })),
        }
    }
}

impl RelayOptions {
    /// Go `WithClient`. Redirect handling is replaced by [`Relay::new`].
    pub fn with_client(mut self, client: HttpClient) -> Self {
        self.client = client;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_max_request_bytes(mut self, size: usize) -> Self {
        self.max_request_bytes = size;
        self
    }

    pub fn with_max_stream_line_bytes(mut self, size: usize) -> Self {
        self.max_stream_line = size;
        self
    }

    pub fn with_request_headers(mut self, headers: impl IntoIterator<Item = String>) -> Self {
        self.request_headers = headers.into_iter().collect();
        self
    }

    pub fn with_response_headers(mut self, headers: impl IntoIterator<Item = String>) -> Self {
        self.response_headers = headers.into_iter().collect();
        self
    }

    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    pub fn without_credentials(mut self) -> Self {
        self.credentials = None;
        self
    }

    pub fn with_stream_interrupted_event(mut self, event: impl Into<Vec<u8>>) -> Self {
        self.stream_error = event.into();
        self
    }
}

/// Forwards validated POST requests to a trusted models gateway.
pub struct Relay {
    target: Target,
    path: String,
    tokens: Arc<dyn TokenSource>,
    validator: Arc<dyn Validator>,
    client: HttpClient,
    max_request_bytes: usize,
    max_stream_line: usize,
    timeout: Duration,
    request_headers: Vec<HeaderName>,
    response_headers: Vec<HeaderName>,
    stream_error: Vec<u8>,
    credentials: Credentials,
}

impl Relay {
    pub fn new(
        target: Target,
        path: impl Into<String>,
        tokens: Arc<dyn TokenSource>,
        validator: Arc<dyn Validator>,
        options: RelayOptions,
    ) -> std::result::Result<Self, RelayError> {
        let path = path.into();
        if path.is_empty() || !path.starts_with('/') {
            return Err(RelayError("gateway relay path must be absolute".into()));
        }
        if options.max_request_bytes == 0
            || options.max_stream_line == 0
            || options.timeout.is_zero()
        {
            return Err(RelayError("gateway relay limits must be positive".into()));
        }
        let credentials = options
            .credentials
            .ok_or_else(|| RelayError("gateway relay credentials function is required".into()))?;
        let request_headers = parse_allowed_headers(&options.request_headers)?;
        let response_headers = parse_allowed_headers(&options.response_headers)?;

        Ok(Self {
            target,
            path,
            tokens,
            validator,
            client: options.client.no_redirect(),
            max_request_bytes: options.max_request_bytes,
            max_stream_line: options.max_stream_line,
            timeout: options.timeout,
            request_headers,
            response_headers,
            stream_error: options.stream_error,
            credentials,
        })
    }

    /// Go `Serve`: always writes a client response. The returned error is for
    /// server logs and can contain upstream details.
    pub async fn serve<W: ResponseWriter>(
        &self,
        ctx: &Context,
        writer: &mut W,
        request: &Request<Vec<u8>>,
    ) -> (RelayResult, std::result::Result<(), RelayError>) {
        let mut result = RelayResult::default();
        if request.method() != Method::POST {
            result.status = StatusCode::METHOD_NOT_ALLOWED.as_u16();
            writer
                .headers_mut()
                .insert(http::header::ALLOW, HeaderValue::from_static("POST"));
            write_client_error(writer, result.status, "Method Not Allowed");
            return (result, Ok(()));
        }
        if request.body().len() > self.max_request_bytes {
            result.status = StatusCode::PAYLOAD_TOO_LARGE.as_u16();
            write_client_error(writer, result.status, "request body too large");
            return (result, Ok(()));
        }
        let query = match parse_query(request.uri().query().unwrap_or_default()) {
            Ok(query) => query,
            Err(_) => {
                result.status = StatusCode::BAD_REQUEST.as_u16();
                write_client_error(writer, result.status, "invalid request query");
                return (result, Ok(()));
            }
        };
        result.info = match self.validator.validate(request.body(), &query) {
            Ok(info) => info,
            Err(err) => {
                result.status = StatusCode::BAD_REQUEST.as_u16();
                write_client_error(writer, result.status, &err.to_string());
                return (result, Ok(()));
            }
        };
        let base = match (self.target)(request) {
            Ok(base) if valid_target(&base) => base,
            Ok(_) => {
                result.status = StatusCode::BAD_GATEWAY.as_u16();
                write_client_error(writer, result.status, "gateway request failed");
                return (result, Ok(()));
            }
            Err(err) => {
                result.status = StatusCode::BAD_GATEWAY.as_u16();
                write_client_error(writer, result.status, "gateway request failed");
                return (result, Err(err));
            }
        };

        let response = match tokio::time::timeout(
            self.timeout,
            self.call(ctx, request, &base, request.body(), &query),
        )
        .await
        {
            Ok(Ok(response)) => response,
            Ok(Err(err)) => {
                result.status = StatusCode::BAD_GATEWAY.as_u16();
                write_client_error(writer, result.status, "gateway request failed");
                return (result, Err(err));
            }
            Err(_) => {
                let err = RelayError("gateway request timed out".into());
                result.status = StatusCode::BAD_GATEWAY.as_u16();
                write_client_error(writer, result.status, "gateway request failed");
                return (result, Err(err));
            }
        };

        result.status = response.status().as_u16();
        for name in &self.response_headers {
            copy_header(writer.headers_mut(), response.headers(), name);
        }
        writer.headers_mut().insert(
            http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        );
        writer.headers_mut().insert(
            HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        );
        writer.write_status(result.status);

        let stream = result.info.stream && response.status() == StatusCode::OK;
        let body_result = if stream {
            self.relay_stream(writer, response).await
        } else {
            relay_body(writer, response).await
        };
        if let Err(err) = body_result {
            if stream && !self.stream_error.is_empty() {
                let _ = writer.write(&self.stream_error);
                let _ = writer.flush();
            }
            return (result, Err(err));
        }
        (result, Ok(()))
    }

    async fn call(
        &self,
        ctx: &Context,
        incoming: &Request<Vec<u8>>,
        base: &Url,
        body: &[u8],
        query: &Query,
    ) -> std::result::Result<reqwest::Response, RelayError> {
        let token = self
            .tokens
            .token(ctx)
            .await
            .map_err(|e| RelayError(format!("get gateway token: {e}")))?;
        let response = self
            .do_call(ctx, incoming, base, body, query, &token)
            .await?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return reject_redirect(response).await;
        }
        drain_limited(response, MAX_UNAUTHORIZED_BODY).await;
        self.tokens.invalidate(&token);
        let fresh = self
            .tokens
            .token(ctx)
            .await
            .map_err(|e| RelayError(format!("refresh gateway token: {e}")))?;
        if fresh == token {
            return Err(RelayError(
                "gateway token refresh returned the rejected credential".into(),
            ));
        }
        let response = self
            .do_call(ctx, incoming, base, body, query, &fresh)
            .await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            drop(response);
            return Err(RelayError("gateway rejected refreshed credentials".into()));
        }
        reject_redirect(response).await
    }

    async fn do_call(
        &self,
        ctx: &Context,
        incoming: &Request<Vec<u8>>,
        base: &Url,
        body: &[u8],
        query: &Query,
        token: &str,
    ) -> std::result::Result<reqwest::Response, RelayError> {
        let mut target = base.clone();
        let path = format!("{}{}", target.path().trim_end_matches('/'), self.path);
        target.set_path(&path);
        let mut target_query: Query =
            target
                .query_pairs()
                .fold(Query::new(), |mut values, (name, value)| {
                    values
                        .entry(name.into_owned())
                        .or_default()
                        .push(value.into_owned());
                    values
                });
        for (name, values) in query {
            target_query.insert(name.clone(), values.clone());
        }
        target.set_query(None);
        {
            let mut pairs = target.query_pairs_mut();
            for (name, values) in target_query {
                for value in values {
                    pairs.append_pair(&name, &value);
                }
            }
        }

        let mut outbound = self
            .client
            .inner()
            .post(target)
            .body(body.to_vec())
            .build()
            .map_err(|e| RelayError(e.to_string()))?;
        for name in &self.request_headers {
            copy_header(outbound.headers_mut(), incoming.headers(), name);
        }
        (self.credentials)(outbound.headers_mut(), token);
        self.client
            .send(ctx, outbound, RetryPolicy::none())
            .await
            .map_err(|e| RelayError(format!("call gateway: {e}")))
    }

    async fn relay_stream<W: ResponseWriter>(
        &self,
        writer: &mut W,
        response: reqwest::Response,
    ) -> std::result::Result<(), RelayError> {
        let mut stream = response.bytes_stream();
        let mut buffered = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| RelayError(e.to_string()))?;
            buffered.extend_from_slice(&chunk);
            while let Some(index) = buffered.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = buffered.drain(..=index).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.write_stream_line(writer, &line)?;
            }
            if buffered.len() > self.max_stream_line {
                return Err(RelayError("stream line exceeds configured limit".into()));
            }
        }
        if !buffered.is_empty() {
            if buffered.last() == Some(&b'\r') {
                buffered.pop();
            }
            self.write_stream_line(writer, &buffered)?;
        }
        writer.flush().map_err(|e| RelayError(e.to_string()))
    }

    fn write_stream_line<W: ResponseWriter>(
        &self,
        writer: &mut W,
        line: &[u8],
    ) -> std::result::Result<(), RelayError> {
        if line.len() > self.max_stream_line {
            return Err(RelayError("stream line exceeds configured limit".into()));
        }
        writer.write(line).map_err(|e| RelayError(e.to_string()))?;
        writer.write(b"\n").map_err(|e| RelayError(e.to_string()))?;
        if line.is_empty() {
            writer.flush().map_err(|e| RelayError(e.to_string()))?;
        }
        Ok(())
    }
}

async fn reject_redirect(
    response: reqwest::Response,
) -> std::result::Result<reqwest::Response, RelayError> {
    if response.status().is_redirection() {
        drop(response);
        Err(RelayError("gateway returned a redirect".into()))
    } else {
        Ok(response)
    }
}

async fn drain_limited(response: reqwest::Response, limit: usize) {
    let mut stream = response.bytes_stream();
    let mut read = 0;
    while read < limit {
        let Some(Ok(chunk)) = stream.next().await else {
            break;
        };
        read += chunk.len();
    }
}

async fn relay_body<W: ResponseWriter>(
    writer: &mut W,
    response: reqwest::Response,
) -> std::result::Result<(), RelayError> {
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| RelayError(e.to_string()))?;
        writer
            .write(&chunk)
            .map_err(|e| RelayError(e.to_string()))?;
    }
    Ok(())
}

fn parse_allowed_headers(headers: &[String]) -> std::result::Result<Vec<HeaderName>, RelayError> {
    headers
        .iter()
        .map(|name| {
            let parsed = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| RelayError(format!("gateway relay header {name:?} is not allowed")))?;
            if !allowed_header(&parsed) {
                return Err(RelayError(format!(
                    "gateway relay header {name:?} is not allowed"
                )));
            }
            Ok(parsed)
        })
        .collect()
}

fn allowed_header(name: &HeaderName) -> bool {
    !matches!(
        name.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "x-goog-api-key"
            | "x-csrf-token"
            | "x-cagent-forward"
    )
}

fn copy_header(destination: &mut HeaderMap, source: &HeaderMap, name: &HeaderName) {
    for value in source.get_all(name) {
        destination.append(name.clone(), value.clone());
    }
}

fn valid_target(target: &Url) -> bool {
    matches!(target.scheme(), "http" | "https")
        && target.host_str().is_some_and(|host| !host.is_empty())
        && target.username().is_empty()
        && target.password().is_none()
}

fn parse_query(raw: &str) -> std::result::Result<Query, RelayError> {
    validate_percent_encoding(raw)?;
    let mut query = Query::new();
    if raw.is_empty() {
        return Ok(query);
    }
    for pair in raw.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        query
            .entry(decode_query_component(name)?)
            .or_default()
            .push(decode_query_component(value)?);
    }
    Ok(query)
}

fn decode_query_component(value: &str) -> std::result::Result<String, RelayError> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                let hex = |byte: u8| -> u8 {
                    match byte {
                        b'0'..=b'9' => byte - b'0',
                        b'a'..=b'f' => byte - b'a' + 10,
                        b'A'..=b'F' => byte - b'A' + 10,
                        _ => unreachable!("validated hex digit"),
                    }
                };
                decoded.push(hex(bytes[index + 1]) * 16 + hex(bytes[index + 2]));
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).map_err(|_| RelayError("invalid request query".into()))
}

fn validate_percent_encoding(raw: &str) -> std::result::Result<(), RelayError> {
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return Err(RelayError("invalid request query".into()));
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    Ok(())
}

fn write_client_error<W: ResponseWriter>(writer: &mut W, status: u16, message: &str) {
    writer.write_status(status);
    let _ = writer.write(message.as_bytes());
    let _ = writer.write(b"\n");
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use serde_json::Value;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, Request as MockRequest, Respond, ResponseTemplate};

    use super::*;

    #[derive(Default)]
    struct Tokens {
        values: Mutex<Vec<String>>,
        invalidated: Mutex<Vec<String>>,
    }

    impl Tokens {
        fn new(values: &[&str]) -> Self {
            Self {
                values: Mutex::new(values.iter().rev().map(|value| (*value).into()).collect()),
                invalidated: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl TokenSource for Tokens {
        async fn token(&self, _: &Context) -> std::result::Result<String, RelayError> {
            self.values
                .lock()
                .unwrap()
                .pop()
                .ok_or_else(|| RelayError("no token".into()))
        }

        fn invalidate(&self, token: &str) {
            self.invalidated.lock().unwrap().push(token.into());
        }
    }

    struct TestValidator;

    impl Validator for TestValidator {
        fn validate(
            &self,
            body: &[u8],
            query: &Query,
        ) -> std::result::Result<RequestInfo, RelayError> {
            if query
                .get("allowed")
                .and_then(|values| values.first())
                .map(String::as_str)
                != Some("true")
            {
                return Err(RelayError("query is not allowed".into()));
            }
            let request: Value =
                serde_json::from_slice(body).map_err(|_| RelayError("invalid JSON".into()))?;
            Ok(RequestInfo {
                stream: request
                    .get("stream")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                values: [("kind".into(), "test".into())].into(),
            })
        }
    }

    #[derive(Default)]
    struct Recorder {
        headers: HeaderMap,
        status: u16,
        body: Vec<u8>,
        flushes: usize,
    }

    impl ResponseWriter for Recorder {
        fn headers_mut(&mut self) -> &mut HeaderMap {
            &mut self.headers
        }

        fn write_status(&mut self, status: u16) {
            self.status = status;
        }

        fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.body.extend_from_slice(bytes);
            Ok(())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    fn target(raw: String) -> Target {
        Arc::new(move |_| Url::parse(&raw).map_err(|e| RelayError(e.to_string())))
    }

    fn request(method: Method, uri: &str, body: &str) -> Request<Vec<u8>> {
        Request::builder()
            .method(method)
            .uri(uri)
            .body(body.as_bytes().to_vec())
            .unwrap()
    }

    fn new_relay(
        raw_target: String,
        path: &str,
        tokens: Arc<Tokens>,
        options: RelayOptions,
    ) -> Relay {
        Relay::new(
            target(raw_target),
            path,
            tokens,
            Arc::new(TestValidator),
            options,
        )
        .unwrap()
    }

    /// Go `TestRelayForwardsValidatedRequest`.
    #[tokio::test]
    async fn relay_forwards_validated_request() {
        let upstream = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("Request-Id", "req-1")
                    .insert_header("X-Internal", "secret")
                    .set_body_string(r#"{"ok":true}"#),
            )
            .mount(&upstream)
            .await;
        let relay = new_relay(
            format!("{}/proxy", upstream.uri()),
            "/v1/messages",
            Arc::new(Tokens::new(&["token"])),
            RelayOptions::default()
                .with_request_headers(vec!["Content-Type".into(), "X-Custom".into()]),
        );
        let mut incoming = request(Method::POST, "/relay?allowed=true", r#"{"stream":false}"#);
        incoming.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        incoming.headers_mut().insert(
            HeaderName::from_static("x-custom"),
            HeaderValue::from_static("value"),
        );
        incoming.headers_mut().insert(
            http::header::COOKIE,
            HeaderValue::from_static("session=secret"),
        );
        incoming.headers_mut().insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer attacker"),
        );

        let mut writer = Recorder::default();
        let (result, served) = relay
            .serve(&Context::background(), &mut writer, &incoming)
            .await;
        served.unwrap();
        assert_eq!(writer.status, 200);
        assert_eq!(writer.body, br#"{"ok":true}"#);
        assert_eq!(result.status, 200);
        assert_eq!(result.info.values["kind"], "test");

        let received = upstream.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].url.path(), "/proxy/v1/messages");
        assert_eq!(received[0].url.query(), Some("allowed=true"));
        assert_eq!(received[0].body, br#"{"stream":false}"#);
        assert_eq!(
            received[0]
                .headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer token")
        );
        assert!(received[0].headers.get("x-api-key").is_none());
        assert_eq!(
            received[0]
                .headers
                .get("x-custom")
                .and_then(|value| value.to_str().ok()),
            Some("value")
        );
        assert!(received[0].headers.get("cookie").is_none());
        assert_eq!(
            writer
                .headers
                .get("request-id")
                .and_then(|value| value.to_str().ok()),
            Some("req-1")
        );
        assert!(writer.headers.get("x-internal").is_none());
    }

    struct AuthResponder {
        calls: Arc<AtomicUsize>,
        always_unauthorized: bool,
    }

    impl Respond for AuthResponder {
        fn respond(&self, request: &MockRequest) -> ResponseTemplate {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let authorized = request
                .headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                == Some("Bearer fresh");
            if self.always_unauthorized || !authorized {
                ResponseTemplate::new(401)
            } else {
                ResponseTemplate::new(200).set_body_string("ok")
            }
        }
    }

    /// Go `TestRelayRefreshesOnceAndHidesPersistentUnauthorized`.
    #[tokio::test]
    async fn relay_refreshes_once_and_hides_persistent_unauthorized() {
        let upstream = MockServer::start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        Mock::given(method("POST"))
            .respond_with(AuthResponder {
                calls: Arc::clone(&calls),
                always_unauthorized: false,
            })
            .mount(&upstream)
            .await;
        let tokens = Arc::new(Tokens::new(&["stale", "fresh"]));
        let relay = new_relay(
            upstream.uri(),
            "/messages",
            Arc::clone(&tokens),
            RelayOptions::default(),
        );
        let mut writer = Recorder::default();
        let (_, served) = relay
            .serve(
                &Context::background(),
                &mut writer,
                &request(Method::POST, "/?allowed=true", "{}"),
            )
            .await;
        served.unwrap();
        assert_eq!(writer.body, b"ok");
        assert_eq!(&*tokens.invalidated.lock().unwrap(), &["stale"]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let always_unauthorized = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(AuthResponder {
                calls: Arc::new(AtomicUsize::new(0)),
                always_unauthorized: true,
            })
            .mount(&always_unauthorized)
            .await;
        let relay = new_relay(
            always_unauthorized.uri(),
            "/messages",
            Arc::new(Tokens::new(&["one", "two"])),
            RelayOptions::default(),
        );
        let mut writer = Recorder::default();
        let (_, served) = relay
            .serve(
                &Context::background(),
                &mut writer,
                &request(Method::POST, "/?allowed=true", "{}"),
            )
            .await;
        assert!(served.is_err());
        assert_eq!(writer.status, 502);
        assert!(!String::from_utf8_lossy(&writer.body).contains("credentials"));
    }

    /// Go `TestRelayStreams`.
    #[tokio::test]
    async fn relay_streams() {
        let upstream = MockServer::start().await;
        let body = "data: hello\n\ndata: done\n\n";
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&upstream)
            .await;
        let relay = new_relay(
            upstream.uri(),
            "/messages",
            Arc::new(Tokens::new(&["token"])),
            RelayOptions::default(),
        );
        let mut writer = Recorder::default();
        let (_, served) = relay
            .serve(
                &Context::background(),
                &mut writer,
                &request(Method::POST, "/?allowed=true", r#"{"stream":true}"#),
            )
            .await;
        served.unwrap();
        assert_eq!(writer.body, body.as_bytes());
        assert!(writer.flushes >= 3);
    }

    /// Go `TestRelayRefusesRedirectsAndBadInput`.
    #[tokio::test]
    async fn relay_refuses_redirects_and_bad_input() {
        let upstream = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("location", format!("{}/target", upstream.uri())),
            )
            .mount(&upstream)
            .await;
        let relay = new_relay(
            upstream.uri(),
            "/messages",
            Arc::new(Tokens::new(&["token"])),
            RelayOptions::default().with_client(HttpClient::new()),
        );
        let mut writer = Recorder::default();
        let (_, served) = relay
            .serve(
                &Context::background(),
                &mut writer,
                &request(Method::POST, "/?allowed=true", "{}"),
            )
            .await;
        assert!(served.is_err());
        assert_eq!(writer.status, 502);
        assert!(writer.headers.get(http::header::LOCATION).is_none());
        assert_eq!(upstream.received_requests().await.unwrap().len(), 1);

        for (method, path, body, status) in [
            (Method::GET, "/?allowed=true", "", 405),
            (Method::POST, "/?no=true", "{}", 400),
            (Method::POST, "/?allowed=true", "{", 400),
        ] {
            let mut writer = Recorder::default();
            let (_, _) = relay
                .serve(
                    &Context::background(),
                    &mut writer,
                    &request(method, path, body),
                )
                .await;
            assert_eq!(writer.status, status);
        }
    }

    #[test]
    fn relay_rejects_unsafe_configuration() {
        let tokens = Arc::new(Tokens::new(&["token"]));
        let validator: Arc<dyn Validator> = Arc::new(TestValidator);
        let destination = target("https://gateway.example".into());
        assert!(Relay::new(
            Arc::clone(&destination),
            "relative",
            tokens.clone(),
            Arc::clone(&validator),
            RelayOptions::default(),
        )
        .is_err());
        assert!(Relay::new(
            Arc::clone(&destination),
            "/v1",
            tokens.clone(),
            Arc::clone(&validator),
            RelayOptions::default().with_max_request_bytes(0),
        )
        .is_err());
        assert!(Relay::new(
            destination,
            "/v1",
            tokens,
            validator,
            RelayOptions::default().with_request_headers(vec!["Authorization".into()]),
        )
        .is_err());
    }
}
