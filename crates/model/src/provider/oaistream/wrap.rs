//! Port of `oaistream/wrap.go`: turns HTTP and in-band SSE errors into
//! `StatusError`s (→ `ruagent_core::Error::Status`) for the retry loop.

use std::time::Duration;

use ruagent_support::modelerrors::{self, StatusError};
use serde::Deserialize;
use serde_json::Value;

/// Go `ssestream.StreamError`: an `{"error":…}` event on a 200 stream.
#[derive(Debug, Clone, thiserror::Error)]
#[error("received error while streaming: {data}")]
pub struct StreamError {
    pub data: String,
}

/// Go `openai.Error` reduced to what `WrapOpenAIError` reads.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    pub status_code: u16,
    pub message: String,
}

/// Builds the SDK error text (`POST "url": 400 Bad Request`), appends the
/// request ID and the provider's `error` object, then wraps it in a
/// `StatusError` carrying Retry-After (Go `WrapOpenAIError` for `*openai.Error`).
pub fn wrap_http_error(
    method: &str,
    url: &str,
    status: u16,
    headers: &http::HeaderMap,
    body: &[u8],
) -> ruagent_core::Error {
    let reason = http::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("");
    let mut message = format!("{method} {url:?}: {status} {reason}");
    if let Some(id) = headers.get("x-request-id").and_then(|v| v.to_str().ok()) {
        if !id.is_empty() {
            message.push_str(&format!(" (Request-ID: {id})"));
        }
    }
    if let Some(raw) = raw_error_json(body) {
        message.push(' ');
        message.push_str(&raw);
    }
    let retry_after = headers.get("retry-after").and_then(|v| v.to_str().ok());
    let err = ApiError {
        status_code: status,
        message,
    };
    match modelerrors::wrap_http_error(status, retry_after, err).downcast::<StatusError>() {
        Ok(se) => (*se).into(),
        Err(other) => ruagent_core::Error::Provider(other.to_string()),
    }
}

/// The SDK keeps only the body's `error` member (gjson `error`).
fn raw_error_json(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let e = v.get("error")?;
    (!e.is_null()).then(|| e.to_string())
}

#[derive(Deserialize)]
struct StreamErrorPayload {
    error: Option<StreamErrorBody>,
}

#[derive(Deserialize)]
struct StreamErrorBody {
    #[serde(default, rename = "type")]
    kind: Option<Value>,
    #[serde(default)]
    code: Option<Value>,
    #[serde(default)]
    headers: Option<serde_json::Map<String, Value>>,
}

fn as_str(v: &Option<Value>) -> &str {
    v.as_ref().and_then(Value::as_str).unwrap_or("")
}

/// Go `wrapStreamError` + passthrough: recognised in-band errors become a
/// `StatusError`, others stay a plain provider error.
pub fn wrap_stream_error(err: StreamError) -> ruagent_core::Error {
    match classify_stream_error(&err.data) {
        Some((status, retry_after)) => StatusError::new(status, err)
            .with_retry_after(retry_after)
            .into(),
        None => ruagent_core::Error::Provider(err.to_string()),
    }
}

fn classify_stream_error(data: &str) -> Option<(u16, Duration)> {
    let payload: StreamErrorPayload = serde_json::from_str(data).ok()?;
    let e = payload.error?;
    let status = status_code_for_stream_error(as_str(&e.kind), as_str(&e.code));
    if status == 0 {
        return None;
    }
    let retry = e
        .headers
        .as_ref()
        .map(|h| modelerrors::retry_after_from_headers(h.iter()))
        .unwrap_or_default();
    Some((status, retry))
}

/// Go `statusCodeForStreamError`: unknown values return 0.
pub fn status_code_for_stream_error(error_type: &str, code: &str) -> u16 {
    match code {
        "server_is_overloaded" => return 503,
        "rate_limit_exceeded" => return 429,
        _ => {}
    }
    match error_type {
        "service_unavailable_error" | "overloaded_error" => 503,
        "rate_limit_error" => 429,
        "timeout_error" => 504,
        "api_error" | "server_error" => 500,
        "invalid_request_error" => 400,
        "authentication_error" => 401,
        "permission_error" => 403,
        "not_found_error" => 404,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(e: &ruagent_core::Error) -> Option<(u16, Option<Duration>)> {
        match e {
            ruagent_core::Error::Status {
                status,
                retry_after,
                ..
            } => Some((*status, *retry_after)),
            _ => None,
        }
    }

    #[test]
    fn status_code_mapping() {
        for (t, c, want) in [
            ("", "server_is_overloaded", 503),
            ("", "rate_limit_exceeded", 429),
            ("invalid_request_error", "rate_limit_exceeded", 429),
            ("service_unavailable_error", "", 503),
            ("overloaded_error", "", 503),
            ("rate_limit_error", "", 429),
            ("timeout_error", "", 504),
            ("api_error", "", 500),
            ("server_error", "", 500),
            ("invalid_request_error", "", 400),
            ("authentication_error", "", 401),
            ("permission_error", "", 403),
            ("not_found_error", "", 404),
            ("weird", "", 0),
            ("", "", 0),
        ] {
            assert_eq!(status_code_for_stream_error(t, c), want, "{t}/{c}");
        }
    }

    #[test]
    fn wrap_stream_error_rows() {
        let e = wrap_stream_error(StreamError {
            data: r#"{"error":{"type":"server_error","code":"server_is_overloaded","headers":{"retry-after":"7"}}}"#.into(),
        });
        assert_eq!(status(&e), Some((503, Some(Duration::from_secs(7)))));

        let e = wrap_stream_error(StreamError {
            data: r#"{"error":{"type":"rate_limit_error","headers":{"retry-after-ms":250}}}"#
                .into(),
        });
        assert_eq!(status(&e), Some((429, Some(Duration::from_millis(250)))));

        let e = wrap_stream_error(StreamError {
            data: r#"{"error":{"type":"mystery"}}"#.into(),
        });
        assert!(status(&e).is_none());
        assert!(e.to_string().contains("received error while streaming"));

        let e = wrap_stream_error(StreamError {
            data: "not json".into(),
        });
        assert!(status(&e).is_none());

        let e = wrap_stream_error(StreamError {
            data: r#"{"error":{"type":"invalid_request_error","code":null}}"#.into(),
        });
        assert_eq!(status(&e), Some((400, None)));
    }

    #[test]
    fn wrap_http_error_carries_request_id_body_and_retry_after() {
        let mut h = http::HeaderMap::new();
        h.insert("x-request-id", "req_123".parse().unwrap());
        h.insert("retry-after", "3".parse().unwrap());
        let e = wrap_http_error(
            "POST",
            "https://api.openai.com/v1/chat/completions",
            429,
            &h,
            br#"{"error":{"message":"slow down","type":"rate_limit_error"}}"#,
        );
        assert_eq!(status(&e), Some((429, Some(Duration::from_secs(3)))));
        let msg = e.to_string();
        assert!(msg.starts_with("HTTP 429"), "{msg}");
        assert!(msg.contains("slow down"), "{msg}");
    }

    #[test]
    fn wrap_http_error_without_body_keeps_status_text() {
        let e = wrap_http_error("POST", "http://x/v1", 500, &http::HeaderMap::new(), b"");
        assert_eq!(status(&e), Some((500, None)));
        let msg = e.to_string();
        assert!(msg.contains("500 Internal Server Error"), "{msg}");
    }

    const URL: &str = "https://api.openai.com/v1/chat/completions";

    /// Go TestWrapOpenAIError "X-Request-Id header is kept in the error message".
    #[test]
    fn request_id_kept_in_message() {
        let mut h = http::HeaderMap::new();
        h.insert("x-request-id", "req_123".parse().unwrap());
        let e = wrap_http_error(
            "POST",
            URL,
            400,
            &h,
            br#"{"error":{"message":"Bad Request"}}"#,
        );
        assert_eq!(e.to_string(), "HTTP 400: Bad Request (Request-ID: req_123)");
    }

    #[test]
    fn no_request_id_leaves_message_unchanged() {
        let e = wrap_http_error(
            "POST",
            URL,
            400,
            &http::HeaderMap::new(),
            br#"{"error":{"message":"Bad Request"}}"#,
        );
        assert_eq!(e.to_string(), "HTTP 400: Bad Request");
    }

    #[test]
    fn status_rows_and_retry_after() {
        let mut h = http::HeaderMap::new();
        assert_eq!(
            status(&wrap_http_error("POST", URL, 429, &h, b"")),
            Some((429, None))
        );
        h.insert("retry-after", "30".parse().unwrap());
        assert_eq!(
            status(&wrap_http_error("POST", URL, 429, &h, b"")),
            Some((429, Some(Duration::from_secs(30))))
        );
        assert_eq!(
            status(&wrap_http_error(
                "POST",
                URL,
                500,
                &http::HeaderMap::new(),
                b""
            )),
            Some((500, None))
        );
    }
}
