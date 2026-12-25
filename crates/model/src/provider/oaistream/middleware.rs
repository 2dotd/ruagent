//! Port of `oaistream/middleware.go`: `ErrorBodyMiddleware` rewrites error
//! bodies without an `{"error":{…}}` object so error extraction keeps them.

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::Value;

use crate::httpclient::{HttpError, HttpResult, Middleware, Next};

/// Go `ErrorBodyMiddleware()`.
pub struct ErrorBodyMiddleware;

#[async_trait]
impl Middleware for ErrorBodyMiddleware {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let resp = next.run(ctx, req).await?;
        let status = resp.status();
        if status.as_u16() < 400 {
            return Ok(resp);
        }
        let headers = resp.headers().clone();
        let body = resp.bytes().await.map_err(HttpError::Transport)?;
        let body = if has_error_object(&body) {
            body.to_vec()
        } else {
            wrap_error_body(&body, status.as_u16())
        };
        let mut builder = http::Response::builder().status(status);
        if let Some(h) = builder.headers_mut() {
            *h = headers;
            h.remove(http::header::CONTENT_LENGTH);
            h.remove(http::header::TRANSFER_ENCODING);
        }
        let rebuilt = builder
            .body(body)
            .map_err(|e| HttpError::Other(e.to_string()))?;
        Ok(reqwest::Response::from(rebuilt))
    }
}

/// Go `hasErrorObject`: a JSON object whose `error` value is an object.
pub fn has_error_object(body: &[u8]) -> bool {
    match serde_json::from_slice::<serde_json::Map<String, Value>>(body) {
        Ok(m) => matches!(m.get("error"), Some(Value::Object(_))),
        Err(_) => false,
    }
}

/// Go `wrapErrorBody`: `{"error":<body>}` for valid JSON, else
/// `{"error":{"message":"<body>"}}`; an empty body uses the status text.
pub fn wrap_error_body(body: &[u8], status_code: u16) -> Vec<u8> {
    let status_text;
    let body = if body.is_empty() {
        status_text = http::StatusCode::from_u16(status_code)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or("")
            .to_owned();
        status_text.as_bytes()
    } else {
        body
    };
    if serde_json::from_slice::<serde::de::IgnoredAny>(body).is_ok() {
        let mut out = b"{\"error\":".to_vec();
        out.extend_from_slice(body);
        out.push(b'}');
        return out;
    }
    let msg = String::from_utf8_lossy(body);
    serde_json::to_vec(&serde_json::json!({"error": {"message": msg}}))
        .unwrap_or_else(|_| body.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::httpclient::{HttpClient, RetryPolicy};
    use std::sync::Arc;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn test_has_error_object() {
        for (body, want) in [
            (r#"{"error":{"message":"x"}}"#, true),
            (r#"{"error": {"message":"x"}}"#, true),
            (r#"{"error":"string"}"#, false),
            (r#"{"error":null}"#, false),
            (r#"{"error":[1]}"#, false),
            (r#"{"message":"x"}"#, false),
            ("plain text", false),
            ("", false),
            ("[1,2]", false),
        ] {
            assert_eq!(has_error_object(body.as_bytes()), want, "{body}");
        }
    }

    #[test]
    fn test_wrap_error_body() {
        for (body, status, want) in [
            (r#"{"error":"bad"}"#, 400, r#"{"error":{"error":"bad"}}"#),
            (r#"{"detail":"x"}"#, 422, r#"{"error":{"detail":"x"}}"#),
            ("plain text", 500, r#"{"error":{"message":"plain text"}}"#),
            (
                r#"{"consumed":24000000000000,"error":"Rate limit exceeded","limit":50000000000000}"#,
                429,
                r#"{"error":{"consumed":24000000000000,"error":"Rate limit exceeded","limit":50000000000000}}"#,
            ),
            (
                "rate limit exceeded",
                429,
                r#"{"error":{"message":"rate limit exceeded"}}"#,
            ),
            ("", 429, r#"{"error":{"message":"Too Many Requests"}}"#),
            (r#""quoted""#, 400, r#"{"error":"quoted"}"#),
        ] {
            let got = wrap_error_body(body.as_bytes(), status);
            assert_eq!(String::from_utf8(got).unwrap(), want, "{body:?}");
        }
    }

    /// An empty body becomes the status text, which is not JSON, so it is
    /// wrapped as a message (Go: `Service Unavailable` is not valid JSON).
    #[test]
    fn empty_body_status_text_is_not_json() {
        let got = wrap_error_body(b"", 503);
        assert_eq!(
            String::from_utf8(got).unwrap(),
            r#"{"error":{"message":"Service Unavailable"}}"#
        );
    }

    async fn through_middleware(resp: ResponseTemplate) -> (u16, String) {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(resp)
            .mount(&srv)
            .await;
        let c = HttpClient::new().with_middleware(Arc::new(ErrorBodyMiddleware));
        let req = c.inner().post(srv.uri()).body("{}").build().unwrap();
        let r = c
            .send(&Context::background(), req, RetryPolicy::none())
            .await
            .unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    }

    #[tokio::test]
    async fn test_error_body_middleware() {
        let (s, b) = through_middleware(
            ResponseTemplate::new(400).set_body_string(r#"{"error":"Invalid model"}"#),
        )
        .await;
        assert_eq!(
            (s, b.as_str()),
            (400, r#"{"error":{"error":"Invalid model"}}"#)
        );

        let (_, b) = through_middleware(
            ResponseTemplate::new(400).set_body_string(r#"{"error":{"message":"keep"}}"#),
        )
        .await;
        assert_eq!(b, r#"{"error":{"message":"keep"}}"#);

        let (_, b) =
            through_middleware(ResponseTemplate::new(502).set_body_string("Bad gateway html"))
                .await;
        assert_eq!(b, r#"{"error":{"message":"Bad gateway html"}}"#);

        let (s, b) = through_middleware(ResponseTemplate::new(200).set_body_string("ok")).await;
        assert_eq!((s, b.as_str()), (200, "ok"));
    }
}
